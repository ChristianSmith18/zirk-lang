//! Serving the kept connections of a listener without a task for each one.
//!
//! An open connection lives in the reactors alone. When a request needs the
//! program, its connection hands it to the one task that runs [`Answers::run`],
//! which starts a task to answer it. That one answers what follows closely too,
//! and ends when the requests pause. So a client that is only connected takes
//! no stack, and one that waits for an answer takes one.

use super::*;
use crate::http_reuse::{KeptConnection, Reuse};
use crate::machine_memory::Aside;
use crate::task::TaskId;
use std::sync::PoisonError;
use tokio::sync::mpsc;

/// How long the task that answers a connection waits for another request
/// before it gives its stack back.
const ANSWERING_TASK_IDLE: Duration = Duration::from_secs(1);

/// What the connections ask of the program.
enum Work {
    /// To answer a request, and the ones that arrive in the queue after it.
    Answer(
        ReceivedRequest,
        mpsc::Receiver<ReceivedRequest>,
        Line,
        Arc<Open>,
    ),
    /// To serve a connection that turned out to speak HTTP/2.
    Http2(Box<(HttpServerIo, Connection)>),
    /// To release a task that is ending.
    Ended(TaskId),
}

/// The connections that a listener has open.
#[derive(Clone, Default)]
pub(crate) struct OpenConnections(Arc<std::sync::atomic::AtomicUsize>);

impl OpenConnections {
    pub(crate) fn count(&self) -> usize {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn add(&self) -> Arc<Open> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Arc::new(Open(
            self.clone(),
            Aside::new(crate::http_serve::BYTES_PER_CONNECTION),
        ))
    }
}

