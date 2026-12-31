//! Bridge protocol futures to Zirk's owning stackful executor.
//!
//! Lightweight transport futures are polled on their owning Zirk task stack;
//! stack-heavy protocol state machines can instead run on the native reactor
//! through [`spawn_on_reactor`]. Tokio wakers publish a task id when resuming
//! Zirk work. The reactor runs on a native thread or, while no Zirk task is
//! ready, on the stack of the executor (see [`relief`]); it never enters
//! generated code or inspects task-local GC roots.

use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Wake, Waker};
use tokio::task::JoinHandle;

use crate::executor::{
    current_executor_id, current_task, current_task_cancel_requested, network_event_epoch,
    park_current_for_network_event_if_unchanged,
};
use crate::task::TaskId;

static NETWORK_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

fn runtime() -> &'static tokio::runtime::Runtime {
    NETWORK_RUNTIME.get_or_init(|| {
        let reactor = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("failed to initialize Zirk's network reactor");
        std::thread::Builder::new()
            .name("zirk-network-reactor".to_owned())
            .spawn(|| relief::stand_in(runtime()))
            .expect("failed to start Zirk's network thread");
        reactor
    })
}

pub(crate) use relief::{drive_while_idle, settle, wake_driver};

/// Operations that whoever runs the first reactor polls by itself, instead of
/// giving them to Tokio's scheduler. That one asks the system for news between
/// any task and the end of the wait of the program, which on macOS puts the
/// thread to sleep for longer than a whole request takes.
mod beside {
    use std::collections::VecDeque;
    use std::future::Future;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::task::{Context, Poll, Wake, Waker};

    use tokio::sync::oneshot;

    /// Rounds of woken operations before the reactor looks at the system.
    const ROUNDS: usize = 16;

    struct Woken {
        operations: VecDeque<Arc<Operation>>,
        /// Whoever runs the reactor now.
        runner: Option<Waker>,
    }

    static WOKEN: Mutex<Woken> = Mutex::new(Woken {
        operations: VecDeque::new(),
        runner: None,
    });

    fn woken() -> MutexGuard<'static, Woken> {
        WOKEN.lock().unwrap_or_else(PoisonError::into_inner)
    }

    struct Operation {
        future: Mutex<Option<Pin<Box<dyn Future<Output = ()> + Send>>>>,
        queued: AtomicBool,
        stopped: AtomicBool,
    }

    impl Wake for Operation {
        fn wake(self: Arc<Self>) {
            if self.queued.swap(true, Ordering::AcqRel) {
                return;
            }
            let runner = {
                let mut woken = woken();
                woken.operations.push_back(self);
                woken.runner.take()
            };
            if let Some(runner) = runner {
                runner.wake();
            }
        }

        fn wake_by_ref(self: &Arc<Self>) {
            if !self.queued.load(Ordering::Acquire) {
                Arc::clone(self).wake();
            }
        }
    }

    impl Operation {
        fn poll(self: Arc<Self>) {
            self.queued.store(false, Ordering::Release);
            let mut future = self.future.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(running) = future.as_mut() else {
                return;
            };
            let ended = self.stopped.load(Ordering::Acquire) || {
                let waker = Waker::from(Arc::clone(&self));
                let mut context = Context::from_waker(&waker);
                // A panic ends this operation alone, as in a task of Tokio.
                catch_unwind(AssertUnwindSafe(|| running.as_mut().poll(&mut context)))
                    .map_or(true, |polled| polled.is_ready())
            };
            if ended {
                let ended = future.take();
                drop(future);
                let _ = catch_unwind(AssertUnwindSafe(|| drop(ended)));
            }
        }
    }

    /// Polls every woken operation. `context` is woken when there are more.
    pub(super) fn poll(context: &Context<'_>) {
        for _ in 0..ROUNDS {
            let operations = {
                let mut woken = woken();
                if woken.operations.is_empty() {
                    woken.runner = Some(context.waker().clone());
                    return;
                }
                std::mem::take(&mut woken.operations)
            };
            for operation in operations {
                operation.poll();
            }
        }
        context.waker().wake_by_ref();
    }

    /// Nobody runs the reactor from now on, so nobody has to be woken.
    pub(super) fn leave() {
        woken().runner = None;
    }

    pub(super) struct Handle<T> {
        operation: Arc<Operation>,
        result: oneshot::Receiver<T>,
    }

    pub(super) fn spawn<F>(future: F) -> Handle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let (sender, result) = oneshot::channel();
        let operation = Arc::new(Operation {
            future: Mutex::new(Some(Box::pin(tokio::task::unconstrained(async move {
                let _ = sender.send(future.await);
            })))),
            queued: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        });
        Arc::clone(&operation).wake();
        Handle { operation, result }
    }

    impl<T> Future for Handle<T> {
        type Output = Result<T, super::ReactorStopped>;

        fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
            Pin::new(&mut self.result)
                .poll(context)
                .map_err(|_| super::ReactorStopped)
        }
    }

    impl<T> Drop for Handle<T> {
        fn drop(&mut self) {
            self.operation.stopped.store(true, Ordering::Release);
            Arc::clone(&self.operation).wake();
        }
    }
}

