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

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    NETWORK_RUNTIME.get_or_init(|| {
        crate::network_hooks::set_driver(crate::network_hooks::Driver {
            wake: relief::wake_driver,
            run_while_idle: relief::drive_while_idle,
            run_between_tasks: relief::drive_between_tasks,
            settle: relief::settle,
        });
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

#[cfg(test)]
pub(crate) use relief::settle;

/// Operations that whoever runs a reactor polls by itself, instead of giving
/// them to Tokio's scheduler. That one asks the system for news between
/// any task and the end of the wait of the program, which on macOS puts the
/// thread to sleep for longer than a whole request takes.
mod beside {
    use std::collections::VecDeque;
    use std::future::Future;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::task::{Context, Poll, Wake, Waker};

    use tokio::sync::oneshot;

    /// Rounds of woken operations before the reactor looks at the system.
    const ROUNDS: usize = 16;
    /// Operations polled before the program may run what they woke. Without a
    /// pause, all the requests that arrive together are read before the first
    /// one starts, and they stay together from then on.
    const TOGETHER: usize = 64;

    struct Woken {
        operations: VecDeque<Arc<Operation>>,
        /// Whoever runs the reactor now.
        runner: Option<Waker>,
    }

    /// One for each reactor.
    static WOKEN: [Mutex<Woken>; super::REACTORS] = [const {
        Mutex::new(Woken {
            operations: VecDeque::new(),
            runner: None,
        })
    }; super::REACTORS];

    fn woken(reactor: usize) -> MutexGuard<'static, Woken> {
        WOKEN[reactor]
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) struct Operation {
        future: Mutex<Option<Pin<Box<dyn Future<Output = ()> + Send>>>>,
        queued: AtomicBool,
        stopped: AtomicBool,
        /// The reactor that polls it.
        reactor: AtomicUsize,
        /// The sharing it last took its reactor from, or `None` when it stays.
        sharing: Option<AtomicUsize>,
    }

    impl Wake for Operation {
        fn wake(self: Arc<Self>) {
            if !self.queued.swap(true, Ordering::AcqRel) {
                self.enqueue();
            }
        }

        fn wake_by_ref(self: &Arc<Self>) {
            if !self.queued.load(Ordering::Acquire) {
                Arc::clone(self).wake();
            }
        }
    }

    impl Operation {
        fn enqueue(self: Arc<Self>) {
            let runner = {
                let mut woken = woken(self.reactor.load(Ordering::Acquire));
                woken.operations.push_back(self);
                woken.runner.take()
            };
            if let Some(runner) = runner {
                runner.wake();
            }
        }

        /// The reactor that has to poll it now.
        fn place(&self) -> usize {
            if let Some(known) = &self.sharing {
                let sharing = super::SHARING.load(Ordering::Acquire);
                if known.swap(sharing, Ordering::Relaxed) != sharing {
                    self.reactor
                        .store(super::reactor_in(sharing), Ordering::Release);
                }
            }
            self.reactor.load(Ordering::Relaxed)
        }

        fn poll(self: Arc<Self>, reactor: usize) {
            if self.place() != reactor {
                // It is still queued, so nobody else moves it.
                self.enqueue();
                return;
            }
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

    /// Polls every woken operation of `reactor`. `context` is woken when there
    /// are more. After many, it stops as soon as `wanted` says that the thread
    /// has something else to do.
    pub(super) fn poll(
        reactor: usize,
        context: &mut Context<'_>,
        mut wanted: impl FnMut(&mut Context<'_>) -> bool,
    ) -> bool {
        /// What the operations answered here joined the collector, which must
        /// not wait for a thread that waits for the system.
        struct Turn;

        impl Drop for Turn {
            fn drop(&mut self) {
                crate::http_here::leave();
            }
        }

        let _turn = (reactor > 0).then_some(Turn);
        let mut polled = 0;
        for _ in 0..ROUNDS {
            let mut operations = {
                let mut woken = woken(reactor);
                if woken.operations.is_empty() {
                    woken.runner = Some(context.waker().clone());
                    return false;
                }
                std::mem::take(&mut woken.operations)
            };
            while let Some(operation) = operations.pop_front() {
                operation.poll(reactor);
                polled += 1;
                if polled % TOGETHER == 0 && wanted(context) {
                    // What is left goes before what was woken meanwhile.
                    let mut woken = woken(reactor);
                    operations.append(&mut woken.operations);
                    woken.operations = operations;
                    return true;
                }
            }
        }
        context.waker().wake_by_ref();
        false
    }

    /// Nobody runs the first reactor from now on, so nobody has to be woken.
    pub(super) fn leave() {
        woken(0).runner = None;
    }

    pub(super) struct Handle<T> {
        operation: Arc<Operation>,
        result: oneshot::Receiver<T>,
    }

    /// Starts an operation on the first reactor. One that `moves` changes to the
    /// second and back with the load.
    pub(super) fn spawn<F>(future: F, moves: bool) -> Handle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let (sender, result) = oneshot::channel();
        let operation = spawn_alone(
            Box::pin(tokio::task::unconstrained(async move {
                let _ = sender.send(future.await);
            })),
            moves,
        );
        Handle { operation, result }
    }

    /// As [`spawn`], for what nobody waits for.
    ///
    /// `future` is already boxed: each function that takes one by value and
    /// awaits it makes room for it twice.
    pub(super) fn spawn_alone(
        future: Pin<Box<dyn Future<Output = ()> + Send>>,
        moves: bool,
    ) -> Arc<Operation> {
        let operation = Arc::new(Operation {
            future: Mutex::new(Some(future)),
            queued: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            reactor: AtomicUsize::new(0),
            sharing: moves.then(|| AtomicUsize::new(0)),
        });
        Arc::clone(&operation).wake();
        operation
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
/// When the requests fill it, the connections are left to the native threads.
/// Whenever it stays away for longer than [`relief::PATIENCE`], as a handler
/// that computes does, a native thread takes its place until it returns.
mod relief {
    use std::future::poll_fn;
    use std::pin::pin;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::task::Poll;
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
            if super::beside::poll(0, context, |context| {
                notice.as_mut().poll(context).is_ready()
            }) {
                return Poll::Ready(());
            }
            notice.as_mut().poll(context)
        })
        .await;
        super::beside::leave();
    }

    pub(crate) fn wake_driver() {
        WAKE_DRIVER.notify_one();
    }

    /// The end of a short wait, in time. The timers of tokio count whole
    /// milliseconds and round up, so a task that slept woke 1 ms late.
    mod alarm {
        use std::time::Duration;

        #[cfg(not(target_os = "linux"))]
        pub(super) async fn after(wait: Duration) {
            tokio::time::sleep(wait).await;
        }

        #[cfg(target_os = "linux")]
        pub(super) async fn after(wait: Duration) {
            if linux::after(wait).await.is_err() {
                tokio::time::sleep(wait).await;
            }
        }

        /// Only the thread that runs the reactor waits here, one at a time.
        #[cfg(target_os = "linux")]
        pub(super) mod linux {
            use std::io;
            use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
            use std::sync::OnceLock;
            use std::time::Duration;

            use tokio::io::unix::AsyncFd;

            fn timer() -> io::Result<AsyncFd<OwnedFd>> {
                let flags = libc::TFD_NONBLOCK | libc::TFD_CLOEXEC;
                // SAFETY: the call takes numbers alone.
                let fd = unsafe { libc::timerfd_create(libc::CLOCK_MONOTONIC, flags) };
                if fd < 0 {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: the system just gave this descriptor, and nothing else
                // has it.
                let fd = unsafe { OwnedFd::from_raw_fd(fd) };
                let interest = tokio::io::Interest::READABLE;
                // SAFETY: an `OwnedFd` is always the same descriptor, which stays
                // open until the registration drops it.
                Ok(unsafe { AsyncFd::register_with_interest(fd, interest) }?)
            }

            pub(in super::super) async fn after(wait: Duration) -> io::Result<()> {
                static TIMER: OnceLock<Option<AsyncFd<OwnedFd>>> = OnceLock::new();
                let timer = TIMER
                    .get_or_init(|| timer().ok())
                    .as_ref()
                    .ok_or(io::ErrorKind::Unsupported)?;
                wait_with(timer, wait).await
            }

            async fn wait_with(timer: &AsyncFd<OwnedFd>, wait: Duration) -> io::Result<()> {
                let fd = timer.get_ref().as_raw_fd();
                // SAFETY: every field is a number, and zero is one of its values.
                let mut when: libc::itimerspec = unsafe { std::mem::zeroed() };
                when.it_value.tv_sec = wait.as_secs() as _;
                // Zero would stop the timer.
                when.it_value.tv_nsec = wait.subsec_nanos().max(1) as _;
                // SAFETY: the descriptor is open, and `when` lives through the
                // call, which may leave the previous value out.
                if unsafe { libc::timerfd_settime(fd, 0, &when, std::ptr::null_mut()) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                loop {
                    let mut ready = timer.readable().await?;
                    let mut times = 0u64;
                    // An earlier wait that ended before its time leaves the
                    // descriptor marked as ready, with nothing to read.
                    // SAFETY: the system writes up to 8 bytes into `times`.
                    let read = unsafe { libc::read(fd, (&raw mut times).cast(), 8) };
                    if read == 8 {
                        ready.clear_ready();
                        return Ok(());
                    }
                    let error = io::Error::last_os_error();
                    match error.kind() {
                        io::ErrorKind::WouldBlock => ready.clear_ready(),
                        io::ErrorKind::Interrupted => {}
                        _ => return Err(error),
                    }
                }
            }

            #[cfg(test)]
            #[test]
            fn an_alarm_ends_in_time_also_after_one_that_was_left() {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async {
                    let timer = timer().unwrap();
                    let left = tokio::time::timeout(
                        Duration::from_millis(5),
                        wait_with(&timer, Duration::from_millis(1)),
                    );
                    left.await.unwrap().unwrap();
                    let early = wait_with(&timer, Duration::from_secs(60));
                    let early = tokio::time::timeout(Duration::from_millis(1), early).await;
                    assert!(early.is_err());
                    for wait in [Duration::ZERO, Duration::from_micros(300)] {
                        let start = std::time::Instant::now();
                        wait_with(&timer, wait).await.unwrap();
                        assert!(start.elapsed() >= wait);
                    }
                });
            }
        }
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
                if left > signal_poll {
                    return tokio::time::timeout(signal_poll, until(&WAKE_DRIVER))
                        .await
                        .is_ok();
                }
                tokio::select! {
                    () = until(&WAKE_DRIVER) => {}
                    () = alarm::after(left) => {}
                }
                true
            });
            if woken {
                break;
            }
        }
        true
    }

    /// Runs the reactor once on this thread, without waiting for anything, so
    /// that what the last tasks answered does not wait for all the others.
    pub(crate) fn drive_between_tasks() {
        let Some(runtime) = super::NETWORK_RUNTIME.get() else {
            return;
        };
        if super::CROWDED.load(Ordering::Relaxed)
            || STANDING_IN.load(Ordering::SeqCst)
            || TAKEN.swap(true, Ordering::AcqRel)
        {
            return;
        }
        let _place = Place::take();
        runtime.block_on(async {
            // Looks at the system between both.
            for look in [true, false] {
                poll_fn(|context| {
                    super::beside::poll(0, context, |_| true);
                    Poll::Ready(())
                })
                .await;
                if look {
                    tokio::task::yield_now().await;
                }
            }
            super::beside::leave();
        });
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
                    super::beside::poll(0, context, |_| false);
                    Poll::Ready(())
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

pub(crate) fn processors() -> usize {
    static PROCESSORS: OnceLock<usize> = OnceLock::new();
    *PROCESSORS.get_or_init(|| std::thread::available_parallelism().map_or(1, usize::from))
}

/// The program, both reactors, and one for everything else.
const PROCESSORS_FOR_TWO: usize = 4;

/// The most reactors that answer by themselves. More than this take the time of
/// each other: with 18 processors, 3 answered a tenth more short requests than 5
/// with half the processor time for each one, and 7 and 9 answered fewer still.
/// What computes for long has threads of its own.
const MOST_ANSWERING: usize = 3;
/// The most while they answer little. Nearly all of their time then goes to the
/// network of the system, and on macOS a third one takes it from the others: it
/// answered a fifth fewer. On Linux three answered a fifth more than two.
const MOST_WITH_LITTLE: usize = if cfg!(target_os = "macos") {
    2
} else {
    MOST_ANSWERING
};
/// Those and the first one.
const REACTORS: usize = MOST_ANSWERING + 1;

/// Reactors besides the first, started when a busy server needs them. There are
/// none where they would only take time from the thread that runs the program.
/// One is enough while that thread answers every request; those that answer by
/// themselves leave it with little to do, and are more.
fn other_reactors() -> usize {
    static ONE: OnceLock<bool> = OnceLock::new();
    static MORE: OnceLock<usize> = OnceLock::new();
    let answers_here = ANSWERS_HERE.load(Ordering::Relaxed);
    if processors() < if answers_here { 2 } else { PROCESSORS_FOR_TWO }
        || !*ONE.get_or_init(|| start_reactor(1))
    {
        return 0;
    }
    if !answers_here {
        return 1;
    }
    *MORE.get_or_init(|| {
        1 + (2..=processors().min(MOST_ANSWERING))
            .take_while(|&number| start_reactor(number))
            .count()
    })
}

fn start_reactor(number: usize) -> bool {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .and_then(|reactor| {
            std::thread::Builder::new()
                .name(format!("zirk-network-reactor-{}", number + 1))
                .stack_size(REACTOR_STACK_BYTES)
                .spawn(move || {
                    REACTOR.set(number);
                    reactor.block_on(std::future::poll_fn(|context| {
                        beside::poll(number, context, |_| false);
                        Poll::<()>::Pending
                    }));
                })
        })
        .is_ok()
}

/// A function of the program recurses as deep as in a task, above what the
/// protocol uses.
const REACTOR_STACK_BYTES: usize = crate::context::DEFAULT_TASK_STACK_BYTES + (512 << 10);

/// Whether a server answers on the threads of the reactors.
static ANSWERS_HERE: AtomicBool = AtomicBool::new(false);

pub(crate) fn answer_on_reactors() {
    ANSWERS_HERE.store(true, Ordering::Relaxed);
}

/// Whether this thread runs a reactor that the program never runs.
pub(crate) fn runs_a_reactor() -> bool {
    REACTOR.get() != 0
}

thread_local! {
    /// The reactor that this thread runs, when it runs one.
    static REACTOR: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Odd while the native threads share the connections. It changes every time
/// that they start or stop, so each connection knows that it has to move.
static SHARING: AtomicUsize = AtomicUsize::new(0);

/// The reactor for the next connection that moves. They take turns as they
/// become active, so the idle ones do not count.
fn reactor_in(sharing: usize) -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let others = if sharing % 2 == 1 {
        other_reactors()
    } else {
        0
    };
    if others == 0 {
        return 0;
    }
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    if ANSWERS_HERE.load(Ordering::Relaxed) {
        // The first one answers nothing by itself.
        let moving = OPEN_MOVING.load(Ordering::Relaxed);
        1 + next % answering(others, moving, answer_time::is_little())
    } else {
        next % (others + 1)
    }
}

/// How many of the reactors besides the first answer. On macOS one answers a
/// few connections faster than two, with two thirds of the processor time. On
/// Linux, with four processors, three answered four connections a quarter
/// faster than one or two.
fn answering(others: usize, connections: usize, little: bool) -> usize {
    others.min(
        if cfg!(target_os = "macos") && connections <= ConnectionPlace::FEW {
            1
        } else if little {
            MOST_WITH_LITTLE
        } else {
            MOST_ANSWERING
        },
    )
}

/// A stream that follows its connection from one reactor to the other.
pub(crate) struct MovingStream {
    /// Empty only after a move that failed.
    stream: Option<tokio::net::TcpStream>,
    reactor: usize,
}

impl From<tokio::net::TcpStream> for MovingStream {
    fn from(stream: tokio::net::TcpStream) -> Self {
        Self {
            stream: Some(stream),
            reactor: 0,
        }
    }
}

impl MovingStream {
    pub(crate) fn peer_addr(&self) -> std::io::Result<std::net::SocketAddr> {
        self.stream.as_ref().ok_or_else(lost_stream)?.peer_addr()
    }

    /// Whether the client begins with the HTTP/2 preface, without reading it.
    /// Waits for the bytes that tell, or for the end of what it sends.
    pub(crate) async fn begins_http2(&mut self) -> std::io::Result<bool> {
        // No method of HTTP/1.1 may have this name.
        const START: &[u8] = b"PRI ";
        loop {
            let mut bytes = [0; START.len()];
            let count = std::future::poll_fn(|context| {
                let mut buffer = tokio::io::ReadBuf::new(&mut bytes);
                self.here()?.poll_peek(context, &mut buffer)
            })
            .await?;
            if count == 0 || bytes[..count] != START[..count] {
                return Ok(false);
            }
            if count == START.len() {
                return Ok(true);
            }
            // What is there already does not announce what follows it.
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    }

    /// The stream, registered with the reactor that this thread runs.
    pub(crate) fn here(&mut self) -> std::io::Result<Pin<&mut tokio::net::TcpStream>> {
        let reactor = REACTOR.get();
        if self.reactor != reactor {
            let stream = self.stream.take().ok_or_else(lost_stream)?.into_std()?;
            self.stream = Some(tokio::net::TcpStream::from_std(stream)?);
            self.reactor = reactor;
        }
        self.stream.as_mut().map(Pin::new).ok_or_else(lost_stream)
    }
}

fn lost_stream() -> std::io::Error {
    std::io::ErrorKind::NotConnected.into()
}

/// Server connections open now.
static OPEN: AtomicUsize = AtomicUsize::new(0);

/// Those that change reactor with the load.
static OPEN_MOVING: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn open_connections() -> usize {
    OPEN.load(Ordering::Relaxed)
}

/// Whether the native threads have the connections, because the thread of the
/// program cannot serve them all by itself.
static CROWDED: AtomicBool = AtomicBool::new(false);

/// The place of a server connection: the first reactor while the thread of the
/// program can serve every request, and either of them when it is full.
pub(crate) struct ConnectionPlace {
    moves: bool,
}

impl ConnectionPlace {
    /// Connections that the thread of the program serves faster alone.
    const FEW: usize = 4;
    /// Connections whose requests may arrive together in such a number that the
    /// last one waits for milliseconds while the thread of the program reads
    /// the others, although it has little to do the rest of the time.
    const MANY: usize = 64;

    /// For a connection over a [`MovingStream`].
    pub(crate) fn moving() -> Self {
        Self::new(true)
    }

    /// The reactor where every stream begins.
    pub(crate) fn first() -> Self {
        Self::new(false)
    }

    fn new(moves: bool) -> Self {
        OPEN.fetch_add(1, Ordering::Relaxed);
        if moves {
            OPEN_MOVING.fetch_add(1, Ordering::Relaxed);
        }
        Self::count();
        Self { moves }
    }

    fn count() {
        let before = CROWDED.load(Ordering::Relaxed);
        let answers_here = ANSWERS_HERE.load(Ordering::Relaxed);
        let now = processors() > 1
            && (answers_here
                && (without_program::is_usual()
                    || Self::many(before, OPEN_MOVING.load(Ordering::Relaxed)))
                || load::is_full()
                    && Self::crowded(before, open_connections())
                    && (processors() >= PROCESSORS_FOR_TWO
                        || answers_here
                        || answer_time::is_long()));
        if now != before
            && CROWDED
                .compare_exchange(before, now, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            SHARING.fetch_add(1, Ordering::AcqRel);
            relief::hurry();
        }
    }

    /// Whether this many are a crowd. It takes fewer to stop being one, so a
    /// connection that comes and goes does not change it every time.
    fn crowded(before: bool, served: usize) -> bool {
        served > if before { Self::FEW / 2 } else { Self::FEW }
    }

    fn many(before: bool, moving: usize) -> bool {
        moving >= if before { Self::MANY / 2 } else { Self::MANY }
    }

    pub(crate) fn spawn<F>(&self, future: F) -> ReactorTask<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        runtime();
        ReactorTask(Running::Beside(beside::spawn(future, self.moves)))
    }

    /// As [`Self::spawn`], for what ends by itself. It keeps its place until
    /// then, for which the future takes it, and nobody waits for it.
    pub(crate) fn spawn_alone<F>(self, future: impl FnOnce(Self) -> F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        runtime();
        let moves = self.moves;
        beside::spawn_alone(Box::pin(tokio::task::unconstrained(future(self))), moves);
    }
}

impl Drop for ConnectionPlace {
    fn drop(&mut self) {
        OPEN.fetch_sub(1, Ordering::Relaxed);
        if self.moves {
            OPEN_MOVING.fetch_sub(1, Ordering::Relaxed);
        }
        Self::count();
    }
}

/// Whether the requests are mostly of routes that answer without the program.
///
/// Their connections are faster on the other reactors even when there is only
/// one, because nothing there changes threads and the thread of the program
/// looks at everything else between two requests. For a route that needs the
/// program it is the opposite: its request and its response change threads.
pub(crate) mod without_program {
    use super::*;
    use std::cell::Cell;
    use std::sync::Mutex;
    use std::time::Instant;

    /// How many more there have to be of one kind than of the other. A program
    /// that gets fewer requests never starts the other reactors.
    const MORE: u32 = 16;

    static IS_USUAL: AtomicBool = AtomicBool::new(false);
    static CHANGES: Mutex<answer_time::Changes> = Mutex::new(answer_time::Changes {
        last: None,
        hold: answer_time::HOLD,
    });

    pub(super) fn is_usual() -> bool {
        IS_USUAL.load(Ordering::Relaxed)
    }

    /// The count after one more request, and whether the other kind is now the
    /// usual one.
    pub(super) fn counted(unusual: u32, is_unusual: bool) -> (u32, bool) {
        if !is_unusual {
            (unusual.saturating_sub(1), false)
        } else if unusual + 1 < MORE {
            (unusual + 1, false)
        } else {
            (0, true)
        }
    }

    /// Notes a request of a connection that can change reactor, and whether its
    /// route needs the program.
    pub(crate) fn request(needs_program: bool) {
        thread_local! {
            /// Those of the kind that is not the usual one, less the others.
            static UNUSUAL: Cell<u32> = const { Cell::new(0) };
        }
        let usual = is_usual();
        let (unusual, changes) = counted(UNUSUAL.get(), needs_program == usual);
        UNUSUAL.set(unusual);
        if !changes {
            return;
        }
        let allowed = CHANGES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .allows(Instant::now());
        if allowed {
            IS_USUAL.store(!usual, Ordering::Relaxed);
            ConnectionPlace::count();
        }
    }
}

/// Whether the requests fill the thread of the program.
///
/// Sharing them answers about a third more, and takes twice the processor time
/// for each one. So it waits until that thread has no time left, and ends when
/// the thread has plenty again.
pub(crate) mod load {
    use super::*;
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    /// Requests from one look at the clock to the next.
    const EVERY: u32 = 8;
    /// The least time that is measured at once. Windows counts the processor
    /// time of a thread in steps of 16 ms.
    const WINDOW: Duration = Duration::from_millis(if cfg!(windows) { 125 } else { 10 });
    /// Measurements in a row that have to agree before sharing.
    const AGREE: u32 = 2;
    /// Part of its time that a full thread works.
    pub(super) const FULL: f64 = 0.9;
    /// The same while the others help, when it could do everything alone.
    pub(super) const LIGHT: f64 = 0.35;
    /// How long the load has to be light before the help ends.
    pub(super) const HOLD: Duration = Duration::from_millis(50);
    const LONGEST_HOLD: Duration = Duration::from_secs(10);

    static IS_FULL: AtomicBool = AtomicBool::new(false);

    pub(super) fn is_full() -> bool {
        IS_FULL.load(Ordering::Relaxed)
    }

    /// What is known of the load of one thread.
    pub(super) struct Watch {
        pub(super) full: bool,
        agreed: u32,
        light_since: Option<Instant>,
        ended: Option<Instant>,
        hold: Duration,
    }

    impl Watch {
        pub(super) const fn new() -> Self {
            Self {
                full: false,
                agreed: 0,
                light_since: None,
                ended: None,
                hold: HOLD,
            }
        }

        /// Adds that the thread worked this part of the time from `start` to
        /// `end`. Help that is soon needed again lasts longer each time, so a
        /// load near the limit does not spend its time changing.
        pub(super) fn measured(&mut self, start: Instant, end: Instant, worked: f64) {
            if !self.full {
                self.agreed = if worked >= FULL { self.agreed + 1 } else { 0 };
                if self.agreed >= AGREE {
                    let soon = self.ended.is_some_and(|ended| end - ended < self.hold * 4);
                    self.hold = if soon {
                        (self.hold * 2).min(LONGEST_HOLD)
                    } else {
                        HOLD
                    };
                    self.full = true;
                    self.light_since = None;
                }
            } else if worked >= LIGHT {
                self.light_since = None;
            } else if end - *self.light_since.get_or_insert(start) >= self.hold {
                self.full = false;
                self.agreed = 0;
                self.ended = Some(end);
            }
        }
    }

    struct Window {
        requests: u32,
        start: Option<(Instant, Duration)>,
        watch: Watch,
    }

    thread_local! {
        static NOW: RefCell<Window> = const {
            RefCell::new(Window { requests: 0, start: None, watch: Watch::new() })
        };
    }

    /// What the thread of the program would take for a request that answers
    /// little. It is as if it had worked that much more for each one that a
    /// reactor answered, because all of them would come back.
    const ONE: Duration = Duration::from_micros(5);
    /// Requests that a reactor counts by itself before it tells the others.
    const TOGETHER: u32 = 32;
    static ELSEWHERE: AtomicU32 = AtomicU32::new(0);

    /// Notes a request that this reactor answered by itself.
    pub(crate) fn answered_here() {
        thread_local! {
            static MINE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        }
        let mine = MINE.get() + 1;
        MINE.set(mine % TOGETHER);
        if mine == TOGETHER {
            ELSEWHERE.fetch_add(TOGETHER, Ordering::Relaxed);
        }
    }

    fn answered_elsewhere() -> Duration {
        ONE.saturating_mul(ELSEWHERE.swap(0, Ordering::Relaxed))
    }

    /// Notes a request that the thread of the program is about to answer.
    pub(crate) fn request() {
        if processors() < 2 {
            return;
        }
        NOW.with_borrow_mut(|window| {
            window.requests = window.requests.wrapping_add(1);
            if !window.requests.is_multiple_of(EVERY) {
                return;
            }
            let now = Instant::now();
            if (window.start).is_some_and(|(start, _)| now - start < WINDOW) {
                return;
            }
            let Some(worked) = thread_time() else {
                return;
            };
            if let Some((start, before)) = window.start.replace((now, worked)) {
                let worked = worked.saturating_sub(before) + answered_elsewhere();
                let part = worked.as_secs_f64() / (now - start).as_secs_f64();
                let was_full = window.watch.full;
                window.watch.measured(start, now, part);
                if window.watch.full != was_full {
                    IS_FULL.store(window.watch.full, Ordering::Relaxed);
                    ConnectionPlace::count();
                }
            }
        });
    }

    /// Processor time that this thread has used.
    #[cfg(unix)]
    pub(super) fn thread_time() -> Option<Duration> {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `time` is valid for writing.
        let read = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
        (read == 0).then(|| {
            Duration::from_secs(time.tv_sec as u64) + Duration::from_nanos(time.tv_nsec as u64)
        })
    }

    #[cfg(windows)]
    pub(super) fn thread_time() -> Option<Duration> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let [mut created, mut ended, mut system, mut user] = [zero; 4];
        // SAFETY: the handle is this thread's, and the rest is valid for writing.
        let read = unsafe {
            GetThreadTimes(
                GetCurrentThread(),
                &mut created,
                &mut ended,
                &mut system,
                &mut user,
            )
        };
        (read != 0).then(|| {
            let steps = [system, user]
                .map(|time| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime));
            Duration::from_nanos((steps[0] + steps[1]) * 100)
        })
    }
}

