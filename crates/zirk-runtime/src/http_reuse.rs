//! Carrying several requests over one connection: how many a server
//! still admits, when a kept connection has to make room, and how long its peer
//! may leave it waiting.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use hyper::body::{Body, Frame, SizeHint};
use tokio::sync::{Semaphore, watch};
use tokio::time::Instant;

/// Requests one connection may carry.
pub(crate) const MAX_REQUESTS: u64 = 1_000;
/// Requests a connection may carry while others wait for its place.
const CROWDED_REQUESTS: u64 = 64;
/// How long a connection may be quiet while others wait for its place.
const CROWDED_QUIET: Duration = Duration::from_millis(50);
/// A peer has the transfer limit to take each piece of a response.
const RESPONSE_PIECE_BYTES: usize = 16 * 1024;
/// How fast a peer has to take responses. The time it falls behind this rate
/// adds up over the connection, and may not pass the transfer limit either: a
/// peer that takes a little at a time would otherwise keep its place for hours.
const SLOWEST_BYTES_PER_SECOND: u32 = 16 * 1024;

/// What a server asks of the connections it keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Open,
    /// Every place is taken, so quiet connections have to give theirs up.
    Crowded,
    /// No further request is admitted.
    Closing,
}

/// The requests a serving call still admits.
pub(crate) struct Budget {
    total: u64,
    left: AtomicU64,
}

impl Budget {
    pub(crate) fn new(total: u64) -> Arc<Self> {
        Arc::new(Self {
            total,
            left: AtomicU64::new(total),
        })
    }

    pub(crate) fn take(&self) -> bool {
        self.left
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                left.checked_sub(1)
            })
            .is_ok()
    }

    pub(crate) fn is_spent(&self) -> bool {
        self.left.load(Ordering::Acquire) == 0
    }

    /// Returns a request that was taken and never arrived.
    pub(crate) fn refund(&self) {
        self.left.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn used(&self) -> u64 {
        self.total - self.left.load(Ordering::Acquire)
    }
}

/// Permission to keep connections open, shared by those of one serving call.
#[derive(Clone)]
pub(crate) struct Reuse {
    pub(crate) budget: Arc<Budget>,
    pub(crate) phase: watch::Receiver<Phase>,
    /// Requests that a multiplexed connection may hand to the program at the
    /// same time as the others, so that the program never runs out of tasks.
    pub(crate) streams: Arc<Semaphore>,
    /// What the bodies of all the connections may hold.
    pub(crate) bodies: Arc<crate::http_body_memory::BodyMemory>,
    /// How requests are answered without the program, where they may be.
    pub(crate) here: Option<crate::http_here::Here>,
}

impl Reuse {
    /// Admits a request that arrived after the first one, which had its place
    /// before the connection was accepted.
    pub(crate) fn admit(&self) -> bool {
        self.budget.take()
    }

    /// Whether the connection takes no more requests after the `served` ones.
    pub(crate) fn is_over(&self, served: u64) -> bool {
        let most = match *self.phase.borrow() {
            Phase::Open => MAX_REQUESTS,
            Phase::Crowded => CROWDED_REQUESTS,
            Phase::Closing => 0,
        };
        served >= most || self.budget.is_spent()
    }

    /// As [`KeptConnection::unwanted`], for a connection with several requests
    /// at the same time. `quiet` says whether it has served some and has had
    /// none for that long; `served`, how many.
    pub(crate) async fn unwanted(
        &self,
        quiet: impl Fn(Duration) -> bool,
        served: impl Fn() -> u64,
    ) {
        let mut phase = self.phase.clone();
        loop {
            let current = *phase.borrow_and_update();
            match current {
                Phase::Closing => return,
                Phase::Crowded => {
                    if served() >= CROWDED_REQUESTS || quiet(CROWDED_QUIET) {
                        return;
                    }
                    tokio::time::sleep(CROWDED_QUIET).await;
                }
                Phase::Open => {
                    if phase.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
            }
        }
    }
}

/// One HTTP/1.1 connection that may carry several requests.
pub(crate) struct KeptConnection {
    reuse: Reuse,
    header_timeout: Duration,
    /// How long it waits for the next request to begin.
    idle_timeout: Duration,
    transfer_timeout: Duration,
    /// Set by the framing guard before it releases a request after which it
    /// cannot tell where the next one starts.
    unframed: Arc<AtomicBool>,
    state: Mutex<State>,
}

struct State {
    /// Requests received so far.
    served: u64,
    in_flight: bool,
    /// A request was taken from the budget for whatever arrives next.
    reserved: bool,
    ended: bool,
    /// The next request has begun to arrive.
    begun: bool,
    /// When the server last finished its part and began to wait for a request,
    /// or the request began.
    waiting_since: Instant,
    /// Since when the peer has not taken the current piece of a response, and
    /// how much of it has been written.
    owed: Option<(Instant, usize)>,
    /// How far behind the slowest rate the peer is.
    behind: Duration,
    /// The reader that holds back the next request.
    held: Option<Waker>,
}

impl State {
    /// The peer has taken what it was owed.
    fn settle(&mut self) {
        if let Some((since, written)) = self.owed.take() {
            let now = Instant::now();
            let allowed = Duration::from_secs(written as u64) / SLOWEST_BYTES_PER_SECOND;
            self.behind = (self.behind + (now - since)).saturating_sub(allowed);
            self.waiting_since = now;
        }
    }
}

impl KeptConnection {
    pub(crate) fn bodies(&self) -> &Arc<crate::http_body_memory::BodyMemory> {
        &self.reuse.bodies
    }

    pub(crate) fn here(&self) -> Option<&crate::http_here::Here> {
        self.reuse.here.as_ref()
    }