/// Who runs the first reactor. The thread of the program does while it has
/// nothing else to run, so a request and its response do not cross threads.
/// A crowd of connections is left to the native threads: then the program has
/// enough to do with their requests.
/// Whenever it stays away for longer than [`relief::PATIENCE`], as a handler
/// that computes does, a native thread takes its place until it returns.
mod relief {
    use std::future::poll_fn;
    use std::pin::pin;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread::Thread;
    use std::time::{Duration, Instant};

    use tokio::runtime::Runtime;
    use tokio::sync::Notify;

    /// How long the reactor may go without anyone running it.
    const PATIENCE: Duration = Duration::from_millis(1);
    /// Looks at an unchanged turn before sleeping until it changes.
    const LOOKS: u32 = 8;

    /// Odd while an executor runs the reactor.
    static TURN: AtomicUsize = AtomicUsize::new(0);
    /// Set by the one executor that may run it.
    static TAKEN: AtomicBool = AtomicBool::new(false);
    /// Ends the wait of that executor.
    static WAKE_DRIVER: Notify = Notify::const_new();
    /// Set while the native thread runs the reactor.
    static STANDING_IN: AtomicBool = AtomicBool::new(false);
    static STEP_ASIDE: Notify = Notify::const_new();
    /// Set while the native thread sleeps until the turn changes.
    static RESTING: AtomicBool = AtomicBool::new(false);
    static NATIVE: OnceLock<Thread> = OnceLock::new();

    /// Has the native thread look now.
    pub(super) fn hurry() {
        if let Some(native) = NATIVE.get() {
            native.unpark();
        }
    }

    /// Runs the reactor until the notice arrives.
    async fn until(notice: &Notify) {
        let mut notice = pin!(notice.notified());
        poll_fn(|context| {
            super::beside::poll(context);
            notice.as_mut().poll(context)
        })
        .await;
        super::beside::leave();
    }

    pub(crate) fn wake_driver() {
        WAKE_DRIVER.notify_one();
    }

    /// Runs the reactor on this thread until [`wake_driver`] or `limit`.
    /// Returns `false` at once where there is no reactor, or someone else has to
    /// run it.
    pub(crate) fn drive_while_idle(limit: Duration, signal_poll: Duration) -> bool {
        let Some(runtime) = super::NETWORK_RUNTIME.get() else {
            return false;
        };
        if super::CROWDED.load(Ordering::Relaxed) {
            return false;
        }
        if TAKEN.swap(true, Ordering::AcqRel) {
            return false;
        }
        let _place = Place::take();
        if STANDING_IN.load(Ordering::SeqCst) {
            STEP_ASIDE.notify_one();
        }
        // Signal handlers only publish a flag, so it has to be looked at.
        let deadline = Instant::now() + limit;
        while !crate::host_signal::is_pending() {
            let left = deadline.saturating_duration_since(Instant::now());
            let woken = runtime.block_on(async {
                tokio::time::timeout(left.min(signal_poll), until(&WAKE_DRIVER)).await
            });
            if woken.is_ok() || left <= signal_poll {
                break;
            }
        }
        true
    }

    /// Turns of the reactor that let stopped operations end, and those that end
    /// because of them.
    const LAST_TURNS: usize = 16;
    /// How long the end of the program waits for its turn at the reactor.
    const LAST_WAIT: Duration = Duration::from_millis(100);

