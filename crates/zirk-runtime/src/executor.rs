//! The single-threaded cooperative executor: one loop, a first-in-first-out
//! ready queue, and the timer service, driving internal stackful-coroutine
//! scheduler tasks. These tasks are runtime control blocks, not language-level
//! `Task<T>` values.
//!
//! No task is ever preempted — a task yields only at a safe point (here, an
//! explicit [`yield_now`], [`await_task`], or a future channel / timer wait).
//! The loop, the task control blocks, and the timer heap all live in one
//! [`Executor`] owned by one OS thread (`ADR-017`).
//!
//! # Reentrancy
//!
//! [`spawn`], [`yield_now`], [`await_task`] and [`suspend_current`] are called
//! from inside a running task body and must reach back into the `Executor` that
//! is driving that body. They do so through a raw-pointer thread-local
//! ([`EXEC`]). Soundness rests on two facts: execution is single-threaded, and
//! the loop never holds a `&mut Executor` across `TaskContext::resume` — it
//! takes the `TaskContext` out of its slot first (design D1/D6). So the only
//! `&mut Executor` alive while a body runs is the one that body creates.
//!
//! Design: `openspec/changes/fase-5-executor-core/design.md` D3, D5–D8.

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::background::{
    AdmissionError, BackgroundDiagnostic, BackgroundJobId, BackgroundSupervisor,
};
use crate::context::{self, TaskContext};
use crate::failure::fatal;
use crate::services::{ServiceContext, ServiceError, ServiceId, ServiceState, ServiceSupervisor};
use crate::task::{
    CleanupState, IdMap, IdSet, ScopeId, ScopeMode, ScopeRegistry, TaskControlBlock, TaskId,
    TaskOutcome, TaskRegistry, TaskState, WaitReason,
};

/// Stack size for the root task — it runs the program's `main`, which used to
/// run on the OS main-thread stack. 8 MiB matches a typical main-thread stack;
/// it is one allocation for the whole program.
pub const ROOT_TASK_STACK_BYTES: usize = 8 * 1024 * 1024;
/// Maximum number of detached jobs admitted by one executor run.
pub const BACKGROUND_JOB_CAPACITY: usize = 256;
/// Cooperative shutdown grace for detached work after the root task finishes.
pub const BACKGROUND_SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
static LAST_HOST_SHUTDOWN_SIGNAL: AtomicUsize = AtomicUsize::new(0);
static NEXT_EXECUTOR_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(crate) fn last_host_shutdown_signal() -> Option<i32> {
    let signal = LAST_HOST_SHUTDOWN_SIGNAL.load(Ordering::Acquire);
    (signal != 0).then_some(signal as i32)
}

pub(crate) fn take_host_shutdown_signal() -> Option<i32> {
    let signal = LAST_HOST_SHUTDOWN_SIGNAL.swap(0, Ordering::AcqRel);
    (signal != 0).then_some(signal as i32)
}

pub(crate) fn reset_host_shutdown_signal() {
    LAST_HOST_SHUTDOWN_SIGNAL.store(0, Ordering::Release);
}

thread_local! {
    /// The executor currently running on this thread, or null. Set for the
    /// duration of [`Executor::run`] only.
    static EXEC: Cell<*mut Executor> = const { Cell::new(std::ptr::null_mut()) };
    /// The task whose body is executing right now, if any.
    static CURRENT_TASK: Cell<Option<TaskId>> = const { Cell::new(None) };
}

/// Ends the program when an operation that belongs to a task is reached on a
/// thread that runs none, such as a `parallel` worker. A panic here would cross
/// the generated code, which cannot report it.
fn outside_task() -> ! {
    fatal(
        "this operation needs a task: it cannot run on a worker thread, \
         such as inside a `parallel` region",
    )
}

fn task_on_this_thread() -> TaskId {
    CURRENT_TASK.get().unwrap_or_else(|| outside_task())
}

/// Runs `f` with a fresh, short-lived `&mut Executor`. The closure must not
/// resume or suspend a task, so no second `&mut Executor` is ever live.
fn with_exec<R>(f: impl FnOnce(&mut Executor) -> R) -> R {
    let ptr = EXEC.get();
    if ptr.is_null() {
        outside_task();
    }
    // SAFETY: single-threaded; `f` runs to completion without re-entering the
    // executor (it never calls `resume`), so this is the only live `&mut`.
    f(unsafe { &mut *ptr })
}

/// Cross-thread wake channel (`ADR-019` D1). A `parallel` worker signals this
/// when a region's chunks have all joined, and the collector signals it when a
/// stop-the-world collection is requested — either way the executor thread
/// leaves an idle wait promptly instead of only at its 1 ms backstop.
static POOL_EVENT: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
static POOL_EVENT_EPOCH: AtomicUsize = AtomicUsize::new(0);
static POOL_TASK_WAITERS: Mutex<Vec<TaskId>> = Mutex::new(Vec::new());
static POOL_TASK_WAKEUPS: Mutex<Vec<TaskId>> = Mutex::new(Vec::new());
const NETWORK_WAITER_CAPACITY: usize = crate::task::MAX_ACTIVE_TASKS;

#[derive(Default)]
struct NetworkWaiters {
    /// A server has one for each open connection, and looks for one of them at
    /// every event.
    waiting: IdSet<(u64, TaskId)>,
    wakeups: Vec<(u64, TaskId)>,
}

impl NetworkWaiters {
    fn register(&mut self, target: (u64, TaskId), capacity: usize) -> Result<(), ()> {
        if self.waiting.contains(&target) {
            return Ok(());
        }
        if self.waiting.len() >= capacity {
            return Err(());
        }
        self.waiting.insert(target);
        Ok(())
    }

    fn notify(&mut self, target: (u64, TaskId), capacity: usize) {
        if self.waiting.remove(&target) {
            debug_assert!(self.wakeups.len() < capacity);
            if self.wakeups.len() < capacity {
                self.wakeups.push(target);
            }
        }
    }

    fn unregister(&mut self, target: (u64, TaskId)) {
        self.waiting.remove(&target);
        self.wakeups.retain(|wakeup| *wakeup != target);
    }

    fn take_wakeups(&mut self) -> Vec<(u64, TaskId)> {
        std::mem::take(&mut self.wakeups)
    }
}

static NETWORK_WAITERS: LazyLock<Mutex<NetworkWaiters>> = LazyLock::new(Mutex::default);
static NETWORK_EVENT_EPOCH: AtomicUsize = AtomicUsize::new(0);
static EXTERNAL_CANCEL_REQUESTS: Mutex<Vec<(u64, TaskId)>> = Mutex::new(Vec::new());

pub(crate) enum NetworkPark {
    EventOccurred,
    Parked,
    CapacityExceeded,
}

/// Timer resources parked until their deadline or a close. A close wakes every
/// waiter and each one looks at its own state again, so no waiter is keyed to
/// the resource it waits on. The epoch moves under the lock with every wake.
#[derive(Default)]
struct TimerSignalWaiters {
    epoch: i64,
    waiting: Vec<(u64, TaskId, crate::timer::TimerId)>,
    wakeups: Vec<(u64, TaskId, crate::timer::TimerId)>,
}

static TIMER_SIGNALS: Mutex<TimerSignalWaiters> = Mutex::new(TimerSignalWaiters {
    epoch: 0,
    waiting: Vec::new(),
    wakeups: Vec::new(),
});

fn timer_signals() -> std::sync::MutexGuard<'static, TimerSignalWaiters> {
    TIMER_SIGNALS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

/// Read before checking whether a resource is closed, and passed to
/// [`try_park_timer`], so a close between the two is not lost.
pub(crate) fn timer_signal_epoch() -> i64 {
    timer_signals().epoch
}

/// Wakes the parked timer waits. Callable from any thread.
pub(crate) fn wake_timer_signals() {
    {
        let mut signals = timer_signals();
        signals.epoch = signals.epoch.wrapping_add(1);
        let waiting = std::mem::take(&mut signals.waiting);
        signals.wakeups.extend(waiting);
    }
    announce_pool_event();
}

/// Parks the current task for `delay_nanos`, or until a timer signal. It arms an
/// ordinary executor timer, so expiry and cancellation behave as for a sleep.
/// Returns at once when a signal was sent since `epoch` was read.
pub(crate) fn try_park_timer(epoch: i64, delay_nanos: i64) -> Result<(), crate::timer::TimerError> {
    let me = task_on_this_thread();
    if current_task_cancel_requested() {
        return Ok(());
    }
    let executor_id = current_executor_id();
    let timer = {
        let mut signals = timer_signals();
        if signals.epoch != epoch {
            return Ok(());
        }
        let timer = with_exec(|exec| {
            let reserved = exec
                .registry
                .get(me)
                .is_some_and(|task| task.timer_reservation);
            if reserved {
                exec.timers.arm_reserved(delay_nanos, me.to_bits())
            } else {
                exec.timers.try_arm(delay_nanos, me.to_bits())
            }
        })?;
        signals.waiting.push((executor_id, me, timer));
        timer
    };
    suspend_current(WaitReason::Timer(timer.to_bits()));
    let entry = (executor_id, me, timer);
    let mut signals = timer_signals();
    signals.waiting.retain(|waiter| *waiter != entry);
    signals.wakeups.retain(|wakeup| *wakeup != entry);
    drop(signals);
    with_exec(|exec| exec.timers.disarm(timer));
    Ok(())
}

fn drain_timer_signal_wakeups() {
    let executor_id = with_exec(|exec| exec.id);
    let wakeups = {
        let mut signals = timer_signals();
        let mut local = Vec::new();
        signals.wakeups.retain(|(id, task, timer)| {
            if *id == executor_id {
                local.push((*task, *timer));
                false
            } else {
                true
            }
        });
        local
    };
    if !wakeups.is_empty() {
        with_exec(|exec| {
            for (task, timer) in wakeups {
                // The task may already be running again after its deadline.
                let parked = exec.registry.get(task).is_some_and(|tcb| {
                    tcb.state == TaskState::Suspended
                        && tcb.wait == WaitReason::Timer(timer.to_bits())
                });
                if parked {
                    exec.timers.disarm(timer);
                    exec.make_ready(task);
                }
            }
        });
    }
}

/// Only one executor heap may be published at a time. This is process-global
/// rather than local to `run_with_root` so collector tests can coordinate with
/// the same ownership boundary.
static GC_WORLD: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn lock_gc_world_for_test() -> std::sync::MutexGuard<'static, ()> {
    GC_WORLD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Woken from a worker thread or the collector — see [`POOL_EVENT`].
pub fn notify_pool_event() {
    POOL_EVENT_EPOCH.fetch_add(1, Ordering::AcqRel);
    let waiting = {
        let mut waiters = POOL_TASK_WAITERS.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *waiters)
    };
    if !waiting.is_empty() {
        POOL_TASK_WAKEUPS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(waiting);
    }
    announce_pool_event();
}

pub(crate) fn current_executor_id() -> u64 {
    let ptr = EXEC.get();
    if ptr.is_null() {
        outside_task();
    }
    // SAFETY: executor identity is immutable while its run is active.
    unsafe { (*ptr).id }
}

pub(crate) fn notify_network_task(executor_id: u64, task: TaskId) {
    NETWORK_EVENT_EPOCH.fetch_add(1, Ordering::AcqRel);
    NETWORK_WAITERS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .notify((executor_id, task), NETWORK_WAITER_CAPACITY);
    announce_pool_event();
}

/// Wakes the executor, unless an event it has not seen yet already did.
fn announce_pool_event() {
    let (flag, cv) = &POOL_EVENT;
    let was_set = std::mem::replace(
        &mut *flag.lock().unwrap_or_else(|error| error.into_inner()),
        true,
    );
    if !was_set {
        if let Some(driver) = crate::network_hooks::driver() {
            (driver.wake)();
        }
        cv.notify_all();
    }
}

/// Native network resources are scoped to their creating task. Closes any
/// handles the program did not explicitly release.
fn close_task_network(task: TaskId) {
    crate::network_hooks::task_ended(task);
}

/// Gives up what the work done so far by the current task left open, as its
/// end would, for a task that goes on with unrelated work.
pub(crate) fn end_work_of_current_task() {
    let task = current_task();
    close_task_network(task);
    crate::process::task_ended(task);
}

/// Requests cancellation from a native reactor thread. The executor remains
/// the sole writer of task state; this bounded queue transfers the request to
/// its next scheduling turn and wakes it if it is parked on native I/O.
pub(crate) fn request_external_cancel(executor_id: u64, task: TaskId) -> bool {
    {
        let mut requests = EXTERNAL_CANCEL_REQUESTS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let request = (executor_id, task);
        if requests.contains(&request) {
            return true;
        }
        if requests.len() >= NETWORK_WAITER_CAPACITY {
            return false;
        }
        requests.push(request);
    }
    announce_pool_event();
    true
}

pub(crate) fn pool_event_epoch() -> usize {
    POOL_EVENT_EPOCH.load(Ordering::Acquire)
}

pub(crate) fn network_event_epoch() -> usize {
    NETWORK_EVENT_EPOCH.load(Ordering::Acquire)
}

/// Registers the running caller before parking. The epoch check closes the
/// completion-before-registration race; the scheduler drains wakeups only
/// after this task has yielded back to it.
pub(crate) fn park_current_for_pool_event_if_unchanged(epoch: usize) -> bool {
    let task = task_on_this_thread();
    let mut waiters = POOL_TASK_WAITERS.lock().unwrap_or_else(|e| e.into_inner());
    if POOL_EVENT_EPOCH.load(Ordering::Acquire) != epoch {
        return false;
    }
    if !waiters.contains(&task) {
        waiters.push(task);
    }
    drop(waiters);
    suspend_current(WaitReason::PoolEvent);
    true
}

/// Registers a network waiter before parking. The shared event epoch closes
/// the wake-before-registration race without waking unrelated I/O tasks.
pub(crate) fn park_current_for_network_event_if_unchanged(epoch: usize) -> NetworkPark {
    let task = task_on_this_thread();
    let executor_id = current_executor_id();
    let mut waiters = NETWORK_WAITERS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if NETWORK_EVENT_EPOCH.load(Ordering::Acquire) != epoch {
        return NetworkPark::EventOccurred;
    }
    let target = (executor_id, task);
    if waiters.register(target, NETWORK_WAITER_CAPACITY).is_err() {
        return NetworkPark::CapacityExceeded;
    }
    drop(waiters);
    suspend_current(WaitReason::Network);
    NetworkPark::Parked
}

fn drain_pool_task_wakeups() {
    let wakeups = std::mem::take(&mut *POOL_TASK_WAKEUPS.lock().unwrap_or_else(|e| e.into_inner()));
    if !wakeups.is_empty() {
        with_exec(|exec| {
            for task in wakeups {
                exec.make_ready(task);
            }
        });
    }
}

fn drain_network_task_wakeups() {
    let wakeups = NETWORK_WAITERS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take_wakeups();
    if !wakeups.is_empty() {
        with_exec(|exec| {
            for (executor_id, task) in wakeups {
                if executor_id == exec.id {
                    exec.make_ready(task);
                }
            }
        });
    }
}

fn drain_external_cancel_requests() {
    let executor_id = with_exec(|exec| exec.id);
    let requests = {
        let mut pending = EXTERNAL_CANCEL_REQUESTS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut local = Vec::new();
        pending.retain(|(id, task)| {
            if *id == executor_id {
                local.push(*task);
                false
            } else {
                true
            }
        });
        local
    };
    if !requests.is_empty() {
        with_exec(|exec| {
            for task in requests {
                exec.request_cancel(task);
            }
        });
    }
}

/// How long an idle executor can take to notice an OS signal, whose handler
/// may only publish an atomic flag.
const SIGNAL_POLL: Duration = Duration::from_millis(50);

/// How long to wait at once for what is `left`, so as not to wake late.
///
/// macOS joins the ends of waits that are close, and delays each one in
/// proportion to how long it is: one of 50 ms ended up to 10 ms late. So the
/// last wait before a deadline is a short one.
fn without_delay(left: Duration) -> Duration {
    const SHORT: Duration = Duration::from_millis(1);
    if cfg!(target_os = "macos") && left > SHORT && left <= SIGNAL_POLL {
        (left * 3 / 4).max(SHORT)
    } else {
        left
    }
}

/// The executor thread waits here when it has nothing ready to run but a
/// `parallel` region or an event from another thread is outstanding. `timeout`
/// is a backstop; a [`notify_pool_event`] wakes it immediately.
fn wait_pool_event(timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let (flag, cv) = &POOL_EVENT;
    // Looked up before the flag: whoever sets the flag after this thread read
    // it then finds the driver too, and wakes it.
    let mut driver = crate::network_hooks::driver();
    let mut set = flag.lock().unwrap();
    while !*set && !crate::host_signal::is_pending() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        drop(set);
        let left = without_delay(left);
        let drove = driver.is_some_and(|driver| (driver.run_while_idle)(left, SIGNAL_POLL));
        driver = crate::network_hooks::driver();
        set = flag.lock().unwrap();
        if drove || *set {
            continue;
        }
        set = cv.wait_timeout(set, left.min(SIGNAL_POLL)).unwrap().0;
    }
    *set = false;
}

/// The cooperative executor.
pub struct Executor {
    id: u64,
    registry: TaskRegistry,
    scopes: ScopeRegistry,
    ready: VecDeque<TaskId>,
    any_waiters: IdMap<TaskId, Vec<TaskId>>,
    next_completion_sequence: u64,
    /// Non-terminal tasks, independent of terminal outcomes retained in registry.
    active_tasks: usize,
    /// Terminal tasks whose result is consumed, waiting to leave the registry.
    reclaimable: Vec<TaskId>,
    /// Tasks suspended on a managed-pool event.
    pool_waiting: usize,
    /// Tasks suspended on a network event.
    network_waiting: usize,
    timers: crate::timer::TimerService,
    root: Option<TaskId>,
    /// Branches suspended inside a `parallel` region: each entry is the
    /// region's outstanding-chunk counter and the branch to wake when it hits
    /// zero (`ADR-019` D1, `parallel-cpu-regions`).
    parallel_regions: Vec<(std::sync::Arc<AtomicUsize>, TaskId)>,
    // Shared separately so completion delivery can call into the supervisor
    // after releasing the executor's mutable borrow.
    background: std::sync::Arc<BackgroundSupervisor>,
    background_tasks: IdMap<TaskId, BackgroundJobId>,
    pending_background_failures: VecDeque<PendingBackgroundFailure>,
    background_delivery_active: bool,
    background_error_handler: Option<ManagedBackgroundErrorHandler>,
    background_handler_tasks: IdMap<TaskId, PendingBackgroundFailure>,
    background_handler_failures: IdMap<TaskId, usize>,
    started_tasks: IdSet<TaskId>,
    next_background_job: u64,
    background_shutdown_grace: Duration,
    background_shutdown_deadline: Option<Instant>,
    host_shutdown_signal: Option<i32>,
    /// Tasks parked until a shutdown signal arrives.
    signal_waiters: Vec<TaskId>,
    /// Asks each running server to stop. The cancellation that a shutdown
    /// brings waits until the last one has ended.
    servers: Vec<(u64, tokio::sync::watch::Sender<bool>)>,
    services: ServiceSupervisor,
    service_callbacks: HashMap<ServiceId, ServiceCallback>,
    service_tasks: IdMap<TaskId, ServiceId>,
    service_task_ids: HashMap<ServiceId, TaskId>,
    service_drain: VecDeque<ServiceId>,
    /// The task building the text of the queued failure.
    background_report_task: Option<TaskId>,
    /// Services whose failure is already queued or delivered.
    reported_services: HashSet<ServiceId>,
    services_started: bool,
}

struct ServiceCallback {
    dependencies: Vec<ServiceId>,
    capture_root: *mut std::ffi::c_void,
    callback: Option<Box<dyn FnOnce(ServiceContext) -> usize + Send + 'static>>,
}

/// What failed with nobody to take the failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailedWork {
    Job(BackgroundJobId),
    Service(ServiceId),
}

/// A failed detached task awaiting supervisor delivery. `throwable` remains
/// part of the executor root set until the diagnostic/handler callback has
/// returned, even if the task's TCB is reclaimed first.
#[derive(Clone)]
struct PendingBackgroundFailure {
    work: FailedWork,
    message: String,
    throwable: Option<usize>,
}

#[derive(Clone, Copy)]
pub(crate) struct ManagedBackgroundErrorHandler {
    pub thunk: extern "C-unwind" fn(
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
        *mut std::ffi::c_void,
    ) -> u32,
    pub target: usize,
    pub capture: usize,
}

pub type ManagedBackgroundErrorHandlerThunk = extern "C-unwind" fn(
    *mut std::ffi::c_void,
    *mut std::ffi::c_void,
    *mut std::ffi::c_void,
) -> u32;

/// The observable state of a scope close attempt. Lowered `ScopeExit` retries
/// after the executor has driven the registered branches to a terminal cleanup
/// state; it never permits control to leave the lexical scope early.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeExit {
    Pending,
    Complete {
        primary_failure: Option<TaskId>,
        suppressed: Vec<TaskId>,
    },
}

/// Typed rejection when a timer-backed task cannot reserve both resources.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerTaskAdmissionError {
    TaskCapacity,
    TimerCapacity,
    NegativeDuration,
}

/// Internal runtime representation of the compiler-known `CancelledError`.
/// Lowered language exception handling will map this payload to its public
/// throwable; keeping it distinct from a fatal runtime failure lets scope
/// cleanup treat cancellation as an ordinary cooperative branch outcome.
#[derive(Debug)]
pub struct Cancelled;

impl Default for Executor {
    fn default() -> Self {
        Self::new()
    }
}

impl Executor {
    pub fn new() -> Self {
        Self::with_background_shutdown_grace(BACKGROUND_SHUTDOWN_GRACE)
    }

    /// Create an executor with a caller-selected grace period for cancelling
    /// and draining detached background jobs after the root task completes.
    ///
    /// The deadline is cooperative: it bounds how long the executor waits
    /// before reporting unfinished jobs, but it cannot preempt a non-yielding
    /// task or release roots while work can still access the heap.
    pub fn with_background_shutdown_grace(background_shutdown_grace: Duration) -> Self {
        Self::with_background_failure_handler(background_shutdown_grace, |failure| {
            crate::io::flush_stdout_at_exit();
            eprintln!(
                "background job {} failed: {}",
                failure.job.0, failure.message
            );
        })
    }

    fn with_background_failure_handler(
        background_shutdown_grace: Duration,
        on_error: impl Fn(&crate::background::BackgroundFailure) + Send + Sync + 'static,
    ) -> Self {
        Executor {
            id: NEXT_EXECUTOR_ID.fetch_add(1, Ordering::Relaxed),
            registry: TaskRegistry::new(),
            scopes: ScopeRegistry::new(),
            ready: VecDeque::new(),
            any_waiters: IdMap::default(),
            next_completion_sequence: 0,
            active_tasks: 0,
            reclaimable: Vec::new(),
            pool_waiting: 0,
            network_waiting: 0,
            timers: crate::timer::TimerService::new(),
            root: None,
            parallel_regions: Vec::new(),
            background: std::sync::Arc::new(BackgroundSupervisor::new(
                BACKGROUND_JOB_CAPACITY,
                on_error,
            )),
            background_tasks: IdMap::default(),
            pending_background_failures: VecDeque::new(),
            background_delivery_active: false,
            background_error_handler: None,
            background_handler_tasks: IdMap::default(),
            background_handler_failures: IdMap::default(),
            started_tasks: IdSet::default(),
            next_background_job: 1,
            background_shutdown_grace,
            background_shutdown_deadline: None,
            host_shutdown_signal: None,
            signal_waiters: Vec::new(),
            servers: Vec::new(),
            services: ServiceSupervisor::new(),
            service_callbacks: HashMap::new(),
            service_tasks: IdMap::default(),
            service_task_ids: HashMap::new(),
            service_drain: VecDeque::new(),
            background_report_task: None,
            reported_services: HashSet::new(),
            services_started: false,
        }
    }

    /// Set the cooperative drain grace for the currently running executor.
    /// A negative nanosecond value is rejected by the C ABI before this call.
    pub fn set_current_background_shutdown_grace(grace: Duration) -> bool {
        with_exec(|exec| {
            if exec.background_shutdown_deadline.is_some() {
                return false;
            }
            exec.background_shutdown_grace = grace;
            true
        })
    }

    pub(crate) fn set_current_managed_background_error_handler(
        handler: ManagedBackgroundErrorHandler,
    ) {
        with_exec(|exec| exec.set_managed_background_error_handler(Some(handler)));
    }

    pub(crate) fn report_current_background_handler_failure(throwable: usize) {
        let task = CURRENT_TASK
            .get()
            .expect("background error handler failure must run in a scheduler task");
        with_exec(|exec| exec.managed_background_handler_failed(task, throwable));
    }

    /// Wakes every branch whose `parallel` region has finished, and reports
    /// whether any region is still outstanding.
    fn service_parallel_regions(&mut self) -> bool {
        let mut still_running = Vec::new();
        for (remaining, owner) in std::mem::take(&mut self.parallel_regions) {
            if remaining.load(Ordering::SeqCst) == 0 {
                self.make_ready(owner);
            } else {
                still_running.push((remaining, owner));
            }
        }
        let outstanding = !still_running.is_empty();
        self.parallel_regions = still_running;
        outstanding
    }

    /// Opens a structured-concurrency scope.
    pub fn scope_enter(&mut self) -> ScopeId {
        self.scope_enter_with_mode(ScopeMode::FailFast)
    }

    /// Opens a scope that joins every child while preserving each child's
    /// terminal outcome for later collection by the caller.
    pub fn scope_enter_collect_all(&mut self) -> ScopeId {
        self.scope_enter_with_mode(ScopeMode::CollectAll)
    }

    fn scope_enter_with_mode(&mut self, mode: ScopeMode) -> ScopeId {
        let id = self.scopes.insert();
        self.scopes.get_mut(id).expect("new scope exists").mode = mode;
        id
    }