    pub(crate) fn new(
        reuse: Reuse,
        header_timeout: Duration,
        idle_timeout: Duration,
        transfer_timeout: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            reuse,
            header_timeout,
            idle_timeout,
            transfer_timeout,
            unframed: Arc::new(AtomicBool::new(false)),
            state: Mutex::new(State {
                served: 0,
                in_flight: false,
                reserved: false,
                ended: false,
                // The first request has the time of the headers from the start.
                begun: true,
                waiting_since: Instant::now(),
                owed: None,
                behind: Duration::ZERO,
                held: None,
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn unframed(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.unframed)
    }

    /// Counts a request as in flight until the guard is dropped.
    pub(crate) fn arrive(self: &Arc<Self>) -> InFlight {
        let mut state = self.state();
        state.served += 1;
        state.reserved = false;
        state.in_flight = true;
        InFlight(Arc::clone(self))
    }

    /// Bytes of the next request are here: its headers have their own time.
    pub(crate) fn begins(&self) {
        let mut state = self.state();
        if !state.begun {
            state.begun = true;
            state.waiting_since = Instant::now();
        }
    }

    /// Whether the next request has to wait for the current one. `waker` is woken
    /// when it no longer does.
    pub(crate) fn holds_next(&self, waker: &Waker) -> bool {
        let mut state = self.state();
        if state.in_flight {
            state.held = Some(waker.clone());
        }
        state.in_flight
    }

    pub(crate) fn has_served(&self) -> bool {
        self.state().served > 0
    }

    /// Whether the connection stays open after the current response. If it
    /// does, its next request has already been admitted.
    pub(crate) fn admit_another(&self) -> bool {
        let phase = *self.reuse.phase.borrow();
        let mut state = self.state();
        let most = match phase {
            Phase::Open => MAX_REQUESTS,
            Phase::Crowded => CROWDED_REQUESTS,
            Phase::Closing => 0,
        };
        if state.ended
            || state.reserved
            || state.served >= most
            || self.unframed.load(Ordering::Acquire)
            || !self.reuse.budget.take()
        {
            return false;
        }
        state.reserved = true;
        true
    }

    /// Ends the connection's claim on the budget when dropped.
    pub(crate) fn claim(self: &Arc<Self>) -> Claim {
        Claim(Arc::clone(self))
    }

    /// Response bytes are about to be written.
    pub(crate) fn writing(&self) {
        self.state().owed.get_or_insert_with(|| (Instant::now(), 0));
    }

    pub(crate) fn wrote(&self, count: usize) {
        let mut state = self.state();
        if let Some((_, written)) = &mut state.owed {
            *written += count;
            if *written >= RESPONSE_PIECE_BYTES {
                state.settle();
            }
        }
    }

    /// Everything handed over so far has been written.
    pub(crate) fn flushed(&self) {
        self.state().settle();
    }

    /// Resolves once the peer has not sent a whole header block within the
    /// header limit, or has not begun one within the idle limit, or has left a piece of a response untaken for the
    /// transfer limit, less the time it was already behind. The body and the handler have limits of their own.
    pub(crate) async fn overdue(&self) {
        let shortest = (self.header_timeout.min(self.idle_timeout)).min(self.transfer_timeout);
        loop {
            let deadline = {
                let state = self.state();
                match state.owed {
                    Some((since, _)) => {
                        Some(since + self.transfer_timeout.saturating_sub(state.behind))
                    }
                    None if state.in_flight => None,
                    None if state.begun => Some(state.waiting_since + self.header_timeout),
                    None => Some(state.waiting_since + self.idle_timeout),
                }
            };
            let now = Instant::now();
            if deadline.is_some_and(|deadline| deadline <= now) {
                return;
            }
            // A wait that starts meanwhile cannot end before this.
            let next = now + shortest;
            tokio::time::sleep_until(deadline.map_or(next, |deadline| deadline.min(next))).await;
        }
    }

    /// Resolves once the server wants this connection's place back: at once
    /// when it is closing, and after a quiet moment when it is crowded.
    pub(crate) async fn unwanted(&self) {
        let mut phase = self.reuse.phase.clone();
        loop {
            let current = *phase.borrow_and_update();
            match current {
                Phase::Closing => return,
                Phase::Crowded => {
                    let seen = self.state().served;
                    tokio::time::sleep(CROWDED_QUIET).await;
                    let state = self.state();
                    if seen > 0 && state.served == seen && !state.in_flight && state.owed.is_none()
                    {
                        return;
                    }
                }
                Phase::Open => {
                    if phase.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
            }
        }
    }
}

/// One request whose response has not been handed over in full.
pub(crate) struct InFlight(Arc<KeptConnection>);

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.in_flight = false;
        state.begun = false;
        state.waiting_since = Instant::now();
        let held = state.held.take();
        drop(state);
        if let Some(held) = held {
            held.wake();
        }
    }
}

pub(crate) struct Claim(Arc<KeptConnection>);

impl Drop for Claim {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.ended = true;
        if std::mem::take(&mut state.reserved) {
            self.0.reuse.budget.refund();
        }
    }
}

/// A response body that keeps its request in flight until the protocol has let
/// go of it.
pub(crate) struct KeptBody<B> {
    inner: B,
    _request: Option<InFlight>,
}

impl<B> KeptBody<B> {
    pub(crate) fn new(inner: B, request: Option<InFlight>) -> Self {
        Self {
            inner,
            _request: request,
        }
    }
}

impl<B: Body + Unpin> Body for KeptBody<B> {
    type Data = B::Data;
    type Error = B::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<B::Data>, B::Error>>> {
        Pin::new(&mut self.inner).poll_frame(context)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}