    /// Ends the operations that the program stopped, before the process does.
    /// Windows resets the connections that a process still has when it ends,
    /// instead of closing them.
    pub(crate) fn settle() {
        let Some(runtime) = super::NETWORK_RUNTIME.get() else {
            return;
        };
        let deadline = Instant::now() + LAST_WAIT;
        while TAKEN.swap(true, Ordering::AcqRel) {
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let _place = Place::take();
        if STANDING_IN.load(Ordering::SeqCst) {
            STEP_ASIDE.notify_one();
        }
        // Until the native thread leaves the reactor, waiting on it here would
        // not run its tasks.
        while STANDING_IN.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(Duration::from_micros(50));
        }
        runtime.block_on(async {
            for _ in 0..LAST_TURNS {
                poll_fn(|context| {
                    super::beside::poll(context);
                    std::task::Poll::Ready(())
                })
                .await;
                tokio::task::yield_now().await;
            }
            super::beside::leave();
        });
    }

    struct Place;

    impl Place {
        fn take() -> Self {
            Self::next_turn();
            Self
        }

        fn next_turn() {
            TURN.fetch_add(1, Ordering::SeqCst);
            if RESTING.load(Ordering::SeqCst)
                && RESTING.swap(false, Ordering::SeqCst)
                && let Some(native) = NATIVE.get()
            {
                native.unpark();
            }
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            Self::next_turn();
            TAKEN.store(false, Ordering::Release);
        }
    }

    /// The native thread.
    pub(super) fn stand_in(runtime: &Runtime) {
        let _ = NATIVE.set(std::thread::current());
        let mut seen = TURN.load(Ordering::SeqCst);
        let mut looks = 0;
        loop {
            std::thread::park_timeout(PATIENCE);
            let turn = TURN.load(Ordering::SeqCst);
            if turn != seen {
                seen = turn;
                looks = 0;
                continue;
            }
            if turn % 2 == 1 {
                looks += 1;
                if looks >= LOOKS {
                    RESTING.store(true, Ordering::SeqCst);
                    while TURN.load(Ordering::SeqCst) == turn && RESTING.load(Ordering::SeqCst) {
                        std::thread::park();
                    }
                    RESTING.store(false, Ordering::SeqCst);
                    looks = 0;
                }
                continue;
            }
            STANDING_IN.store(true, Ordering::SeqCst);
            if TURN.load(Ordering::SeqCst) == turn {
                runtime.block_on(until(&STEP_ASIDE));
            }
            STANDING_IN.store(false, Ordering::SeqCst);
        }
    }
}

fn new_reactor(name: &str) -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_io()
        .enable_time()
        .thread_name(name)
        .build()
}

pub(crate) fn processors() -> usize {
    static PROCESSORS: OnceLock<usize> = OnceLock::new();
    *PROCESSORS.get_or_init(|| std::thread::available_parallelism().map_or(1, usize::from))
}

/// The program, both reactors, and one for everything else.
const PROCESSORS_FOR_TWO: usize = 4;

/// The reactor that shares the connections of a busy server, or `None` where
/// it would only take time from the thread that runs the program.
fn second_runtime() -> Option<&'static tokio::runtime::Runtime> {
    static SECOND: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    SECOND
        .get_or_init(|| {
            (processors() >= PROCESSORS_FOR_TWO)
                .then(|| new_reactor("zirk-network-reactor-2").ok())
                .flatten()
        })
        .as_ref()
}

/// Connections that each reactor serves.
static SERVED: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

/// Server connections open now.
pub(crate) fn open_connections() -> usize {
    SERVED
        .iter()
        .map(|served| served.load(Ordering::Relaxed))
        .sum()
}

/// Whether the first reactor has more connections than the thread of the
/// program serves by itself faster than with help.
static CROWDED: AtomicBool = AtomicBool::new(false);

/// The place of a server connection on one reactor, where it stays: reactors
/// that passed work to each other would wake one another at every request. The
/// second one is used only once the first has several connections.
pub(crate) struct ConnectionPlace {
    second: Option<&'static tokio::runtime::Runtime>,
}

impl ConnectionPlace {
    /// Connections that the thread of the program serves faster alone.
    const FEW: usize = 4;

    pub(crate) fn take() -> Self {
        let [first, second] = [0, 1].map(|index: usize| SERVED[index].load(Ordering::Relaxed));
        let second = Self::belongs_on_second(first, second)
            .then(second_runtime)
            .flatten();
        Self::on(second)
    }

    /// The reactor where every stream begins.
    pub(crate) fn first() -> Self {
        Self::on(None)
    }