    /// Makes `task` owned by `scope`. A branch can have exactly one lexical
    /// owner; registering it twice is an executor bug rather than a recoverable
    /// runtime condition.
    pub fn branch_register(&mut self, scope: ScopeId, task: TaskId) {
        assert!(self.scopes.get(scope).is_some(), "unknown scope");
        let tcb = self.registry.get_mut(task).expect("unknown branch");
        assert!(tcb.parent.is_none(), "branch already belongs to a scope");
        tcb.parent = Some(scope);
        let unfinished = !tcb.state.is_terminal();
        let scope = self.scopes.get_mut(scope).expect("scope was checked above");
        scope.branches.push(task);
        scope.unfinished += usize::from(unfinished);
    }

    /// Records that the program dropped the handle of `task` where it created
    /// it: its record is freed when it ends. A scope that keeps outcomes for
    /// collection keeps this one too.
    pub fn job_discard(&mut self, task: TaskId) {
        let Some(tcb) = self.registry.get_mut(task) else {
            return;
        };
        let fail_fast = tcb
            .parent
            .and_then(|id| self.scopes.get(id))
            .is_some_and(|scope| scope.mode == ScopeMode::FailFast);
        tcb.unheld = fail_fast && !tcb.state.is_terminal();
    }

    /// Makes a timer job owned by `scope`. Ambient timers receive parent
    /// cancellation, but `scope_exit` never waits for their natural result.
    pub fn ambient_timer_register(&mut self, scope: ScopeId, task: TaskId) {
        assert!(self.scopes.get(scope).is_some(), "unknown scope");
        let tcb = self.registry.get_mut(task).expect("unknown timer job");
        assert!(tcb.parent.is_none(), "timer job already belongs to a scope");
        tcb.parent = Some(scope);
        let scope = self.scopes.get_mut(scope).expect("scope was checked above");
        scope.ambient_timers.push(task);
        // Closing a scope cancels its timers, also one that starts later.
        if let Some(owner) = scope.closing.take() {
            self.make_ready(owner);
        }
    }

    /// Requests cooperative cancellation. Ordinary suspended branches are
    /// requeued so their next safe point can observe the request. A branch
    /// suspended on a parallel region stays parked until all workers join;
    /// resuming it early would expose incomplete result slots and could let
    /// the caller tear down state still used by those workers.
    pub fn request_cancel(&mut self, task: TaskId) {
        let shutting_down = self.host_shutdown_signal.is_some();
        let (wake, waiting_any, waiting_parallel, waiting_timer, waiting_pool, waiting_network) =
            match self.registry.get_mut(task) {
                Some(tcb) if !tcb.state.is_terminal() => {
                    if tcb.cancel_requested {
                        return;
                    }
                    if shutting_down && tcb.observes_shutdown {
                        tcb.cancel_deferred = true;
                        return;
                    }
                    tcb.cancel_requested = true;
                    tcb.pending_cancel = Some(PendingCancel::new());
                    (
                        tcb.state == TaskState::Suspended,
                        tcb.wait == WaitReason::AwaitingAny,
                        tcb.wait == WaitReason::Parallel,
                        match tcb.wait {
                            WaitReason::Timer(timer) => {
                                Some(crate::timer::TimerId::from_bits(timer))
                            }
                            _ => None,
                        },
                        tcb.wait == WaitReason::PoolEvent,
                        tcb.wait == WaitReason::Network,
                    )
                }
                _ => (false, false, false, None, false, false),
            };
        if let Some(timer) = waiting_timer {
            self.timers.disarm(timer);
        }
        if wake && !waiting_parallel {
            if waiting_pool {
                POOL_TASK_WAITERS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|waiter| *waiter != task);
            }
            if waiting_network {
                NETWORK_WAITERS
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .unregister((self.id, task));
            }
            if waiting_any {
                self.remove_any_waiter(task);
            }
            self.make_ready(task);
        }
    }

    /// Ends the hold `task` has on a shutdown, and delivers the cancellation
    /// that waited for it.
    fn release_shutdown_observer(&mut self, task: TaskId) {
        let Some(tcb) = self.registry.get_mut(task) else {
            return;
        };
        tcb.observes_shutdown = false;
        if std::mem::take(&mut tcb.cancel_deferred) {
            self.request_cancel(task);
        }
    }

    fn remove_any_waiter(&mut self, waiter: TaskId) {
        self.any_waiters.retain(|_, waiters| {
            waiters.retain(|candidate| *candidate != waiter);
            !waiters.is_empty()
        });
    }

    #[cfg(test)]
    fn waiter_registration_count(&self) -> usize {
        let task_waiters = self
            .registry
            .live_ids()
            .filter(|&task| {
                self.registry
                    .get(task)
                    .is_some_and(|tcb| tcb.waiter.is_some())
            })
            .count();
        let any_waiters = self.any_waiters.values().map(Vec::len).sum::<usize>();
        task_waiters + any_waiters
    }

    #[cfg(test)]
    fn task_count(&self) -> usize {
        self.registry
            .live_ids()
            .filter(|&task| {
                self.registry
                    .get(task)
                    .is_some_and(|tcb| !tcb.state.is_terminal() || !tcb.result_consumed)
            })
            .count()
    }

    fn wake_any_waiters(&mut self, completed: TaskId) {
        let waiters = self.any_waiters.remove(&completed).unwrap_or_default();
        for waiter in waiters {
            let is_waiting = self.registry.get(waiter).is_some_and(|tcb| {
                tcb.state == TaskState::Suspended && tcb.wait == WaitReason::AwaitingAny
            });
            if is_waiting {
                self.remove_any_waiter(waiter);
                self.make_ready(waiter);
            }
        }
    }

    /// Requests cancellation for every branch currently owned by `scope`.
    pub fn request_scope_cancel(&mut self, scope: ScopeId) {
        let owned = {
            let scope = self.scopes.get_mut(scope).expect("unknown scope");
            if scope.cancel_requested {
                return;
            }
            scope.cancel_requested = true;
            scope
                .branches
                .iter()
                .chain(&scope.ambient_timers)
                .copied()
                .collect::<Vec<_>>()
        };
        for branch in owned {
            self.request_cancel(branch);
        }
    }

    /// Advances the join-or-cancel-and-clean protocol for `scope`.
    pub fn scope_exit(&mut self, scope: ScopeId) -> ScopeExit {
        self.scope_exit_with_branches(scope).0
    }

    /// `scope_exit`, handing over the branches of the scope it closed. They
    /// are moved out of the closed scope, so asking for them costs nothing.
    fn scope_exit_with_branches(&mut self, scope: ScopeId) -> (ScopeExit, Vec<TaskId>) {
        let (branches, ambient_timers, mode) = {
            let scope_tcb = self.scopes.get(scope).expect("unknown scope");
            (
                scope_tcb.branches.clone(),
                scope_tcb.ambient_timers.clone(),
                scope_tcb.mode,
            )
        };

        // Ambient work is support work: cancellation happens when the lexical
        // scope closes, but it must not make a scope wait for a timer's normal
        // completion (notably an infinite `Timer.every`).
        for timer in ambient_timers {
            self.request_cancel(timer);
        }

        let failures: Vec<TaskId> = branches
            .iter()
            .copied()
            .filter(|branch| {
                self.registry
                    .get(*branch)
                    .is_some_and(|tcb| tcb.state == TaskState::Failed && !tcb.failure_delivered)
            })
            .collect();

        if mode == ScopeMode::FailFast
            && let Some(primary) = failures.first().copied()
        {
            let should_cancel = {
                let scope_tcb = self.scopes.get_mut(scope).expect("scope exists");
                if scope_tcb.primary_failure.is_none() {
                    scope_tcb.primary_failure = Some(primary);
                    scope_tcb.suppressed = failures.into_iter().skip(1).collect();
                    true
                } else {
                    false
                }
            };
            if should_cancel {
                for branch in &branches {
                    if *branch != primary {
                        // A cleanup that throws while being cancelled is a
                        // failure too.
                        if let Some(tcb) = self.registry.get_mut(*branch)
                            && !tcb.state.is_terminal()
                        {
                            tcb.promote_cancel_cleanup_failure = true;
                        }
                        self.request_cancel(*branch);
                    }
                }
            }
        }

        let all_clean = branches.iter().all(|branch| {
            // A branch whose result was already consumed by `wait()` is
            // reclaimed out of the registry — it finished and was cleaned, so
            // its absence counts as terminal-and-clean here.
            self.registry.get(*branch).is_none_or(|tcb| {
                tcb.state.is_terminal() && tcb.cleanup_state == CleanupState::Done
            })
        });
        if !all_clean {
            return (ScopeExit::Pending, Vec::new());
        }

        let scope_tcb = self.scopes.remove(scope).expect("scope exists");
        let exit = ScopeExit::Complete {
            primary_failure: scope_tcb.primary_failure,
            suppressed: scope_tcb.suppressed,
        };
        (exit, scope_tcb.branches)
    }

    /// Spawns `body` as the root task, runs the loop until the root and every
    /// descendant is terminal, and returns the root's outcome.
    ///
    /// The root gets a large stack ([`ROOT_TASK_STACK_BYTES`]): it runs the
    /// whole program's `main`, which historically ran on the operating-system
    /// main-thread stack, so it must not be squeezed onto the small stack a
    /// spawned task gets. One allocation for the life of the program.
    pub fn run_with_root<F>(self, body: F) -> TaskOutcome
    where
        F: FnOnce() -> usize + Send + 'static,
    {
        self.run_with_root_deadline_policy(body, false)
    }

    /// Drives the root executor with an explicit host policy for an expired
    /// background drain. `terminate_on_deadline` is used only by generated
    /// CLI entrypoints; embedded hosts retain the safe wait-and-join behavior.
    pub fn run_with_root_deadline_policy<F>(
        mut self,
        body: F,
        terminate_on_deadline: bool,
    ) -> TaskOutcome
    where
        F: FnOnce() -> usize + Send + 'static,
    {
        let root = self
            .registry
            .insert(TaskContext::new(ROOT_TASK_STACK_BYTES, move |_suspender| {
                body()
            }));
        self.root = Some(root);
        self.ready.push_back(root);
        self.active_tasks += 1;

        // One executor runs at a time, process-wide: a real program runs
        // `run_with_root` exactly once, and serializing it in the unit-test
        // binary is what keeps this run's stop-the-world collection from
        // racing another test's executor over the shared collector state
        // (`ADR-019`).
        let _gc_world = GC_WORLD.lock().unwrap_or_else(|p| p.into_inner());

        // Publish a fresh heap for this run — the executor thread and every
        // `parallel` worker thread allocate onto it (`crate::collector`'s
        // `mod heap`). Dropped (and its list freed) when the run ends.
        let heap_scope = HeapScope::new();

        // Publish `self` and drive the loop through `with_exec` only. `self` is
        // not touched again until `drive` returns, so no `&mut Executor` is ever
        // live at the same time as one created inside a task body.
        let previous = EXEC.replace(&mut self as *mut Executor);
        crate::collector::set_task_root_walker(Some(walk_all_task_roots));
        let restore = Restore(previous);
        drive(terminate_on_deadline);
        crate::network_hooks::executor_ended(self.id);
        // The scheduler has joined every service callback (including
        // cancellation cleanup); now release captures of registrations that
        // never started as well as any residual lifecycle metadata, before
        // unpublishing/freeing the run heap.
        self.service_callbacks.clear();
        debug_assert!(
            self.service_tasks.is_empty(),
            "shutdown leaked a service task mapping"
        );
        debug_assert!(
            self.service_task_ids.is_empty(),
            "shutdown leaked a service identity mapping"
        );
        debug_assert!(self.all_tasks_terminal(), "shutdown left a live task");
        debug_assert_eq!(self.active_tasks, 0, "shutdown leaked task permits");
        debug_assert!(self.timers.is_empty(), "shutdown left an armed timer");
        debug_assert_eq!(
            self.timers.active_registrations(),
            0,
            "shutdown leaked timer permits"
        );
        // A cancelled detached caller can unwind while a managed native
        // callback still owns pointers into its coroutine stack. `drive`
        // joins the managed pool before returning; only now are retained
        // shadow-frame addresses no longer reachable by native workers.
        let remaining_tasks = self.registry.live_ids().collect::<Vec<_>>();
        for id in remaining_tasks {
            if let Some(tcb) = self.registry.get_mut(id) {
                tcb.roots.clear();
            }
        }
        drop(restore);
        drop(heap_scope);

        let mut root_tcb = self
            .registry
            .remove(root)
            .expect("the root task must still be registered at shutdown");
        root_tcb
            .outcome
            .take()
            .expect("a terminal task always has an outcome")
    }

    /// A task reached a terminal state: record its outcome, wake its waiter,
    /// try to reclaim.
    /// Resumes the owner of the scope of `task` when the scope is closing and
    /// this end changes what the close has to do.
    fn scope_branch_ended(&mut self, task: TaskId, state: TaskState) {
        let Some(id) = self.registry.get(task).and_then(|tcb| tcb.parent) else {
            return;
        };
        let Some(scope) = self.scopes.get_mut(id) else {
            return;
        };
        let unheld_failure =
            state == TaskState::Failed && self.registry.get(task).is_some_and(|tcb| tcb.unheld);
        if scope.ambient_timers.contains(&task) {
            // The close never reads a timer's outcome.
            if unheld_failure {
                self.consume(task);
            }
            return;
        }
        // The close reports the failed branch registered first, so of those
        // nobody holds a handle to only that one has to be kept, and none once
        // the failure to report is chosen.
        let mut superseded = None;
        if unheld_failure {
            superseded = match scope.unheld_failure {
                _ if scope.primary_failure.is_some() => Some(task),
                Some(kept) => {
                    let first = scope
                        .branches
                        .iter()
                        .find(|&&branch| branch == kept || branch == task);
                    if first == Some(&task) {
                        scope.unheld_failure = Some(task);
                        Some(kept)
                    } else {
                        Some(task)
                    }
                }
                None => {
                    scope.unheld_failure = Some(task);
                    None
                }
            };
        }
        // A failure the close will not see is attached now to the one it will
        // report, up to a bound that keeps a spawning loop's memory flat.
        let holder = scope.primary_failure.or(scope.unheld_failure);
        let attach = superseded.is_some() && scope.attached_early < SUPPRESSED_BEFORE_CLOSE;
        if attach {
            scope.attached_early += 1;
        }
        scope.unfinished = scope.unfinished.saturating_sub(1);
        let failed = scope.mode == ScopeMode::FailFast && state == TaskState::Failed;
        if (failed || scope.unfinished == 0)
            && let Some(owner) = scope.closing.take()
        {
            self.make_ready(owner);
        }
        if let Some(superseded) = superseded {
            if attach && let Some(holder) = holder {
                self.suppress_failure(holder, superseded);
            }
            self.consume(superseded);
        }
    }

    /// What the branch `task` threw, while its outcome still holds it.
    fn thrown_by(&self, task: TaskId) -> Option<usize> {
        match &self.registry.get(task)?.outcome {
            Some(TaskOutcome::Panicked(payload)) => payload
                .downcast_ref::<BranchFailure>()
                .map(|failure| failure.0),
            _ => None,
        }
    }

    fn suppress_failure(&self, under: TaskId, suppressed: TaskId) {
        if let (Some(under), Some(suppressed)) = (self.thrown_by(under), self.thrown_by(suppressed))
        {
            suppress(under, suppressed);
        }
    }

    /// Accounts for a freed record of the scope `id`, and drops the freed ids
    /// from its lists once they are half of them.
    fn forget_branch(&mut self, id: ScopeId) {
        let registry = &self.registry;
        let Some(scope) = self.scopes.get_mut(id) else {
            return;
        };
        // A collecting scope names its branches by position.
        if scope.mode != ScopeMode::FailFast {
            return;
        }
        scope.released += 1;
        if scope.released >= 64
            && scope.released * 2 >= scope.branches.len() + scope.ambient_timers.len()
        {
            scope.branches.retain(|&task| registry.get(task).is_some());
            scope
                .ambient_timers
                .retain(|&task| registry.get(task).is_some());
            scope.released = 0;
        }
    }

    fn complete(&mut self, task: TaskId, outcome: TaskOutcome, state: TaskState) {
        debug_assert!(state.is_terminal());
        // Before the task's terminal outcome is observable to joiners.
        close_task_network(task);
        self.service_task_completed(task, state, &outcome);
        let was_nonterminal = self
            .registry
            .get(task)
            .is_some_and(|tcb| !tcb.state.is_terminal());
        let (background_failure, background_throwable) = match (&outcome, state) {
            (TaskOutcome::Panicked(payload), TaskState::Failed) => Some(
                payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| {
                        payload
                            .downcast_ref::<&'static str>()
                            .map(|message| (*message).to_owned())
                    })
                    .unwrap_or_else(|| "background task failed".to_owned()),
            )
            .map(|message| {
                let throwable = payload
                    .downcast_ref::<BranchFailure>()
                    .map(|failure| failure.0);
                (Some(message), throwable)
            })
            .unwrap_or((None, None)),
            _ => (None, None),
        };
        let background_job = self.background_tasks.remove(&task);
        let managed_handler_delivery = self.background_handler_tasks.remove(&task);
        self.started_tasks.remove(&task);
        let completion_sequence = self.next_completion_sequence;
        self.next_completion_sequence = self
            .next_completion_sequence
            .checked_add(1)
            .expect("task completion sequence exhausted");
        // Nobody joins a detached job. A cancelled one keeps its stack until
        // shutdown: a native callback may still point into it.
        let report_task = self.background_report_task == Some(task);
        if report_task {
            self.background_report_task = None;
            self.background_delivery_active = false;
            // Delivered from here as text, built or not.
            if let Some(pending) = self.pending_background_failures.front_mut() {
                pending.throwable = None;
            }
        }
        let detached =
            background_job.is_some() || managed_handler_delivery.is_some() || report_task;
        let keep_stack = detached && state == TaskState::Cancelled;
        let (waiter, release_timer_reservation, parked, consumed) = {
            let tcb = self.registry.get_mut(task).unwrap();
            tcb.outcome = Some(outcome);
            // The terminal outcome now owns and traces any promoted cleanup
            // Throwable, so its temporary TCB root can be released.
            tcb.cancel_cleanup_failure = None;
            tcb.pending_cancel = None;
            tcb.completion_sequence = Some(completion_sequence);
            let parked = (tcb.state == TaskState::Suspended).then_some(tcb.wait);
            tcb.state = state;
            if (detached && !keep_stack) || (tcb.unheld && state != TaskState::Failed) {
                tcb.result_consumed = true;
            }
            if !keep_stack {
                // A finished task needs only its outcome. Its record may stay
                // until the executor stops, so its stack, the frames that
                // point into it and its captures are given up now.
                tcb.context = None;
                tcb.roots = crate::collector::FrameChain::new();
                tcb.capture_root = None;
            }
            let release_timer_reservation = std::mem::replace(&mut tcb.timer_reservation, false);
            (
                tcb.waiter.take(),
                release_timer_reservation,
                parked,
                tcb.result_consumed && was_nonterminal,
            )
        };
        if let Some(wait) = parked {
            self.count_parked(wait, false);
        }
        if consumed {
            self.reclaimable.push(task);
        }
        if release_timer_reservation {
            self.timers.release_reservation();
        }
        if was_nonterminal {
            // A program the task started does not outlive it.
            crate::process::task_ended(task);
            self.active_tasks = self
                .active_tasks
                .checked_sub(1)
                .expect("active task reservation must be released exactly once");
        }
        if let Some(waiter) = waiter {
            self.make_ready(waiter);
        }
        if was_nonterminal {
            self.scope_branch_ended(task, state);
        }
        if let Some(job) = background_job
            && let Some(message) = background_failure
        {
            self.pending_background_failures
                .push_back(PendingBackgroundFailure {
                    work: FailedWork::Job(job),
                    message,
                    throwable: background_throwable,
                });
        } else if let Some(job) = background_job {
            // Successful and cancelled jobs release admission at terminal
            // completion too. Failures release their slot when deferred
            // delivery begins, before invoking the user error handler.
            self.background.complete(job, None);
        }
        if let Some(delivery) = managed_handler_delivery {
            let removed = self
                .pending_background_failures
                .pop_front()
                .expect("managed handler delivery retains its pending failure");
            debug_assert_eq!(removed.work, delivery.work);
            self.background_delivery_active = false;
            let handler_failure = self.background_handler_failures.contains_key(&task);
            if state == TaskState::Failed || state == TaskState::Cancelled || handler_failure {
                let message = if handler_failure {
                    "managed background error handler threw"
                } else if state == TaskState::Cancelled {
                    "managed background error handler was cancelled"
                } else {
                    "managed background error handler failed internally"
                };
                let work = match delivery.work {
                    FailedWork::Job(job) => {
                        self.background
                            .report_error_handler_failure(job, message.to_owned());
                        format!("job {job:?}")
                    }
                    FailedWork::Service(id) => format!("service {}", id.0),
                };
                crate::io::flush_stdout_at_exit();
                eprintln!("background error handler failed for {work}: {message}");
            }
            self.background_handler_failures.remove(&task);
            if let FailedWork::Job(job) = delivery.work {
                self.background.complete_handled(job, delivery.message);
            }
        }
        self.wake_any_waiters(task);
        self.reclaim();
    }

    fn spawn_background<F>(
        &mut self,
        body: F,
        capture_root: *mut std::ffi::c_void,
    ) -> Result<TaskId, AdmissionError>
    where
        F: FnOnce() -> usize + Send + 'static,
    {
        self.ensure_task_capacity()
            .map_err(|_| AdmissionError::TaskCapacityReached)?;
        let job = BackgroundJobId(self.next_background_job);
        let next_background_job = self
            .next_background_job
            .checked_add(1)
            .ok_or(AdmissionError::IdExhausted)?;
        self.background.admit(job)?;
        self.next_background_job = next_background_job;

        let task = self.registry.insert_with_capture_root(
            TaskContext::new(
                crate::context::DEFAULT_TASK_STACK_BYTES,
                move |_suspender| body(),
            ),
            (!capture_root.is_null()).then_some(capture_root),
        );
        self.background_tasks.insert(task, job);
        self.ready.push_back(task);
        self.active_tasks += 1;
        Ok(task)
    }

    fn ensure_task_capacity(&self) -> Result<(), crate::task::TaskAdmissionError> {
        if self.active_tasks >= crate::task::MAX_ACTIVE_TASKS {
            Err(crate::task::TaskAdmissionError::CapacityExceeded)
        } else {
            Ok(())
        }
    }

    fn background_diagnostics(&self) -> Vec<BackgroundDiagnostic> {
        self.background.diagnostics()
    }

    fn register_service<F>(
        &mut self,
        name: impl Into<String>,
        required: bool,
        dependencies: &[ServiceId],
        capture_root: *mut std::ffi::c_void,
        callback: F,
    ) -> Result<ServiceId, ServiceError>
    where
        F: FnOnce(ServiceContext) -> usize + Send + 'static,
    {
        let id = self
            .services
            .register_with_dependencies(name, required, dependencies)?;
        self.service_callbacks.insert(
            id,
            ServiceCallback {
                dependencies: dependencies.to_vec(),
                capture_root,
                callback: Some(Box::new(callback)),
            },
        );
        Ok(id)
    }

    fn start_services(&mut self) -> Result<(), ServiceError> {
        if !matches!(
            self.services.lifecycle(),
            ServiceState::Created | ServiceState::Starting | ServiceState::Ready
        ) {
            return Err(ServiceError::InvalidTransition {
                operation: crate::services::ServiceOperation::BeginStartup,
                state: self.services.lifecycle(),
            });
        }
        if !self.services_started {
            self.services.begin_startup()?;
            self.services_started = true;
        }
        self.start_eligible_services()?;
        Ok(())
    }

    fn start_eligible_services(&mut self) -> Result<(), ServiceError> {
        if !self.services_started
            || !matches!(
                self.services.lifecycle(),
                ServiceState::Starting | ServiceState::Ready
            )
        {
            return Ok(());
        }
        // Registration order is the iteration order of `services()`; dependencies
        // are rechecked by the supervisor immediately before each start.
        let candidates = self
            .services
            .services()
            .into_iter()
            .filter(|(_, _, _, state)| *state == ServiceState::Created)
            .map(|(id, _, _, _)| id)
            .collect::<Vec<_>>();
        for id in candidates {
            let eligible = self.service_callbacks.get(&id).is_some_and(|entry| {
                entry.dependencies.iter().all(|dependency| {
                    self.services.service_state(*dependency) == Ok(ServiceState::Ready)
                })
            });
            if !eligible {
                continue;
            }
            if self.ensure_task_capacity().is_err() {
                if let Ok(order) = self
                    .services
                    .fail_admission(id, "executor task capacity exceeded")
                {
                    self.service_drain = order.into();
                    self.discard_stopped_service_callbacks();
                    self.cancel_next_service();
                }
                return Err(ServiceError::TaskCapacityReached);
            }
            let (callback, capture_root) = match self.service_callbacks.get_mut(&id) {
                Some(entry)
                    if entry.dependencies.iter().all(|dependency| {
                        self.services.service_state(*dependency) == Ok(ServiceState::Ready)
                    }) =>
                {
                    let capture_root =
                        std::mem::replace(&mut entry.capture_root, std::ptr::null_mut());
                    (entry.callback.take(), capture_root)
                }
                _ => (None, std::ptr::null_mut()),
            };
            let Some(callback) = callback else { continue };
            if self.services.begin_service(id).is_err() {
                continue;
            }
            let context = ServiceContext::new(id);
            let task = self.registry.insert_with_capture_root(
                TaskContext::new(crate::context::DEFAULT_TASK_STACK_BYTES, move |_| {
                    callback(context)
                }),
                (!capture_root.is_null()).then_some(capture_root),
            );
            self.service_tasks.insert(task, id);
            self.service_task_ids.insert(id, task);
            self.ready.push_back(task);
            self.active_tasks += 1;
        }
        Ok(())
    }

    fn service_ready(&mut self, id: ServiceId) -> Result<ServiceState, ServiceError> {
        let task = CURRENT_TASK
            .get()
            .ok_or(ServiceError::ServiceNotStarting(id))?;
        if self.service_tasks.get(&task) != Some(&id) {
            return Err(ServiceError::ServiceNotStarting(id));
        }
        let state = self.services.report_ready(id)?;
        self.start_eligible_services()?;
        Ok(state)
    }

    fn service_failed(&mut self, task: TaskId) -> Result<(), ServiceError> {
        let id = self
            .service_tasks
            .get(&task)
            .copied()
            .ok_or(ServiceError::WrongExecutorTask)?;
        let exception = crate::exceptions::zirk_rt_take_pending_exception();
        if exception.is_null() {
            return Err(ServiceError::ServiceNotStarting(id));
        }
        // Whatever state the supervisor is in, the exception has no other
        // taker.
        self.report_service_failure(id, exception as usize);
        let state = self.services.service_state(id)?;
        let order = match state {
            ServiceState::Starting => self
                .services
                .fail_startup(id, "service callback raised a Zirk exception"),
            ServiceState::Ready => self
                .services
                .fail_runtime(id, "service callback raised a Zirk exception"),
            // It failed while stopping: the shutdown is already under way.
            ServiceState::Draining => return Ok(()),
            _ => return Err(ServiceError::ServiceNotStarting(id)),
        }?;
        self.service_drain = order.into();
        self.discard_stopped_service_callbacks();
        self.cancel_next_service();
        Ok(())
    }

    fn begin_service_shutdown(&mut self) {
        // The requests that a server finishes may still need the services.
        if self.host_shutdown_signal.is_some() && !self.servers.is_empty() {
            return;
        }
        let Some(root) = self.root else { return };
        if self.host_shutdown_signal.is_none()
            && !self
                .registry
                .get(root)
                .is_some_and(|tcb| tcb.state.is_terminal())
        {
            return;
        }
        if !self.services_started
            || !matches!(
                self.services.lifecycle(),
                ServiceState::Starting | ServiceState::Ready
            )
        {
            return;
        }
        if let Ok(order) = self.services.request_shutdown() {
            self.service_drain = order.into();
            self.discard_stopped_service_callbacks();
            self.cancel_next_service();
        }
    }

    fn discard_stopped_service_callbacks(&mut self) {
        self.service_callbacks
            .retain(|id, _| self.services.service_state(*id) != Ok(ServiceState::Stopped));
    }

    fn cancel_next_service(&mut self) {
        if !self.service_drain.is_empty() {
            let id = self.service_drain.pop_front().unwrap();
            if let Some(task) = self.service_task_ids.get(&id).copied() {
                self.request_cancel(task);
            } else {
                let _ = self.services.notify_stopped(id);
                self.service_callbacks.remove(&id);
                self.cancel_next_service();
            }
        }
    }

    fn service_task_completed(&mut self, task: TaskId, state: TaskState, outcome: &TaskOutcome) {
        let Some(id) = self.service_tasks.remove(&task) else {
            return;
        };
        self.service_task_ids.remove(&id);
        if let TaskOutcome::Panicked(payload) = outcome
            && let Some(failure) = payload.downcast_ref::<BranchFailure>()
        {
            self.report_service_failure(id, failure.0);
        }
        let service_state = self.services.service_state(id).ok();
        match service_state {
            Some(ServiceState::Starting) => {
                let msg = service_outcome_message(state, outcome);
                if let Ok(order) = self.services.fail_startup(id, msg) {
                    self.service_drain = order.into();
                    self.discard_stopped_service_callbacks();
                    self.cancel_next_service();
                }
            }
            Some(ServiceState::Ready) => {
                let msg = service_outcome_message(state, outcome);
                if let Ok(order) = self.services.fail_runtime(id, msg) {
                    self.service_drain = order.into();
                    self.discard_stopped_service_callbacks();
                    self.cancel_next_service();
                }
            }
            Some(ServiceState::Draining) => {
                let _ = self.services.notify_stopped(id);
                self.service_callbacks.remove(&id);
                self.cancel_next_service();
            }
            _ => {}
        }
    }

    /// Queues the exception a service callback did not handle for the
    /// application's background error handler.
    fn report_service_failure(&mut self, id: ServiceId, throwable: usize) {
        if !self.reported_services.insert(id) {
            return;
        }
        self.pending_background_failures
            .push_back(PendingBackgroundFailure {
                work: FailedWork::Service(id),
                message: "service callback raised a Zirk exception".to_owned(),
                throwable: Some(throwable),
            });
    }

    /// Deliver one queued notification without holding `&mut Executor` across
    /// the supervisor callback. The queue entry remains rooted until delivery
    /// returns, and the guard prevents callback-triggered recursive dispatch.
    fn dispatch_pending_background_failure() -> bool {
        enum Dispatch {
            Managed,
            Fallback(
                PendingBackgroundFailure,
                std::sync::Arc<BackgroundSupervisor>,
            ),
        }
        let pending = with_exec(|exec| {
            if exec.background_delivery_active {
                return None;
            }
            let pending = exec.pending_background_failures.front().cloned()?;
            if let (Some(handler), Some(throwable)) =
                (exec.background_error_handler, pending.throwable)
            {
                if exec.ensure_task_capacity().is_err() {
                    // Leave the typed failure rooted and queued. The scheduler
                    // will retry after another task releases capacity.
                    return None;
                }
                exec.background_delivery_active = true;
                let task = exec.registry.insert_with_capture_root(
                    TaskContext::new(crate::context::DEFAULT_TASK_STACK_BYTES, move |_| {
                        (handler.thunk)(
                            handler.target as *mut std::ffi::c_void,
                            handler.capture as *mut std::ffi::c_void,
                            throwable as *mut std::ffi::c_void,
                        ) as usize
                    }),
                    (handler.capture != 0).then_some(handler.capture as *mut std::ffi::c_void),
                );
                exec.background_handler_tasks.insert(task, pending);
                exec.ready.push_back(task);
                exec.active_tasks += 1;
                return Some(Dispatch::Managed);
            }
            // With no handler, the report names the class and message of the
            // Throwable, which takes a task to ask for.
            if let (None, Some(throwable), Some(report)) = (
                exec.background_error_handler,
                pending.throwable,
                failure_report(),
            ) && exec.background_report_task.is_none()
            {
                if exec.ensure_task_capacity().is_err() {
                    return None;
                }
                exec.background_delivery_active = true;
                let task = exec.registry.insert_with_capture_root(
                    TaskContext::new(crate::context::DEFAULT_TASK_STACK_BYTES, move |_| {
                        describe_queued_failure(report, throwable);
                        0
                    }),
                    None,
                );
                exec.background_report_task = Some(task);
                exec.ready.push_back(task);
                exec.active_tasks += 1;
                return Some(Dispatch::Managed);
            }
            // Native-only failures (without a managed Throwable) cannot be
            // passed to the source callback; preserve the documented stderr
            // diagnostic and release the queue entry after reporting it.
            exec.background_delivery_active = true;
            Some(Dispatch::Fallback(
                pending,
                std::sync::Arc::clone(&exec.background),
            ))
        });
        let Some(dispatch) = pending else {
            return false;
        };
        match dispatch {
            Dispatch::Managed => {}
            Dispatch::Fallback(pending, supervisor) => {
                match pending.work {
                    FailedWork::Job(job) => {
                        supervisor.complete(job, Some(pending.message.clone()));
                    }
                    FailedWork::Service(id) => {
                        crate::io::flush_stdout_at_exit();
                        eprintln!("service {} failed: {}", id.0, pending.message);
                    }
                }
                with_exec(|exec| {
                    let removed = exec
                        .pending_background_failures
                        .pop_front()
                        .expect("the in-flight background failure remains queued");
                    debug_assert_eq!(removed.work, pending.work);
                    exec.background_delivery_active = false;
                });
            }
        }
        true
    }

    fn set_managed_background_error_handler(
        &mut self,
        handler: Option<ManagedBackgroundErrorHandler>,
    ) {
        self.background_error_handler = handler;
    }

    fn managed_background_handler_failed(&mut self, task: TaskId, throwable: usize) {
        self.background_handler_failures.insert(task, throwable);
    }

    fn start_background_shutdown(&mut self) {
        if self.background_shutdown_deadline.is_some() {
            return;
        }
        let Some(root) = self.root else { return };
        if !self
            .registry
            .get(root)
            .is_some_and(|tcb| tcb.state.is_terminal())
        {
            return;
        }

        let deadline = Instant::now() + self.background_shutdown_grace;
        self.background_shutdown_deadline = Some(deadline);
        let jobs = self.background.begin_drain();
        let tasks = self
            .background_tasks
            .iter()
            .filter_map(|(task, job)| jobs.contains(job).then_some(*task))
            .collect::<Vec<_>>();
        let mut tasks = tasks;
        // A service's failure reaches the handler however late it comes; the
        // grace period still bounds the handler.
        tasks.extend(
            self.background_handler_tasks
                .iter()
                .filter(|(_, pending)| matches!(pending.work, FailedWork::Job(_)))
                .map(|(task, _)| *task),
        );
        for task in tasks {
            self.request_cancel(task);
        }
        if jobs.is_empty() {
            let _ = self.background.drain_until(Instant::now());
        }
    }

    fn background_drain_expired(&self) -> bool {
        self.background_shutdown_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
            && if self.host_shutdown_signal.is_some() {
                !self.all_tasks_terminal()
            } else {
                !self.background.unfinished().is_empty() || !self.service_task_ids.is_empty()
            }
    }

    fn drain_expired_report(&self, jobs: Vec<u64>) -> DrainExpiredReport {
        let mut services = self
            .service_task_ids
            .keys()
            .map(|id| id.0)
            .collect::<Vec<_>>();
        services.sort_unstable();
        let other_tasks = if self.host_shutdown_signal.is_some() {
            self.registry
                .live_ids()
                .filter(|task| {
                    self.registry
                        .get(*task)
                        .is_some_and(|tcb| !tcb.state.is_terminal())
                })
                .filter(|task| {
                    !self.background_tasks.contains_key(task)
                        && !self.background_handler_tasks.contains_key(task)
                        && self.background_report_task != Some(*task)
                        && !self.service_tasks.contains_key(task)
                })
                .map(|task| task.to_bits())
                .collect()
        } else {
            Vec::new()
        };
        DrainExpiredReport {
            jobs,
            services,
            other_tasks,
        }
    }

    fn request_host_shutdown(&mut self, signal: i32) {
        if self.host_shutdown_signal.is_some() {
            return;
        }
        self.host_shutdown_signal = Some(signal);
        LAST_HOST_SHUTDOWN_SIGNAL.store(signal as usize, Ordering::Release);
        self.background_shutdown_deadline = Some(Instant::now() + self.background_shutdown_grace);
        for waiter in std::mem::take(&mut self.signal_waiters) {
            self.make_ready(waiter);
        }
        for (_, stop) in &self.servers {
            stop.send_replace(true);
        }
        if self.servers.is_empty() {
            self.cancel_for_shutdown();
        }
    }

    /// Cancels everything that still runs when the program has to end.
    fn cancel_for_shutdown(&mut self) {
        let _ = self.background.begin_drain();
        self.begin_service_shutdown();

        // Service callbacks retain reverse-dependency shutdown ordering via
        // `cancel_next_service`; all other live tasks are independently
        // cancellable. Cancellation only marks/wakes tasks. Their cleanup runs
        // on their own stacks when the executor schedules them.
        let service_tasks = self.service_tasks.keys().copied().collect::<HashSet<_>>();
        let tasks = self
            .registry
            .live_ids()
            .filter(|task| !service_tasks.contains(task))
            .collect::<Vec<_>>();
        for task in tasks {
            self.request_cancel(task);
        }
    }

    /// What is left of the shutdown bound for the work that is finishing,
    /// without the last part, which is for the cleanup of what has to be cut.
    fn shutdown_time_left(&self) -> Option<Duration> {
        self.host_shutdown_signal?;
        let cleanup = (self.background_shutdown_grace / 10).min(Duration::from_millis(500));
        Some(
            self.background_shutdown_deadline?
                .saturating_duration_since(Instant::now())
                .saturating_sub(cleanup),
        )
    }

    /// How long to wait for an event of another thread: until the first timer
    /// fires or the shutdown grace ends, and at most a minute.
    fn idle_limit(&mut self) -> Duration {
        let now = Instant::now();
        let grace = self
            .background_shutdown_deadline
            .filter(|deadline| *deadline > now);
        let next = self.timers.peek_deadline().into_iter().chain(grace).min();
        let limit = Duration::from_secs(60);
        next.map_or(limit, |deadline| {
            deadline.saturating_duration_since(now).min(limit)
        })
    }

    fn wake_expired_timers(&mut self) {
        // Every turn comes here, and most programs have no timer to compare
        // the clock with.
        if self.timers.peek_deadline().is_none() {
            return;
        }
        for (_timer, payload) in self.timers.poll_expired(Instant::now()) {
            let waiter = TaskId::from_bits(payload);
            self.make_ready(waiter);
        }
    }

    /// Move a suspended task back to the ready queue (no-op if it is gone or
    /// already ready / terminal).
    fn make_ready(&mut self, task: TaskId) {
        if let Some(tcb) = self.registry.get_mut(task)
            && tcb.state == TaskState::Suspended
        {
            let wait = std::mem::replace(&mut tcb.wait, WaitReason::None);
            tcb.state = TaskState::Ready;
            self.ready.push_back(task);
            self.count_parked(wait, false);
        }
    }

    /// Keeps the number of tasks parked on the events an idle executor has to
    /// wait for.
    fn count_parked(&mut self, wait: WaitReason, parked: bool) {
        let count = match wait {
            WaitReason::PoolEvent => &mut self.pool_waiting,
            WaitReason::Network => &mut self.network_waiting,
            _ => return,
        };
        if parked {
            *count += 1;
        } else {
            *count -= 1;
        }
    }

    /// Says how many tasks wait, and on what, when none of them can be woken.
    fn deadlock_report(&self) -> String {
        let mut waits = std::collections::BTreeMap::<&str, usize>::new();
        for id in self.registry.live_ids() {
            let Some(tcb) = self.registry.get(id) else {
                continue;
            };
            if tcb.state != TaskState::Suspended {
                continue;
            }
            let on = match tcb.wait {
                WaitReason::AwaitingTask(_) | WaitReason::AwaitingAny => "for another task",
                WaitReason::ScopeExit => "for a `concurrent` block to end",
                WaitReason::ChannelSend => "to send on a channel",
                WaitReason::ChannelReceive => "to receive from a channel",
                WaitReason::Mutex | WaitReason::RwLock => "for a lock",
                WaitReason::Semaphore => "for a permit",
                WaitReason::Barrier => "at a barrier",
                WaitReason::Once => "for a one-time initialization",
                _ => "for an event that cannot arrive",
            };
            *waits.entry(on).or_default() += 1;
        }
        let total: usize = waits.values().sum();
        let detail = waits
            .iter()
            .map(|(on, count)| format!("{count} {on}"))
            .collect::<Vec<_>>()
            .join(", ");
        let tasks = if total == 1 {
            "task waits"
        } else {
            "tasks wait"
        };
        format!("deadlock: nothing can wake the program; {total} {tasks} ({detail})")
    }

    fn all_tasks_terminal(&self) -> bool {
        debug_assert_eq!(
            self.active_tasks,
            self.count_tasks(|tcb| !tcb.state.is_terminal()),
        );
        self.active_tasks == 0
    }

    fn has_external_pool_waiters(&self) -> bool {
        debug_assert_eq!(
            self.pool_waiting,
            self.count_suspended(WaitReason::PoolEvent)
        );
        self.pool_waiting > 0
    }

    fn has_network_waiters(&self) -> bool {
        debug_assert_eq!(
            self.network_waiting,
            self.count_suspended(WaitReason::Network)
        );
        self.network_waiting > 0
    }

    /// The scan the counters stand for, used to check them.
    fn count_tasks(&self, matches: impl Fn(&TaskControlBlock) -> bool) -> usize {
        self.registry
            .live_ids()
            .filter(|&id| self.registry.get(id).is_some_and(&matches))
            .count()
    }

    fn count_suspended(&self, wait: WaitReason) -> usize {
        self.count_tasks(|tcb| tcb.state == TaskState::Suspended && tcb.wait == wait)
    }

    /// Records that the result of a terminal task was taken, so that the next
    /// [`reclaim`](Self::reclaim) frees it.
    fn consume(&mut self, task: TaskId) {
        if let Some(tcb) = self.registry.get_mut(task) {
            tcb.result_consumed = true;
            self.reclaimable.push(task);
        }
    }

    /// Frees the slot of every terminal task whose result has been consumed.
    /// The root and the running task stay. A completed task nobody has awaited
    /// yet stays until it is consumed, or until the executor is dropped;
    /// it has already given up its stack.
    fn reclaim(&mut self) {
        let current = CURRENT_TASK.get();
        // The scan this list stands for, checked while the registry is small:
        // at every completion it costs the square of the number of records.
        #[cfg(debug_assertions)]
        if self.registry.len() <= 256 {
            let mut listed = self.reclaimable.clone();
            listed.sort_unstable_by_key(|id| id.to_bits() as u32);
            listed.dedup();
            listed.retain(|&id| self.registry.get(id).is_some());
            let scanned: Vec<TaskId> = self
                .registry
                .live_ids()
                .filter(|&id| {
                    self.registry
                        .get(id)
                        .is_some_and(|tcb| tcb.state.is_terminal() && tcb.result_consumed)
                })
                .collect();
            debug_assert_eq!(listed, scanned, "a consumed task was not listed");
        }
        if self.reclaimable.is_empty() {
            return;
        }
        let mut dead = std::mem::take(&mut self.reclaimable);
        // Slot order, which decides the order in which slots are reused.
        dead.sort_unstable_by_key(|id| id.to_bits() as u32);
        for id in dead {
            if Some(id) == self.root || Some(id) == current {
                self.reclaimable.push(id);
            } else if let Some(tcb) = self.registry.remove(id)
                && let Some(scope) = tcb.parent
            {
                self.forget_branch(scope);
            }
        }
    }
}