/// How long the program takes to answer a request, apart from the network.
///
/// With few processors only the first reactor helps. Handing it each request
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

    /// Nanoseconds up to which the reactors answer little. With a third one,
    /// macOS answered a tenth more when they took 3,000 and a fifth fewer when
    /// they took 1,800.
    pub(super) const LITTLE: u64 = 2_400;
    /// Answers that are looked at together, and those that a reactor adds up by
    /// itself before.
    const LOOKED_AT: u64 = 1_024;
    const TOGETHER: u64 = 128;

    static IS_LITTLE: AtomicBool = AtomicBool::new(true);
    static TOOK: AtomicU64 = AtomicU64::new(0);
    static ANSWERS: AtomicU64 = AtomicU64::new(0);
    static FEWER: Mutex<Fewer> = Mutex::new(Fewer::NEW);

    /// Whether the reactors answer little, decided only from what they take
    /// while they are the fewer.
    ///
    /// With one more, the same answers take anything from as much to twice as
    /// much, so a short one looks long and it would never go back. Instead, it
    /// goes back by itself after a while and looks again, each time later.
    pub(super) struct Fewer {
        pub(super) little: bool,
        since: Option<Instant>,
        hold: u64,
        /// What the looks added up, and how many they are.
        sum: u64,
        looks: u64,
    }

    impl Fewer {
        pub(super) const NEW: Self = Self {
            little: true,
            since: None,
            hold: HOLD,
            sum: 0,
            looks: 0,
        };
        /// Looks that decide together. One alone is a few milliseconds, and
        /// anything that stops a reactor then makes its answers look long.
        pub(super) const TOGETHER: u64 = 16;

        /// Notes the nanoseconds of the last answers. Returns whether it
        /// changed.
        pub(super) fn look(&mut self, average: u64, now: Instant) -> bool {
            let held = self.since.is_none_or(|since| {
                u64::try_from((now - since).as_nanos()).unwrap_or(u64::MAX) >= self.hold
            });
            if self.little {
                self.sum += average;
                self.looks += 1;
                if self.looks < Self::TOGETHER {
                    return false;
                }
                self.looks = 0;
                if std::mem::take(&mut self.sum) / Self::TOGETHER < LITTLE {
                    if held {
                        self.hold = HOLD;
                    }
                    return false;
                }
            }
            if !self.little {
                if !held {
                    return false;
                }
                self.hold = (self.hold * 2).min(LONGEST_HOLD);
            }
            self.little = !self.little;
            self.since = Some(now);
            true
        }
    }

    pub(super) fn is_little() -> bool {
        IS_LITTLE.load(Ordering::Relaxed)
    }

    /// Notes what a reactor took to answer a request by itself.
    pub(crate) fn here(took: std::time::Duration) {
        thread_local! {
            static MINE: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((0, 0)) };
        }
        if MOST_WITH_LITTLE == MOST_ANSWERING || processors() < MOST_ANSWERING {
            return;
        }
        let (answers, sum) = MINE.get();
        let (answers, sum) = (answers + 1, sum + took.as_nanos() as u64);
        if answers < TOGETHER {
            MINE.set((answers, sum));
            return;
        }
        MINE.set((0, 0));
        TOOK.fetch_add(sum, Ordering::Relaxed);
        if ANSWERS.fetch_add(answers, Ordering::Relaxed) + answers < LOOKED_AT {
            return;
        }
        // Another thread may do the same now. What it takes is missing here,
        // and the next look corrects it.
        let answers = ANSWERS.swap(0, Ordering::Relaxed).max(1);
        let average = TOOK.swap(0, Ordering::Relaxed) / answers;
        let mut fewer = FEWER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if fewer.look(average, Instant::now()) {
            IS_LITTLE.store(fewer.little, Ordering::Relaxed);
            // It stays odd or even, and every connection chooses again.
            SHARING.fetch_add(2, Ordering::AcqRel);
        }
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
    fn the_network_goes_on_while_many_tasks_are_ready() {
        const TURNS: usize = 20_000;
        let _gc_guard = crate::collector::test_support::test_guard();
        let turns = Arc::new(AtomicUsize::new(0));
        let polled_at = Arc::new(AtomicUsize::new(usize::MAX));
        let (turns_taken, polled) = (Arc::clone(&turns), Arc::clone(&polled_at));
        let outcome = Executor::new().run_with_root(move || {
            runtime();
            let turns_seen = Arc::clone(&turns_taken);
            let operation = beside::spawn(
                async move {
                    polled.store(turns_seen.load(Ordering::Acquire), Ordering::Release);
                },
                false,
            );
            // The executor always has something ready until the last turn.
            for _ in 0..TURNS {
                turns_taken.fetch_add(1, Ordering::AcqRel);
                yield_now();
            }
            block_on_current(operation).unwrap().unwrap();
            0
        });
        assert!(matches!(outcome, crate::task::TaskOutcome::Value(0)));
        assert!(polled_at.load(Ordering::Acquire) < TURNS / 2);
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
        let many = ConnectionPlace::MANY;
        assert!(!ConnectionPlace::many(false, many - 1));
        assert!(ConnectionPlace::many(false, many));
        assert!(ConnectionPlace::many(true, many - 1));
        assert!(!ConnectionPlace::many(true, many / 2 - 1));
    }

    #[test]
    fn a_few_requests_of_another_kind_do_not_move_the_connections() {
        // Whether the kind changes while one request in `every` is of the other.
        let changes = |every: u32| {
            let mut unusual = 0;
            (0..1_000).any(|number| {
                let (after, changes) = without_program::counted(unusual, number % every == 0);
                unusual = after;
                changes
            })
        };
        assert!(changes(1));
        assert!(!changes(2) && !changes(10));
    }

    #[test]
    fn fewer_reactors_answer_little_only_where_they_answer_more() {
        let little = if cfg!(target_os = "macos") { 2 } else { 3 };
        assert_eq!(
            [1, 2, 3].map(|others| answering(others, 64, false)),
            [1, 2, 3]
        );
        assert_eq!(answering(1, 64, true), 1);
        assert_eq!(answering(3, 64, true), little);
        let for_few = if cfg!(target_os = "macos") { 1 } else { 3 };
        assert_eq!(answering(3, ConnectionPlace::FEW, false), for_few);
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
    fn only_what_the_fewer_reactors_take_decides_their_number() {
        use answer_time::{Fewer, HOLD, LITTLE};
        let start = std::time::Instant::now();
        let at = |nanoseconds| start + std::time::Duration::from_nanos(nanoseconds);
        let most = |fewer: &mut Fewer, average, now| {
            (1..Fewer::TOGETHER).all(|_| !fewer.look(average, now))
        };
        let mut fewer = Fewer::NEW;
        // One long look among short ones says nothing.
        assert!(most(&mut fewer, LITTLE / 2, at(0)) && !fewer.look(LITTLE * 4, at(0)));
        assert!(most(&mut fewer, LITTLE, at(1)));
        assert!(fewer.look(LITTLE, at(1)) && !fewer.little);
        // With one more, neither a short nor a long time says anything.
        assert!(most(&mut fewer, 1, at(2)) && most(&mut fewer, LITTLE * 2, at(3)));
        // After a while it goes back to look.
        let back = 1 + HOLD;
        assert!(fewer.look(LITTLE * 2, at(back)) && fewer.little);
        assert!(most(&mut fewer, LITTLE, at(back + 1)));
        // Still long: the next time comes later.
        assert!(fewer.look(LITTLE, at(back + 2)) && !fewer.little);
        assert!(!fewer.look(1, at(back + 2 + HOLD)));
        let again = back + 2 + HOLD * 2;
        assert!(fewer.look(LITTLE * 2, at(again)) && fewer.little);
        // Short by now, so it stays, and starts over after enough of it.
        for now in [again + 1, again + HOLD * 4] {
            assert!(most(&mut fewer, 1, at(now)) && !fewer.look(1, at(now)));
        }
        let long = again + HOLD * 4 + 1;
        assert!(most(&mut fewer, LITTLE, at(long)));
        assert!(fewer.look(LITTLE, at(long)) && !fewer.little);
        assert!(!fewer.look(1, at(long + 1)));
        assert!(fewer.look(1, at(long + HOLD)) && fewer.little);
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
            // This thread stays away from the reactor, so the native one has to
            // take its place first.
            let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !dropped.load(Ordering::Acquire) && std::time::Instant::now() < limit {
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
    fn only_a_full_thread_gets_help_and_keeps_it_while_it_is_busy() {
        use load::{FULL, HOLD, LIGHT, Watch};
        use std::time::Duration;
        let start = std::time::Instant::now();
        let step = Duration::from_millis(10);
        let mut at = 0;
        let mut measure = |watch: &mut Watch, worked: f64| {
            at += 1;
            watch.measured(start + step * (at - 1), start + step * at, worked);
            watch.full
        };
        let mut watch = Watch::new();
        // One measurement alone, or a thread with time left, is not enough.
        for worked in [1.0, FULL - 0.01, 1.0, 0.5] {
            assert!(!measure(&mut watch, worked));
        }
        assert!(!measure(&mut watch, 1.0));
        assert!(measure(&mut watch, 1.0));
        // Neither is a short rest enough to end it.
        let rest = HOLD.as_millis() / step.as_millis();
        for _ in 0..3 {
            for _ in 1..rest {
                assert!(measure(&mut watch, LIGHT - 0.01));
            }
            assert!(measure(&mut watch, LIGHT));
        }
        for _ in 1..rest {
            assert!(measure(&mut watch, 0.0));
        }
        assert!(!measure(&mut watch, 0.0));
        // Needed again at once, it lasts twice as long.
        assert!(!measure(&mut watch, 1.0));
        assert!(measure(&mut watch, 1.0));
        for _ in 1..rest * 2 {
            assert!(measure(&mut watch, 0.0));
        }
        assert!(!measure(&mut watch, 0.0));
    }

    #[test]
    fn the_time_of_a_thread_counts_what_it_works_and_not_what_it_sleeps() {
        use std::time::{Duration, Instant};
        let before = load::thread_time().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let slept = load::thread_time().unwrap() - before;
        let started = Instant::now();
        while load::thread_time().unwrap() - before - slept < Duration::from_millis(60) {
            assert!(started.elapsed() < Duration::from_secs(20));
        }
        assert!(slept < Duration::from_millis(50), "{slept:?}");
    }

    #[test]
    fn a_stream_follows_its_connection_to_the_second_reactor_and_back() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        if other_reactors() == 0 {
            return;
        }
        struct Stream(MovingStream);
        impl tokio::io::AsyncRead for Stream {
            fn poll_read(
                mut self: Pin<&mut Self>,
                context: &mut Context<'_>,
                buffer: &mut tokio::io::ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                self.0.here()?.poll_read(context, buffer)
            }
        }
        impl tokio::io::AsyncWrite for Stream {
            fn poll_write(
                mut self: Pin<&mut Self>,
                context: &mut Context<'_>,
                bytes: &[u8],
            ) -> Poll<std::io::Result<usize>> {
                self.0.here()?.poll_write(context, bytes)
            }
            fn poll_flush(
                mut self: Pin<&mut Self>,
                context: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                self.0.here()?.poll_flush(context)
            }
            fn poll_shutdown(
                mut self: Pin<&mut Self>,
                context: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                self.0.here()?.poll_shutdown(context)
            }
        }

        const CONNECTIONS: usize = 4;
        const ROUNDS: u8 = 60;
        /// In the first ones the peers wait for each other around each change,
        /// so all of them ask while the connections are shared. Later, one that
        /// stays in the first reactor may end it before the second one wakes.
        const TOGETHER: u8 = 20;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let met = Arc::new(AtomicUsize::new(0));
        let meet = move |times: usize| {
            met.fetch_add(1, Ordering::AcqRel);
            let start = std::time::Instant::now();
            while met.load(Ordering::Acquire) < times * CONNECTIONS {
                assert!(start.elapsed() < std::time::Duration::from_secs(20));
                std::thread::yield_now();
            }
        };
        // Each byte comes back one higher, whoever serves it.
        let peers: Vec<_> = (0..CONNECTIONS)
            .map(|number| {
                let mut peer = std::net::TcpStream::connect(address).unwrap();
                let (served, _) = listener.accept().unwrap();
                served.set_nonblocking(true).unwrap();
                let meet = meet.clone();
                let asks = std::thread::spawn(move || {
                    let limit = Some(std::time::Duration::from_secs(20));
                    peer.set_read_timeout(limit).unwrap();
                    for round in 0..ROUNDS {
                        // The sharing starts and ends while they wait and ask.
                        if round % 10 == 9 {
                            let change = usize::from(round / 10);
                            let together = round < TOGETHER;
                            if together {
                                meet(2 * change + 1);
                            }
                            if number == 0 {
                                SHARING.fetch_add(1, Ordering::AcqRel);
                            }
                            if together {
                                meet(2 * change + 2);
                            }
                        }
                        std::io::Write::write_all(&mut peer, &[round]).unwrap();
                        let mut byte = [0];
                        std::io::Read::read_exact(&mut peer, &mut byte).unwrap();
                        assert_eq!(byte, [round + 1]);
                    }
                });
                (served, asks)
            })
            .collect();
        let outcome = Executor::new().run_with_root(move || {
            let (streams, asks): (Vec<_>, Vec<_>) = peers.into_iter().unzip();
            let served: Vec<_> = streams
                .into_iter()
                .map(|stream| {
                    let stream = {
                        let _entered = runtime().handle().enter();
                        tokio::net::TcpStream::from_std(stream).unwrap()
                    };
                    ConnectionPlace::moving().spawn(async move {
                        let mut stream = Stream(stream.into());
                        let mut reactors = [false; 2];
                        let mut byte = [0];
                        while stream.read_exact(&mut byte).await.is_ok() {
                            reactors[REACTOR.get()] = true;
                            stream.write_all(&[byte[0] + 1]).await.unwrap();
                        }
                        reactors
                    })
                })
                .collect();
            let mut reactors = [false; 2];
            for task in served {
                let used = block_on_current(task).unwrap().unwrap();
                reactors = [0, 1].map(|index| reactors[index] || used[index]);
            }
            assert_eq!(reactors, [true; 2]);
            for peer in asks {
                peer.join().unwrap();
            }
            0
        });
        assert!(matches!(outcome, crate::task::TaskOutcome::Value(0)));
    }
}