    fn on(second: Option<&'static tokio::runtime::Runtime>) -> Self {
        SERVED[usize::from(second.is_some())].fetch_add(1, Ordering::Relaxed);
        Self::count();
        Self { second }
    }

    /// Where a connection goes when the reactors serve this many.
    fn belongs_on_second(first: usize, second: usize) -> bool {
        first >= Self::FEW && second < first
    }

    fn count() {
        let served = open_connections();
        let before = CROWDED.load(Ordering::Relaxed);
        let now = match processors() {
            1 => false,
            2..PROCESSORS_FOR_TWO => answer_time::is_long() && Self::crowded(before, served),
            _ => Self::crowded(before, served),
        };
        if now != before {
            CROWDED.store(now, Ordering::Relaxed);
            relief::hurry();
        }
    }

    /// Whether this many are a crowd. It takes fewer to stop being one, so a
    /// connection that comes and goes does not change it every time.
    fn crowded(before: bool, served: usize) -> bool {
        served > if before { Self::FEW / 2 } else { Self::FEW }
    }

    /// Moves an accepted stream to this place.
    pub(crate) fn adopt(
        &self,
        stream: tokio::net::TcpStream,
    ) -> std::io::Result<tokio::net::TcpStream> {
        let Some(second) = self.second else {
            return Ok(stream);
        };
        let stream = stream.into_std()?;
        let _entered = second.handle().enter();
        tokio::net::TcpStream::from_std(stream)
    }

    pub(crate) fn spawn<F>(&self, future: F) -> ReactorTask<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        match self.second {
            Some(second) => ReactorTask(Running::Tokio(second.spawn(future))),
            None => {
                runtime();
                ReactorTask(Running::Beside(beside::spawn(future)))
            }
        }
    }
}

impl Drop for ConnectionPlace {
    fn drop(&mut self) {
        SERVED[usize::from(self.second.is_some())].fetch_sub(1, Ordering::Relaxed);
        Self::count();
    }
}

/// How long the program takes to answer a request, apart from the network.
///
/// With few processors a crowd has a single reactor. Handing it each request
/// costs more than it saves when the program has almost nothing to do.
pub(crate) mod answer_time {
    use super::*;
    use std::sync::Mutex;
    use std::time::Instant;

    /// Requests from one that is timed to the next.
    const EVERY: u32 = 32;
    /// Nanoseconds from which the help pays for itself, measured without it.
    /// The same answer takes about 700 more with it, since the request comes
    /// from another processor, so this is also when to stop asking for it.
    pub(super) const LONG: u64 = 1_900;
    /// The least time between two changes, in nanoseconds.
    pub(super) const HOLD: u64 = 50_000_000;
    const LONGEST_HOLD: u64 = 10_000_000_000;

    static ASKED: AtomicU32 = AtomicU32::new(0);
    static USUAL: AtomicU64 = AtomicU64::new(0);
    static IS_LONG: AtomicBool = AtomicBool::new(false);
    static CHANGES: Mutex<Changes> = Mutex::new(Changes {
        last: None,
        hold: HOLD,
    });

    /// When the answer last changed, and how long it must stay as it is.
    pub(super) struct Changes {
        pub(super) last: Option<Instant>,
        pub(super) hold: u64,
    }

    impl Changes {
        /// Whether it may change now. An answer near the limit waits longer
        /// each time, so it does not spend its time changing.
        pub(super) fn allows(&mut self, now: Instant) -> bool {
            if let Some(last) = self.last {
                let since = u64::try_from((now - last).as_nanos()).unwrap_or(u64::MAX);
                if since < self.hold {
                    return false;
                }
                self.hold = if since < self.hold * 4 {
                    (self.hold * 2).min(LONGEST_HOLD)
                } else {
                    HOLD
                };
            }
            self.last = Some(now);
            true
        }
    }

    pub(super) fn is_long() -> bool {
        IS_LONG.load(Ordering::Relaxed)
    }

    /// Runs what answers a request, and times one of every few.
    pub(crate) fn of<T>(answer: impl FnOnce() -> T) -> T {
        if !(2..PROCESSORS_FOR_TWO).contains(&processors())
            || !ASKED.fetch_add(1, Ordering::Relaxed).is_multiple_of(EVERY)
        {
            return answer();
        }
        let started = Instant::now();
        let answered = answer();
        let took = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let usual = usual_after(USUAL.load(Ordering::Relaxed), took);
        USUAL.store(usual, Ordering::Relaxed);
        let now = usual >= LONG;
        if now != is_long()
            && CHANGES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .allows(started)
        {
            IS_LONG.store(now, Ordering::Relaxed);
            ConnectionPlace::count();
        }
        answered
    }

