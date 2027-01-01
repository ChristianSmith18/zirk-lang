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

/// A peer must move a body at this rate on average, besides each of its waits
/// having a limit of its own.
const MIN_BODY_BYTES_PER_SECOND: u64 = 16 * 1024;

/// The time a peer may add to an exchange for a body of `bytes`.
pub(crate) fn transfer_allowance(bytes: u64) -> Duration {
    Duration::from_micros(bytes.saturating_mul(1_000_000) / MIN_BODY_BYTES_PER_SECOND)
}

/// How many idle limits a server may spend in all on a buffered response,
/// besides the allowance for its size.
const RESPONSE_IDLE_LIMITS: u32 = 10;

/// How long the body of one buffered response has kept its reader waiting. An
/// idle limit alone would let a server that trickles bytes hold a request for
/// hours.
pub(crate) struct ResponseWait {
    idle: Duration,
    allowance: Duration,
    waited: Duration,
}

impl ResponseWait {
    pub(crate) fn new(idle: Duration) -> Self {
        Self {
            idle,
            allowance: idle.saturating_mul(RESPONSE_IDLE_LIMITS),
            waited: Duration::ZERO,
        }
    }

    /// Waits for the next part of the body.
    pub(crate) async fn next<F: Future>(&mut self, part: F) -> Result<F::Output, HttpRuntimeError> {
        let limit = self.idle.min(self.allowance.saturating_sub(self.waited));
        let started = Instant::now();
        let part = tokio::time::timeout(limit, part)
            .await
            .map_err(|_| HttpRuntimeError::Timeout)?;
        self.waited += started.elapsed();
        Ok(part)
    }

    pub(crate) fn received(&mut self, bytes: usize) {
        self.allowance = self
            .allowance
            .saturating_add(transfer_allowance(bytes as u64));
    }
}

/// The streams in flight on one multiplexed connection. Only requests and their
/// responses count: control traffic neither admits a stream nor moves one.
pub(crate) struct Activity {
    state: Mutex<Streams>,
}

struct Streams {
    next: u64,
    in_flight: HashMap<u64, Stream>,
    last_progress: Instant,
}

#[derive(Default)]
struct Stream {
    /// Pieces of the response the protocol holds and has not written.
    held: usize,
    /// The body had nothing to give when it was last asked.
    producer_pending: bool,
    /// Since when the current wait for the peer has lasted. `None` while the
    /// server is the one at work.
    waiting: Option<Instant>,
    /// When a response of known length was ready, and the time its size adds
    /// to the limit for taking all of it.
    whole: Option<(Instant, Duration)>,
}

impl Stream {
    /// When the peer has had `transfer` for its current wait, or for the whole
    /// of a response of known length.
    fn deadline(&self, transfer: Duration) -> Option<Instant> {
        let wait = self.waiting.map(|since| since + transfer);
        let whole = self.whole.map(|(ready, added)| ready + transfer + added);
        wait.into_iter().chain(whole).min()
    }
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
        streams.in_flight.insert(id, Stream::default());
        InFlight {
            activity: Arc::clone(self),
            id,
        }
    }

    /// Resolves once the connection has had no stream in flight for `idle`, or
    /// for `first` when it never had one, or a peer has left a response untaken for `transfer`.
    pub(crate) async fn expired(
        &self,
        first: Duration,
        idle: Duration,
        transfer: Duration,
    ) -> Expired {
        loop {
            let (deadline, reason) = {
                let streams = self.streams();
                if streams.in_flight.is_empty() {
                    let limit = if streams.next == 0 { first } else { idle };
                    (Some(streams.last_progress + limit), Expired::Quiet)
                } else {
                    let first = streams
                        .in_flight
                        .values()
                        .filter_map(|stream| stream.deadline(transfer))
                        .min();
                    (first, Expired::Stalled)
                }
            };
            let now = Instant::now();
            if deadline.is_some_and(|deadline| deadline <= now) {
                return reason;
            }
            // A stream admitted or blocked meanwhile is seen in time.
            let next = now + first.min(idle).min(transfer);
            tokio::time::sleep_until(deadline.map_or(next, |deadline| deadline.min(next))).await;
        }
    }

    /// Whether the connection has had streams, and none for `time`.
    pub(crate) fn is_quiet_for(&self, time: Duration) -> bool {
        let streams = self.streams();
        streams.next > 0 && streams.in_flight.is_empty() && streams.last_progress.elapsed() >= time
    }

    /// How many streams the connection has had.
    pub(crate) fn admitted(&self) -> u64 {
        self.streams().next
    }

    /// Whether every stream left in flight is one whose peer has left its
    /// response untaken for `transfer`.
    fn is_only_stalled(&self, transfer: Duration) -> bool {
        self.streams().in_flight.values().all(|stream| {
            stream
                .deadline(transfer)
                .is_some_and(|deadline| deadline <= Instant::now())
        })
    }

    /// Resolves once [`Self::is_only_stalled`].
    pub(crate) async fn only_stalled(&self, transfer: Duration) {
        while !self.is_only_stalled(transfer) {
            tokio::time::sleep(Duration::from_millis(50).min(transfer)).await;
        }
    }

    /// Resolves once nothing has been left to wait for during `margin`: what a
    /// connection that admits no more streams has to finish.
    pub(crate) async fn finished(&self, transfer: Duration, margin: Duration) {
        loop {
            self.only_stalled(transfer).await;
            tokio::time::sleep(margin).await;
            if self.is_only_stalled(transfer) {
                return;
            }
        }
    }
}

