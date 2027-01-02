//! Answering a whole request away from the thread of the program.
//!
//! The compiler tells which servers run nothing around their routes that needs
//! that thread. For those, the thread of a reactor answers a short request as
//! soon as it has it, and a long one goes to the route workers, so neither
//! waits for the program. Three things still send a request to the program: a
//! route that needs it, no place left among the handlers, and a reactor that
//! the program itself runs.
//!
//! A route that needs the program is known by its pattern before anything of
//! its request runs. Where that fails, as with a pattern the program makes up
//! while it runs, its function goes to the program from the middle of the
//! answer ([`run_in_program`]), so which thread runs it never depends on the
//! patterns.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::net::IpAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use zirk_runtime_core::http_values::HttpRequestValues;

use crate::collector::{MutatorRegistration, RestingMutator};
use crate::http_runtime::HttpResponseValues;
use crate::managed_blocking::{MANAGED_CALL_PANICKED, MANAGED_CALL_PENDING, ManagedCallThunk};
use crate::task::TaskId;

/// What a route does with the requests that match its pattern.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    /// Its function needs the thread of the program.
    Program,
    /// The route of this number has taken long.
    Long(u64),
}

/// The patterns with a mark, by segments.
#[derive(Clone, Default)]
struct Patterns {
    texts: HashMap<Box<str>, Patterns>,
    any: Option<Box<Patterns>>,
    mark: Option<Mark>,
}

impl Patterns {
    fn segments(path: &str) -> impl Iterator<Item = &str> + Clone {
        path.split('/').skip(1)
    }

    fn add(&mut self, pattern: &str, mark: Mark) {
        let mut node = self;
        for segment in Self::segments(pattern) {
            node = if segment.starts_with(':') {
                node.any.get_or_insert_default()
            } else {
                node.texts.entry(segment.into()).or_default()
            };
        }
        if node.mark != Some(Mark::Program) {
            node.mark = Some(mark);
        }
    }

    /// The mark of a pattern that matches, and the program's before any other.
    fn find<'a>(&self, mut segments: impl Iterator<Item = &'a str> + Clone) -> Option<Mark> {
        let Some(segment) = segments.next() else {
            return self.mark;
        };
        let same = (self.texts.get(segment)).and_then(|node| node.find(segments.clone()));
        if same == Some(Mark::Program) {
            return same;
        }
        let any = self.any.as_ref().and_then(|node| node.find(segments));
        if any == Some(Mark::Program) {
            any
        } else {
            same.or(any)
        }
    }
}

static PATTERNS: RwLock<Option<Arc<Patterns>>> = RwLock::new(None);
static VERSION: AtomicU32 = AtomicU32::new(0);

fn mark(pattern: &str, mark: Mark) {
    let mut patterns = PATTERNS.write().unwrap_or_else(PoisonError::into_inner);
    let mut changed = patterns.as_deref().cloned().unwrap_or_default();
    changed.add(pattern, mark);
    *patterns = Some(Arc::new(changed));
    VERSION.fetch_add(1, Ordering::Release);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Here,
    Worker,
    Program,
}

fn way(path: &str) -> Way {
    thread_local! {
        static KNOWN: RefCell<(u32, Option<Arc<Patterns>>)> = const { RefCell::new((0, None)) };
    }
    // Another spelling of a path reaches the same route.
    if path.contains('%') {
        return Way::Program;
    }
    KNOWN.with_borrow_mut(|(version, patterns)| {
        let now = VERSION.load(Ordering::Acquire);
        if *version != now {
            patterns.clone_from(&PATTERNS.read().unwrap_or_else(PoisonError::into_inner));
            *version = now;
        }
        match (patterns.as_ref()).and_then(|patterns| patterns.find(Patterns::segments(path))) {
            None => Way::Here,
            Some(Mark::Program) => Way::Program,
            Some(Mark::Long(route)) if crate::route_place::is_long(route) => Way::Worker,
            Some(Mark::Long(_)) => Way::Here,
        }
    })
}