    /// Follows a change within a few samples. A single one that was
    /// interrupted counts for at most twice the usual.
    pub(super) fn usual_after(usual: u64, took: u64) -> u64 {
        if usual == 0 {
            return took.max(1);
        }
        (usual * 7 + took.min(usual * 2)).div_ceil(8)
    }
}

/// A native protocol operation polled by the bounded Tokio reactor instead
/// of on a Zirk task stack. Dropping the owner future aborts the Tokio
/// operation, so cancellation cannot leave a detached handshake running.
pub(crate) struct ReactorTask<T>(Running<T>);

enum Running<T> {
    Tokio(JoinHandle<T>),
    Beside(beside::Handle<T>),
}

/// The operation panicked or was stopped.
#[derive(Debug)]
pub(crate) struct ReactorStopped;

impl<T> Future for ReactorTask<T> {
    type Output = Result<T, ReactorStopped>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        match &mut self.0 {
            Running::Tokio(task) => Pin::new(task).poll(context).map_err(|_| ReactorStopped),
            Running::Beside(task) => Pin::new(task).poll(context),
        }
    }
}

impl<T> Drop for ReactorTask<T> {
    fn drop(&mut self) {
        if let Running::Tokio(task) = &self.0 {
            task.abort();
        }
    }
}

/// Schedules stack-heavy native protocol work on Tokio's OS worker. The
/// returned future is awaited through [`block_on_current`], which resumes the
/// originating Zirk task when the worker publishes its result.
pub(crate) fn spawn_on_reactor<F>(future: F) -> ReactorTask<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    ReactorTask(Running::Tokio(runtime().spawn(future)))
}

/// Starts a reactor-owned protocol task whose lifetime is controlled by an
/// explicit abort handle held by the owning Zirk resource.
pub(crate) fn spawn_detached_on_reactor<F>(future: F) -> tokio::task::AbortHandle
where
    F: Future<Output = ()> + Send + 'static,
{
    runtime().spawn(future).abort_handle()
}

struct TaskWake {
    executor_id: u64,
    task: TaskId,
}

impl Wake for TaskWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        crate::executor::notify_network_task(self.executor_id, self.task);
    }
}