/// One stream in flight.
pub(crate) struct InFlight {
    activity: Arc<Activity>,
    id: u64,
}

impl InFlight {
    fn update(&self, change: impl FnOnce(&mut Stream)) {
        let mut streams = self.activity.streams();
        if let Some(stream) = streams.in_flight.get_mut(&self.id) {
            change(stream);
        }
        streams.last_progress = Instant::now();
    }

    /// The response exists: until its body is asked for, the protocol is
    /// waiting for the peer to make room. `length` is the size of a body that
    /// no producer is still writing.
    fn response_ready(&self, length: Option<u64>) {
        let now = Instant::now();
        self.update(|stream| {
            stream.waiting = Some(now);
            stream.whole = length.map(|length| (now, transfer_allowance(length)));
        });
    }

    fn producer_pending(&self) {
        self.update(|stream| {
            stream.producer_pending = true;
            if stream.held == 0 {
                stream.waiting = None;
            }
        });
    }

    /// The body gave a frame, ended, or was dropped.
    fn producer_done(&self) {
        self.update(|stream| {
            stream.producer_pending = false;
            stream.waiting.get_or_insert_with(Instant::now);
        });
    }

    fn hold_piece(&self) {
        self.update(|stream| stream.held += 1);
    }

    fn release_piece(&self) {
        self.update(|stream| {
            stream.held -= 1;
            stream.waiting = if stream.held == 0 && stream.producer_pending {
                None
            } else {
                Some(Instant::now())
            };
        });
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
/// go of the body and of every piece of data taken from it. The peer has the
/// transfer limit to take each piece. A body of known length also has a limit
/// for the whole of it; a streamed one may last as long as its producer.
pub(crate) struct TrackedBody<B> {
    inner: B,
    rest: Bytes,
    stream: Arc<InFlight>,
}

impl<B: Body<Data = Bytes>> TrackedBody<B> {
    pub(crate) fn new(inner: B, stream: InFlight) -> Self {
        if !inner.is_end_stream() {
            stream.response_ready(inner.size_hint().exact());
        }
        Self {
            inner,
            rest: Bytes::new(),
            stream: Arc::new(stream),
        }
    }

    fn piece(&mut self) -> Frame<Bytes> {
        let data = self
            .rest
            .split_to(self.rest.len().min(RESPONSE_PIECE_BYTES));
        self.stream.hold_piece();
        Frame::data(Bytes::from_owner(Piece {
            data,
            stream: Arc::clone(&self.stream),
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
            let Poll::Ready(next) = Pin::new(&mut self.inner).poll_frame(context) else {
                self.stream.producer_pending();
                return Poll::Pending;
            };
            self.stream.producer_done();
            match next {
                Some(Ok(frame)) => match frame.into_data() {
                    Ok(data) if !data.is_empty() => self.rest = data,
                    Ok(data) => return Poll::Ready(Some(Ok(Frame::data(data)))),
                    Err(frame) => return Poll::Ready(Some(Ok(frame))),
                },
                other => return Poll::Ready(other),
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
    stream: Arc<InFlight>,
}

impl Drop for Piece {
    fn drop(&mut self) {
        self.stream.release_piece();
    }
}

impl<B> Drop for TrackedBody<B> {
    fn drop(&mut self) {
        self.stream.producer_done();
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A body fed by hand.
    struct Fed(mpsc::Receiver<Bytes>);

    impl Body for Fed {
        type Data = Bytes;
        type Error = std::convert::Infallible;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            context: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
            self.0
                .poll_recv(context)
                .map(|data| data.map(|data| Ok(Frame::data(data))))
        }
    }

    fn ask(body: &mut TrackedBody<Fed>) -> Poll<Option<Bytes>> {
        let mut context = Context::from_waker(std::task::Waker::noop());
        Pin::new(body)
            .poll_frame(&mut context)
            .map(|frame| frame.map(|frame| frame.unwrap().into_data().unwrap()))
    }

    const LIMIT: Duration = Duration::from_millis(100);
    const LONG: Duration = Duration::from_secs(60);

    fn expired_within(activity: &Activity, idle: Duration, wait: Duration) -> Option<Expired> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(wait, activity.expired(idle, idle, LIMIT))
                .await
                .ok()
        })
    }

    #[test]
    fn data_held_when_the_producer_pauses_and_ends_is_still_waited_on() {
        let activity = Activity::new();
        let (sender, receiver) = mpsc::channel(1);
        let mut body = TrackedBody::new(Fed(receiver), activity.admit());
        sender.try_send(Bytes::from_static(b"unwritten")).unwrap();
        let Poll::Ready(Some(piece)) = ask(&mut body) else {
            panic!("the queued chunk is given");
        };
        assert!(ask(&mut body).is_pending());
        drop(sender);
        assert_eq!(ask(&mut body), Poll::Ready(None));
        drop(body);
        assert_eq!(
            expired_within(&activity, LONG, 20 * LIMIT),
            Some(Expired::Stalled)
        );
        drop(piece);
    }

    #[test]
    fn a_response_of_known_length_has_a_limit_for_the_whole_of_it() {
        let activity = Activity::new();
        let whole = |activity: &Activity| {
            let streams = activity.streams();
            streams.in_flight.values().next().unwrap().whole
        };
        let body = http_body_util::Full::new(Bytes::from(vec![0; 32 * 1024]));
        let sized = TrackedBody::new(body, activity.admit());
        let (ready, added) = whole(&activity).unwrap();
        assert_eq!(added, Duration::from_secs(2));
        drop(sized);

        // The piece at hand was asked for just now, the response long ago.
        let stream = Stream {
            waiting: Some(ready + LONG),
            whole: Some((ready, added)),
            ..Stream::default()
        };
        assert_eq!(stream.deadline(LIMIT), Some(ready + LIMIT + added));

        let (_sender, receiver) = mpsc::channel(1);
        let _streamed = TrackedBody::new(Fed(receiver), activity.admit());
        assert!(whole(&activity).is_none());
    }

    #[test]
    fn a_buffered_response_that_trickles_runs_out_of_time() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let idle = Duration::from_millis(50);
        let parts = |bytes: usize| {
            runtime.block_on(async {
                let mut wait = ResponseWait::new(idle);
                for part in 0..100 {
                    let step = tokio::time::sleep(Duration::from_millis(10));
                    if wait.next(step).await.is_err() {
                        return part;
                    }
                    wait.received(bytes);
                }
                100
            })
        };
        assert!(parts(1) < 60);
        assert_eq!(parts(16 * 1024), 100);
    }

    #[test]
    fn a_paused_producer_whose_data_was_written_is_waited_for() {
        let activity = Activity::new();
        let (sender, receiver) = mpsc::channel(1);
        let mut body = TrackedBody::new(Fed(receiver), activity.admit());
        sender.try_send(Bytes::from_static(b"written")).unwrap();
        let Poll::Ready(Some(piece)) = ask(&mut body) else {
            panic!("the queued chunk is given");
        };
        assert!(ask(&mut body).is_pending());
        drop(piece);
        assert_eq!(expired_within(&activity, LIMIT, 5 * LIMIT), None);
    }
}