/// The place of one connection, shared by all that it still has to do: the
/// handler of a client that left may go on. It keeps the memory of the
/// connection out of the heap.
pub(crate) struct Open(OpenConnections, #[expect(dead_code)] Aside);

impl Drop for Open {
    fn drop(&mut self) {
        (self.0.0).fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// What a listener gives each of its connections.
#[derive(Clone)]
pub(crate) struct Connection {
    pub(crate) open: Arc<Open>,
    pub(crate) secure: bool,
    pub(crate) header_timeout: Duration,
    pub(crate) limits: ServerLimits,
    pub(crate) reuse: Reuse,
    pub(crate) line: Line,
}

/// The way from the connections to the task that gets them answered.
#[derive(Clone)]
pub(crate) struct Line(mpsc::UnboundedSender<Work>);

impl Line {
    /// Resolves once nobody gets requests answered any more.
    ///
    /// Every connection waits for it all its life, behind a single lock that
    /// they share, so each one takes it once and not every time it has work.
    async fn closed(&self) {
        let mut closed = std::pin::pin!(self.0.closed());
        let mut told: Option<std::task::Waker> = None;
        std::future::poll_fn(|context| {
            if self.0.is_closed() {
                return Poll::Ready(());
            }
            if (told.as_ref()).is_some_and(|told| told.will_wake(context.waker())) {
                return Poll::Pending;
            }
            told = Some(context.waker().clone());
            closed.as_mut().poll(context)
        })
        .await;
    }
}

/// The other end of a [`Line`].
pub(crate) struct Answers(mpsc::UnboundedReceiver<Work>);

pub(crate) fn line() -> (Line, Answers) {
    let (sender, receiver) = mpsc::unbounded_channel();
    (Line(sender), Answers(receiver))
}

/// Where one connection leaves its requests.
pub(super) struct Requests {
    line: Line,
    open: Arc<Open>,
    client: Option<std::net::IpAddr>,
    /// The queue of the task that answered the last one.
    queue: Mutex<Option<mpsc::Sender<ReceivedRequest>>>,
}

impl Requests {
    /// Whether the request is on its way to the program.
    pub(super) fn hand_over(&self, mut request: ReceivedRequest) -> bool {
        request.0.client = self.client;
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(queue) = queue.as_ref() {
            match queue.try_send(request) {
                Ok(()) => return true,
                // That task ended, so this one needs another.
                Err(refused) => request = refused.into_inner(),
            }
        }
        let (sender, receiver) = mpsc::channel(1);
        *queue = Some(sender);
        let (line, open) = (self.line.clone(), Arc::clone(&self.open));
        let work = Work::Answer(request, receiver, line, open);
        self.line.0.send(work).is_ok()
    }
}

impl Connection {
    /// Serves the stream from now on, and returns at once.
    pub(crate) fn start(self, stream: HttpServerIo) {
        self.start_within(stream, HTTP_SERVER_TRANSFER_TIMEOUT);
    }

    pub(super) fn start_within(mut self, stream: HttpServerIo, transfer_timeout: Duration) {
        let place = match stream {
            HttpServerIo::Plain(_) => ConnectionPlace::moving(),
            // Its handshake is over, so it is left where it began.
            HttpServerIo::Tls(_) => ConnectionPlace::first(),
        };
        let client = self.take_client(&stream);
        let kept = KeptConnection::new(
            self.reuse.clone(),
            self.header_timeout,
            self.limits.idle.unwrap_or(self.header_timeout),
            transfer_timeout,
        );
        let claim = kept.claim();
        // Boxed, or the future below would make room for it twice.
        let serving = Box::pin(serve_http1_stream(
            stream,
            self.secure,
            HttpTimeouts {
                response_headers: self.header_timeout,
                ..DEFAULT_HTTP_SERVER_TIMEOUTS
            },
            transfer_timeout,
            self.limits,
            Some(kept),
            ToProgram::Kept(Requests {
                line: self.line.clone(),
                open: Arc::clone(&self.open),
                client,
                queue: Mutex::new(None),
            }),
            Arc::default(),
        ));
        place.spawn_alone(|place| async move {
            let _place = place;
            // However it ends, its peer was answered or is gone.
            let ended = tokio::select! {
                biased;
                ended = serving => ended,
                () = self.line.closed() => return,
            };
            drop(claim);
            if let Ok(Some(stream)) = ended {
                let line = self.line.clone();
                let _ = line.0.send(Work::Http2(Box::new((stream, self))));
            }
        });
    }

    /// Serves the stream from now on. Only HTTP/2, which a client can negotiate
    /// with TLS, keeps the current task.
    pub(crate) fn serve(
        self,
        stream: HttpServerIo,
        handler: impl Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + 'static,
    ) -> Result<(), HttpRuntimeError> {
        if stream.negotiated_http2() {
            return self.serve_http2(stream, handler);
        }
        self.start(stream);
        Ok(())
    }

    /// Who the client is, also for the requests answered without the program.
    fn take_client(&mut self, stream: &HttpServerIo) -> Option<std::net::IpAddr> {
        let client = stream.client();
        if let Some(here) = &mut self.reuse.here {
            here.client = client;
            here.moves = matches!(stream, HttpServerIo::Plain(_));
        }
        client
    }

    /// Until the connection ends.
    fn serve_http2(
        mut self,
        stream: HttpServerIo,
        handler: impl Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + 'static,
    ) -> Result<(), HttpRuntimeError> {
        let client = self.take_client(&stream);
        let handler = move |mut request: HttpRequestValues| {
            request.client = client;
            handler(request)
        };
        serve_http2_many_offloaded(
            stream,
            self.secure,
            crate::http_reuse::MAX_REQUESTS,
            HttpTimeouts {
                response_headers: self.header_timeout,
                // As long as HTTP/1.1 waits for the next request.
                response_idle: self.limits.idle.unwrap_or(self.header_timeout),
                ..DEFAULT_HTTP_SERVER_TIMEOUTS
            },
            HTTP_SERVER_TRANSFER_TIMEOUT,
            self.limits,
            Some(self.reuse),
            handler,
        )
    }
}

/// Tells that the current task is ending, however it ends.
struct Ending(Line);

impl Drop for Ending {
    fn drop(&mut self) {
        let task = crate::executor::current_task();
        let _ = self.0.0.send(Work::Ended(task));
    }
}

impl Answers {
    /// Gets the requests answered until every connection has ended. When the
    /// current task is asked to cancel, it closes them and cancels what runs.
    pub(crate) fn run(
        self,
        limits: ServerLimits,
        transfer_timeout: Duration,
        handler: impl Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + 'static,
    ) {
        let Self(mut work) = self;
        let mut tasks = HashSet::new();
        while let Ok(Some(next)) = crate::network_future::block_on_current(work.recv()) {
            let started = match next {
                Work::Answer(first, rest, line, open) => {
                    let handler = handler.clone();
                    crate::executor::try_spawn(move || {
                        let _ending = Ending(line);
                        let _open = open;
                        answer(first, rest, limits, transfer_timeout, handler);
                        0
                    })
                }
                Work::Http2(http2) => {
                    let handler = handler.clone();
                    crate::executor::try_spawn(move || {
                        let (stream, connection) = *http2;
                        let _ending = Ending(connection.line.clone());
                        // A failure belongs to this connection.
                        let _ = connection.serve_http2(stream, handler);
                        0
                    })
                }
                Work::Ended(task) => {
                    tasks.remove(&task);
                    end_handler_task(task);
                    continue;
                }
            };
            // Without room for a task, the request is dropped, which answers it
            // with an error.
            tasks.extend(started);
        }
        // Closes the connections that are left.
        work.close();
        loop {
            use mpsc::error::TryRecvError;
            match work.try_recv() {
                Err(TryRecvError::Disconnected) => break,
                Err(TryRecvError::Empty) => {
                    for &task in &tasks {
                        crate::executor::cancel_current(task);
                    }
                    crate::executor::yield_now();
                }
                Ok(_) => {}
            }
        }
        tasks.into_iter().for_each(end_handler_task);
    }
}

/// Answers `first` and the requests that follow it closely, one after another
/// in the current task, so that an expired or disconnected request cancels
/// the handler alone.
fn answer(
    first: ReceivedRequest,
    mut requests: mpsc::Receiver<ReceivedRequest>,
    limits: ServerLimits,
    transfer_timeout: Duration,
    handler: impl Fn(HttpRequestValues) -> HttpResponseValues,
) {
    let executor = crate::executor::current_executor_id();
    let mut next = Some(first);
    while let Some(received) = next {
        let (request, accepted, response_tx, cancellation, expired) = *received;
        cancellation.register(executor, crate::executor::current_task());
        let answered = RequestDispatch {
            limits,
            cancellation,
            expired,
            response_tx,
            accepted: Some(accepted),
            transfer_timeout,
        }
        .respond(request, &handler, HandlerDeadline::Reactor);
        if answered.is_err() {
            // The client has its error, and a cancellation may be on the way
            // to this task.
            return;
        }
        crate::executor::end_work_of_current_task();
        let following = crate::network_future::block_on_current(async {
            tokio::time::timeout(ANSWERING_TASK_IDLE, requests.recv()).await
        });
        next = match following {
            Ok(Ok(following)) => following,
            // One that arrived meanwhile is still for this task.
            Ok(Err(_)) => {
                requests.close();
                requests.try_recv().ok()
            }
            Err(_) => None,
        };
    }
}

/// Serves one kept connection, with this task as its listener.
#[cfg(test)]
pub(super) fn serve_kept_http1(
    stream: HttpServerIo,
    secure: bool,
    header_timeout: Duration,
    transfer_timeout: Duration,
    limits: ServerLimits,
    reuse: Reuse,
    handler: impl Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + 'static,
) {
    let (line, answers) = line();
    let connection = Connection {
        open: OpenConnections::default().add(),
        secure,
        header_timeout,
        limits,
        reuse,
        line,
    };
    connection.start_within(stream, transfer_timeout);
    answers.run(limits, transfer_timeout, handler);
}