/// Polls a lightweight Rust I/O future on the current Zirk task stack.
///
/// A pending future parks the current task. Tokio's reactor runs independently
/// and wakes this task through the executor's targeted wake queue. Cancellation
/// drops the future on the task's stack before returning to the caller.
pub(crate) fn block_on_current<F: Future>(future: F) -> Result<F::Output, NetworkFutureError> {
    let task = current_task();
    let waker = Waker::from(Arc::new(TaskWake {
        executor_id: current_executor_id(),
        task,
    }));
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);

    loop {
        if current_task_cancel_requested() {
            return Err(NetworkFutureError::Cancelled);
        }

        // Network resources such as TcpStream bind to the Tokio runtime when
        // first polled. Enter only around the poll; no protocol code runs on a
        // Tokio worker thread.
        let epoch = network_event_epoch();
        let result = {
            let _entered = runtime().handle().enter();
            future.as_mut().poll(&mut context)
        };
        match result {
            Poll::Ready(output) => return Ok(output),
            Poll::Pending => match park_current_for_network_event_if_unchanged(epoch) {
                crate::executor::NetworkPark::EventOccurred => continue,
                crate::executor::NetworkPark::Parked => {}
                crate::executor::NetworkPark::CapacityExceeded => {
                    return Err(NetworkFutureError::CapacityExceeded);
                }
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NetworkFutureError {
    Cancelled,
    CapacityExceeded,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::{Executor, await_task, cancel_current, spawn, yield_now};
    use bytes::Bytes;
    use http_body_util::{BodyExt, Full};
    use hyper::{Method, Request, Response, StatusCode};
    use hyper_util::rt::TokioIo;
    use std::net::TcpListener;

    struct PendingDropProbe(Arc<std::sync::atomic::AtomicBool>);

    impl Future for PendingDropProbe {
        type Output = ();

        fn poll(self: std::pin::Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<Self::Output> {
            Poll::Pending
        }
    }

    impl Drop for PendingDropProbe {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[test]
    fn loopback_read_parks_only_its_task_and_resumes_on_the_owner() {
        let _gc_guard = crate::collector::test_support::test_guard();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let progress = Arc::new(AtomicUsize::new(0));
        let rooted_handle = Arc::new(AtomicUsize::new(0));

        let progress_task = Arc::clone(&progress);
        let progress_rooted_handle = Arc::clone(&rooted_handle);
        let outcome = Executor::new().run_with_root(move || {
            let server_task = spawn(move || {
                let (stream, _) = block_on_current(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    listener.accept().await.unwrap()
                })
                .unwrap();
                let server_thread = std::thread::current().id();
                let handler =
                    hyper::service::service_fn(move |request: Request<hyper::body::Incoming>| {
                        assert_eq!(
                            std::thread::current().id(),
                            server_thread,
                            "HTTP handler must execute on its owning Zirk task"
                        );
                        let _task = crate::executor::current_task();
                        async move {
                            assert_eq!(*request.method(), Method::from_bytes(b"QUERY").unwrap());
                            assert_eq!(request.uri().path(), "/probe");
                            assert_eq!(
                                request.headers().get("content-type").unwrap(),
                                "application/query+json"
                            );
                            assert_eq!(
                                request.into_body().collect().await.unwrap().to_bytes(),
                                Bytes::from_static(b"{\"q\":\"zirk\"}")
                            );
                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .body(Full::new(Bytes::from_static(b"ok")))
                                    .unwrap(),
                            )
                        }
                    });
                let connection = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), handler);
                block_on_current(connection).unwrap().unwrap();
                19
            });
            let client_task = spawn(move || {
                let object = unsafe { crate::zirk_rt_alloc(64, 8) };
                unsafe { *((object as *mut usize).add(3)) = 0x0ddc_0ffe };
                rooted_handle.store(object as usize, Ordering::Release);
                let mut rooted = object;
                let mut roots = [(&mut rooted as *mut *mut std::ffi::c_void).cast()];
                unsafe { crate::zirk_rt_push_frame(roots.as_mut_ptr(), roots.len() as i64) };
                let stream = block_on_current(async move {
                    tokio::net::TcpStream::connect(address).await.unwrap()
                })
                .unwrap();
                let (mut sender, connection) =
                    block_on_current(hyper::client::conn::http1::handshake(TokioIo::new(stream)))
                        .unwrap()
                        .unwrap();
                {
                    let _entered = runtime().handle().enter();
                    tokio::spawn(async move {
                        let _ = connection.await;
                    });
                }
                let request = Request::builder()
                    .method(Method::from_bytes(b"QUERY").unwrap())
                    .uri("/probe")
                    .header("host", address.to_string())
                    .header("content-type", "application/query+json")
                    .header("connection", "close")
                    .body(Full::new(Bytes::from_static(b"{\"q\":\"zirk\"}")))
                    .unwrap();
                let response = block_on_current(sender.send_request(request))
                    .unwrap()
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let body = block_on_current(response.into_body().collect())
                    .unwrap()
                    .unwrap()
                    .to_bytes();
                assert_eq!(&body[..], b"ok");
                assert_eq!(unsafe { *((rooted as *mut usize).add(3)) }, 0x0ddc_0ffe);
                crate::zirk_rt_pop_frame();
                17
            });
            let unrelated = spawn(move || {
                // Collect while the socket task is parked. Its generated-style
                // shadow frame must remain discoverable from the suspended TCB.
                crate::collector::collect_for_tests();
                assert!(crate::collector::is_live_for_tests(
                    progress_rooted_handle.load(Ordering::Acquire) as *mut std::ffi::c_void
                ));
                for _ in 0..8 {
                    progress_task.fetch_add(1, Ordering::AcqRel);
                    yield_now();
                }
                0
            });
            assert_eq!(await_task(client_task), 17);
            assert_eq!(await_task(server_task), 19);
            assert_eq!(await_task(unrelated), 0);
            assert!(progress.load(Ordering::Acquire) >= 3);
            0
        });

        assert!(matches!(outcome, crate::task::TaskOutcome::Value(0)));
    }

    #[test]
    fn cancellation_drops_a_pending_future_on_its_task_stack() {
        let observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task_observed = Arc::clone(&observed);
        let future_dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task_future_dropped = Arc::clone(&future_dropped);
        let outcome = Executor::new().run_with_root(move || {
            let waiting = spawn(move || {
                assert_eq!(
                    block_on_current(PendingDropProbe(task_future_dropped.clone())).unwrap_err(),
                    NetworkFutureError::Cancelled
                );
                assert!(task_future_dropped.load(Ordering::Acquire));
                task_observed.store(true, Ordering::Release);
                0
            });
            yield_now();
            cancel_current(waiting);
            yield_now();
            assert!(observed.load(Ordering::Acquire));
            0
        });
        assert!(matches!(outcome, crate::task::TaskOutcome::Value(0)));
        assert!(future_dropped.load(Ordering::Acquire));
    }

    #[test]
    fn protocol_work_goes_on_while_the_program_computes() {
        let outcome = Executor::new().run_with_root(|| {
            let owner_thread = std::thread::current().id();
            let place = ConnectionPlace::first();
            // One that the reactor polls by itself, and one of Tokio.
            let done = Arc::new(AtomicUsize::new(0));
            let work = |done: Arc<AtomicUsize>| async move {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                done.fetch_add(1, Ordering::AcqRel);
                std::thread::current().id()
            };
            let beside = place.spawn(work(Arc::clone(&done)));
            let task = spawn_on_reactor(work(Arc::clone(&done)));
            // Never gives its turn away until both have ended.
            let started = std::time::Instant::now();
            while done.load(Ordering::Acquire) < 2 {
                assert!(started.elapsed() < std::time::Duration::from_secs(20));
                std::hint::spin_loop();
            }
            assert_ne!(block_on_current(beside).unwrap().unwrap(), owner_thread);
            assert_ne!(block_on_current(task).unwrap().unwrap(), owner_thread);
            0
        });
        assert!(matches!(outcome, crate::task::TaskOutcome::Value(0)));
    }

    #[test]
    fn an_operation_that_panics_or_is_dropped_ends_alone() {
        let outcome = Executor::new().run_with_root(|| {
            let place = ConnectionPlace::first();
            let panicked = place.spawn(async { panic!("one connection fails") });
            let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
            drop(place.spawn(PendingDropProbe(Arc::clone(&dropped))));
            let healthy = place.spawn(async {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                7
            });
            let panicked: Result<(), _> = block_on_current(panicked).unwrap();
            assert!(panicked.is_err());
            assert_eq!(block_on_current(healthy).unwrap().unwrap(), 7);
            assert!(dropped.load(Ordering::Acquire));
            0
        });
        assert!(matches!(outcome, crate::task::TaskOutcome::Value(0)));
    }

    #[test]
    fn a_crowd_does_not_start_and_end_with_the_same_connection() {
        let few = ConnectionPlace::FEW;
        assert!(!ConnectionPlace::crowded(false, few));
        assert!(ConnectionPlace::crowded(false, few + 1));
        assert!(ConnectionPlace::crowded(true, few));
        assert!(!ConnectionPlace::crowded(true, few / 2));
    }

    #[test]
    fn what_usually_takes_an_answer_follows_a_change_but_not_one_interruption() {
        use answer_time::{LONG, usual_after};
        let quick = usual_after(0, 400);
        assert_eq!(quick, 400);
        assert!(usual_after(quick, 5_000_000) < LONG);
        let slower = (0..40).fold(quick, |usual, _| usual_after(usual, 4_000));
        assert!(slower >= LONG, "{slower}");
        let quick_again = (0..40).fold(slower, |usual, _| usual_after(usual, 400));
        assert!(quick_again < LONG, "{quick_again}");
    }

    #[test]
    fn an_answer_near_the_limit_changes_less_and_less_often() {
        use answer_time::{Changes, HOLD};
        let mut changes = Changes {
            last: None,
            hold: HOLD,
        };
        let start = std::time::Instant::now();
        let step = std::time::Duration::from_nanos(HOLD);
        // It asks for a change at every step.
        let made: Vec<u32> = (0..64)
            .filter(|&at| changes.allows(start + step * at))
            .collect();
        assert_eq!(made, [0, 1, 3, 7, 15, 31, 63]);
        // Once it has settled for long, it may change soon again.
        assert!(changes.allows(start + step * 10_000));
        assert!(changes.allows(start + step * 10_001));
    }

    #[test]
    fn cancelling_a_zirk_wait_aborts_its_reactor_operation() {
        struct DropFlag(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task_started = Arc::clone(&started);
        let task_dropped = Arc::clone(&dropped);
        let outcome = Executor::new().run_with_root(move || {
            let waiting = spawn(move || {
                let reactor_started = Arc::clone(&task_started);
                let reactor_dropped = Arc::clone(&task_dropped);
                let operation = spawn_on_reactor(async move {
                    let _drop_flag = DropFlag(reactor_dropped);
                    reactor_started.store(true, Ordering::Release);
                    std::future::pending::<()>().await;
                });
                assert_eq!(
                    block_on_current(operation).unwrap_err(),
                    NetworkFutureError::Cancelled
                );
                0
            });

            while !started.load(Ordering::Acquire) {
                yield_now();
            }
            cancel_current(waiting);
            yield_now();
            for _ in 0..10_000 {
                if dropped.load(Ordering::Acquire) {
                    break;
                }
                std::thread::yield_now();
            }
            assert!(dropped.load(Ordering::Acquire));
            0
        });
        assert!(matches!(outcome, crate::task::TaskOutcome::Value(0)));
    }

    #[test]
    fn stopped_operations_end_before_the_program_does() {
        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        for round in 0..200 {
            let dropped = [(); 3].map(|()| Arc::new(AtomicBool::new(false)));
            let [on_tokio, beside, inner] = dropped.clone().map(|flag| async move {
                let _drop_flag = DropFlag(flag);
                std::future::pending::<()>().await;
            });
            // As a request owns the task of its connection.
            let inner = spawn_on_reactor(inner);
            let operations = (
                spawn_on_reactor(on_tokio),
                ConnectionPlace::first().spawn(async move {
                    let _inner = inner;
                    beside.await;
                }),
            );
            settle();
            assert!(dropped.iter().all(|flag| !flag.load(Ordering::Acquire)));
            // The native thread runs the reactor in some rounds.
            std::thread::sleep(std::time::Duration::from_micros(round * 15));
            drop(operations);
            settle();
            assert!(dropped.iter().all(|flag| flag.load(Ordering::Acquire)));
        }
    }

    #[test]
    fn tokio_timeout_wakes_the_owning_zirk_task() {
        use std::time::Duration;

        let outcome = Executor::new().run_with_root(|| {
            let timeout = {
                let _entered = runtime().handle().enter();
                tokio::time::timeout(Duration::from_millis(5), std::future::pending::<()>())
            };
            let result = block_on_current(timeout).expect("timer is not cancellation");
            assert!(result.is_err(), "pending operation should time out");
            23
        });
        assert!(matches!(outcome, crate::task::TaskOutcome::Value(23)));
    }

    #[test]
    fn a_few_connections_stay_on_one_reactor_and_more_are_shared() {
        let (mut first, mut second) = (0, 0);
        for _ in 0..ConnectionPlace::FEW {
            assert!(!ConnectionPlace::belongs_on_second(first, second));
            first += 1;
        }
        for _ in 0..100 {
            if ConnectionPlace::belongs_on_second(first, second) {
                second += 1;
            } else {
                first += 1;
            }
        }
        assert!(first.abs_diff(second) <= 1, "{first} and {second}");
    }

    #[test]
    fn a_connection_moves_to_the_second_reactor_and_is_served_there() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let Some(second) = second_runtime() else {
            return;
        };
        let outcome = Executor::new().run_with_root(|| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let mut peer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (stream, _) = listener.accept().unwrap();
            stream.set_nonblocking(true).unwrap();
            let place = ConnectionPlace::on(Some(second));
            let stream = {
                let _entered = runtime().handle().enter();
                tokio::net::TcpStream::from_std(stream).unwrap()
            };
            let mut stream = place.adopt(stream).unwrap();
            let served = place.spawn(async move {
                let mut byte = [0];
                stream.read_exact(&mut byte).await.unwrap();
                stream.write_all(&[byte[0] + 1]).await.unwrap();
                std::thread::current().name().map(str::to_owned)
            });
            std::io::Write::write_all(&mut peer, &[7]).unwrap();
            let thread = block_on_current(served).unwrap().unwrap();
            assert_eq!(thread.as_deref(), Some("zirk-network-reactor-2"));
            let mut byte = [0];
            std::io::Read::read_exact(&mut peer, &mut byte).unwrap();
            assert_eq!(byte, [8]);
            0
        });
        assert!(matches!(outcome, crate::task::TaskOutcome::Value(0)));
    }
}