thread_local! {
    /// The patterns that matched the request this thread answers, or nothing
    /// while it answers none.
    static MATCHED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    /// Until when the request this thread answers may take.
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    static JOINED: RefCell<Option<MutatorRegistration>> = const { RefCell::new(None) };
    /// Of a reactor that has answered and waits for the system.
    static RESTING: Cell<Option<RestingMutator>> = const { Cell::new(None) };
    /// The pattern of the route that the program is registering.
    static REGISTERING: RefCell<Option<String>> = const { RefCell::new(None) };
    static NEXT_IS_SHARED: Cell<bool> = const { Cell::new(false) };
}

/// Notes that the path of the current request matches `pattern`.
pub(crate) fn matched(pattern: &str) {
    MATCHED.with_borrow_mut(|matched| {
        if let Some(matched) = matched {
            matched.push(pattern.to_owned());
        }
    });
}

fn mark_matched(found: Mark) {
    MATCHED.with_borrow(|matched| {
        for pattern in matched.iter().flatten() {
            mark(pattern, found);
        }
    });
}

/// The route that this thread runs takes long enough for a worker.
pub(crate) fn is_long_here(route: u64) {
    if crate::network_future::runs_a_reactor() {
        mark_matched(Mark::Long(route));
    }
}

/// The program registers a route with this pattern.
///
/// # Safety
///
/// `pattern` must be null or a live Zirk `String`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_route_pattern(pattern: *const c_void) {
    // SAFETY: passed on from the caller, and copied at once.
    let pattern = unsafe { crate::string::borrow(pattern) }
        .map(|pattern| unsafe { pattern.as_str() }.to_owned());
    REGISTERING.set(pattern);
}

/// The route with the pattern given last needs the thread of the program.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_route_in_program() {
    if let Some(pattern) = REGISTERING.take() {
        mark(&pattern, Mark::Program);
    }
}

/// The server that starts next may answer on any thread.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_server_is_shared() {
    NEXT_IS_SHARED.set(true);
}

pub(crate) fn take_shared() -> bool {
    NEXT_IS_SHARED.take()
}

type Handler = dyn Fn(HttpRequestValues) -> HttpResponseValues + Send + Sync;

/// How a connection answers without the program.
#[derive(Clone)]
pub(crate) struct Here {
    places: Arc<Semaphore>,
    handler: Arc<Handler>,
    /// Whether the places include the handlers that run on the workers.
    counts_workers: bool,
    pub(crate) client: Option<IpAddr>,
    /// Whether the connection can change reactor.
    pub(crate) moves: bool,
}

impl Here {
    pub(crate) fn new(places: Arc<Semaphore>, handler: Arc<Handler>, counts_workers: bool) -> Self {
        crate::executor::do_between_tasks(start_asked);
        Self {
            places,
            handler,
            counts_workers,
            client: None,
            moves: false,
        }
    }

    /// The answer, or the request again when the program has to give it.
    pub(crate) async fn answer(
        &self,
        mut request: HttpRequestValues,
        limit: Duration,
    ) -> Result<HttpResponseValues, HttpRequestValues> {
        let way = way(request.url.path());
        if self.moves {
            crate::network_future::without_program::request(way == Way::Program);
        }
        if way == Way::Program || (way == Way::Here && !crate::network_future::runs_a_reactor()) {
            return Err(request);
        }
        let Ok(place) = Arc::clone(&self.places).try_acquire_owned() else {
            return Err(request);
        };
        let client = request.client;
        request.client = self.client;
        let started = Instant::now();
        let deadline = started + limit;
        if way == Way::Here {
            crate::network_future::load::answered_here();
            JOINED.with_borrow_mut(|joined| match joined {
                Some(_) => crate::collector::safepoint_poll(),
                None => {
                    *joined = Some(RESTING.take().map_or_else(
                        crate::collector::register_managed_mutator,
                        RestingMutator::resume,
                    ));
                }
            });
            let (response, ended) = run(&*self.handler, request, deadline);
            crate::network_future::answer_time::here(ended - started);
            return Ok(response);
        }
        match self.send_to_worker(request, place, deadline) {
            Ok(answer) => Ok(match tokio::time::timeout(limit, answer).await {
                Ok(Ok(response)) => response,
                Ok(Err(_)) => crate::http_api::internal_server_error_response(),
                Err(_) => crate::http_limits::handler_expired(),
            }),
            Err(mut request) => {
                request.client = client;
                Err(*request)
            }
        }
    }

