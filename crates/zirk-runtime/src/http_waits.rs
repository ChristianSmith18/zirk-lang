//! Bounds on the waits of a served connection whose next step belongs to the
//! peer: a multiplexed connection with nothing to do, a session that has to
//! close, and a streamed body whose producer is idle.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::http_runtime::{HttpRuntimeError, HttpServerIo};
use crate::network_future::{ReactorTask, block_on_current, spawn_on_reactor};

/// When a connection last moved bytes or finished a handler, and how many
/// handlers it is running now.
pub(crate) struct Activity {
    last: Mutex<Instant>,
    handlers: AtomicUsize,
}

impl Activity {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            last: Mutex::new(Instant::now()),
            handlers: AtomicUsize::new(0),
        })
    }

    fn touch(&self) {
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    /// Counts a handler as running until the guard is dropped.
    pub(crate) fn handler(self: &Arc<Self>) -> RunningHandler {
        self.handlers.fetch_add(1, Ordering::AcqRel);
        RunningHandler(Arc::clone(self))
    }

    /// Resolves once no handler has run and no byte has moved for `idle`.
    pub(crate) async fn quiet(&self, idle: Duration) {
        loop {
            let since = if self.handlers.load(Ordering::Acquire) > 0 {
                Instant::now()
            } else {
                *self.last.lock().unwrap_or_else(PoisonError::into_inner)
            };
            if since.elapsed() >= idle {
                return;
            }
            tokio::time::sleep_until(since + idle).await;
        }
    }
}

pub(crate) struct RunningHandler(Arc<Activity>);

impl Drop for RunningHandler {
    fn drop(&mut self) {
        self.0.touch();
        self.0.handlers.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A server connection that records when bytes move.
pub(crate) struct ObservedIo {
    inner: HttpServerIo,
    activity: Arc<Activity>,
}

impl ObservedIo {
    pub(crate) fn new(inner: HttpServerIo, activity: Arc<Activity>) -> Self {
        Self { inner, activity }
    }
}

impl AsyncRead for ObservedIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buffer.filled().len();
        let poll = Pin::new(&mut self.inner).poll_read(context, buffer);
        if buffer.filled().len() > before {
            self.activity.touch();
        }
        poll
    }
}

impl AsyncWrite for ObservedIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let poll = Pin::new(&mut self.inner).poll_write(context, bytes);
        if matches!(poll, Poll::Ready(Ok(written)) if written > 0) {
            self.activity.touch();
        }
        poll
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(context)
    }
}

/// Waits `limit` for `step`, which only the peer can complete.
pub(crate) fn within_limit<F: Future>(
    limit: Duration,
    step: F,
) -> Result<F::Output, HttpRuntimeError> {
    block_on_current(async { tokio::time::timeout(limit, step).await })
        .map_err(|error| match error {
            crate::network_future::NetworkFutureError::Cancelled => HttpRuntimeError::Cancelled,
            crate::network_future::NetworkFutureError::CapacityExceeded => {
                HttpRuntimeError::Transport
            }
        })?
        .map_err(|_| HttpRuntimeError::Timeout)
}

/// Watches a streamed body while its producer is at work. The producer's own
/// sends are bounded by its task; between them this bounds how long the peer
/// may leave a queued chunk, keep-alives included. A stalled body ends with an
/// error and the producing task is cancelled.
pub(crate) struct BodyWatch {
    producing: watch::Sender<bool>,
    stalled: Arc<AtomicBool>,
    _task: ReactorTask<()>,
}

impl BodyWatch {
    /// Must be called from the task that runs the producer.
    pub(crate) fn start(
        body: mpsc::Sender<Result<Bytes, io::Error>>,
        keep_alive: Option<Duration>,
        stall_timeout: Duration,
    ) -> Self {
        let executor = crate::executor::current_executor_id();
        let owner = crate::executor::current_task();
        let (producing, mut state) = watch::channel(false);
        let stalled = Arc::new(AtomicBool::new(false));
        let report = Arc::clone(&stalled);
        let task = spawn_on_reactor(async move {
            loop {
                if !*state.borrow_and_update() {
                    if state.changed().await.is_err() {
                        return;
                    }
                    continue;
                }
                tokio::select! {
                    changed = state.changed() => if changed.is_err() {
                        return;
                    },
                    stall = await_stall(&body, keep_alive, stall_timeout) => {
                        if stall {
                            report.store(true, Ordering::Release);
                            crate::http_runtime::fail_response_body_later(body);
                            let _ = crate::executor::request_external_cancel(executor, owner);
                        }
                        return;
                    }
                }
            }
        });
        Self {
            producing,
            stalled,
            _task: task,
        }
    }

    /// Whether the body was given up because the peer stopped taking it.
    pub(crate) fn stalled(&self) -> bool {
        self.stalled.load(Ordering::Acquire)
    }

    pub(crate) fn set_producing(&self, producing: bool) {
        self.producing.send_replace(producing);
    }
}

/// Sends keep-alives while nothing is queued. Returns `true` once the peer has
/// taken no queued chunk for `stall_timeout`, and `false` when it is gone.
async fn await_stall(
    body: &mpsc::Sender<Result<Bytes, io::Error>>,
    keep_alive: Option<Duration>,
    stall_timeout: Duration,
) -> bool {
    loop {
        let free = body.capacity();
        if free < body.max_capacity() {
            // Resolves when one queued chunk is taken.
            match tokio::time::timeout(stall_timeout, body.reserve_many(free + 1)).await {
                Ok(Ok(_)) => continue,
                Ok(Err(_)) => return false,
                Err(_) => return true,
            }
        }
        let due = async {
            match keep_alive {
                Some(interval) => tokio::time::sleep(interval).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = body.closed() => return false,
            _ = due => {
                // A full or closed queue is seen by the next turn.
                let _ = body.try_send(Ok(Bytes::from_static(b": keep-alive\n\n")));
            }
        }
    }
}