/// Owns this run's published collector heap. On drop it unpublishes the heap
/// (so later bootstrap allocations fall back to the thread-local one) and frees
/// everything still on its list.
struct HeapScope {
    heap: Box<crate::collector::PublishedHeap>,
    _world: crate::collector::WorldGuard,
}

impl HeapScope {
    fn new() -> Self {
        let mut heap = crate::collector::PublishedHeap::new();
        crate::collector::publish_executor_heap(&mut *heap as *mut _);
        // The executor thread is now in its own world: its allocations go to
        // the published heap.
        let _world = crate::collector::enter_executor_world();
        HeapScope { heap, _world }
    }
}

impl Drop for HeapScope {
    fn drop(&mut self) {
        // `_world` drops after this (field order) — but unpublish + free must
        // see this thread still "in world" is irrelevant; what matters is no
        // other thread races. Unpublish first, then free the list.
        crate::collector::unpublish_executor_heap();
        crate::collector::free_all(&mut self.heap);
    }
}

/// Restores the collector hooks (and the previous `EXEC`) on every exit path
/// of a run, including an unwinding task panic.
struct Restore(*mut Executor);
impl Drop for Restore {
    fn drop(&mut self) {
        EXEC.set(self.0);
        crate::collector::set_active_frames(std::ptr::null_mut());
        if self.0.is_null() {
            crate::collector::set_task_root_walker(None);
        }
    }
}

/// Tasks that run in a row before the network gets a turn.
const TURNS_WITHOUT_NETWORK: u32 = 64;

/// The scheduling loop. Every executor access goes through a short-lived
/// `with_exec`; `run_one_turn` is the only thing that hands control to a task,
/// and it holds no executor borrow while it does.
fn drive(terminate_on_deadline: bool) {
    let mut managed_pool_shutdown: Option<std::thread::JoinHandle<()>> = None;
    // Since when there has been nothing to run.
    let mut idle_since = None;
    let mut turns = 0u32;
    loop {
        if let Some(signal) = crate::host_signal::take() {
            with_exec(|exec| exec.request_host_shutdown(signal));
        }
        // The executor parks at a safepoint at its next scheduling turn so a
        // stop-the-world collection requested from a `parallel` worker can run
        // (`ADR-019` D4, `parallel-cpu-regions` task 3.2).
        crate::collector::safepoint_poll();
        drain_pool_task_wakeups();
        drain_network_task_wakeups();
        drain_timer_signal_wakeups();
        drain_external_cancel_requests();
        if let Some(work) = BETWEEN_TASKS.get() {
            work();
        }
        while Executor::dispatch_pending_background_failure() {}
        let pool_shutdown_started = managed_pool_shutdown.is_some();
        let pool_shutdown_finished = managed_pool_shutdown
            .as_ref()
            .is_some_and(std::thread::JoinHandle::is_finished);
        let next = with_exec(|exec| {
            exec.wake_expired_timers();
            let regions_outstanding = exec.service_parallel_regions();
            exec.start_background_shutdown();
            exec.begin_service_shutdown();
            if exec.background_drain_expired() && !pool_shutdown_started {
                let report = exec.background.drain_until(Instant::now());
                // Preserve the previous grace-expiry contract: callbacks that
                // have not received their first executor turn are cancelled
                // without running user code. Already-started callers remain
                // registered and are driven until their managed callbacks join.
                let unstarted = exec
                    .background_tasks
                    .keys()
                    .filter(|task| !exec.started_tasks.contains(task))
                    .copied()
                    .collect::<Vec<_>>();
                // These tasks are still represented in the ready queue. Drop
                // those entries before terminal completion so the scheduler
                // cannot resume a TCB whose active reservation was released.
                exec.ready.retain(|ready| !unstarted.contains(ready));
                for task in unstarted {
                    exec.complete(
                        task,
                        TaskOutcome::Panicked(Box::new(Cancelled)),
                        TaskState::Cancelled,
                    );
                }
                // The grace is over for the observers of the shutdown too.
                let observers = exec
                    .registry
                    .live_ids()
                    .filter(|task| {
                        exec.registry
                            .get(*task)
                            .is_some_and(|tcb| tcb.observes_shutdown)
                    })
                    .collect::<Vec<_>>();
                for task in observers {
                    exec.release_shutdown_observer(task);
                }
                let jobs = if exec.host_shutdown_signal.is_some() {
                    exec.registry
                        .live_ids()
                        .filter(|task| {
                            exec.registry
                                .get(*task)
                                .is_some_and(|tcb| !tcb.state.is_terminal())
                        })
                        .map(|task| task.to_bits())
                        .collect()
                } else {
                    report.unfinished.into_iter().map(|job| job.0).collect()
                };
                return NextStep::DrainExpired(exec.drain_expired_report(jobs));
            }
            match exec.ready.pop_front() {
                Some(task) => NextStep::Run(task),
                None if exec.all_tasks_terminal()
                    && !regions_outstanding
                    && (pool_shutdown_finished
                        || (!pool_shutdown_started && !managed_pool_is_running())) =>
                {
                    NextStep::Done
                }
                None if exec.all_tasks_terminal()
                    && !regions_outstanding
                    && !pool_shutdown_started =>
                {
                    NextStep::StartManagedPoolShutdown
                }
                // The coordinator cannot announce its own termination, so poll
                // for it briefly instead of waiting for a pool event.
                None if exec.all_tasks_terminal() && !regions_outstanding => {
                    NextStep::WaitPool(Duration::from_millis(1))
                }
                None if pool_shutdown_started => NextStep::WaitPool(exec.idle_limit()),
                None if regions_outstanding => NextStep::WaitPool(exec.idle_limit()),
                None if exec.has_external_pool_waiters() => NextStep::WaitPool(exec.idle_limit()),
                None if exec.has_network_waiters() => NextStep::WaitNetwork(exec.idle_limit()),
                // A signal wakes this wait; it is not a deadlock.
                None if !exec.signal_waiters.is_empty() => NextStep::WaitPool(exec.idle_limit()),
                None => {
                    let timer = exec.timers.peek_deadline();
                    let grace = exec.background_shutdown_deadline;
                    match timer.into_iter().chain(grace).min() {
                        Some(deadline) => NextStep::SleepUntil(deadline),
                        None => NextStep::Unresolvable,
                    }
                }
            }
        });
        // Before sleeping until something outside the program happens, so a
        // server's log lines are not held back while it waits for requests.
        if matches!(
            next,
            NextStep::SleepUntil(_) | NextStep::WaitNetwork(_) | NextStep::WaitPool(_)
        ) {
            let _ = crate::io::flush_stdout();
        }
        // Free task stacks that nothing has needed for a while. An idle
        // thread is woken for it once.
        let mut trim_at = None;
        match next {
            NextStep::Run(_) => {
                idle_since = None;
                turns = turns.wrapping_add(1);
                if turns.is_multiple_of(256) {
                    context::trim_stacks(Instant::now(), None);
                }
                if turns.is_multiple_of(TURNS_WITHOUT_NETWORK)
                    && let Some(driver) = crate::network_hooks::driver()
                {
                    (driver.run_between_tasks)();
                }
            }
            NextStep::SleepUntil(_) | NextStep::WaitNetwork(_) | NextStep::WaitPool(_) => {
                let now = Instant::now();
                let idle = *idle_since.get_or_insert(now);
                trim_at = context::trim_stacks(now, Some(idle))
                    .map(|at| at.saturating_duration_since(now));
            }
            _ => {}
        }
        match next {
            NextStep::Run(task) => run_one_turn(task),
            NextStep::Done => {
                if let Some(shutdown) = managed_pool_shutdown.take() {
                    shutdown
                        .join()
                        .expect("managed pool shutdown coordinator must not panic");
                }
                break;
            }
            NextStep::DrainExpired(report) => {
                crate::io::flush_stdout_at_exit();
                eprintln!(
                    "background shutdown grace expired; unfinished jobs: {:?}; unfinished services: {:?}; other tasks: {:?}",
                    report.jobs, report.services, report.other_tasks
                );
                if terminate_on_deadline {
                    // The process is exiting, so the OS reclaims the address
                    // space only after all native threads stop. Do not unwind
                    // or free GC/TCB memory while a non-cooperative callback
                    // may still hold raw pointers into it.
                    std::process::exit(124);
                }
                // Grace expiry is diagnostic only. Stop new managed callback
                // admission and join accepted callbacks on a helper thread;
                // keep this executor driving safepoints and retain its TCBs
                // and heap until workers have unregistered and callers finish.
                managed_pool_shutdown = Some(begin_managed_pool_shutdown());
            }
            NextStep::StartManagedPoolShutdown => {
                // Even a nominally drained executor must establish that no
                // accepted managed callback can still hold raw ABI pointers.
                managed_pool_shutdown = Some(begin_managed_pool_shutdown());
            }
            // A `parallel` region is running on the worker pool and no I/O
            // branch is ready. Wait for a chunk to join (or a GC request);
            // the 1 ms is only a backstop, `notify_pool_event` wakes us.
            NextStep::WaitPool(timeout) | NextStep::WaitNetwork(timeout) => {
                wait_pool_event(trim_at.map_or(timeout, |at| at.min(timeout)));
            }
            NextStep::SleepUntil(deadline) => {
                let now = Instant::now();
                if deadline > now {
                    // OS signal handlers only publish an atomic flag, so the
                    // scheduler must periodically return to a safe boundary
                    // to consume it even while every task is timer-suspended.
                    std::thread::sleep((deadline - now).min(Duration::from_millis(10)));
                }
            }
            // A deadlock in the program: end it, never hang. Nothing unwinds,
            // so no `finally` block runs.
            NextStep::Unresolvable => fatal(&with_exec(|exec| exec.deadlock_report())),
        }
    }
}