    fn send_to_worker(
        &self,
        request: HttpRequestValues,
        place: OwnedSemaphorePermit,
        deadline: Instant,
    ) -> Result<tokio::sync::oneshot::Receiver<HttpResponseValues>, Box<HttpRequestValues>> {
        let (sender, answer) = tokio::sync::oneshot::channel();
        let handler = Arc::clone(&self.handler);
        let place = self.counts_workers.then_some(place);
        let given = Arc::new(Mutex::new(Some(request)));
        let taken = Arc::clone(&given);
        let take = |request: &Mutex<Option<HttpRequestValues>>| {
            (request.lock().unwrap_or_else(PoisonError::into_inner)).take()
        };
        let sent = crate::managed_blocking::ROUTE_WORKERS.try_submit(move || {
            let _place = place;
            let Some(request) = take(&taken) else { return };
            // Nobody waits for it any more.
            if sender.is_closed() {
                return;
            }
            let joined = crate::collector::register_managed_mutator();
            JOINED.set(Some(joined));
            let (response, _) = run(&*handler, request, deadline);
            JOINED.take();
            let _ = sender.send(response);
        });
        if sent {
            Ok(answer)
        } else {
            Err(Box::new(
                take(&given).expect("only a worker takes the request"),
            ))
        }
    }
}

/// Runs the handler on this thread, which has joined the collector. Also tells
/// when it ended.
fn run(
    handler: &Handler,
    request: HttpRequestValues,
    deadline: Instant,
) -> (HttpResponseValues, Instant) {
    MATCHED.set(Some(Vec::new()));
    DEADLINE.set(Some(deadline));
    let response = catch_unwind(AssertUnwindSafe(|| handler(request)));
    MATCHED.set(None);
    DEADLINE.set(None);
    let response = response.unwrap_or_else(|_| {
        crate::collector::clear_unwound_mutator_roots();
        crate::http_api::internal_server_error_response()
    });
    let ended = Instant::now();
    if ended >= deadline {
        (crate::http_limits::handler_expired(), ended)
    } else {
        (response, ended)
    }
}

/// Lets the collector go on without this thread, which may wait for the system.
/// It stays registered, as the next request needs it again very soon.
pub(crate) fn leave() {
    if let Some(joined) = JOINED.take() {
        RESTING.set(Some(joined.rest()));
    }
}

/// Where a program is asked to run a function for another thread.
struct Asked {
    thunk: ManagedCallThunk,
    target: usize,
    captures: usize,
    result: usize,
    exception: usize,
    call: Arc<Call>,
}

/// What the thread that asks and the task that runs the function share.
struct Call {
    state: Mutex<CallState>,
    changed: Condvar,
}

struct CallState {
    status: u32,
    /// The task, with its executor, once it has started.
    task: Option<(u64, TaskId)>,
}

impl Call {
    fn lock(&self) -> MutexGuard<'_, CallState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

static ASKED: Mutex<Vec<Asked>> = Mutex::new(Vec::new());

/// Publishes how the function ended, a cancellation included.
struct Ending(Arc<Call>, u32);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.lock().status = self.1;
        self.0.changed.notify_all();
    }
}

/// Whether the current thread answers a request without the program.
pub(crate) fn is_away() -> bool {
    DEADLINE.get().is_some()
}

/// Notes that the route being answered needs the program.
pub(crate) fn needs_program() {
    mark_matched(Mark::Program);
}

