//! Where the server runs the function of a route: on the thread of the
//! program, or on another one while the program goes on with other requests.
//!
//! The compiler wraps only the functions it proved independent, so either
//! place gives the same answer and this only decides which is faster. Handing
//! a request over and taking its answer back has a cost, so a route goes
//! elsewhere once it usually takes well over that cost, and only while other
//! connections are open: a single one has nobody to share the time with. For a
//! route that takes much longer the cost is nothing, and it always goes
//! elsewhere: the thread of the program could not even see a new connection
//! until it ended. With one processor nothing ever does.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use crate::managed_blocking::ManagedCallThunk;

/// Routes that are followed. Any other one stays on the thread of the program.
const ROUTES: usize = 1024;
/// Untimed requests to a short route for each timed one.
const EVERY: u32 = 32;
/// Nanoseconds that a route usually takes from which it is handed over.
const LONG: u64 = 50_000;
/// The same where a request is answered by the thread that received it. Several
/// do it at once, so a route that takes less delays only some connections.
const LONG_AWAY: u64 = 4 * LONG;
/// From which it is handed over even while no other connection is open.
const VERY_LONG: u64 = 1_000_000;

/// What [`zirk_rt_route_place`] answers, other than when the function started.
const UNTIMED: u64 = 0;
const ELSEWHERE: u64 = 1;

struct Route {
    asked: AtomicU32,
    /// Nanoseconds its function usually takes, zero until it ran once.
    usual: AtomicU64,
    is_long: AtomicBool,
}

static FOLLOWED: [Route; ROUTES] = [const {
    Route {
        asked: AtomicU32::new(0),
        usual: AtomicU64::new(0),
        is_long: AtomicBool::new(false),
    }
}; ROUTES];

impl Route {
    fn is_timed(&self) -> bool {
        self.usual.load(Ordering::Relaxed) >= LONG / 8
            || self
                .asked
                .fetch_add(1, Ordering::Relaxed)
                .is_multiple_of(EVERY)
    }

    fn is_worth_handing_over(&self, processors: usize, connections: usize) -> bool {
        processors > 1
            && self.is_long.load(Ordering::Relaxed)
            && (connections > 1 || self.usual.load(Ordering::Relaxed) >= VERY_LONG)
    }

    fn took(&self, nanoseconds: u64, long: u64) {
        let usual = usual_after(self.usual.load(Ordering::Relaxed), nanoseconds);
        self.usual.store(usual, Ordering::Relaxed);
        let before = self.is_long.load(Ordering::Relaxed);
        // The same function takes longer on a thread that shares the memory
        // with others, so it has to become clearly shorter to come back.
        let now = usual >= if before { long / 2 } else { long };
        if now != before {
            self.is_long.store(now, Ordering::Relaxed);
        }
    }
}

/// Follows a change within a few requests, without letting one that was
/// interrupted count for more than eight usual ones.
fn usual_after(usual: u64, took: u64) -> u64 {
    if usual == 0 {
        return took.max(1);
    }
    (usual * 3 + took.min(usual * 8)).div_ceil(4)
}

/// Never [`UNTIMED`] nor [`ELSEWHERE`].
fn now() -> u64 {
    static FIRST: OnceLock<Instant> = OnceLock::new();
    let since = FIRST.get_or_init(Instant::now).elapsed().as_nanos();
    u64::try_from(since).unwrap_or(u64::MAX - 2) + 2
}

thread_local! {
    /// The next managed call of this thread is a request handed over. Nothing
    /// else of the program runs between the answer and the call.
    static HANDED_OVER: Cell<Option<Elsewhere>> = const { Cell::new(None) };
}

/// Where a request handed over runs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Elsewhere {
    Worker,
    Program,
}

/// Where the managed call that starts now runs, if it is a request handed over.
pub(crate) fn take_handed_over() -> Option<Elsewhere> {
    HANDED_OVER.take()
}

/// Whether the route of this number usually takes long.
pub(crate) fn is_long(route: u64) -> bool {
    (usize::try_from(route).ok())
        .and_then(|route| FOLLOWED.get(route))
        .is_some_and(|route| route.is_long.load(Ordering::Relaxed))
}

/// Where a request to a route that needs the thread of the program runs.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_route_place_in_program(_route: u64) -> u64 {
    if !crate::http_here::is_away() {
        return UNTIMED;
    }
    crate::http_here::needs_program();
    HANDED_OVER.set(Some(Elsewhere::Program));
    ELSEWHERE
}