// `optimization_bench` includes this module directly in a lightweight test
// harness that intentionally has no runtime module tree. Production and
// integration builds use the full implementation; unit-only executor runs
// have no managed ABI workers to join.
#[cfg(not(test))]
fn begin_managed_pool_shutdown() -> std::thread::JoinHandle<()> {
    std::thread::spawn(crate::managed_blocking::shutdown_managed_pool)
}

#[cfg(not(test))]
fn managed_pool_is_running() -> bool {
    crate::managed_blocking::managed_pool_is_running()
}

#[cfg(test)]
fn managed_pool_is_running() -> bool {
    true
}

#[cfg(test)]
fn begin_managed_pool_shutdown() -> std::thread::JoinHandle<()> {
    std::thread::spawn(|| {})
}

enum NextStep {
    Run(TaskId),
    Done,
    StartManagedPoolShutdown,
    DrainExpired(DrainExpiredReport),
    WaitPool(Duration),
    WaitNetwork(Duration),
    SleepUntil(Instant),
    Unresolvable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DrainExpiredReport {
    jobs: Vec<u64>,
    services: Vec<u64>,
    other_tasks: Vec<u64>,
}

/// Takes a Throwable and answers the line that reports it as uncaught.
pub type FailureReportThunk =
    unsafe extern "C" fn(*const std::ffi::c_void) -> *const std::ffi::c_void;

static FAILURE_REPORT: std::sync::OnceLock<FailureReportThunk> = std::sync::OnceLock::new();

pub(crate) fn set_failure_report(report: FailureReportThunk) {
    let _ = FAILURE_REPORT.set(report);
}

fn failure_report() -> Option<FailureReportThunk> {
    FAILURE_REPORT.get().copied()
}

/// Replaces the text of the queued failure with its class and message. Runs as
/// a task: `message()` is program code.
fn describe_queued_failure(report: FailureReportThunk, throwable: usize) {
    // SAFETY: the Throwable stays rooted in the queue until this returns, and
    // the thunk is the one the program registered.
    let line = unsafe { report(throwable as *const std::ffi::c_void) };
    // SAFETY: the thunk answers a live `String`, read before anything else
    // can allocate.
    let line =
        unsafe { crate::string::borrow(line) }.map(|line| failure_text(unsafe { line.as_str() }));
    if let Some(line) = line {
        with_exec(|exec| {
            if let Some(pending) = exec.pending_background_failures.front_mut() {
                pending.message = line;
            }
        });
    }
}

/// `Class: message`, from the line the program builds for an uncaught one.
fn failure_text(uncaught: &str) -> String {
    const ESCAPED: &str = " escaped `main` uncaught";
    if uncaught.starts_with("stack overflow: ") {
        return "StackOverflowError: stack overflow".to_owned();
    }
    match uncaught
        .strip_prefix('`')
        .and_then(|rest| rest.split_once(&format!("`{ESCAPED}")))
    {
        Some((class, message)) => format!("{class}{message}"),
        None => uncaught.to_owned(),
    }
}

fn service_outcome_message(state: TaskState, outcome: &TaskOutcome) -> String {
    match outcome {
        TaskOutcome::Panicked(payload) => payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| {
                payload
                    .downcast_ref::<&'static str>()
                    .map(|message| (*message).to_owned())
            })
            .unwrap_or_else(|| format!("service callback ended in {state:?}")),
        TaskOutcome::Value(_) => "service callback returned".to_owned(),
    }
}

/// Resume `task` once and act on the result. No executor borrow is held across
/// `TaskContext::resume`.
fn run_one_turn(task: TaskId) {
    let mut context = with_exec(|exec| {
        let tcb = exec
            .registry
            .get_mut(task)
            .expect("a task on the ready queue must be registered");
        tcb.state = TaskState::Running;
        exec.started_tasks.insert(task);
        tcb.wait = WaitReason::None;
        // Route push/pop and any collection triggered inside this body at the
        // task's own root chain — a `Vec` in a boxed, address-stable control
        // block, so the pointer stays valid across the resume.
        let roots: *mut crate::collector::FrameChain = &mut tcb.roots;
        crate::collector::set_active_frames(roots);
        tcb.context
            .take()
            .expect("a ready task always holds its context")
    });

    CURRENT_TASK.set(Some(task));
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| context.resume()));
    CURRENT_TASK.set(None);
    crate::collector::set_active_frames(std::ptr::null_mut());

    with_exec(move |exec| {
        let tcb = exec
            .registry
            .get_mut(task)
            .expect("the task cannot vanish while its context is out");
        tcb.context = Some(context);
        let cancel_requested = tcb.cancel_requested;

        match outcome {
            Ok(crate::context::Run::Suspended) => {
                let tcb = exec.registry.get_mut(task).unwrap();
                tcb.state = TaskState::Suspended;
                if tcb.wait == WaitReason::Yielded {
                    tcb.wait = WaitReason::None;
                    tcb.state = TaskState::Ready;
                    exec.ready.push_back(task);
                }
            }
            Ok(crate::context::Run::Finished(value)) => {
                if cancel_requested {
                    // A shield only defers delivery while cleanup is running.
                    // Normalize it once the context is terminal in case a
                    // cleanup return skipped its matching exit.
                    exec.registry.get_mut(task).unwrap().shield_depth = 0;
                    complete_cancellation(exec, task);
                } else {
                    exec.complete(task, TaskOutcome::Value(value), TaskState::Completed);
                }
            }
            Err(payload) => {
                // A native unwind may bypass generated `zirk_rt_pop_frame`
                // calls. The task is terminal now, so none of its stack
                // slots may remain registered with the collector: those
                // addresses point into frames already unwound. A detached
                // caller is the exception: an accepted managed callback may
                // still hold raw pointers to those slots, so retain its TCB
                // roots until the managed pool has joined at executor exit.
                if !exec.background_tasks.contains_key(&task) {
                    exec.registry.get_mut(task).unwrap().roots.clear();
                }
                if cancel_requested {
                    exec.registry.get_mut(task).unwrap().shield_depth = 0;
                    complete_cancellation(exec, task);
                    return;
                }
                let state = if payload.is::<Cancelled>() {
                    TaskState::Cancelled
                } else {
                    TaskState::Failed
                };
                exec.complete(task, TaskOutcome::Panicked(payload), state);
            }
        }
    });
}

/// Convert cancellation to its terminal outcome, promoting a recorded
/// cleanup Throwable only for jobs opted in by the first() loser path.
fn complete_cancellation(exec: &mut Executor, task: TaskId) {
    let failure = exec
        .registry
        .get(task)
        .and_then(|tcb| tcb.cancel_cleanup_failure);
    if let Some(exception) = failure {
        exec.complete(
            task,
            TaskOutcome::Panicked(Box::new(BranchFailure(exception))),
            TaskState::Failed,
        );
    } else {
        exec.complete(
            task,
            TaskOutcome::Panicked(Box::new(Cancelled)),
            TaskState::Cancelled,
        );
    }
}

/// Visits the roots in every live task's frame chain — registered with the
/// collector for the duration of a run (design D4). Marking is idempotent, so
/// visiting the running task's chain here as well as through `ACTIVE_FRAMES` is
/// harmless. Tells how many tasks have not ended.
fn walk_all_task_roots(mark: &mut dyn FnMut(*mut std::ffi::c_void)) -> usize {
    with_exec(|exec| {
        for pending in &exec.pending_background_failures {
            if let Some(throwable) = pending.throwable {
                mark(throwable as *mut std::ffi::c_void);
            }
        }
        for capture in exec
            .background_error_handler
            .iter()
            .map(|handler| handler.capture)
        {
            if capture != 0 {
                mark(capture as *mut std::ffi::c_void);
            }
        }
        for &throwable in exec.background_handler_failures.values() {
            mark(throwable as *mut std::ffi::c_void);
        }
        // A dependency-blocked service has not yet acquired a task control
        // block, so its callable capture remains rooted by this registration.
        for capture in exec
            .service_callbacks
            .values()
            .map(|service| service.capture_root)
            .filter(|capture| !capture.is_null())
        {
            mark(capture);
        }
        for id in exec.registry.live_ids() {
            let tcb = exec.registry.get(id).expect("a live id resolves");
            if let Some(capture) = tcb.capture_root {
                mark(capture);
            }
            if let Some(exception) = tcb.cancel_cleanup_failure {
                mark(exception as *mut std::ffi::c_void);
            }
            if let Some(outcome) = &tcb.outcome {
                mark_task_outcome_root(outcome, mark);
            }
            for frame in tcb.roots.iter() {
                crate::collector::mark_frame_roots(frame, mark);
            }
        }
        exec.active_tasks
    })
}