/// Runs a function on a task of the program while this thread waits. One that
/// takes longer than its request may is cancelled.
///
/// # Safety
/// The contract of [`crate::managed_blocking::run_managed_callback`]. This
/// thread must have joined the collector.
pub(crate) unsafe fn run_in_program(
    thunk: ManagedCallThunk,
    target: *mut c_void,
    captures: *mut c_void,
    result: *mut c_void,
    exception: *mut c_void,
) -> u32 {
    let call = Arc::new(Call {
        state: Mutex::new(CallState {
            status: MANAGED_CALL_PENDING,
            task: None,
        }),
        changed: Condvar::new(),
    });
    (ASKED.lock().unwrap_or_else(PoisonError::into_inner)).push(Asked {
        thunk,
        target: target as usize,
        captures: captures as usize,
        result: result as usize,
        exception: exception as usize,
        call: Arc::clone(&call),
    });
    crate::executor::notify_pool_event();
    JOINED.with_borrow(|joined| {
        let joined = joined.as_ref().expect("an answer joins the collector");
        // The values stay in the frames of this thread, which the collector
        // reads while it waits.
        let _waiting = joined.enter_blocking_native();
        let mut deadline = DEADLINE.get();
        let mut state = call.lock();
        while state.status == MANAGED_CALL_PENDING {
            let now = Instant::now();
            if deadline.is_some_and(|deadline| now >= deadline) {
                deadline = match state.task {
                    Some((executor, task)) => {
                        crate::executor::request_external_cancel(executor, task);
                        None
                    }
                    None => Some(now + Duration::from_millis(1)),
                };
            }
            let changed = &call.changed;
            state = match deadline {
                Some(deadline) => {
                    (changed.wait_timeout(state, deadline - now))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => changed.wait(state).unwrap_or_else(PoisonError::into_inner),
            };
        }
        state.status
    })
}

/// Starts a task for each function that another thread waits for. Called by the
/// executor between two tasks.
fn start_asked() {
    let asked = {
        let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
        if asked.is_empty() {
            return;
        }
        std::mem::take(&mut *asked)
    };
    for asked in asked {
        let call = Arc::clone(&asked.call);
        let thunk = asked.thunk;
        let places = [asked.target, asked.captures, asked.result, asked.exception];
        let started = crate::executor::start_unjoined(move || {
            let mut ending = Ending(call, MANAGED_CALL_PANICKED);
            let [target, captures, result, exception] = places.map(|place| place as *mut c_void);
            // SAFETY: the thread that asked keeps all four alive until the
            // ending is published.
            ending.1 = unsafe { thunk(target, captures, result, exception) };
            0
        });
        match started {
            Some(task) => asked.call.lock().task = Some(task),
            // Every task is taken, so it waits for one to end.
            None => ASKED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(asked),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_finds_the_mark_of_the_pattern_that_matches_it() {
        let mut patterns = Patterns::default();
        patterns.add("/", Mark::Long(1));
        patterns.add("/items", Mark::Long(2));
        patterns.add("/items/:id", Mark::Program);
        patterns.add("/:any/new", Mark::Long(3));
        let find = |path| patterns.find(Patterns::segments(path));
        assert!(find("/") == Some(Mark::Long(1)));
        assert!(find("/items") == Some(Mark::Long(2)));
        assert!(find("/items/7") == Some(Mark::Program));
        assert!(find("/other/new") == Some(Mark::Long(3)));
        // Two patterns match it, and one needs the program.
        assert!(find("/items/new") == Some(Mark::Program));
        assert!(find("/items/7/x").is_none() && find("/none").is_none());
    }

    #[test]
    fn a_route_that_needs_the_program_keeps_its_mark() {
        let mut patterns = Patterns::default();
        patterns.add("/a", Mark::Program);
        patterns.add("/a", Mark::Long(4));
        assert!(patterns.find(Patterns::segments("/a")) == Some(Mark::Program));
    }
}
