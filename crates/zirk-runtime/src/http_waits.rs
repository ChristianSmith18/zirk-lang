//! Bounds on the waits of a served connection whose next step belongs to the
//! peer: a multiplexed connection with no request in flight or a response left
//! untaken, a session that has to close, and a streamed body whose producer is
//! idle.

use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::http_runtime::HttpRuntimeError;
use crate::network_future::{ReactorTask, block_on_current, spawn_on_reactor};

/// Response data is handed to the protocol in pieces of at most this size, so
/// that a slow download shows progress.
const RESPONSE_PIECE_BYTES: usize = 16 * 1024;

/// The streams in flight on one multiplexed connection. Only requests and their
/// responses count: control traffic neither admits a stream nor moves one.
pub(crate) struct Activity {
    state: Mutex<Streams>,
}

struct Streams {
    next: u64,
    /// For each stream, since when it has been waiting for the peer to take
    /// its response. `None` while the server is the one at work.
    in_flight: HashMap<u64, Option<Instant>>,
    last_progress: Instant,
}

/// Why a connection has to be closed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Expired {
    /// No stream has been in flight for the idle limit.
    Quiet,
    /// A peer has left a response untaken for the transfer limit.
    Stalled,
}

impl Activity {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(Streams {
                next: 0,
                in_flight: HashMap::new(),
                last_progress: Instant::now(),
            }),
        })
    }

    fn streams(&self) -> MutexGuard<'_, Streams> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts a stream as in flight until the guard is dropped.
    pub(crate) fn admit(self: &Arc<Self>) -> InFlight {
        let mut streams = self.streams();
        let id = streams.next;
        streams.next += 1;
        streams.in_flight.insert(id, None);
        InFlight {
            activity: Arc::clone(self),
            id,
        }
    }

    /// Resolves once the connection has had no stream in flight for `idle`, or
    /// a peer has left a response untaken for `transfer`.
    pub(crate) async fn expired(&self, idle: Duration, transfer: Duration) -> Expired {
        loop {
            let (deadline, reason) = {
                let streams = self.streams();
                if streams.in_flight.is_empty() {
                    (Some(streams.last_progress + idle), Expired::Quiet)
                } else {
                    let oldest = streams.in_flight.values().flatten().min();
                    (oldest.map(|since| *since + transfer), Expired::Stalled)
                }
            };
            let now = Instant::now();
            if deadline.is_some_and(|deadline| deadline <= now) {
                return reason;
            }
            // A stream admitted or blocked meanwhile is seen in time.
            let next = now + idle.min(transfer);
            tokio::time::sleep_until(deadline.map_or(next, |deadline| deadline.min(next))).await;
        }
    }
}

/// One stream in flight.
pub(crate) struct InFlight {
    activity: Arc<Activity>,
    id: u64,
}

impl InFlight {
    fn waiting_since(&self, since: Option<Instant>) {
        let mut streams = self.activity.streams();
        streams.in_flight.insert(self.id, since);
        streams.last_progress = Instant::now();
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut streams = self.activity.streams();
        streams.in_flight.remove(&self.id);
        streams.last_progress = Instant::now();
    }
}

/// A response body that keeps its stream in flight until the protocol has let
/// go of the body and of every piece of data taken from it.
///
/// A body of known length has to be taken whole within the transfer limit. A
/// streamed body has that long for each piece.
pub(crate) struct TrackedBody<B> {
    inner: B,
    rest: Bytes,
    buffered: bool,
    stream: Arc<InFlight>,
}

impl<B: Body<Data = Bytes>> TrackedBody<B> {
    pub(crate) fn new(inner: B, stream: InFlight) -> Self {
        let buffered = inner.size_hint().exact().is_some();
        if buffered && !inner.is_end_stream() {
            stream.waiting_since(Some(Instant::now()));
        }
        Self {
            inner,
            rest: Bytes::new(),
            buffered,
            stream: Arc::new(stream),
        }
    }

    fn piece(&mut self) -> Frame<Bytes> {
        let data = self
            .rest
            .split_to(self.rest.len().min(RESPONSE_PIECE_BYTES));
        if !self.buffered {
            self.stream.waiting_since(Some(Instant::now()));
        }
        Frame::data(Bytes::from_owner(Piece {
            data,
            _stream: Arc::clone(&self.stream),
        }))
    }
}

impl<B: Body<Data = Bytes> + Unpin> Body for TrackedBody<B> {
    type Data = Bytes;
    type Error = B::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, B::Error>>> {
        if self.rest.is_empty() {
            match Pin::new(&mut self.inner).poll_frame(context) {
                Poll::Pending => {
                    if !self.buffered {
                        self.stream.waiting_since(None);
                    }
                    return Poll::Pending;
                }
                Poll::Ready(Some(Ok(frame))) => match frame.into_data() {
                    Ok(data) if !data.is_empty() => self.rest = data,
                    Ok(data) => return Poll::Ready(Some(Ok(Frame::data(data)))),
                    Err(frame) => return Poll::Ready(Some(Ok(frame))),
                },
                other => return other,
            }
        }
        Poll::Ready(Some(Ok(self.piece())))
    }

    fn is_end_stream(&self) -> bool {
        self.rest.is_empty() && self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        let held = self.rest.len() as u64;
        let inner = self.inner.size_hint();
        let mut hint = SizeHint::new();
        hint.set_lower(inner.lower() + held);
        if let Some(upper) = inner.upper() {
            hint.set_upper(upper + held);
        }
        hint
    }
}

/// Response data the protocol still holds: released once written.
struct Piece {
    data: Bytes,
    _stream: Arc<InFlight>,
}

impl AsRef<[u8]> for Piece {
    fn as_ref(&self) -> &[u8] {
        &self.data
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