/// A completed task can remain joinable while another task triggers a GC.
/// Keep pointer-shaped source results and structured-branch throwables rooted
/// until their outcome is consumed. The collector first checks exact allocation
/// membership, so scalar words and non-managed pointers are never dereferenced.
fn mark_task_outcome_root(outcome: &TaskOutcome, mark: &mut dyn FnMut(*mut std::ffi::c_void)) {
    match outcome {
        TaskOutcome::Value(value) => mark(*value as *mut std::ffi::c_void),
        TaskOutcome::Panicked(payload) => {
            if let Some(failure) = payload.downcast_ref::<BranchFailure>() {
                mark(failure.0 as *mut std::ffi::c_void);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Called from inside a running task body
// ---------------------------------------------------------------------------

/// Spawns `body` as a new task in the running executor. It starts as ready and
/// runs no later than the current task's next safe point.
pub fn spawn<F>(body: F) -> TaskId
where
    F: FnOnce() -> usize + Send + 'static,
{
    try_spawn(body).expect("executor task capacity exceeded")
}

/// Spawns a task whose result nobody takes, so that it is freed when it ends
/// instead of waiting for a join until the executor stops.
#[cfg(test)]
pub(crate) fn spawn_unjoined<F>(body: F) -> TaskId
where
    F: FnOnce() -> usize + Send + 'static,
{
    let task = spawn(body);
    with_exec(|exec| {
        exec.registry
            .get_mut(task)
            .expect("a task just spawned is registered")
            .result_consumed = true;
    });
    task
}

/// What the scheduling loop does between two tasks for a part of the runtime
/// that only some programs have.
static BETWEEN_TASKS: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Calls `work` between two tasks from now on. Only one part uses it.
pub(crate) fn do_between_tasks(work: fn()) {
    let _ = BETWEEN_TASKS.set(work);
}

/// Starts a task that nobody joins from the scheduling loop itself, for another
/// thread. Gives what [`request_external_cancel`] takes, or nothing when every
/// task is taken.
pub(crate) fn start_unjoined<F>(body: F) -> Option<(u64, TaskId)>
where
    F: FnOnce() -> usize + Send + 'static,
{
    let task = try_spawn(body).ok()?;
    with_exec(|exec| {
        exec.registry
            .get_mut(task)
            .expect("a task just spawned is registered")
            .result_consumed = true;
        Some((exec.id, task))
    })
}

/// Attempts task admission and reports capacity exhaustion explicitly.
pub fn try_spawn<F>(body: F) -> Result<TaskId, crate::task::TaskAdmissionError>
where
    F: FnOnce() -> usize + Send + 'static,
{
    try_spawn_with_capture_root(body, std::ptr::null_mut())
}

/// Opens a scope in the executor currently running this task.
pub fn scope_enter_current() -> ScopeId {
    with_exec(|exec| exec.scope_enter())
}

/// Opens a collect-all scope in the executor currently running this task.
pub fn scope_enter_collect_all_current() -> ScopeId {
    with_exec(|exec| exec.scope_enter_collect_all())
}

/// Registers a child branch with its lexical scope.
pub fn branch_register_current(scope: ScopeId, branch: TaskId) {
    with_exec(|exec| exec.branch_register(scope, branch));
}

/// Registers an ambient timer job with its lexical scope.
pub fn ambient_timer_register_current(scope: ScopeId, timer: TaskId) {
    with_exec(|exec| exec.ambient_timer_register(scope, timer));
}

/// Advances a scope close. `true` means every branch is terminal and cleanup
/// finished; lowering retries after suspension while it is `false`.
pub fn scope_exit_current(scope: ScopeId) -> bool {
    matches!(
        with_exec(|exec| exec.scope_exit(scope)),
        ScopeExit::Complete { .. }
    )
}

/// The unwind payload of a `concurrent` branch that ended on an unhandled Zirk
/// exception. The `usize` is the pending-exception object pointer, taken from
/// the thread slot by the branch thunk before it unwinds so a sibling running
/// next does not mistake it for its own failure.
pub struct BranchFailure(pub usize);

/// How many failures of handle-less branches are kept as suppressed before
/// their scope closes.
const SUPPRESSED_BEFORE_CLOSE: usize = 32;

/// One turn of the scope-close protocol. `None` means the scope is still
/// waiting on a branch; `Some(exception)` means it is done, carrying the
/// primary failure's exception pointer (as bits) to re-raise, or `None` inside
/// the `Some` when every branch finished normally.
pub fn scope_exit_poll(scope: ScopeId) -> Option<Option<usize>> {
    let (exit, branches) = with_exec(|exec| {
        let scope_state = exec
            .scopes
            .get(scope)
            .unwrap_or_else(|| fatal("unknown scope"));
        if scope_state.mode != ScopeMode::FailFast {
            fatal("fail-fast scope exit used with a collect-all scope");
        }
        exec.scope_exit_with_branches(scope)
    });
    match exit {
        ScopeExit::Pending => None,
        ScopeExit::Complete {
            primary_failure, ..
        } => Some(primary_failure.and_then(|primary| {
            let thrown = take_branch_failure(primary)?;
            for other in take_failures(&branches) {
                suppress(thrown, other);
            }
            Some(thrown)
        })),
    }
}

/// Takes what the branches that failed had thrown, in the order they were
/// started. A failure a `wait` already raised belongs to its waiter.
fn take_failures(branches: &[TaskId]) -> Vec<usize> {
    branches
        .iter()
        .copied()
        .filter(|&branch| {
            with_exec(|exec| {
                exec.registry
                    .get(branch)
                    .is_some_and(|tcb| !tcb.failure_delivered)
            })
        })
        .filter_map(take_branch_failure)
        .collect()
}

/// Attaches `other` to `thrown` as suppressed. Both are the exception objects
/// of failed branches or of the frame leaving their scope.
pub(crate) fn suppress(thrown: usize, other: usize) {
    // SAFETY: both are live Throwable objects, rooted by the outcome or the
    // frame that holds them.
    unsafe {
        crate::exceptions::zirk_rt_set_suppressed(
            thrown as *const std::ffi::c_void,
            other as *const std::ffi::c_void,
        );
    }
}

/// Closes a fail-fast scope whose owner is leaving it: cancels every branch,
/// waits for their cleanup and returns what those that failed had thrown, in
/// the order they were started.
pub(crate) fn scope_abandon_current(scope: ScopeId) -> Vec<usize> {
    loop {
        with_exec(|exec| {
            let state = exec
                .scopes
                .get(scope)
                .unwrap_or_else(|| fatal("unknown scope"));
            let branches = state.branches.clone();
            // A cleanup that throws while being cancelled is a failure too.
            for &branch in &branches {
                if let Some(tcb) = exec.registry.get_mut(branch)
                    && !tcb.state.is_terminal()
                {
                    tcb.promote_cancel_cleanup_failure = true;
                }
            }
            exec.request_scope_cancel(scope);
        });
        if let (ScopeExit::Complete { .. }, branches) =
            with_exec(|exec| exec.scope_exit_with_branches(scope))
        {
            return take_failures(&branches);
        }
        park_in_scope_exit(scope);
    }
}

/// Joins a collect-all scope without propagating child failures. Terminal
/// outcomes remain attached to their task handles for explicit collection.
pub fn scope_exit_collect_all_poll(scope: ScopeId) -> Option<()> {
    let caller_cancelled = current_task_cancel_requested();
    match with_exec(|exec| {
        let scope_state = exec
            .scopes
            .get(scope)
            .unwrap_or_else(|| fatal("unknown scope"));
        if scope_state.mode != ScopeMode::CollectAll {
            fatal("collect-all scope exit used with a fail-fast scope");
        }
        if caller_cancelled {
            exec.request_scope_cancel(scope);
        }
        exec.scope_exit(scope)
    }) {
        ScopeExit::Pending => None,
        ScopeExit::Complete { .. } => Some(()),
    }
}

/// Takes a terminal branch's [`BranchFailure`] payload, if that is how it
/// ended. Leaves any other outcome in place.
fn take_branch_failure(task: TaskId) -> Option<usize> {
    with_exec(|exec| {
        let tcb = exec.registry.get_mut(task)?;
        match tcb.outcome.take() {
            Some(TaskOutcome::Panicked(payload)) => match payload.downcast::<BranchFailure>() {
                Ok(failure) => Some(failure.0),
                Err(payload) => {
                    tcb.outcome = Some(TaskOutcome::Panicked(payload));
                    None
                }
            },
            other => {
                tcb.outcome = other;
                None
            }
        }
    })
}

/// Requests cancellation of a job idempotently.
pub fn cancel_current(branch: TaskId) {
    with_exec(|exec| exec.request_cancel(branch));
}

/// Opts a target into cleanup-failure promotion, then requests ordinary
/// cooperative cancellation. Stale or terminal task ids are ignored.
pub fn cancel_with_cleanup_failure_current(branch: TaskId) {
    with_exec(|exec| {
        if let Some(tcb) = exec.registry.get_mut(branch)
            && !tcb.state.is_terminal()
        {
            tcb.promote_cancel_cleanup_failure = true;
        }
        exec.request_cancel(branch);
    });
}

/// Captures a Throwable thrown from opted-in cancellation cleanup. `zirk_rt_throw`
/// calls this while the task's cancellation shield is active.
pub(crate) fn capture_cancel_cleanup_throw(exception: *const std::ffi::c_void) {
    if exception.is_null() {
        return;
    }
    let Some(me) = CURRENT_TASK.get() else { return };
    let exception = exception as usize;
    let prior = with_exec(|exec| {
        let tcb = exec.registry.get_mut(me)?;
        if !tcb.cancel_requested || !tcb.promote_cancel_cleanup_failure || tcb.shield_depth == 0 {
            return None;
        }
        match tcb.cancel_cleanup_failure {
            Some(first) => Some(first),
            None => {
                tcb.cancel_cleanup_failure = Some(exception);
                Some(0)
            }
        }
    });
    if let Some(prior) = prior.filter(|prior| *prior != 0) {
        // SAFETY: both values are non-null Throwable pointers provided by the
        // generated cleanup path; use the runtime's established chain rules.
        unsafe {
            crate::exceptions::zirk_rt_set_suppressed(
                prior as *const std::ffi::c_void,
                exception as *const std::ffi::c_void,
            );
        }
    }
}

/// Spawns generated code and roots its callable capture block for the task's
/// entire lifetime, including before the body installs compiler frame roots.
pub fn spawn_with_capture_root<F>(body: F, capture_root: *mut std::ffi::c_void) -> TaskId
where
    F: FnOnce() -> usize + Send + 'static,
{
    try_spawn_with_capture_root(body, capture_root).expect("executor task capacity exceeded")
}

/// Generated-code variant of [`try_spawn`] that roots its capture block.
pub fn try_spawn_with_capture_root<F>(
    body: F,
    capture_root: *mut std::ffi::c_void,
) -> Result<TaskId, crate::task::TaskAdmissionError>
where
    F: FnOnce() -> usize + Send + 'static,
{
    with_exec(|exec| {
        exec.ensure_task_capacity()?;
        let id = exec.registry.insert_with_capture_root(
            TaskContext::new(
                crate::context::DEFAULT_TASK_STACK_BYTES,
                move |_suspender| body(),
            ),
            (!capture_root.is_null()).then_some(capture_root),
        );
        exec.ready.push_back(id);
        exec.active_tasks += 1;
        // What an observer of the shutdown starts does not observe it, so it
        // is cancelled like every other task.
        let observer_started_it = exec.host_shutdown_signal.is_some()
            && CURRENT_TASK
                .get()
                .and_then(|parent| exec.registry.get(parent))
                .is_some_and(|tcb| tcb.observes_shutdown);
        if observer_started_it {
            exec.request_cancel(id);
        }
        Ok(id)
    })
}

/// Atomically reserves task and timer capacity before publishing an ambient
/// Timer.after/every callback to the executor.
pub fn try_spawn_timer_with_capture_root<F>(
    body: F,
    capture_root: *mut std::ffi::c_void,
    delay_nanos: i64,
) -> Result<TaskId, TimerTaskAdmissionError>
where
    F: FnOnce() -> usize + Send + 'static,
{
    if delay_nanos < 0 {
        return Err(TimerTaskAdmissionError::NegativeDuration);
    }
    with_exec(|exec| {
        exec.ensure_task_capacity()
            .map_err(|_| TimerTaskAdmissionError::TaskCapacity)?;
        exec.timers
            .reserve()
            .map_err(|_| TimerTaskAdmissionError::TimerCapacity)?;
        let id = exec.registry.insert_with_capture_root(
            TaskContext::new(
                crate::context::DEFAULT_TASK_STACK_BYTES,
                move |_suspender| body(),
            ),
            (!capture_root.is_null()).then_some(capture_root),
        );
        exec.registry
            .get_mut(id)
            .expect("new timer task is registered")
            .timer_reservation = true;
        exec.ready.push_back(id);
        exec.active_tasks += 1;
        Ok(id)
    })
}

/// Spawns short-lived background work under the executor's bounded app-level
/// supervisor. Admission is reserved before the task becomes runnable. The
/// returned task handle is runtime bookkeeping only; detached language code
/// does not receive a `Job<T>` that could accidentally be joined.
pub fn spawn_background<F>(body: F) -> Result<TaskId, AdmissionError>
where
    F: FnOnce() -> usize + Send + 'static,
{
    spawn_background_with_capture_root(body, std::ptr::null_mut())
}

/// Generated-code variant that keeps the callback's capture block rooted for
/// the complete task lifetime, including before its first stack frame exists.
pub fn spawn_background_with_capture_root<F>(
    body: F,
    capture_root: *mut std::ffi::c_void,
) -> Result<TaskId, AdmissionError>
where
    F: FnOnce() -> usize + Send + 'static,
{
    with_exec(|exec| exec.spawn_background(body, capture_root))
}

/// Registers a runtime-owned service callback. This Rust-only bridge remains
/// intentionally unavailable through the Zirk sema/IR/ABI surface.
pub fn register_service_current<F>(
    name: impl Into<String>,
    required: bool,
    dependencies: &[ServiceId],
    capture_root: *mut std::ffi::c_void,
    callback: F,
) -> Result<ServiceId, ServiceError>
where
    F: FnOnce(ServiceContext) -> usize + Send + 'static,
{
    with_exec(|exec| exec.register_service(name, required, dependencies, capture_root, callback))
}

/// Registers a source-equivalent service after every earlier required service
/// and schedules it as soon as its dependencies are ready.
pub fn register_service_with_prior_required_current<F>(
    name: impl Into<String>,
    required: bool,
    capture_root: *mut std::ffi::c_void,
    callback: F,
) -> Result<ServiceId, ServiceError>
where
    F: FnOnce(ServiceContext) -> usize + Send + 'static,
{
    with_exec(|exec| {
        let dependencies = exec
            .services
            .services()
            .into_iter()
            .filter_map(|(id, _, was_required, _)| was_required.then_some(id))
            .collect::<Vec<_>>();
        let id = exec.register_service(name, required, &dependencies, capture_root, callback)?;
        exec.start_services()?;
        Ok(id)
    })
}

/// Starts registered runtime services in registration order whenever their
/// dependencies are ready.
pub fn start_services_current() -> Result<(), ServiceError> {
    with_exec(Executor::start_services)
}

pub fn shutdown_services_current() -> Result<(), ServiceError> {
    with_exec(|exec| {
        if CURRENT_TASK.get() != exec.root {
            return Err(ServiceError::WrongExecutorTask);
        }
        let order = exec.services.request_shutdown()?;
        exec.service_drain = order.into();
        exec.discard_stopped_service_callbacks();
        exec.cancel_next_service();
        Ok(())
    })
}

pub fn service_failed_current() -> Result<(), ServiceError> {
    let task = CURRENT_TASK.get().ok_or(ServiceError::WrongExecutorTask)?;
    with_exec(|exec| exec.service_failed(task))
}

/// Why the service callback that just returned should not have: `0` when the
/// application is stopping it, `1` before `ready()`, `2` after.
pub(crate) fn service_returned_current() -> i32 {
    let Some(task) = CURRENT_TASK.get() else {
        return 0;
    };
    with_exec(|exec| {
        let Some(&id) = exec.service_tasks.get(&task) else {
            return 0;
        };
        let stopping = exec
            .registry
            .get(task)
            .is_some_and(|tcb| tcb.cancel_requested);
        if stopping {
            return 0;
        }
        match exec.services.service_state(id) {
            Ok(ServiceState::Starting) => 1,
            Ok(ServiceState::Ready) => 2,
            _ => 0,
        }
    })
}

/// An exception that cancellation takes precedence over. A service that is
/// being stopped has nobody else to take it.
pub(crate) fn offer_pending_exception_current() {
    let exception = crate::exceptions::pending_exception();
    let Some(task) = CURRENT_TASK.get() else {
        return;
    };
    with_exec(|exec| {
        if let Some(&id) = exec.service_tasks.get(&task) {
            exec.report_service_failure(id, exception as usize);
        }
    });
}

pub(crate) fn service_ready_current(id: ServiceId) -> Result<ServiceState, ServiceError> {
    with_exec(|exec| exec.service_ready(id))
}

/// Snapshot supervisor diagnostics from the currently running executor.
pub fn background_diagnostics_current() -> Vec<BackgroundDiagnostic> {
    with_exec(|exec| exec.background_diagnostics())
}

/// Yields the current task: it returns to the back of the ready queue and the
/// executor runs everyone else first.
pub fn yield_now() {
    suspend_current(WaitReason::Yielded);
}

/// Suspends the owner of `scope` until its close can advance: every branch
/// ended, one failed in a fail-fast scope, or the owner was cancelled. Call it
/// only after the close reported that it is pending.
pub(crate) fn park_in_scope_exit(scope: ScopeId) {
    let me = current_task();
    with_exec(|exec| {
        exec.scopes
            .get_mut(scope)
            .unwrap_or_else(|| fatal("unknown scope"))
            .closing = Some(me);
    });
    suspend_current(WaitReason::ScopeExit);
}

/// Suspends the current branch inside a `parallel` region: it has submitted the
/// region's chunks to the worker pool, and yields the executor thread so other
/// I/O branches keep running (`ADR-019` D1). The branch wakes when `remaining`
/// reaches zero — a worker decrements it as each chunk joins and calls
/// [`notify_pool_event`] on the last one.
pub fn block_current_on_region(remaining: std::sync::Arc<AtomicUsize>) {
    let me = CURRENT_TASK
        .get()
        .expect("a parallel region runs inside a task body");
    if remaining.load(Ordering::SeqCst) == 0 {
        return;
    }
    with_exec(|exec| exec.parallel_regions.push((remaining, me)));
    suspend_current(WaitReason::Parallel);
}

/// Suspends the current task until at least `delay_nanos` from now, letting the
/// executor run other tasks meanwhile. A negative delay is a fatal error.
/// (This is the timer safe point `await ... timeout` and `select { after ... }`
/// will build on.)
pub fn sleep(delay_nanos: i64) {
    match try_sleep(delay_nanos) {
        Ok(()) => {}
        Err(crate::timer::TimerError::NegativeDuration) => fatal("sleep with a negative duration"),
        Err(crate::timer::TimerError::CapacityExceeded) => {
            fatal("executor timer capacity exceeded in an internal sleep")
        }
    }
}

/// Sets the currently executing program's background shutdown grace in
/// nanoseconds. Returns false for negative values.
pub fn set_background_shutdown_grace(delay_nanos: i64) -> bool {
    let Ok(nanos) = u64::try_from(delay_nanos) else {
        return false;
    };
    let updated = Executor::set_current_background_shutdown_grace(Duration::from_nanos(nanos));
    if updated {
        crate::host_signal::set_shutdown_grace_nanos(nanos);
    }
    updated
}

pub(crate) fn set_current_managed_background_error_handler(handler: ManagedBackgroundErrorHandler) {
    Executor::set_current_managed_background_error_handler(handler);
}

pub(crate) fn report_current_background_handler_failure(throwable: usize) {
    Executor::report_current_background_handler_failure(throwable);
}

/// Attempts to suspend the current task until a monotonic deadline. Capacity
/// exhaustion is returned before the task is parked.
pub fn try_sleep(delay_nanos: i64) -> Result<(), crate::timer::TimerError> {
    let me = task_on_this_thread();
    // Do not park a task whose cancellation has already been requested. The
    // generated caller observes the cancellation predicate after this call.
    // Cleanup shields defer delivery, but must not make cleanup block on a
    // timer after the owning task was cancelled.
    if current_task_cancel_requested() {
        return Ok(());
    }
    let timer = with_exec(|exec| {
        let reserved = exec
            .registry
            .get(me)
            .is_some_and(|task| task.timer_reservation);
        if reserved {
            exec.timers.arm_reserved(delay_nanos, me.to_bits())
        } else {
            exec.timers.try_arm(delay_nanos, me.to_bits())
        }
    })?;
    suspend_current(WaitReason::Timer(timer.to_bits()));
    Ok(())
}

/// A server that runs in the current executor, until it is dropped.
pub(crate) struct RunningServer {
    executor: u64,
    id: u64,
}

impl RunningServer {
    /// A shutdown signal sets `stop`, and cancels the tasks of the program only
    /// once the server has ended or the shutdown bound runs out.
    pub(crate) fn new(stop: tokio::sync::watch::Sender<bool>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        with_exec(|exec| {
            if exec.host_shutdown_signal.is_some() {
                stop.send_replace(true);
            }
            exec.servers.push((id, stop));
            Self {
                executor: exec.id,
                id,
            }
        })
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        // The executor itself may be what ends.
        if EXEC.get().is_null() {
            return;
        }
        with_exec(|exec| {
            if exec.id != self.executor {
                return;
            }
            exec.servers.retain(|(id, _)| *id != self.id);
            if exec.servers.is_empty() && exec.host_shutdown_signal.is_some() {
                exec.cancel_for_shutdown();
            }
        });
    }
}

/// How long the work that is finishing may go on after a shutdown signal.
/// `None` without a signal.
pub(crate) fn shutdown_time_left() -> Option<Duration> {
    with_exec(|exec| exec.shutdown_time_left())
}

/// Waits for the shutdown signal, holding off the cancellation it brings until
/// the task calls [`release_shutdown_signal`]. `None` when the task is already
/// being cancelled, or is outside the executor.
pub(crate) fn wait_shutdown_signal() -> Option<i32> {
    let me = CURRENT_TASK.get()?;
    loop {
        if current_task_cancel_requested() {
            release_shutdown_signal();
            return None;
        }
        let signal = with_exec(|exec| {
            exec.registry
                .get_mut(me)
                .expect("the current task")
                .observes_shutdown = true;
            if exec.host_shutdown_signal.is_none() {
                exec.signal_waiters.push(me);
            }
            exec.host_shutdown_signal
        });
        if signal.is_some() {
            return signal;
        }
        suspend_current(WaitReason::Signal);
        with_exec(|exec| exec.signal_waiters.retain(|waiter| *waiter != me));
    }
}

/// The task left its loop over the shutdown events, or asked for the next one.
pub(crate) fn release_shutdown_signal() {
    let Some(me) = CURRENT_TASK.get() else { return };
    with_exec(|exec| exec.release_shutdown_observer(me));
}

/// Compatibility safe point. Cancellation is observed as state by generated
/// cleanup code and delivered when a task returns; it must not unwind through
/// language frames, since that would skip `finally` and resource cleanup.
pub fn check_cancelled() {
    let _ = current_task_is_cancelled();
}

/// How many tasks of the process have a cancellation request and have not
/// ended. Generated code asks about its own task only while this is not zero.
/// 32 bits, which every target reads atomically without a library call.
#[unsafe(no_mangle)]
pub static ZIRK_RT_CANCEL_REQUESTED: AtomicU32 = AtomicU32::new(0);

/// One task counted by [`ZIRK_RT_CANCEL_REQUESTED`].
#[derive(Debug)]
pub(crate) struct PendingCancel(());

impl PendingCancel {
    fn new() -> Self {
        ZIRK_RT_CANCEL_REQUESTED.fetch_add(1, Ordering::Release);
        Self(())
    }
}

impl Drop for PendingCancel {
    fn drop(&mut self) {
        ZIRK_RT_CANCEL_REQUESTED.fetch_sub(1, Ordering::Release);
    }
}

/// Whether the currently running task has a deliverable cancellation request.
/// This is a side-effect-free query for generated cleanup code; it does not
/// deliver cancellation or mutate task state.
pub(crate) fn current_task_is_cancelled() -> bool {
    let Some(me) = CURRENT_TASK.get() else {
        return false;
    };
    with_exec(|exec| {
        exec.registry
            .get(me)
            .is_some_and(|tcb| tcb.cancel_requested && tcb.shield_depth == 0)
    })
}

/// Whether the active task has any cancellation request, ignoring cleanup
/// shields. Blocking runtime operations use this to return promptly during
/// cleanup; generated code checks the shielded query before delivering it.
pub(crate) fn current_task_cancel_requested() -> bool {
    let Some(me) = CURRENT_TASK.get() else {
        return false;
    };
    with_exec(|exec| {
        exec.registry
            .get(me)
            .is_some_and(|tcb| tcb.cancel_requested)
    })
}

/// Whether the current OS thread is presently executing one of this
/// executor's cooperative task stacks.
pub(crate) fn in_executor_task() -> bool {
    CURRENT_TASK.get().is_some()
}

/// Temporarily defers delivery while cancellation cleanup runs. Calls outside
/// an executor task are harmless, allowing generated cleanup helpers to share
/// the same runtime ABI in synchronous contexts.
pub(crate) fn enter_cancellation_shield() {
    let Some(me) = CURRENT_TASK.get() else { return };
    with_exec(|exec| {
        let tcb = exec.registry.get_mut(me).expect("the current task");
        tcb.shield_depth = tcb
            .shield_depth
            .checked_add(1)
            .expect("cancellation shield nesting overflow");
    });
}

/// Leaves one temporary cleanup shield. Unbalanced exits are runtime bugs.
pub(crate) fn exit_cancellation_shield() {
    let Some(me) = CURRENT_TASK.get() else { return };
    with_exec(|exec| {
        let tcb = exec.registry.get_mut(me).expect("the current task");
        tcb.shield_depth = tcb
            .shield_depth
            .checked_sub(1)
            .expect("unbalanced cancellation shield exit");
    });
}

/// Runs bounded, non-suspending cleanup while deferring cancellation delivery.
///
/// The compiler must reject suspension effects in `cleanup`; this runtime
/// helper only guarantees that the shield depth is restored if the closure
/// returns or unwinds. Blocking runtime operations continue to observe the raw
/// cancellation request, so this does not make waits cancellation-proof.
pub(crate) fn with_cancellation_shield<R>(cleanup: impl FnOnce() -> R) -> R {
    enter_cancellation_shield();
    let _guard = CancellationShieldGuard;
    cleanup()
}

struct CancellationShieldGuard;

impl Drop for CancellationShieldGuard {
    fn drop(&mut self) {
        exit_cancellation_shield();
    }
}

/// Identifies the branch currently executing a runtime operation.
pub(crate) fn current_task() -> TaskId {
    task_on_this_thread()
}

/// The running task, or `None` on a thread that is not inside one.
pub(crate) fn try_current_task() -> Option<TaskId> {
    CURRENT_TASK.get()
}

/// Wakes a task parked by a channel operation. Stale task ids are harmless:
/// registries validate generations before changing a slot.
pub(crate) fn wake_task(task: TaskId) {
    with_exec(|exec| exec.make_ready(task));
}

/// Whether a parked task was cancelled. Channel waiter queues use this to skip
/// an entry whose owner was made ready to observe cancellation.
pub(crate) fn task_cancel_requested(task: TaskId) -> bool {
    with_exec(|exec| {
        exec.registry
            .get(task)
            .is_some_and(|tcb| tcb.cancel_requested)
    })
}

/// Whether a task has completed and can be joined without suspending. This is
/// used by bounded server drains to request cooperative cancellation when the
/// grace period expires, while still waiting for the task's cleanup points.
pub(crate) fn task_is_terminal(task: TaskId) -> bool {
    with_exec(|exec| {
        exec.registry
            .get(task)
            .is_none_or(|tcb| tcb.state.is_terminal())
    })
}

/// Records `reason` on the current task and suspends it. The executor decides
/// (from `reason`) whether to re-enqueue it or leave it parked.
pub fn suspend_current(reason: WaitReason) {
    let me = task_on_this_thread();
    with_exec(|exec| {
        let tcb = exec.registry.get_mut(me).expect("the current task");
        tcb.wait = reason;
        tcb.state = TaskState::Suspended;
        exec.count_parked(reason, true);
    });
    // Control leaves the task here; no executor borrow is held.
    context::suspend_current();
}

/// Consumes the result of `target` exactly once, blocking the current task
/// until `target` is terminal. A second `await` of the same task, or an
/// `await` of a task that is already gone, is a fatal error.
pub fn await_task(target: TaskId) -> usize {
    await_task_outcome(target).unwrap_or_else(|thrown| std::panic::panic_any(BranchFailure(thrown)))
}

/// [`await_task`] for a caller that can raise what the task threw: `Err`
/// carries the pointer to the exception that ended it.
pub(crate) fn await_task_outcome(target: TaskId) -> Result<usize, usize> {
    let me = task_on_this_thread();
    assert_ne!(Some(target), Some(me), "a task cannot await itself");

    let ready_now = with_exec(|exec| match exec.registry.get_mut(target) {
        None => fatal("await of a task that no longer exists"),
        Some(tcb) if tcb.state.is_terminal() => {
            if tcb.result_consumed {
                fatal("task result awaited more than once");
            }
            true
        }
        Some(tcb) => {
            if tcb.waiter.is_some() {
                fatal("task result awaited more than once");
            }
            tcb.waiter = Some(me);
            false
        }
    });

    if !ready_now {
        suspend_current(WaitReason::AwaitingTask(target));
    }

    with_exec(|exec| {
        let tcb = exec
            .registry
            .get_mut(target)
            .expect("an awaited task is kept alive until its result is taken");
        let outcome = tcb
            .outcome
            .take()
            .expect("a terminal task always has an outcome");
        exec.consume(target);
        match outcome {
            TaskOutcome::Value(value) => Ok(value),
            TaskOutcome::Panicked(payload) => match payload.downcast::<BranchFailure>() {
                Ok(failure) => Err(failure.0),
                Err(payload) => std::panic::resume_unwind(payload),
            },
        }
    })
}

/// Records that a `wait` raised what `target` threw.
pub(crate) fn mark_failure_delivered(target: TaskId) {
    with_exec(|exec| {
        if let Some(tcb) = exec.registry.get_mut(target) {
            tcb.failure_delivered = true;
        }
    });
}

/// Waits, on behalf of the owner of `scope`, for the branch `target` to end
/// without taking its result. Returns `true` when the owner has to close the
/// scope instead of going on: a branch of it failed, or the owner was
/// cancelled.
pub(crate) fn join_branch_current(scope: ScopeId, target: TaskId) -> bool {
    let me = current_task();
    loop {
        let close = with_exec(|exec| {
            let state = exec
                .scopes
                .get(scope)
                .unwrap_or_else(|| fatal("unknown scope"));
            let failed = state.branches.iter().any(|branch| {
                exec.registry
                    .get(*branch)
                    .is_some_and(|tcb| tcb.state == TaskState::Failed && !tcb.failure_delivered)
            });
            // The check after the block asks the same: under a cleanup
            // shield the cancellation is not delivered, so the owner waits.
            let cancelled = exec
                .registry
                .get(me)
                .is_some_and(|tcb| tcb.cancel_requested && tcb.shield_depth == 0);
            if failed || cancelled {
                return Some(true);
            }
            let tcb = exec
                .registry
                .get_mut(target)
                .unwrap_or_else(|| fatal("await of a task that no longer exists"));
            if tcb.state.is_terminal() {
                return Some(false);
            }
            // The end of the awaited branch wakes its waiter; the failure of
            // any other wakes the owner of the scope.
            tcb.waiter = Some(me);
            if let Some(state) = exec.scopes.get_mut(scope) {
                state.closing = Some(me);
            }
            None
        });
        if let Some(close) = close {
            return close;
        }
        suspend_current(WaitReason::ScopeExit);
        with_exec(|exec| {
            if let Some(state) = exec.scopes.get_mut(scope) {
                state.closing = None;
            }
            if let Some(tcb) = exec.registry.get_mut(target)
                && tcb.waiter == Some(me)
            {
                tcb.waiter = None;
            }
        });
    }
}

/// Transfers a terminal Zirk task outcome into caller-owned, already-rooted
/// output slots. Native panic payloads are executor failures and are never
/// translated into language-level rejections.
pub(crate) fn job_outcome_take_current(
    target: TaskId,
    value_out: *mut *mut std::ffi::c_void,
    throwable_out: *mut *mut std::ffi::c_void,
) -> crate::task::JobOutcomeStatus {
    if !in_task_context() {
        outside_task();
    }
    let me = task_on_this_thread();
    if value_out.is_null()
        || throwable_out.is_null()
        || value_out == throwable_out
        || !(value_out as usize).is_multiple_of(std::mem::align_of::<*mut std::ffi::c_void>())
        || !(throwable_out as usize).is_multiple_of(std::mem::align_of::<*mut std::ffi::c_void>())
    {
        fatal("job outcome take received invalid output slots");
    }

    with_exec(|exec| {
        let caller = exec
            .registry
            .get(me)
            .expect("the current task remains registered");
        let mut value_rooted = false;
        let mut throwable_rooted = false;
        for frame in caller.roots.iter() {
            for root_slot in frame.slots() {
                value_rooted |= root_slot == value_out.cast();
                throwable_rooted |= root_slot == throwable_out.cast();
            }
        }
        if !value_rooted || !throwable_rooted {
            fatal("job outcome take output slots are not registered GC roots");
        }

        if target == me {
            fatal("job outcome take cannot consume the current task");
        }
        let Some(tcb) = exec.registry.get_mut(target) else {
            fatal("job outcome take received a task ID that is not live");
        };
        if !tcb.state.is_terminal() {
            fatal("job outcome take requires a terminal task");
        }
        if tcb.result_consumed || tcb.waiter.is_some() {
            fatal("job outcome take received an already-consumed task");
        }

        let (status, value, throwable) = match (tcb.state, tcb.outcome.as_ref()) {
            (TaskState::Completed, Some(TaskOutcome::Value(value))) => (
                crate::task::JobOutcomeStatus::Fulfilled,
                *value as *mut std::ffi::c_void,
                std::ptr::null_mut(),
            ),
            (TaskState::Failed, Some(TaskOutcome::Panicked(payload))) => {
                if let Some(failure) = payload.downcast_ref::<BranchFailure>() {
                    if failure.0 == 0 {
                        fatal("job outcome take encountered a rejection without a Throwable");
                    }
                    (
                        crate::task::JobOutcomeStatus::Rejected,
                        std::ptr::null_mut(),
                        failure.0 as *mut std::ffi::c_void,
                    )
                } else {
                    fatal("job outcome take encountered an internal native panic");
                }
            }
            (TaskState::Cancelled, Some(TaskOutcome::Panicked(payload)))
                if payload.is::<Cancelled>() =>
            {
                (
                    crate::task::JobOutcomeStatus::Cancelled,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            }
            _ => fatal("job outcome take found an inconsistent terminal task outcome"),
        };

        // The caller's two slots were verified as roots above. Publish the
        // transferred pointer before dropping the TCB outcome that rooted it.
        unsafe {
            *value_out = value;
            *throwable_out = throwable;
        }
        tcb.outcome.take();
        exec.consume(target);
        status
    })
}

/// Waits cooperatively for `target` and transfers its outcome into the caller's
/// already-rooted output slots. Caller cancellation returns a distinct status
/// and leaves the target unconsumed.
pub(crate) fn job_outcome_wait_take_current(
    target: TaskId,
    value_out: *mut *mut std::ffi::c_void,
    throwable_out: *mut *mut std::ffi::c_void,
) -> crate::task::JobOutcomeStatus {
    let me = task_on_this_thread();
    if !in_task_context() {
        outside_task();
    }

    // Validate and claim the result before parking. This prevents another
    // waiter from consuming it while this caller's stack is suspended.
    let ready_now = with_exec(|exec| {
        let caller = exec
            .registry
            .get(me)
            .expect("the current task remains registered");
        let (mut value_rooted, mut throwable_rooted) = (false, false);
        for frame in caller.roots.iter() {
            for slot in frame.slots() {
                value_rooted |= slot == value_out.cast();
                throwable_rooted |= slot == throwable_out.cast();
            }
        }
        let cancelled = caller.cancel_requested;
        // The consuming operation validates both slots independently. Here
        // reject malformed pointers before any possible suspension as well.
        if value_out.is_null()
            || throwable_out.is_null()
            || value_out == throwable_out
            || !(value_out as usize).is_multiple_of(std::mem::align_of::<*mut std::ffi::c_void>())
            || !(throwable_out as usize)
                .is_multiple_of(std::mem::align_of::<*mut std::ffi::c_void>())
            || !value_rooted
            || !throwable_rooted
        {
            fatal("job outcome wait received invalid or unrooted output slots");
        }
        // The slots are precise roots, so clear any previous contents before
        // returning for caller cancellation or entering a suspension point.
        unsafe {
            *value_out = std::ptr::null_mut();
            *throwable_out = std::ptr::null_mut();
        }
        if target == me {
            fatal("job outcome wait cannot consume the current task");
        }
        if cancelled {
            return None;
        }
        let Some(tcb) = exec.registry.get_mut(target) else {
            fatal("job outcome wait received a task ID that is not live");
        };
        if tcb.result_consumed || tcb.waiter.is_some() {
            fatal("job outcome wait received an already-consumed task");
        }
        if tcb.state.is_terminal() {
            Some(true)
        } else {
            tcb.waiter = Some(me);
            Some(false)
        }
    });

    let Some(ready_now) = ready_now else {
        return crate::task::JobOutcomeStatus::CallerCancelled;
    };
    if !ready_now {
        suspend_current(WaitReason::AwaitingTask(target));
        let cancelled = current_task_cancel_requested();
        if cancelled {
            with_exec(|exec| {
                if let Some(tcb) = exec.registry.get_mut(target)
                    && tcb.waiter == Some(me)
                {
                    tcb.waiter = None;
                }
            });
            return crate::task::JobOutcomeStatus::CallerCancelled;
        }
    }

    // Completion removes the reservation before waking this caller. The
    // immediate-ready path has no reservation to clear.
    job_outcome_take_current(target, value_out, throwable_out)
}

/// Waits for and consumes the earliest-completing unconsumed child in a
/// collect-all scope. The child's registration ordinal is returned so a
/// bounded dynamic combinator can place its payload into input-order storage.
/// Caller cancellation leaves every child result unconsumed.
pub(crate) fn scope_outcome_wait_take_current(
    scope: ScopeId,
    ordinal_out: *mut u64,
    value_out: *mut *mut std::ffi::c_void,
    throwable_out: *mut *mut std::ffi::c_void,
) -> crate::task::ScopeOutcomeStatus {
    use crate::task::ScopeOutcomeStatus as Status;

    if !in_task_context() {
        outside_task();
    }
    let me = task_on_this_thread();
    enum Selection {
        Pending(Vec<TaskId>),
        Ready(usize, TaskId),
        CallerCancelled,
        Drained,
    }

    fn overlaps(left: usize, left_size: usize, right: usize, right_size: usize) -> bool {
        let Some(left_end) = left.checked_add(left_size) else {
            return true;
        };
        let Some(right_end) = right.checked_add(right_size) else {
            return true;
        };
        left < right_end && right < left_end
    }

    loop {
        let selection = with_exec(|exec| {
            let scope_tcb = exec
                .scopes
                .get(scope)
                .unwrap_or_else(|| fatal("scope outcome wait received an unknown scope"));
            if scope_tcb.mode != ScopeMode::CollectAll {
                fatal("scope outcome wait requires a collect-all scope");
            }
            if scope_tcb.branches.len() > 256 {
                fatal("scope outcome wait exceeds the 256-child safety bound");
            }

            if ordinal_out.is_null()
                || value_out.is_null()
                || throwable_out.is_null()
                || value_out == throwable_out
                || ordinal_out.cast::<std::ffi::c_void>() == value_out.cast()
                || ordinal_out.cast::<std::ffi::c_void>() == throwable_out.cast()
                || !(ordinal_out as usize).is_multiple_of(std::mem::align_of::<u64>())
                || !(value_out as usize)
                    .is_multiple_of(std::mem::align_of::<*mut std::ffi::c_void>())
                || !(throwable_out as usize)
                    .is_multiple_of(std::mem::align_of::<*mut std::ffi::c_void>())
                || overlaps(
                    ordinal_out as usize,
                    std::mem::size_of::<u64>(),
                    value_out as usize,
                    std::mem::size_of::<*mut std::ffi::c_void>(),
                )
                || overlaps(
                    ordinal_out as usize,
                    std::mem::size_of::<u64>(),
                    throwable_out as usize,
                    std::mem::size_of::<*mut std::ffi::c_void>(),
                )
            {
                fatal("scope outcome wait received invalid output slots");
            }

            let caller = exec
                .registry
                .get(me)
                .expect("the current task remains registered");
            let (mut value_rooted, mut throwable_rooted) = (false, false);
            for frame in caller.roots.iter() {
                for slot in frame.slots() {
                    value_rooted |= slot == value_out.cast();
                    throwable_rooted |= slot == throwable_out.cast();
                }
            }
            if !value_rooted || !throwable_rooted {
                fatal("scope outcome wait output slots are not registered GC roots");
            }
            // Clear old contents before any possible suspension. Both slots
            // are precise roots for the entire operation.
            unsafe {
                *value_out = std::ptr::null_mut();
                *throwable_out = std::ptr::null_mut();
            }
            if caller.cancel_requested {
                return Selection::CallerCancelled;
            }

            let branches = &scope_tcb.branches;
            let mut best: Option<(usize, TaskId, u64)> = None;
            let mut pending = Vec::new();
            for (ordinal, target) in branches.iter().copied().enumerate() {
                let Some(tcb) = exec.registry.get(target) else {
                    // A missing child can only have been reclaimed after its
                    // result was consumed; scope records retain registration
                    // order until scope close.
                    continue;
                };
                if tcb.parent != Some(scope) {
                    fatal("scope outcome wait found a child owned by another scope");
                }
                if tcb.result_consumed {
                    continue;
                }
                if tcb.waiter.is_some() {
                    fatal("scope outcome wait found a child already claimed by another waiter");
                }
                if tcb.state.is_terminal() {
                    let sequence = tcb.completion_sequence.unwrap_or_else(|| {
                        fatal("terminal scope child has no completion sequence")
                    });
                    if best.is_none_or(|(_, _, earliest)| sequence < earliest) {
                        best = Some((ordinal, target, sequence));
                    }
                } else {
                    pending.push(target);
                }
            }
            if let Some((ordinal, target, _)) = best {
                return Selection::Ready(ordinal, target);
            }
            if pending.is_empty() {
                Selection::Drained
            } else {
                Selection::Pending(pending)
            }
        });

        match selection {
            Selection::CallerCancelled => return Status::CallerCancelled,
            Selection::Drained => {
                unsafe { *ordinal_out = u64::MAX };
                return Status::Drained;
            }
            Selection::Pending(targets) => {
                wait_any_current(&targets);
                // Recheck cancellation under the executor lock before taking
                // a result, matching job_outcome_wait_take's precedence.
                if current_task_cancel_requested() {
                    return Status::CallerCancelled;
                }
            }
            Selection::Ready(ordinal, target) => {
                let taken = with_exec(|exec| {
                    let caller = exec
                        .registry
                        .get(me)
                        .expect("the current task remains registered");
                    if caller.cancel_requested {
                        return Some(Status::CallerCancelled);
                    }
                    let Some(tcb) = exec.registry.get_mut(target) else {
                        // Another collector may have consumed and reclaimed
                        // this child after selection released the executor
                        // lock. Restart the scan and select the next result.
                        return None;
                    };
                    if tcb.result_consumed {
                        return None;
                    }
                    if !tcb.state.is_terminal() || tcb.waiter.is_some() {
                        fatal("selected scope child changed before outcome transfer");
                    }
                    let (status, value, throwable) = match (tcb.state, tcb.outcome.as_ref()) {
                        (TaskState::Completed, Some(TaskOutcome::Value(value))) => (
                            Status::Fulfilled,
                            *value as *mut std::ffi::c_void,
                            std::ptr::null_mut(),
                        ),
                        (TaskState::Failed, Some(TaskOutcome::Panicked(payload))) => {
                            let Some(failure) = payload.downcast_ref::<BranchFailure>() else {
                                fatal("scope outcome wait encountered an internal native panic");
                            };
                            if failure.0 == 0 {
                                fatal("scope outcome wait encountered a null Throwable");
                            }
                            (
                                Status::Rejected,
                                std::ptr::null_mut(),
                                failure.0 as *mut std::ffi::c_void,
                            )
                        }
                        (TaskState::Cancelled, Some(TaskOutcome::Panicked(payload)))
                            if payload.is::<Cancelled>() =>
                        {
                            (
                                Status::Cancelled,
                                std::ptr::null_mut(),
                                std::ptr::null_mut(),
                            )
                        }
                        _ => fatal("scope outcome wait found an inconsistent child outcome"),
                    };
                    // The destination roots were checked before selection.
                    // Publish before dropping the TCB's source root.
                    unsafe {
                        *ordinal_out = ordinal as u64;
                        *value_out = value;
                        *throwable_out = throwable;
                    }
                    tcb.outcome.take();
                    exec.consume(target);
                    Some(status)
                });
                let Some(status) = taken else {
                    continue;
                };
                if status == Status::CallerCancelled {
                    return status;
                }
                return status;
            }
        }
    }
}

/// Requests cancellation of every branch in a live structured scope.
pub fn scope_cancel_current(scope: ScopeId) {
    with_exec(|exec| exec.request_scope_cancel(scope));
}

/// Counts executor-owned task and `AwaitingAny` registrations for runtime
/// churn regressions. Channel and timer registrations are owned by their
/// respective services and are intentionally outside this test-only count.
#[cfg(test)]
pub(crate) fn waiter_registration_count_for_test() -> usize {
    with_exec(|exec| exec.waiter_registration_count())
}

/// Counts live task control blocks for combinator churn regressions.
#[cfg(test)]
pub(crate) fn task_count_for_test() -> usize {
    with_exec(|exec| exec.task_count())
}

/// Counts timers owned by the current executor for combinator cleanup tests.
#[cfg(test)]
pub(crate) fn timer_registration_count_for_test() -> usize {
    with_exec(|exec| exec.timers.active_registrations())
}

/// Whether the calling thread is currently running a task body on the
/// cooperative executor — false on a `parallel` worker thread and during
/// bootstrap. [`crate::pool`] uses it to decide whether a `parallel` region
/// can block cooperatively (executor thread) or must run inline (worker
/// thread, for a nested region).
pub fn in_task_context() -> bool {
    CURRENT_TASK.get().is_some()
}

/// How many tasks the running executor keeps, finished ones included.
#[cfg(test)]
pub(crate) fn registered_tasks() -> usize {
    with_exec(|exec| exec.registry.live_ids().count())
}

/// Whether `target` has reached a terminal state. Safe to call on a stale id
/// (returns `false`).
pub fn is_done(target: TaskId) -> bool {
    with_exec(|exec| {
        // A record is only freed after its task ended.
        exec.registry
            .get(target)
            .is_none_or(|tcb| tcb.state.is_terminal())
    })
}

/// Drops the handle of `task`: see [`Executor::job_discard`].
pub(crate) fn job_discard_current(task: TaskId) {
    with_exec(|exec| exec.job_discard(task));
}

/// Waits cooperatively until at least one target completes. Targets remain
/// registered by their outstanding join handles, so callers can inspect the
/// serialized completion order after waking.
pub(crate) fn wait_any_current(targets: &[TaskId]) {
    if !in_task_context() {
        outside_task();
    }
    assert!(!targets.is_empty(), "wait_any requires at least one target");
    let me = task_on_this_thread();
    let ready_now = with_exec(|exec| {
        if exec
            .registry
            .get(me)
            .is_some_and(|tcb| tcb.cancel_requested && tcb.shield_depth == 0)
        {
            return true;
        }
        if targets.iter().any(|target| {
            exec.registry
                .get(*target)
                .is_some_and(|tcb| tcb.state.is_terminal())
        }) {
            return true;
        }
        exec.remove_any_waiter(me);
        for target in targets {
            exec.any_waiters.entry(*target).or_default().push(me);
        }
        let tcb = exec
            .registry
            .get_mut(me)
            .expect("current task is registered");
        tcb.wait = WaitReason::AwaitingAny;
        tcb.state = TaskState::Suspended;
        false
    });
    if !ready_now {
        suspend_current(WaitReason::AwaitingAny);
    }
}

/// Validates every `JobWaitAny` target before registering a waiter. Unlike
/// ordinary stale internal wakeups, invalid handles at this ABI boundary are
/// programming errors: returning from this check guarantees the subsequent
/// wait has at least one live, independently joinable target.
pub(crate) fn validate_wait_any_current(targets: &[TaskId]) {
    if !in_task_context() {
        outside_task();
    }
    let me = task_on_this_thread();
    with_exec(|exec| {
        for (index, target) in targets.iter().copied().enumerate() {
            if target == me {
                fatal("wait-any cannot wait on the current task");
            }
            if targets[..index].contains(&target) {
                fatal("wait-any received duplicate task IDs");
            }
            let Some(tcb) = exec.registry.get(target) else {
                fatal("wait-any received a task ID that is not live");
            };
            if tcb.result_consumed || tcb.waiter.is_some() {
                fatal("wait-any received a task whose result is already awaited");
            }
        }
    });
}

pub(crate) fn completion_sequence(target: TaskId) -> Option<u64> {
    with_exec(|exec| {
        exec.registry
            .get(target)
            .and_then(|tcb| tcb.completion_sequence)
    })
}

/// Chooses the earliest terminal completion and uses its input position as a
/// deterministic fallback when completion sequences tie.
pub(crate) fn select_first_completion_index(
    completions: impl IntoIterator<Item = (usize, u64)>,
) -> Option<usize> {
    completions
        .into_iter()
        .min_by_key(|&(index, sequence)| (sequence, index))
        .map(|(index, _)| index)
}

pub(crate) fn task_was_cancelled(target: TaskId) -> bool {
    with_exec(|exec| {
        exec.registry
            .get(target)
            .is_some_and(|tcb| tcb.state == TaskState::Cancelled)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_waiter_registry_is_bounded_and_deduplicates_registration() {
        let mut waiters = NetworkWaiters::default();
        let first = (7, TaskId::from_bits(1));
        let second = (7, TaskId::from_bits(2));
        assert_eq!(waiters.register(first, 1), Ok(()));
        assert_eq!(waiters.register(first, 1), Ok(()));
        assert_eq!(waiters.register(second, 1), Err(()));
        waiters.notify(first, 1);
        waiters.notify(first, 1);
        assert_eq!(waiters.take_wakeups(), vec![first]);
        assert_eq!(waiters.register(second, 1), Ok(()));
    }

    #[test]
    fn network_waiter_cancellation_removes_pending_and_queued_wakeups() {
        let mut waiters = NetworkWaiters::default();
        let target = (3, TaskId::from_bits(9));
        waiters.register(target, 1).unwrap();
        waiters.notify(target, 1);
        waiters.unregister(target);
        assert!(waiters.waiting.is_empty());
        assert!(waiters.take_wakeups().is_empty());
    }

    #[test]
    fn reactor_cancellation_wakes_only_the_requested_executor_task() {
        let observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let child_observed = Arc::clone(&observed);
        run(move || {
            let (parked_tx, parked_rx) = std::sync::mpsc::channel();
            let child = spawn(move || {
                parked_tx.send(()).unwrap();
                sleep(10_000_000_000);
                child_observed.store(current_task_cancel_requested(), Ordering::Release);
                0
            });
            let executor_id = current_executor_id();
            let canceller = std::thread::spawn(move || {
                parked_rx.recv().unwrap();
                std::thread::sleep(Duration::from_millis(10));
                assert!(request_external_cancel(executor_id, child));
            });
            let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| await_task(child)));
            canceller.join().unwrap();
            assert!(outcome.is_err(), "cancelled task must not return a value");
            assert!(observed.load(Ordering::Acquire));
            0
        });
    }

    #[test]
    fn equal_completion_sequences_choose_the_lowest_input_index() {
        assert_eq!(
            select_first_completion_index([(2, 7), (1, 7), (0, 7)]),
            Some(0)
        );
        assert_eq!(
            select_first_completion_index([(0, 9), (1, 8), (2, 10)]),
            Some(1)
        );
    }
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn run<F: FnOnce() -> usize + Send + 'static>(body: F) -> usize {
        match Executor::new().run_with_root(body) {
            TaskOutcome::Value(v) => v,
            TaskOutcome::Panicked(p) => std::panic::resume_unwind(p),
        }
    }

    /// A branch of `scope` as a statement `spawn` starts it.
    fn unheld_branch(scope: ScopeId, body: impl FnOnce() -> usize + Send + 'static) {
        let task = spawn(body);
        branch_register_current(scope, task);
        job_discard_current(task);
    }

    /// The registry's slots and the ids the scope lists.
    fn footprint(scope: ScopeId) -> (usize, usize) {
        with_exec(|exec| {
            let scope = exec.scopes.get(scope).expect("the scope is open");
            (
                exec.registry.slot_count(),
                scope.branches.len() + scope.ambient_timers.len(),
            )
        })
    }

    #[test]
    fn a_million_tasks_in_batches_leave_no_records() {
        run(|| {
            let scope = scope_enter_current();
            for batch in 0..1000 {
                let joined: Vec<TaskId> = (0..500)
                    .map(|value| {
                        let task = spawn(move || value);
                        branch_register_current(scope, task);
                        task
                    })
                    .collect();
                for _ in 0..500 {
                    unheld_branch(scope, || 0);
                }
                for (value, task) in joined.into_iter().enumerate() {
                    assert_eq!(await_task(task), value);
                    assert!(is_done(task), "a freed record still reads as ended");
                }
                yield_now();
                let (slots, listed) = footprint(scope);
                // The joined half of a batch is freed when the next task ends.
                assert!(slots <= 1501, "batch {batch}: {slots} slots");
                assert!(listed <= 2002, "batch {batch}: {listed} ids listed");
            }
            while !scope_exit_current(scope) {
                yield_now();
            }
            0
        });
    }

    #[test]
    fn a_dropped_handle_per_iteration_leaves_no_records() {
        run(|| {
            let scope = scope_enter_current();
            for iteration in 0..1_000_000 {
                unheld_branch(scope, || 0);
                spawn_background(|| 0).expect("one detached task at a time");
                yield_now();
                let (slots, listed) = footprint(scope);
                assert!(slots <= 4, "iteration {iteration}: {slots} slots");
                assert!(listed <= 128, "iteration {iteration}: {listed} ids listed");
            }
            while !scope_exit_current(scope) {
                yield_now();
            }
            0
        });
    }

    #[test]
    fn failed_unheld_branches_keep_only_the_first_registered() {
        run(|| {
            let scope = scope_enter_current();
            for batch in 0..10 {
                // Later branches fail first: the earlier one waits a turn more.
                for turns in [2, 1] {
                    unheld_branch(scope, move || {
                        for _ in 0..turns {
                            yield_now();
                        }
                        std::panic::resume_unwind(Box::new(BranchFailure(100 * batch + 3 - turns)))
                    });
                }
                for _ in 0..4 {
                    yield_now();
                }
                let records = with_exec(|exec| exec.registry.len());
                assert_eq!(records, 2, "the root and the failure to report");
            }
            let reported = loop {
                if let Some(primary) = scope_exit_poll(scope) {
                    break primary;
                }
                yield_now();
            };
            assert_eq!(reported, Some(1), "the failure of the first branch");
            0
        });
    }

    #[cfg(all(task_context_native, unix))]
    #[test]
    fn the_loop_frees_unused_task_stacks_while_idle_and_while_busy() {
        use crate::context::reused::{KEPT, UNUSED_FOR, free};

        fn use_stacks_at_once() {
            let tasks: Vec<TaskId> = (0..KEPT + 100)
                .map(|_| {
                    spawn(|| {
                        yield_now();
                        0
                    })
                })
                .collect();
            for task in tasks {
                await_task(task);
            }
            assert!(free() >= KEPT + 100);
        }

        run(|| {
            use_stacks_at_once();
            sleep(i64::try_from((UNUSED_FOR * 3 / 2).as_nanos()).unwrap());
            assert!(free() <= KEPT, "idle: {} free", free());

            use_stacks_at_once();
            let start = Instant::now();
            while start.elapsed() < UNUSED_FOR * 5 / 2 {
                yield_now();
            }
            assert!(free() <= KEPT, "busy: {} free", free());
            0
        });
    }

    #[test]
    fn a_finished_task_nobody_joins_keeps_only_its_outcome() {
        run(|| {
            let finished = spawn_with_capture_root(|| 7, std::ptr::dangling_mut());
            let panicked = spawn(|| panic!("boom"));
            let cancelled = spawn(|| 0);
            cancel_current(cancelled);
            yield_now();
            with_exec(|exec| {
                for task in [finished, panicked, cancelled] {
                    let tcb = exec.registry.get(task).expect("kept for its join");
                    assert!(tcb.state.is_terminal());
                    assert!(tcb.context.is_none(), "the stack is given up");
                    assert!(tcb.capture_root.is_none());
                    assert!(tcb.roots.is_empty());
                }
            });
            assert_eq!(await_task(finished), 7);
            0
        });
    }

    #[test]
    fn a_consumed_task_leaves_at_the_next_completion() {
        run(|| {
            let tasks: Vec<TaskId> = (0..64).map(|value| spawn(move || value)).collect();
            yield_now();
            for (value, task) in tasks.iter().enumerate() {
                assert_eq!(await_task(*task), value);
            }
            // The next one to end frees them, also while another is created.
            let last = spawn(|| {
                spawn_unjoined(|| 0);
                0
            });
            await_task(last);
            yield_now();
            with_exec(|exec| {
                exec.reclaim();
                assert!(exec.reclaimable.is_empty());
                assert_eq!(exec.registry.len(), 1, "only the root is left");
            });
            0
        });
    }

    #[test]
    fn parked_task_counts_follow_cancellation() {
        run(|| {
            let pool = spawn(|| {
                while !current_task_cancel_requested() {
                    park_current_for_pool_event_if_unchanged(pool_event_epoch());
                }
                0
            });
            let network = spawn(|| {
                while !current_task_cancel_requested() {
                    park_current_for_network_event_if_unchanged(network_event_epoch());
                }
                0
            });
            // Other tests publish events too, so wait for both to be parked.
            loop {
                yield_now();
                let parked = with_exec(|exec| (exec.pool_waiting, exec.network_waiting));
                if parked == (1, 1) {
                    break;
                }
            }
            cancel_current(pool);
            cancel_current(network);
            with_exec(|exec| {
                assert_eq!((exec.pool_waiting, exec.network_waiting), (0, 0));
                assert!(!exec.has_external_pool_waiters());
                assert!(!exec.has_network_waiters());
                assert!(!exec.all_tasks_terminal());
            });
            yield_now();
            with_exec(|exec| assert_eq!(exec.active_tasks, 1));
            0
        });
    }

    #[test]
    fn task_quota_rejects_one_more_and_reuses_capacity_after_terminal_completion() {
        let result = run(|| {
            for _ in 0..(crate::task::MAX_ACTIVE_TASKS - 1) {
                try_spawn(|| 1).unwrap();
            }
            assert_eq!(
                try_spawn(|| 2),
                Err(crate::task::TaskAdmissionError::CapacityExceeded)
            );
            // Let all the children reach terminal state. Their outcomes may
            // remain registered temporarily, but their active quota is free.
            yield_now();
            assert!(try_spawn(|| 3).is_ok());
            0
        });
        assert_eq!(result, 0);
    }

    #[test]
    fn background_admission_distinguishes_executor_task_capacity() {
        let result = run(|| {
            for _ in 0..(crate::task::MAX_ACTIVE_TASKS - 1) {
                try_spawn(|| 0).unwrap();
            }
            assert_eq!(
                spawn_background(|| 0),
                Err(AdmissionError::TaskCapacityReached)
            );
            0
        });
        assert_eq!(result, 0);
    }

    #[test]
    fn timer_quota_rejection_does_not_publish_a_task_or_leak_either_permit() {
        let result = run(|| {
            let timer_limit = crate::timer::MAX_ACTIVE_TIMERS;
            with_exec(|exec| {
                for _ in 0..timer_limit {
                    exec.timers.reserve().unwrap();
                }
            });

            assert_eq!(
                try_spawn_timer_with_capture_root(|| 7, std::ptr::null_mut(), 0),
                Err(TimerTaskAdmissionError::TimerCapacity)
            );
            with_exec(|exec| {
                assert_eq!(exec.active_tasks, 1, "rejection must not reserve a task");
                assert_eq!(
                    exec.registry.live_ids().count(),
                    1,
                    "rejection must not register a task control block"
                );
                assert!(
                    exec.ready.is_empty(),
                    "rejection must not enqueue a callback"
                );
                for _ in 0..timer_limit {
                    exec.timers.release_reservation();
                }
            });

            assert!(try_spawn_timer_with_capture_root(|| 7, std::ptr::null_mut(), 0).is_ok());
            0
        });
        assert_eq!(result, 0);
    }

    #[test]
    fn terminal_success_failure_and_cancellation_release_quota_with_outcome_retained() {
        for (outcome, state) in [
            (TaskOutcome::Value(7), TaskState::Completed),
            (
                TaskOutcome::Panicked(Box::new("failure")),
                TaskState::Failed,
            ),
            (
                TaskOutcome::Panicked(Box::new(Cancelled)),
                TaskState::Cancelled,
            ),
        ] {
            let mut exec = Executor::new();
            let task = exec.registry.insert(dormant_context());
            exec.timers.reserve().unwrap();
            exec.registry.get_mut(task).unwrap().timer_reservation = true;
            exec.active_tasks = 1;
            exec.complete(task, outcome, state);
            assert_eq!(exec.active_tasks, 0);
            assert!(exec.registry.get(task).unwrap().outcome.is_some());
            // Repeating terminalization cannot double-release the slot.
            exec.complete(task, TaskOutcome::Value(0), state);
            assert_eq!(exec.active_tasks, 0);
            assert!(exec.timers.try_arm(0, 0).is_ok());
        }
    }

    fn dormant_context() -> TaskContext {
        crate::context::spawn_default(|_s| 0)
    }

    #[test]
    fn task_outcome_root_walker_traces_pointer_values_and_branch_throwables() {
        let pointer_value = 0x1234usize;
        let pointer_error = 0x5678usize;
        let mut roots = Vec::new();
        let mut mark = |root| roots.push(root as usize);

        mark_task_outcome_root(&TaskOutcome::Value(pointer_value), &mut mark);
        mark_task_outcome_root(
            &TaskOutcome::Panicked(Box::new(BranchFailure(pointer_error))),
            &mut mark,
        );
        mark_task_outcome_root(&TaskOutcome::Panicked(Box::new(Cancelled)), &mut mark);

        assert_eq!(roots, [pointer_value, pointer_error]);
    }

    #[test]
    fn opted_in_cancel_promotes_cleanup_failures_and_roots_suppressed_chain() {
        let _collector_guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();

        run(|| {
            let first = unsafe {
                crate::collector::synthetic_object_for_tests(std::ptr::null(), 0) as usize
            };
            let second = unsafe {
                crate::collector::synthetic_object_for_tests(std::ptr::null(), 0) as usize
            };
            let ordinary = unsafe {
                crate::collector::synthetic_object_for_tests(std::ptr::null(), 0) as usize
            };

            let promoted = spawn(move || {
                let _ = std::panic::catch_unwind(yield_now);
                with_cancellation_shield(|| {
                    unsafe {
                        crate::exceptions::zirk_rt_throw(first as *const std::ffi::c_void);
                        assert_eq!(
                            crate::exceptions::zirk_rt_take_pending_exception(),
                            first as *const std::ffi::c_void
                        );
                        crate::exceptions::zirk_rt_throw(second as *const std::ffi::c_void);
                        assert_eq!(
                            crate::exceptions::zirk_rt_take_pending_exception(),
                            second as *const std::ffi::c_void
                        );
                    }
                    crate::collector::collect_for_tests();
                    assert!(crate::collector::is_live_for_tests(
                        first as *mut std::ffi::c_void
                    ));
                    assert!(crate::collector::is_live_for_tests(
                        second as *mut std::ffi::c_void
                    ));
                });
                std::panic::panic_any(Cancelled);
            });
            let cancelled = spawn(move || {
                let _ = std::panic::catch_unwind(yield_now);
                // Recording is deliberately inert for ordinary cancellation.
                with_cancellation_shield(|| unsafe {
                    crate::exceptions::zirk_rt_throw(ordinary as *const std::ffi::c_void);
                    assert_eq!(
                        crate::exceptions::zirk_rt_take_pending_exception(),
                        ordinary as *const std::ffi::c_void
                    );
                });
                std::panic::panic_any(Cancelled);
            });

            yield_now();
            cancel_with_cleanup_failure_current(promoted);
            cancel_current(cancelled);
            yield_now();

            with_exec(|exec| {
                let promoted_tcb = exec.registry.get(promoted).unwrap();
                assert_eq!(promoted_tcb.state, TaskState::Failed);
                let Some(TaskOutcome::Panicked(payload)) = &promoted_tcb.outcome else {
                    panic!("promoted cancellation must retain a failed outcome");
                };
                assert_eq!(payload.downcast_ref::<BranchFailure>().unwrap().0, first);
                assert_eq!(promoted_tcb.cancel_cleanup_failure, None);
                let ordinary_tcb = exec.registry.get(cancelled).unwrap();
                assert_eq!(ordinary_tcb.state, TaskState::Cancelled);
                assert_eq!(ordinary_tcb.cancel_cleanup_failure, None);
            });
            assert_eq!(
                crate::exceptions::zirk_rt_suppressed(first as *const std::ffi::c_void),
                second as *mut std::ffi::c_void
            );

            crate::collector::collect_for_tests();
            assert!(crate::collector::is_live_for_tests(
                first as *mut std::ffi::c_void
            ));
            assert!(crate::collector::is_live_for_tests(
                second as *mut std::ffi::c_void
            ));
            assert!(!crate::collector::is_live_for_tests(
                ordinary as *mut std::ffi::c_void
            ));
            0
        });

        crate::collector::reset_state_for_tests();
    }

    #[test]
    fn completed_job_managed_result_survives_collection_until_consumed() {
        let _collector_guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();

        let result = run(move || {
            let object =
                unsafe { crate::collector::synthetic_object_for_tests(std::ptr::null(), 0) };
            let object_bits = object as usize;
            let job = spawn(move || object_bits);
            yield_now();
            let object = object_bits as *mut std::ffi::c_void;
            assert!(crate::collector::is_live_for_tests(object));
            crate::collector::collect_for_tests();
            assert!(
                crate::collector::is_live_for_tests(object),
                "the unconsumed completed Job result must stay rooted"
            );
            assert_eq!(await_task(job), object as usize);
            0
        });

        assert_eq!(result, 0);
        crate::collector::reset_state_for_tests();
    }

    #[test]
    fn branch_failure_throwable_survives_collection_while_scope_waits() {
        let _collector_guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();

        let result = run(move || {
            let object =
                unsafe { crate::collector::synthetic_object_for_tests(std::ptr::null(), 0) };
            let object_bits = object as usize;
            let job = spawn(move || {
                std::panic::panic_any(BranchFailure(object_bits));
            });
            yield_now();
            let object = object_bits as *mut std::ffi::c_void;
            assert!(crate::collector::is_live_for_tests(object));
            crate::collector::collect_for_tests();
            assert!(
                crate::collector::is_live_for_tests(object),
                "the unconsumed branch throwable must stay rooted"
            );
            let failure = std::panic::catch_unwind(|| await_task(job));
            assert!(failure.is_err());
            0
        });

        assert_eq!(result, 0);
        crate::collector::reset_state_for_tests();
    }

    #[test]
    fn active_background_capture_root_survives_explicit_collection() {
        let _collector_guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();

        let result = run(move || {
            let object =
                unsafe { crate::collector::synthetic_object_for_tests(std::ptr::null(), 0) };
            let child = object as usize;
            let task = spawn_background_with_capture_root(
                move || {
                    crate::collector::collect_for_tests();
                    assert!(
                        crate::collector::is_live_for_tests(child as *mut std::ffi::c_void),
                        "the collector must trace the captured background root"
                    );
                    0
                },
                object,
            )
            .expect("background task admission");
            yield_now();
            assert!(task_is_terminal(task));
            0
        });

        assert_eq!(result, 0);
        crate::collector::reset_state_for_tests();
    }

    #[test]
    fn unwound_task_drops_shadow_frames_before_it_becomes_collectable() {
        let result = run(move || {
            let task = spawn(|| {
                let mut local = std::ptr::null_mut::<std::ffi::c_void>();
                let mut roots = [&mut local as *mut _ as *mut std::ffi::c_void];
                unsafe { crate::collector::zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
                panic!("unexpected native unwind");
            });
            yield_now();
            assert!(std::panic::catch_unwind(|| await_task(task)).is_err());
            with_exec(|exec| {
                assert!(exec.registry.get(task).unwrap().roots.is_empty());
            });
            0
        });
        assert_eq!(result, 0);
    }

    #[test]
    fn scope_exit_waits_for_each_registered_branch() {
        let mut exec = Executor::new();
        let scope = exec.scope_enter();
        let a = exec.registry.insert(dormant_context());
        let b = exec.registry.insert(dormant_context());
        exec.branch_register(scope, a);
        exec.branch_register(scope, b);

        assert_eq!(exec.scope_exit(scope), ScopeExit::Pending);
        exec.registry.get_mut(a).unwrap().state = TaskState::Completed;
        exec.registry.get_mut(b).unwrap().state = TaskState::Completed;
        assert_eq!(
            exec.scope_exit(scope),
            ScopeExit::Complete {
                primary_failure: None,
                suppressed: vec![]
            }
        );
    }

    #[test]
    fn first_scope_failure_cancels_and_wakes_suspended_siblings() {
        let mut exec = Executor::new();
        let scope = exec.scope_enter();
        let failed = exec.registry.insert(dormant_context());
        let sibling = exec.registry.insert(dormant_context());
        exec.branch_register(scope, failed);
        exec.branch_register(scope, sibling);
        exec.registry.get_mut(failed).unwrap().state = TaskState::Failed;
        let sibling_tcb = exec.registry.get_mut(sibling).unwrap();
        sibling_tcb.state = TaskState::Suspended;
        sibling_tcb.wait = WaitReason::Timer(1);

        assert_eq!(exec.scope_exit(scope), ScopeExit::Pending);
        let sibling_tcb = exec.registry.get(sibling).unwrap();
        assert!(sibling_tcb.cancel_requested);
        assert_eq!(sibling_tcb.state, TaskState::Ready);
    }

    /// Closes a scope as `zirk_rt_scope_exit` does, and counts how often the
    /// owner looks at its branches.
    fn close_scope_for_test(scope: ScopeId) -> (Option<usize>, usize) {
        let mut turns = 0;
        loop {
            turns += 1;
            match scope_exit_poll(scope) {
                None => park_in_scope_exit(scope),
                Some(failure) => return (failure, turns),
            }
        }
    }

    #[test]
    fn a_closing_scope_does_not_run_while_its_branches_wait() {
        run(|| {
            let scope = scope_enter_current();
            for millis in [30, 10, 20] {
                let branch = spawn(move || {
                    sleep(millis * 1_000_000);
                    0
                });
                branch_register_current(scope, branch);
            }
            assert_eq!(close_scope_for_test(scope), (None, 2));
            0
        });
    }

    #[test]
    fn a_failed_branch_ends_the_close_without_waiting_for_its_siblings() {
        run(|| {
            let scope = scope_enter_current();
            let start = Instant::now();
            let sibling = spawn(|| {
                sleep(60_000_000_000);
                0
            });
            branch_register_current(scope, sibling);
            let failing = spawn(|| {
                sleep(1_000_000);
                std::panic::panic_any(BranchFailure(8));
            });
            branch_register_current(scope, failing);
            assert_eq!(close_scope_for_test(scope).0, Some(8));
            assert!(start.elapsed() < Duration::from_secs(30));
            0
        });
    }

    #[test]
    fn a_timer_started_while_its_scope_closes_is_cancelled() {
        run(|| {
            let scope = scope_enter_current();
            let branch = spawn(move || {
                sleep(1_000_000);
                let timer = spawn(|| {
                    sleep(60_000_000_000);
                    0
                });
                ambient_timer_register_current(scope, timer);
                sleep(1_000_000);
                assert!(task_cancel_requested(timer) || task_is_terminal(timer));
                0
            });
            branch_register_current(scope, branch);
            assert_eq!(close_scope_for_test(scope).0, None);
            0
        });
    }

    #[test]
    fn scope_exit_cancels_ambient_timers_without_joining_them() {
        let mut exec = Executor::new();
        let scope = exec.scope_enter();
        let timer = exec.registry.insert(dormant_context());
        exec.ambient_timer_register(scope, timer);

        assert_eq!(
            exec.scope_exit(scope),
            ScopeExit::Complete {
                primary_failure: None,
                suppressed: vec![]
            }
        );
        assert!(exec.registry.get(timer).unwrap().cancel_requested);
    }

    #[test]
    fn cancellation_is_delivered_when_a_sleeping_branch_is_woken() {
        run(|| {
            let baseline = timer_registration_count_for_test();
            let task_baseline = task_count_for_test();
            let child = spawn(|| {
                sleep(1_000_000_000);
                0
            });
            yield_now(); // let the child arm its timer and suspend
            assert_eq!(timer_registration_count_for_test(), baseline + 1);
            with_exec(|exec| exec.request_cancel(child));
            let cancelled =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| await_task(child)));
            assert!(cancelled.is_err());
            assert_eq!(timer_registration_count_for_test(), baseline);
            assert_eq!(task_count_for_test(), task_baseline);
            0
        });
    }

    #[test]
    fn wait_any_wakes_all_registered_waiters_and_orders_completions() {
        assert_eq!(
            run(|| {
                let first = spawn(|| {
                    yield_now();
                    1
                });
                let second = spawn(|| {
                    yield_now();
                    2
                });
                let wakes = Arc::new(AtomicUsize::new(0));
                let waiters = (0..2)
                    .map(|_| {
                        let wakes = Arc::clone(&wakes);
                        spawn(move || {
                            wait_any_current(&[first, second]);
                            wakes.fetch_add(1, Ordering::SeqCst);
                            0
                        })
                    })
                    .collect::<Vec<_>>();
                for waiter in waiters {
                    await_task(waiter);
                }
                assert_eq!(wakes.load(Ordering::SeqCst), 2);
                assert!(is_done(first) && is_done(second));
                let first_sequence = completion_sequence(first).unwrap();
                let second_sequence = completion_sequence(second).unwrap();
                assert_ne!(first_sequence, second_sequence);
                with_exec(|exec| assert!(exec.any_waiters.is_empty()));
                assert_eq!(waiter_registration_count_for_test(), 0);
                1
            }),
            1
        );
    }

    #[test]
    fn cancelling_wait_any_removes_the_waiter_from_every_target() {
        assert_eq!(
            run(|| {
                let first = spawn(|| {
                    sleep(60_000_000_000);
                    1
                });
                let second = spawn(|| {
                    sleep(60_000_000_000);
                    2
                });
                let waiter = spawn(move || {
                    wait_any_current(&[first, second]);
                    assert!(current_task_is_cancelled());
                    0
                });
                yield_now();
                cancel_current(waiter);
                assert!(std::panic::catch_unwind(|| await_task(waiter)).is_err());
                with_exec(|exec| assert!(exec.any_waiters.is_empty()));
                assert_eq!(waiter_registration_count_for_test(), 0);
                cancel_current(first);
                cancel_current(second);
                for target in [first, second] {
                    assert!(std::panic::catch_unwind(|| await_task(target)).is_err());
                }
                1
            }),
            1
        );
    }

    #[test]
    fn normal_return_delivers_pending_cancellation_without_safe_point_unwind() {
        let outcome = std::panic::catch_unwind(|| {
            run(|| {
                let me = CURRENT_TASK.get().expect("root task");
                with_exec(|exec| exec.request_cancel(me));
                7
            })
        });
        assert!(outcome.is_err());
    }

    #[test]
    fn cleanup_shield_defers_delivery_until_exit_and_supports_nesting() {
        let outcome = std::panic::catch_unwind(|| {
            run(|| {
                let me = CURRENT_TASK.get().expect("root task");
                with_exec(|exec| exec.request_cancel(me));
                unsafe { crate::resource::zirk_rt_cancel_shield_enter() };
                unsafe { crate::resource::zirk_rt_cancel_shield_enter() };
                assert!(!current_task_is_cancelled());
                unsafe { crate::resource::zirk_rt_cancel_shield_exit() };
                assert!(!current_task_is_cancelled());
                unsafe { crate::resource::zirk_rt_cancel_shield_exit() };
                assert!(current_task_is_cancelled());
                0
            })
        });
        assert!(outcome.is_err());
    }

    #[test]
    fn protected_cleanup_restores_nested_shield_depth_on_return() {
        assert_eq!(
            run(|| {
                let me = CURRENT_TASK.get().expect("root task");
                with_cancellation_shield(|| {
                    assert_eq!(
                        with_exec(|exec| exec.registry.get(me).unwrap().shield_depth),
                        1
                    );
                    with_cancellation_shield(|| {
                        assert_eq!(
                            with_exec(|exec| exec.registry.get(me).unwrap().shield_depth),
                            2
                        );
                    });
                    assert_eq!(
                        with_exec(|exec| exec.registry.get(me).unwrap().shield_depth),
                        1
                    );
                    42
                })
            }),
            42
        );
    }

    #[test]
    fn protected_cleanup_delivers_pending_cancellation_after_normal_return() {
        let outcome = std::panic::catch_unwind(|| {
            run(|| {
                let me = CURRENT_TASK.get().expect("root task");
                with_exec(|exec| exec.request_cancel(me));
                with_cancellation_shield(|| {
                    assert!(!current_task_is_cancelled());
                });
                assert!(current_task_is_cancelled());
                0
            })
        });
        assert!(outcome.is_err());
    }

    #[test]
    fn protected_cleanup_restores_shield_depth_during_unwind() {
        assert_eq!(
            run(|| {
                let me = CURRENT_TASK.get().expect("root task");
                let panic = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    with_cancellation_shield(|| panic!("cleanup failure"));
                }));
                assert!(panic.is_err());
                assert_eq!(
                    with_exec(|exec| exec.registry.get(me).unwrap().shield_depth),
                    0
                );
                assert!(!current_task_is_cancelled());
                7
            }),
            7
        );
    }

    #[test]
    fn protected_cleanup_preserves_pending_cancellation_after_unwind() {
        let outcome = std::panic::catch_unwind(|| {
            run(|| {
                let me = CURRENT_TASK.get().expect("root task");
                with_exec(|exec| exec.request_cancel(me));
                let panic = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    with_cancellation_shield(|| panic!("cleanup failure"));
                }));
                assert!(panic.is_err());
                assert_eq!(
                    with_exec(|exec| exec.registry.get(me).unwrap().shield_depth),
                    0
                );
                assert!(current_task_is_cancelled());
                0
            })
        });
        assert!(outcome.is_err());
    }

    #[test]
    fn cancelled_sleep_inside_cleanup_shield_resumes_and_finishes_cleanup() {
        let outcome = std::panic::catch_unwind(|| {
            run(|| {
                let child = spawn(|| {
                    enter_cancellation_shield();
                    sleep(60_000_000_000);
                    exit_cancellation_shield();
                    7
                });
                yield_now();
                cancel_current(child);
                await_task(child)
            })
        });
        assert!(outcome.is_err());
    }

    #[test]
    fn a_background_failure_is_worded_by_class_and_message() {
        for (uncaught, expected) in [
            ("`Boom` escaped `main` uncaught: boom", "Boom: boom"),
            ("`Boom` escaped `main` uncaught", "Boom"),
            (
                "stack overflow: a `StackOverflowError` escaped `main` uncaught",
                "StackOverflowError: stack overflow",
            ),
        ] {
            assert_eq!(failure_text(uncaught), expected);
        }
    }

    #[test]
    fn pending_cancellation_wins_over_return_with_unbalanced_cleanup_shield() {
        let outcome = std::panic::catch_unwind(|| {
            run(|| {
                let me = CURRENT_TASK.get().expect("root task");
                with_exec(|exec| exec.request_cancel(me));
                enter_cancellation_shield();
                // Models a return from finally that bypasses the generated
                // shield exit. Completing the context must still cancel.
                0
            })
        });
        assert!(outcome.is_err());
    }

    #[test]
    fn cancellation_query_tracks_active_task_state_and_shielding() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let observations = Arc::clone(&seen);
        run(move || {
            let child = spawn({
                let observations = Arc::clone(&observations);
                move || {
                    observations
                        .lock()
                        .unwrap()
                        .push(current_task_is_cancelled());
                    yield_now();
                    observations
                        .lock()
                        .unwrap()
                        .push(current_task_is_cancelled());
                    yield_now();
                    observations
                        .lock()
                        .unwrap()
                        .push(current_task_is_cancelled());
                    0
                }
            });
            yield_now();
            with_exec(|exec| {
                let tcb = exec.registry.get_mut(child).unwrap();
                tcb.cancel_requested = true;
                tcb.shield_depth = 1;
            });
            // The child's next turn observes a shielded request as deferred.
            yield_now();
            with_exec(|exec| {
                let tcb = exec.registry.get_mut(child).unwrap();
                tcb.shield_depth = 0;
            });
            yield_now();
            0
        });
        assert_eq!(*seen.lock().unwrap(), vec![false, false, true]);
    }

    #[test]
    fn a_root_with_no_children_runs_and_returns() {
        assert_eq!(run(|| 42), 42);
    }

    #[test]
    fn background_admission_is_bounded_before_tasks_become_ready() {
        assert_eq!(
            run(|| {
                let mut admitted = 0;
                let mut rejected = 0;
                for _ in 0..=BACKGROUND_JOB_CAPACITY {
                    match spawn_background(|| 0) {
                        Ok(_) => admitted += 1,
                        Err(AdmissionError::CapacityReached) => rejected += 1,
                        Err(error) => panic!("unexpected background admission error: {error:?}"),
                    }
                }
                assert_eq!(rejected, 1);
                with_exec(|exec| {
                    assert_eq!(exec.next_background_job, BACKGROUND_JOB_CAPACITY as u64 + 1);
                    assert_eq!(exec.background_tasks.len(), BACKGROUND_JOB_CAPACITY);
                    assert_eq!(exec.active_tasks, BACKGROUND_JOB_CAPACITY + 1);
                });
                admitted
            }),
            BACKGROUND_JOB_CAPACITY
        );
    }

    #[test]
    fn background_failure_is_recorded_after_the_task_terminates() {
        assert_eq!(
            run(|| {
                spawn_background(|| panic!("detached failure")).unwrap();
                yield_now();
                let diagnostics = background_diagnostics_current();
                assert!(matches!(
                    diagnostics.as_slice(),
                    [BackgroundDiagnostic::JobFailed(failure)]
                        if failure.message == "detached failure"
                ));
                7
            }),
            7
        );
    }

    #[test]
    fn detached_zirk_throwable_stays_rooted_through_deferred_delivery() {
        let _collector_guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();
        let delivered_rooted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let callback_rooted = std::sync::Arc::clone(&delivered_rooted);
        let throwable_for_callback = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let callback_throwable = std::sync::Arc::clone(&throwable_for_callback);
        let executor =
            Executor::with_background_failure_handler(Duration::from_millis(250), move |failure| {
                assert_eq!(failure.job, BackgroundJobId(1));
                assert_eq!(failure.message, "background task failed");
                // Delivery is outside the completion borrow. A collection in
                // the callback must still see the Throwable in the pending
                // queue, even though the failed task is already terminal.
                crate::collector::collect_for_tests();
                let object = callback_throwable.load(Ordering::SeqCst) as *mut std::ffi::c_void;
                callback_rooted.store(
                    crate::collector::is_live_for_tests(object),
                    Ordering::SeqCst,
                );
            });

        let outcome = executor.run_with_root(move || {
            let throwable =
                unsafe { crate::collector::synthetic_object_for_tests(std::ptr::null(), 0) };
            throwable_for_callback.store(throwable as usize, Ordering::SeqCst);
            let bits = throwable as usize;
            spawn_background(move || std::panic::panic_any(BranchFailure(bits))).unwrap();
            yield_now();
            assert!(delivered_rooted.load(Ordering::SeqCst));
            let (pending, active) = with_exec(|exec| {
                (
                    exec.pending_background_failures.len(),
                    exec.background_delivery_active,
                )
            });
            assert_eq!(pending, 0);
            assert!(!active);
            1
        });

        assert!(matches!(outcome, TaskOutcome::Value(1)));
        crate::collector::reset_state_for_tests();
    }

    #[test]
    fn a_task_nobody_joins_is_freed_when_it_ends() {
        let outcome = run(|| {
            let before = registered_tasks();
            for _ in 0..100 {
                spawn_unjoined(|| 0);
                let sleeping = spawn_unjoined(|| {
                    sleep(60_000_000_000);
                    0
                });
                spawn_background(|| 0).unwrap();
                yield_now();
                cancel_current(sleeping);
                yield_now();
                yield_now();
            }
            // The last one to end is freed by the next.
            assert!(registered_tasks() <= before + 1, "{}", registered_tasks());
            0
        });
        assert_eq!(outcome, 0);
    }

    #[test]
    fn detached_failure_delivery_is_non_reentrant_and_releases_queue_entry() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let depth = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_depth = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (callback_calls, callback_depth, callback_max_depth) =
            (calls.clone(), depth.clone(), max_depth.clone());
        let executor =
            Executor::with_background_failure_handler(Duration::from_millis(250), move |failure| {
                let current = callback_depth.fetch_add(1, Ordering::SeqCst) + 1;
                callback_max_depth.fetch_max(current, Ordering::SeqCst);
                callback_calls.fetch_add(1, Ordering::SeqCst);
                if failure.job == BackgroundJobId(1) {
                    // Re-enter the runtime while notification is running. The
                    // mutable executor borrow must be gone, but recursive
                    // dispatch must be refused until this callback returns.
                    with_exec(|exec| {
                        exec.background.admit(BackgroundJobId(2)).unwrap();
                        exec.pending_background_failures
                            .push_back(PendingBackgroundFailure {
                                work: FailedWork::Job(BackgroundJobId(2)),
                                message: "second deferred failure".to_owned(),
                                throwable: None,
                            });
                    });
                    assert!(!Executor::dispatch_pending_background_failure());
                }
                callback_depth.fetch_sub(1, Ordering::SeqCst);
            });

        let outcome = executor.run_with_root(move || {
            spawn_background(|| panic!("first deferred failure")).unwrap();
            yield_now();
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            assert_eq!(max_depth.load(Ordering::SeqCst), 1);
            with_exec(|exec| {
                assert!(exec.pending_background_failures.is_empty());
                assert!(!exec.background_delivery_active);
            });
            2
        });
        assert!(matches!(outcome, TaskOutcome::Value(2)));
    }

    #[test]
    fn root_completion_cancels_and_joins_cooperative_background_work() {
        static CLEANED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        CLEANED.store(false, Ordering::SeqCst);
        assert_eq!(
            run(|| {
                spawn_background(|| {
                    while !current_task_is_cancelled() {
                        sleep(60_000_000_000);
                    }
                    CLEANED.store(true, Ordering::SeqCst);
                    0
                })
                .unwrap();
                yield_now();
                9
            }),
            9
        );
        assert!(CLEANED.load(Ordering::SeqCst));
    }

    #[test]
    fn root_completion_disarms_suspended_background_timer_before_drain_finishes() {
        static TIMER_DISARMED_DURING_CLEANUP: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        TIMER_DISARMED_DURING_CLEANUP.store(false, Ordering::SeqCst);

        let outcome = Executor::with_background_shutdown_grace(Duration::from_millis(250))
            .run_with_root(|| {
                let timer_baseline = timer_registration_count_for_test();
                spawn_background(move || {
                    while !current_task_is_cancelled() {
                        sleep(60_000_000_000);
                    }
                    // Root completion requests cancellation, which must
                    // unregister the suspended sleep before this task runs
                    // cleanup and the shutdown drain can finish.
                    TIMER_DISARMED_DURING_CLEANUP.store(
                        timer_registration_count_for_test() == timer_baseline,
                        Ordering::SeqCst,
                    );
                    0
                })
                .unwrap();

                yield_now();
                assert_eq!(
                    timer_registration_count_for_test(),
                    timer_baseline + 1,
                    "background task must be suspended on its timer before root completion"
                );
                17
            });

        assert!(matches!(outcome, TaskOutcome::Value(17)));
        assert!(
            TIMER_DISARMED_DURING_CLEANUP.load(Ordering::SeqCst),
            "background timer must be unregistered before cooperative drain completes"
        );
    }

    #[test]
    fn configured_background_grace_allows_cooperative_cleanup() {
        static CLEANED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        CLEANED.store(false, Ordering::SeqCst);
        let outcome = Executor::with_background_shutdown_grace(Duration::from_millis(100))
            .run_with_root(|| {
                spawn_background(|| {
                    while !current_task_is_cancelled() {
                        sleep(60_000_000_000);
                    }
                    CLEANED.store(true, Ordering::SeqCst);
                    0
                })
                .unwrap();
                yield_now();
                13
            });
        assert!(matches!(outcome, TaskOutcome::Value(13)));
        assert!(CLEANED.load(Ordering::SeqCst));
    }

    #[test]
    fn expired_background_grace_reports_and_stops_before_unstarted_work_runs() {
        static RAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        RAN.store(false, Ordering::SeqCst);
        let outcome =
            Executor::with_background_shutdown_grace(Duration::ZERO).run_with_root(|| {
                spawn_background(|| {
                    RAN.store(true, Ordering::SeqCst);
                    0
                })
                .unwrap();
                11
            });
        assert!(matches!(outcome, TaskOutcome::Value(11)));
        assert!(!RAN.load(Ordering::SeqCst));
    }

    #[test]
    fn expired_background_grace_joins_parallel_workers_before_heap_shutdown() {
        static CHUNK_STARTED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        static CHUNK_FINISHED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        static RELEASE_CHUNK: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        CHUNK_STARTED.store(false, Ordering::SeqCst);
        CHUNK_FINISHED.store(false, Ordering::SeqCst);
        RELEASE_CHUNK.store(false, Ordering::SeqCst);

        let release = std::thread::spawn(|| {
            while !CHUNK_STARTED.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(30));
            RELEASE_CHUNK.store(true, Ordering::SeqCst);
        });

        let outcome =
            Executor::with_background_shutdown_grace(Duration::ZERO).run_with_root(|| {
                spawn_background(|| {
                    let values = crate::pool::parallel_map(
                        crate::pool::CoreBudget::Exact(2),
                        vec![(), ()],
                        |_| {
                            // Keep the registered worker alive while the root
                            // finishes and its zero-length shutdown grace expires.
                            CHUNK_STARTED.store(true, Ordering::SeqCst);
                            while !RELEASE_CHUNK.load(Ordering::SeqCst) {
                                std::thread::yield_now();
                            }
                            CHUNK_FINISHED.store(true, Ordering::SeqCst);
                            1usize
                        },
                    )
                    .unwrap();
                    assert_eq!(values, vec![1]);
                    0
                })
                .unwrap();
                while !CHUNK_STARTED.load(Ordering::SeqCst) {
                    yield_now();
                }
                12
            });

        release.join().unwrap();
        assert!(matches!(outcome, TaskOutcome::Value(12)));
        assert!(CHUNK_FINISHED.load(Ordering::SeqCst));
    }

    #[test]
    fn two_children_interleave_at_yield() {
        // Each child appends its id to a shared log on every turn. FIFO
        // scheduling gives a strict round-robin: a,b,a,b,...
        let log = Arc::new(std::sync::Mutex::new(String::new()));
        let l = Arc::clone(&log);
        run(move || {
            for (name, turns) in [('a', 3), ('b', 3)] {
                let l = Arc::clone(&l);
                spawn(move || {
                    for _ in 0..turns {
                        l.lock().unwrap().push(name);
                        yield_now();
                    }
                    0
                });
            }
            0
        });
        assert_eq!(*log.lock().unwrap(), "ababab");
    }

    #[test]
    fn await_produces_the_child_value_once() {
        let got = run(|| {
            let child = spawn(|| 0xBEEF);
            await_task(child)
        });
        assert_eq!(got, 0xBEEF);
    }

    #[test]
    fn await_of_an_already_finished_child_takes_the_fast_path() {
        let got = run(|| {
            let child = spawn(|| 7);
            yield_now(); // let the child finish first
            assert!(is_done(child));
            await_task(child)
        });
        assert_eq!(got, 7);
    }

    #[test]
    fn ready_tasks_are_served_first_in_first_out() {
        let order = Arc::new(std::sync::Mutex::new(Vec::<u32>::new()));
        let o = Arc::clone(&order);
        run(move || {
            for id in 0..5u32 {
                let o = Arc::clone(&o);
                spawn(move || {
                    o.lock().unwrap().push(id);
                    0
                });
            }
            0
        });
        assert_eq!(*order.lock().unwrap(), vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn program_waits_for_a_background_child_after_root_returns() {
        let child_finished = Arc::new(AtomicUsize::new(0));
        let cf = Arc::clone(&child_finished);
        run(move || {
            let cf = Arc::clone(&cf);
            spawn(move || {
                for _ in 0..10 {
                    yield_now();
                }
                cf.store(1, Ordering::SeqCst);
                0
            });
            0 // root returns immediately, child still running
        });
        assert_eq!(child_finished.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_child_panic_surfaces_when_awaited() {
        let outcome = std::panic::catch_unwind(|| {
            run(|| {
                let child = spawn(|| panic!("boom"));
                await_task(child)
            })
        });
        assert!(outcome.is_err());
    }

    #[test]
    fn sleep_wakes_the_task_via_the_timer_and_others_run_meanwhile() {
        let progress = Arc::new(AtomicUsize::new(0));
        let p = Arc::clone(&progress);
        let slept = run(move || {
            let p2 = Arc::clone(&p);
            // A busy sibling that keeps yielding while the root sleeps.
            spawn(move || {
                for _ in 0..20 {
                    p2.fetch_add(1, Ordering::SeqCst);
                    yield_now();
                }
                0
            });
            let before = Instant::now();
            sleep(3_000_000); // 3 ms
            assert!(before.elapsed().as_millis() >= 3);
            1
        });
        assert_eq!(slept, 1);
        assert!(
            progress.load(Ordering::SeqCst) > 0,
            "the sibling should have run while the root slept"
        );
    }

    #[test]
    fn idle_executor_with_only_a_sleeping_task_still_finishes() {
        // No sibling: the loop's ready queue empties, it sleeps until the
        // timer deadline, wakes the task, and the task completes.
        assert_eq!(
            run(|| {
                sleep(2_000_000);
                9
            }),
            9
        );
    }

    /// Waits as a timer resource does, and returns how often it woke up.
    fn timer_wait(closed: &std::sync::atomic::AtomicBool, wait: Duration) -> usize {
        let deadline = Instant::now() + wait;
        let mut wakeups = 0;
        loop {
            let epoch = timer_signal_epoch();
            let remaining = deadline.saturating_duration_since(Instant::now());
            if closed.load(Ordering::SeqCst) || remaining.is_zero() {
                return wakeups;
            }
            try_park_timer(epoch, remaining.as_nanos() as i64).unwrap();
            wakeups += 1;
        }
    }

    #[test]
    fn an_idle_timer_wait_wakes_once_when_it_is_due() {
        run(|| {
            let started = Instant::now();
            let open = std::sync::atomic::AtomicBool::new(false);
            assert_eq!(timer_wait(&open, Duration::from_millis(200)), 1);
            assert!(started.elapsed() >= Duration::from_millis(200));
            0
        });
    }

    #[test]
    fn one_signal_ends_several_long_timer_waits() {
        run(|| {
            let started = Instant::now();
            let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let waits: Vec<_> = (0..3)
                .map(|_| {
                    let closed = Arc::clone(&closed);
                    spawn(move || timer_wait(&closed, Duration::from_secs(60)))
                })
                .collect();
            sleep(20_000_000);
            closed.store(true, Ordering::SeqCst);
            wake_timer_signals();
            for wait in waits {
                assert_eq!(await_task(wait), 1);
            }
            assert!(started.elapsed() < Duration::from_secs(10));
            0
        });
    }

    #[test]
    fn a_signal_sent_before_the_park_is_not_lost() {
        run(|| {
            let started = Instant::now();
            let epoch = timer_signal_epoch();
            wake_timer_signals();
            try_park_timer(epoch, 60_000_000_000).unwrap();
            assert!(started.elapsed() < Duration::from_secs(10));
            0
        });
    }

    #[test]
    fn a_signal_from_another_thread_ends_a_timer_wait() {
        run(|| {
            let started = Instant::now();
            let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let flag = Arc::clone(&closed);
            let closer = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                flag.store(true, Ordering::SeqCst);
                wake_timer_signals();
            });
            assert!(timer_wait(&closed, Duration::from_secs(60)) <= 1);
            closer.join().unwrap();
            assert!(started.elapsed() < Duration::from_secs(10));
            0
        });
    }

    #[test]
    fn cancellation_ends_a_parked_timer_wait_and_releases_it() {
        run(|| {
            let started = Instant::now();
            let child = spawn(|| {
                try_park_timer(timer_signal_epoch(), 60_000_000_000).unwrap();
                0
            });
            yield_now();
            with_exec(|exec| exec.request_cancel(child));
            let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| await_task(child)));
            assert!(outcome.is_err(), "cancelled task must not return a value");
            let executor_id = current_executor_id();
            assert!(!timer_signals().waiting.iter().any(|w| w.0 == executor_id));
            with_exec(|exec| assert!(exec.timers.is_empty()));
            assert!(started.elapsed() < Duration::from_secs(10));
            0
        });
    }

    #[test]
    fn a_deadlock_ends_the_program_with_a_fatal_error() {
        let stderr = fatal_child(
            "executor::tests::a_deadlock_ends_the_program_with_a_fatal_error",
            || {
                run(|| {
                    // Park forever awaiting a sibling that never finishes because
                    // it, too, parks forever. No timer is armed.
                    let a = spawn(|| {
                        suspend_current(WaitReason::ChannelReceive);
                        0
                    });
                    await_task(a)
                });
            },
        );
        assert!(
            stderr.contains(
                "fatal error: deadlock: nothing can wake the program; 2 tasks wait \
                 (1 for another task, 1 to receive from a channel)"
            ),
            "unexpected stderr: {stderr}"
        );
        assert!(!stderr.contains("panicked"), "unexpected stderr: {stderr}");
    }

    #[test]
    fn waits_that_something_outside_can_end_are_not_a_deadlock() {
        // A wrong report ends the test process.
        run(|| {
            let timer = spawn(|| {
                sleep(20_000_000);
                1
            });
            let pool = spawn(|| {
                let epoch = pool_event_epoch();
                let outside = std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_millis(50));
                    notify_pool_event();
                });
                park_current_for_pool_event_if_unchanged(epoch);
                outside.join().unwrap();
                2
            });
            let network = spawn(|| {
                let epoch = network_event_epoch();
                let (executor, task) = (current_executor_id(), current_task());
                let outside = std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(80));
                    notify_network_task(executor, task);
                });
                let _ = park_current_for_network_event_if_unchanged(epoch);
                outside.join().unwrap();
                3
            });
            assert_eq!(await_task(pool), 2);
            assert_eq!(await_task(network), 3);
            assert_eq!(await_task(timer), 1);
            0
        });
    }

    #[test]
    fn a_task_operation_on_a_worker_thread_is_a_fatal_error() {
        let stderr = fatal_child(
            "executor::tests::a_task_operation_on_a_worker_thread_is_a_fatal_error",
            || {
                run(|| {
                    std::thread::spawn(|| sleep(1)).join().unwrap();
                    0
                });
            },
        );
        assert!(
            stderr.contains("fatal error: this operation needs a task"),
            "unexpected stderr: {stderr}"
        );
        assert!(!stderr.contains("panicked"), "unexpected stderr: {stderr}");
    }

    #[test]
    fn channel_operations_need_a_task() {
        let stderr = fatal_child("executor::tests::channel_operations_need_a_task", || {
            run(|| {
                // The check comes before the channel is looked at.
                std::thread::spawn(|| unsafe {
                    crate::channel::zirk_rt_chan_try_send(std::ptr::null_mut(), std::ptr::null())
                })
                .join()
                .unwrap();
                0
            });
        });
        assert!(
            stderr.contains("fatal error: this operation needs a task"),
            "unexpected stderr: {stderr}"
        );
    }

    /// Runs `body` in a child process that must end with a fatal error, and
    /// answers what it wrote to stderr.
    fn fatal_child(test: &str, body: impl FnOnce()) -> String {
        const CHILD: &str = "ZIRK_TEST_EXECUTOR_FATAL_CHILD";
        if std::env::var_os(CHILD).is_some() {
            body();
            std::process::exit(0);
        }
        let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, "1")
            .output()
            .expect("run the failure in a subprocess");
        assert_eq!(output.status.code(), Some(70));
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    #[test]
    fn an_awaited_child_slot_is_reclaimed_after_consumption() {
        // Spawn many children one at a time, await each, and rely on
        // reclamation keeping the live-task count from growing without bound.
        run(|| {
            for _ in 0..50 {
                let c = spawn(|| 1);
                assert_eq!(await_task(c), 1);
            }
            with_exec(|e| {
                assert!(
                    e.registry.len() <= 2,
                    "consumed children were not reclaimed"
                )
            });
            0
        });
    }

    #[test]
    fn source_service_registration_starts_automatically_after_required_predecessor_ready() {
        use crate::services::ServiceContext;

        let first_ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let second_started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ready_for_first = Arc::clone(&first_ready);
        let started_for_second = Arc::clone(&second_started);
        let first_ready_root = Arc::clone(&first_ready);
        let second_started_root = Arc::clone(&second_started);
        let outcome = Executor::new().run_with_root(move || {
            register_service_with_prior_required_current(
                "source-first",
                true,
                std::ptr::null_mut(),
                move |context: ServiceContext| {
                    context.ready().unwrap();
                    ready_for_first.store(true, Ordering::SeqCst);
                    while !current_task_cancel_requested() {
                        yield_now();
                    }
                    0
                },
            )
            .unwrap();
            register_service_with_prior_required_current(
                "source-second",
                true,
                std::ptr::null_mut(),
                move |context: ServiceContext| {
                    assert!(context.ready().is_ok());
                    started_for_second.store(true, Ordering::SeqCst);
                    while !current_task_cancel_requested() {
                        yield_now();
                    }
                    0
                },
            )
            .unwrap();
            while !second_started_root.load(Ordering::SeqCst) {
                yield_now();
            }
            assert!(first_ready_root.load(Ordering::SeqCst));
            0
        });
        assert!(matches!(outcome, TaskOutcome::Value(0)));
        assert!(second_started.load(Ordering::SeqCst));
    }

    #[test]
    fn shared_shutdown_deadline_reports_and_joins_pending_services() {
        use crate::services::ServiceContext;

        static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        static CLEANED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        STARTED.store(false, Ordering::SeqCst);
        CLEANED.store(false, Ordering::SeqCst);
        let outcome =
            Executor::with_background_shutdown_grace(Duration::ZERO).run_with_root(|| {
                let service = register_service_with_prior_required_current(
                    "deadline-service",
                    true,
                    std::ptr::null_mut(),
                    |context: ServiceContext| {
                        context.ready().unwrap();
                        STARTED.store(true, Ordering::SeqCst);
                        while !current_task_cancel_requested() {
                            yield_now();
                        }
                        CLEANED.store(true, Ordering::SeqCst);
                        0
                    },
                )
                .unwrap();
                while !STARTED.load(Ordering::SeqCst) {
                    yield_now();
                }
                with_exec(|exec| {
                    exec.background_shutdown_deadline =
                        Some(Instant::now() - Duration::from_millis(1));
                    assert!(exec.background_drain_expired());
                    let report = exec.drain_expired_report(Vec::new());
                    assert_eq!(report.services, [service.0]);
                    assert!(report.jobs.is_empty());
                });
                0
            });
        assert!(matches!(outcome, TaskOutcome::Value(0)));
        assert!(CLEANED.load(Ordering::SeqCst));
    }

    #[test]
    fn service_failure_hook_consumes_startup_exception_and_drains() {
        use crate::services::ServiceContext;
        use std::ffi::c_void;

        static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        REPORTED.store(false, Ordering::SeqCst);
        let outcome = Executor::new().run_with_root(|| {
            let service = register_service_with_prior_required_current(
                "throw-during-startup",
                true,
                std::ptr::null_mut(),
                |_context: ServiceContext| {
                    let throwable = unsafe {
                        crate::collector::synthetic_object_for_tests(std::ptr::null(), 0)
                    };
                    unsafe { crate::exceptions::zirk_rt_throw(throwable.cast::<c_void>()) };
                    assert!(crate::exceptions::zirk_rt_has_pending_exception());
                    assert_eq!(service_failed_current(), Ok(()));
                    assert!(!crate::exceptions::zirk_rt_has_pending_exception());
                    REPORTED.store(true, Ordering::SeqCst);
                    0
                },
            )
            .unwrap();
            while !REPORTED.load(Ordering::SeqCst) {
                yield_now();
            }
            with_exec(|exec| {
                let failures = exec.services.failures();
                assert_eq!(failures.len(), 1);
                assert_eq!(failures[0].service, service);
                assert!(failures[0].during_startup);
                assert_eq!(
                    failures[0].message,
                    "service callback raised a Zirk exception"
                );
            });
            0
        });
        assert!(matches!(outcome, TaskOutcome::Value(0)));
    }

    #[test]
    fn service_failure_hook_consumes_post_readiness_exception_and_drains() {
        use crate::services::ServiceContext;
        use std::ffi::c_void;

        static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        REPORTED.store(false, Ordering::SeqCst);
        let outcome = Executor::new().run_with_root(|| {
            let service = register_service_with_prior_required_current(
                "throw-after-ready",
                true,
                std::ptr::null_mut(),
                |context: ServiceContext| {
                    context.ready().unwrap();
                    let throwable = unsafe {
                        crate::collector::synthetic_object_for_tests(std::ptr::null(), 0)
                    };
                    unsafe { crate::exceptions::zirk_rt_throw(throwable.cast::<c_void>()) };
                    assert_eq!(service_failed_current(), Ok(()));
                    assert!(!crate::exceptions::zirk_rt_has_pending_exception());
                    REPORTED.store(true, Ordering::SeqCst);
                    0
                },
            )
            .unwrap();
            while !REPORTED.load(Ordering::SeqCst) {
                yield_now();
            }
            with_exec(|exec| {
                let failures = exec.services.failures();
                assert_eq!(failures.len(), 1);
                assert_eq!(failures[0].service, service);
                assert!(!failures[0].during_startup);
            });
            0
        });
        assert!(matches!(outcome, TaskOutcome::Value(0)));
    }

    #[test]
    fn services_gate_dependencies_and_join_cleanup_in_reverse_start_order() {
        use crate::services::ServiceContext;
        use std::sync::{Arc, Mutex};

        let started = Arc::new(AtomicUsize::new(0));
        let cleaned = Arc::new(Mutex::new(Vec::new()));
        let started_root = Arc::clone(&started);
        let cleaned_root = Arc::clone(&cleaned);
        let outcome = Executor::new().run_with_root(move || {
            let first_started = Arc::clone(&started_root);
            let first_cleaned = Arc::clone(&cleaned_root);
            let first = register_service_current(
                "first",
                true,
                &[],
                std::ptr::null_mut(),
                move |ctx: ServiceContext| {
                    let id = ctx.id();
                    ctx.ready().unwrap();
                    first_started.fetch_add(1, Ordering::SeqCst);
                    while !current_task_cancel_requested() {
                        yield_now();
                    }
                    first_cleaned.lock().unwrap().push(id);
                    0
                },
            )
            .unwrap();
            let second_started = Arc::clone(&started_root);
            let second_cleaned = Arc::clone(&cleaned_root);
            register_service_current(
                "second",
                true,
                &[first],
                std::ptr::null_mut(),
                move |ctx: ServiceContext| {
                    let id = ctx.id();
                    ctx.ready().unwrap();
                    second_started.fetch_add(1, Ordering::SeqCst);
                    while !current_task_cancel_requested() {
                        yield_now();
                    }
                    second_cleaned.lock().unwrap().push(id);
                    0
                },
            )
            .unwrap();
            start_services_current().unwrap();
            while started_root.load(Ordering::SeqCst) != 2 {
                yield_now();
            }
            7
        });
        assert!(matches!(outcome, TaskOutcome::Value(7)));
        let stopped = cleaned.lock().unwrap();
        assert_eq!(stopped.len(), 2);
        assert!(
            stopped[0] > stopped[1],
            "cleanup follows reverse actual start order: {stopped:?}"
        );
    }

    #[test]
    fn service_return_before_ready_fails_startup_and_cleans_started_dependencies() {
        use crate::services::ServiceContext;
        use std::sync::{Arc, Mutex};

        let returned = Arc::new(AtomicUsize::new(0));
        let cleaned = Arc::new(Mutex::new(false));
        let returned_root = Arc::clone(&returned);
        let cleaned_root = Arc::clone(&cleaned);
        let outcome = Executor::new().run_with_root(move || {
            let cleanup = Arc::clone(&cleaned_root);
            let first = register_service_current(
                "ready-first",
                true,
                &[],
                std::ptr::null_mut(),
                move |ctx: ServiceContext| {
                    ctx.ready().unwrap();
                    while !current_task_cancel_requested() {
                        yield_now();
                    }
                    *cleanup.lock().unwrap() = true;
                    0
                },
            )
            .unwrap();
            let returned = Arc::clone(&returned_root);
            register_service_current(
                "early-return",
                true,
                &[first],
                std::ptr::null_mut(),
                move |_ctx: ServiceContext| {
                    returned.store(1, Ordering::SeqCst);
                    0
                },
            )
            .unwrap();
            start_services_current().unwrap();
            while returned_root.load(Ordering::SeqCst) == 0 {
                yield_now();
            }
            // Let the failed service's terminal transition and startup drain
            // run before the root itself requests application shutdown.
            yield_now();
            9
        });
        assert!(matches!(outcome, TaskOutcome::Value(9)));
        assert!(
            *cleaned.lock().unwrap(),
            "started dependency cleanup must finish before executor return"
        );
    }

    #[test]
    fn service_admission_checks_executor_task_quota_before_inserting_tcb() {
        use crate::services::ServiceContext;

        let outcome = Executor::new().run_with_root(|| {
            register_service_current(
                "quota",
                true,
                &[],
                std::ptr::null_mut(),
                |_ctx: ServiceContext| 0,
            )
            .unwrap();
            // Simulate the boundary of active tasks without allocating all
            // coroutine stacks just to exercise the admission guard.
            with_exec(|exec| exec.active_tasks = crate::task::MAX_ACTIVE_TASKS);
            assert_eq!(
                start_services_current(),
                Err(ServiceError::TaskCapacityReached)
            );
            with_exec(|exec| {
                assert!(
                    exec.service_tasks.is_empty(),
                    "quota rejection must precede TCB insertion"
                );
                assert!(exec.service_callbacks.is_empty());
                assert!(exec.timers.is_empty());
                exec.active_tasks = 1;
            });
            0
        });
        assert!(matches!(outcome, TaskOutcome::Value(0)));
    }

    #[test]
    fn dependency_waiting_service_capture_is_gc_rooted_until_cleanup_finishes() {
        let _collector_guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();
        use crate::services::ServiceContext;
        use std::sync::Arc;

        let dependent_started = Arc::new(AtomicUsize::new(0));
        let cleanup_kept_capture = Arc::new(AtomicUsize::new(0));
        let dependent_started_root = Arc::clone(&dependent_started);
        let cleanup_kept_capture_root = Arc::clone(&cleanup_kept_capture);
        let outcome = Executor::new().run_with_root(move || {
            let capture =
                unsafe { crate::collector::synthetic_object_for_tests(std::ptr::null(), 0) };
            let first = register_service_current(
                "gated-prerequisite",
                true,
                &[],
                std::ptr::null_mut(),
                move |context: ServiceContext| {
                    // Leave the dependent unstarted for one forced collection.
                    yield_now();
                    context.ready().unwrap();
                    while !current_task_cancel_requested() {
                        yield_now();
                    }
                    0
                },
            )
            .unwrap();
            let dependent_started = Arc::clone(&dependent_started_root);
            let cleanup_kept_capture = Arc::clone(&cleanup_kept_capture_root);
            let capture_bits = capture as usize;
            register_service_current(
                "capture-waiter",
                true,
                &[first],
                capture,
                move |context: ServiceContext| {
                    context.ready().unwrap();
                    dependent_started.store(1, Ordering::SeqCst);
                    while !current_task_cancel_requested() {
                        yield_now();
                    }
                    crate::collector::collect_for_tests();
                    assert!(
                        crate::collector::is_live_for_tests(capture_bits as *mut std::ffi::c_void,),
                        "the capture root must stay live throughout cooperative cleanup"
                    );
                    cleanup_kept_capture.store(1, Ordering::SeqCst);
                    0
                },
            )
            .unwrap();
            start_services_current().unwrap();
            yield_now();
            crate::collector::collect_for_tests();
            assert!(
                crate::collector::is_live_for_tests(capture),
                "a dependency-blocked service capture must be traced by the executor"
            );
            while dependent_started_root.load(Ordering::SeqCst) == 0 {
                yield_now();
            }
            0
        });
        assert!(matches!(outcome, TaskOutcome::Value(0)));
        assert_eq!(cleanup_kept_capture.load(Ordering::SeqCst), 1);
        crate::collector::reset_state_for_tests();
    }

    #[test]
    fn service_panic_before_ready_records_startup_failure_and_drains_dependencies() {
        use crate::services::ServiceContext;
        use std::sync::Arc;

        let dependency_cleaned = Arc::new(AtomicUsize::new(0));
        let dependency_cleaned_root = Arc::clone(&dependency_cleaned);
        let outcome = Executor::new().run_with_root(move || {
            let cleaned = Arc::clone(&dependency_cleaned_root);
            let dependency = register_service_current(
                "dependency",
                true,
                &[],
                std::ptr::null_mut(),
                move |context: ServiceContext| {
                    context.ready().unwrap();
                    while !current_task_cancel_requested() {
                        yield_now();
                    }
                    cleaned.store(1, Ordering::SeqCst);
                    0
                },
            )
            .unwrap();
            let failed = register_service_current(
                "startup-panic",
                true,
                &[dependency],
                std::ptr::null_mut(),
                |_context: ServiceContext| -> usize { panic!("injected before ready") },
            )
            .unwrap();
            start_services_current().unwrap();
            while matches!(
                with_exec(|exec| exec.services.lifecycle()),
                ServiceState::Starting | ServiceState::Ready
            ) {
                yield_now();
            }
            with_exec(|exec| {
                let failures = exec.services.failures();
                assert_eq!(failures.len(), 1);
                assert_eq!(failures[0].service, failed);
                assert!(failures[0].during_startup);
            });
            while with_exec(|exec| exec.services.lifecycle()) != ServiceState::Stopped {
                yield_now();
            }
            with_exec(|exec| {
                assert_eq!(
                    exec.active_tasks, 1,
                    "only root remains active after service cleanup"
                );
                assert!(exec.service_tasks.is_empty());
                assert!(exec.service_task_ids.is_empty());
                assert!(
                    exec.service_callbacks.is_empty(),
                    "never-started and drained callback roots are released"
                );
                assert!(exec.timers.is_empty());
                assert_eq!(exec.timers.active_registrations(), 0);
            });
            1
        });
        assert!(matches!(outcome, TaskOutcome::Value(1)));
        assert_eq!(dependency_cleaned.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn service_panic_after_ready_records_runtime_failure_and_drains_dependencies() {
        use crate::services::ServiceContext;
        use std::sync::Arc;

        let dependency_cleaned = Arc::new(AtomicUsize::new(0));
        let dependency_cleaned_root = Arc::clone(&dependency_cleaned);
        let outcome = Executor::new().run_with_root(move || {
            let cleaned = Arc::clone(&dependency_cleaned_root);
            let dependency = register_service_current(
                "ready-dependency",
                true,
                &[],
                std::ptr::null_mut(),
                move |context: ServiceContext| {
                    context.ready().unwrap();
                    while !current_task_cancel_requested() {
                        yield_now();
                    }
                    cleaned.store(1, Ordering::SeqCst);
                    0
                },
            )
            .unwrap();
            let failed = register_service_current(
                "runtime-panic",
                true,
                &[dependency],
                std::ptr::null_mut(),
                |context: ServiceContext| -> usize {
                    context.ready().unwrap();
                    panic!("injected after ready")
                },
            )
            .unwrap();
            start_services_current().unwrap();
            while matches!(
                with_exec(|exec| exec.services.lifecycle()),
                ServiceState::Starting | ServiceState::Ready
            ) {
                yield_now();
            }
            with_exec(|exec| {
                let failures = exec.services.failures();
                assert_eq!(failures.len(), 1);
                assert_eq!(failures[0].service, failed);
                assert!(!failures[0].during_startup);
            });
            while with_exec(|exec| exec.services.lifecycle()) != ServiceState::Stopped {
                yield_now();
            }
            with_exec(|exec| {
                assert_eq!(exec.active_tasks, 1);
                assert!(exec.service_tasks.is_empty());
                assert!(exec.service_task_ids.is_empty());
                assert!(exec.service_callbacks.is_empty());
                assert!(exec.timers.is_empty());
                assert_eq!(exec.timers.active_registrations(), 0);
            });
            2
        });
        assert!(matches!(outcome, TaskOutcome::Value(2)));
        assert_eq!(dependency_cleaned.load(Ordering::SeqCst), 1);
    }
}