/// Where the next request to `route` runs.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_route_place(route: u64) -> u64 {
    let number = route;
    let Some(route) = usize::try_from(route)
        .ok()
        .and_then(|route| FOLLOWED.get(route))
    else {
        return UNTIMED;
    };
    if crate::http_here::is_away() {
        if route.is_long.load(Ordering::Relaxed) {
            crate::http_here::is_long_here(number);
        }
        return if route.is_timed() { now() } else { UNTIMED };
    }
    let processors = crate::network_future::processors();
    if processors < 2 {
        return UNTIMED;
    }
    if route.is_worth_handing_over(processors, crate::network_future::open_connections())
        && crate::executor::in_executor_task()
        && crate::managed_blocking::ROUTE_WORKERS.are_ready()
    {
        HANDED_OVER.set(Some(Elsewhere::Worker));
        return ELSEWHERE;
    }
    if route.is_timed() { now() } else { UNTIMED }
}

/// Notes that a function handed over starts.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_route_started() -> u64 {
    now()
}

/// Notes that the function of `route` that started then has ended.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_route_ended(route: u64, started: u64) {
    if started != UNTIMED
        && let Some(route) = usize::try_from(route)
            .ok()
            .and_then(|route| FOLLOWED.get(route))
    {
        let long = if crate::http_here::is_away() {
            LONG_AWAY
        } else {
            LONG
        };
        route.took(now().saturating_sub(started), long);
    }
}

/// Runs a request handed over on a thread of the route workers.
///
/// # Safety
/// The contract of [`crate::managed_blocking::run_managed_callback`].
pub(crate) unsafe fn run_elsewhere(
    thunk: ManagedCallThunk,
    target: *mut c_void,
    captures: *mut c_void,
    result: *mut c_void,
    exception: *mut c_void,
) -> u32 {
    crate::http_serve::leave_handler_slot();
    // SAFETY: passed on from the caller.
    unsafe {
        crate::managed_blocking::run_managed_callback_on(
            &crate::managed_blocking::ROUTE_WORKERS,
            thunk,
            target,
            captures,
            result,
            exception,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route() -> Route {
        Route {
            asked: AtomicU32::new(0),
            usual: AtomicU64::new(0),
            is_long: AtomicBool::new(false),
        }
    }

    #[test]
    fn a_short_route_is_timed_now_and_then() {
        let route = route();
        route.took(4_000, LONG);
        let timed = (0..EVERY * 4).filter(|_| route.is_timed()).count();
        assert_eq!(timed, 4);
        assert!(!route.is_long.load(Ordering::Relaxed));
    }

    #[test]
    fn a_route_that_becomes_long_is_noticed_within_a_few_requests() {
        let route = route();
        route.took(4_000, LONG);
        let requests = (1..)
            .find(|_| {
                route.took(200_000, LONG);
                route.is_long.load(Ordering::Relaxed)
            })
            .unwrap();
        assert!(requests <= 4, "{requests}");
    }

    #[test]
    fn one_interrupted_request_does_not_make_a_route_long() {
        let route = route();
        route.took(4_000, LONG);
        route.took(80_000_000, LONG);
        assert!(!route.is_long.load(Ordering::Relaxed));
    }

    #[test]
    fn a_long_route_comes_back_only_when_it_is_clearly_shorter() {
        let route = route();
        route.took(LONG, LONG);
        for _ in 0..100 {
            route.took(LONG * 3 / 4, LONG);
        }
        assert!(route.is_long.load(Ordering::Relaxed));
        for _ in 0..100 {
            route.took(LONG / 4, LONG);
        }
        assert!(!route.is_long.load(Ordering::Relaxed));
    }

    #[test]
    fn a_thread_that_receives_keeps_a_route_that_is_not_very_short() {
        let route = route();
        route.took(LONG * 2, LONG_AWAY);
        assert!(!route.is_long.load(Ordering::Relaxed));
        route.took(LONG_AWAY * 4, LONG_AWAY);
        assert!(route.is_long.load(Ordering::Relaxed));
    }

    #[test]
    fn a_single_connection_hands_over_only_what_takes_very_long() {
        let route = route();
        route.took(LONG * 2, LONG);
        assert!(!route.is_worth_handing_over(2, 1));
        assert!(route.is_worth_handing_over(2, 2));
        for _ in 0..100 {
            route.took(VERY_LONG, LONG);
        }
        assert!(route.is_worth_handing_over(2, 1));
    }

    #[test]
    fn one_processor_never_hands_over() {
        let route = route();
        route.took(VERY_LONG * 10, LONG);
        assert!(!route.is_worth_handing_over(1, 100));
        assert!(route.is_worth_handing_over(2, 100));
    }

    #[test]
    fn a_short_route_is_never_handed_over() {
        let route = route();
        route.took(LONG / 2, LONG);
        assert!(!route.is_worth_handing_over(64, 100));
    }

    #[test]
    fn an_unknown_route_stays_on_the_thread_of_the_program() {
        assert_eq!(zirk_rt_route_place(ROUTES as u64), UNTIMED);
        zirk_rt_route_ended(u64::MAX, 2);
    }
}
