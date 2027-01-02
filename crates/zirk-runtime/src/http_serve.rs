//! The bounded, concurrent admission loop behind every HTTP listener entry
//! point for TCP and TLS.
//!
//! The owner task accepts. Each connection runs by itself in the reactors, after
//! its TLS handshake on an executor task of its own, so a peer that stalls or
//! misbehaves holds only its own slot. The loop returns once every admitted connection has finished, which
//! keeps the handler captures rooted on the owner's stack for as long as any
//! connection can reach them.

use crate::http_reuse::{Budget, Phase, Reuse};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use zirk_runtime_core::http_values::HttpRequestValues;

use crate::http_limits::{ServerLimits, handler_expired};
use crate::http_runtime::kept::{self, Connection, OpenConnections};
use crate::http_runtime::{
    HTTP_SERVER_TRANSFER_TIMEOUT, HttpResponseValues, HttpRuntimeError, HttpServerIo,
};
use crate::network_transport::{
    AcceptError, NetworkTransportError, TcpListener, classify_accept_error,
};
use crate::task::TaskId;

/// How often the owner looks again while it waits for one of its connections.
const POLL: Duration = Duration::from_millis(2);
/// Wait before accepting again when descriptors or buffers are exhausted.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);

/// Handlers running at the same time in a server that does not say how many: as
/// many as its connections. One that waits holds memory and no processor.
pub(crate) const DEFAULT_HANDLERS: usize = MOST_AT_ONCE as usize;
/// The most connections, and the most handlers, that a server may ask for. Each
/// connection takes up to two of the tasks that a program may have.
pub(crate) const MOST_AT_ONCE: u64 = 8_000;

/// Requests that the HTTP/2 connections of a server may hand over at the same
/// time, when it runs fewer handlers. Each one takes up to two tasks.
const LEAST_STREAMS: usize = 256;

/// Tasks that a busy server always leaves to the program.
const FOR_THE_PROGRAM: usize = 512;

/// Requests that the HTTP/2 connections may hand over at the same time: as many
/// as handlers, while there are tasks for them and for every connection, and
/// `memory` for what each one holds.
fn streams(max_connections: usize, max_handlers: usize, memory: Option<usize>) -> usize {
    let free = crate::task::MAX_ACTIVE_TASKS - FOR_THE_PROGRAM;
    let for_streams = free.saturating_sub(2 * max_connections) / 2;
    that_fit(max_handlers.min(for_streams).max(LEAST_STREAMS), memory)
}

/// The tasks of every connection fit, whatever the server asks for.
const _: () = assert!(
    2 * MOST_AT_ONCE as usize + 2 * LEAST_STREAMS + FOR_THE_PROGRAM
        <= crate::task::MAX_ACTIVE_TASKS
);

/// A listener the serving loop can admit connections from.
pub(crate) enum Listener {
    Tcp(TcpListener),
    Tls(Box<dyn SecureListener>),
}

/// What a server asks of TLS once a listener with a certificate exists.
pub(crate) struct SecureServers {
    pub listener: fn(u64, TaskId) -> Option<Box<dyn SecureListener>>,
    pub stream: fn(u64) -> Result<HttpServerIo, i32>,
}

pub(crate) static SECURE_SERVERS: std::sync::OnceLock<SecureServers> = std::sync::OnceLock::new();

/// A listener whose connections start with a handshake. Only what opens one
/// names its type, so a server without certificates does not carry TLS.
pub(crate) trait SecureListener {
    fn socket(&self) -> &tokio::net::TcpListener;
    fn pending(
        &self,
        stream: tokio::net::TcpStream,
        peer: std::net::SocketAddr,
    ) -> Box<dyn PendingSecure>;
    /// Returns the listener to its handle, if that is still open.
    fn give_back(self: Box<Self>, handle: u64);
}

/// An accepted connection before its handshake.
pub(crate) trait PendingSecure: Send {
    fn handshake(self: Box<Self>, timeout: Duration)
    -> Result<HttpServerIo, NetworkTransportError>;
}

pub(crate) enum Pending {
    Tcp(tokio::net::TcpStream),
    Tls(Box<dyn PendingSecure>),
}

/// Bounds of one serving call.
pub(crate) struct Limits {
    /// Requests admitted over the whole call. A connection takes one, and one
    /// more for each further request it carries.
    pub max_accepted: u64,
    /// Whether a connection may carry several requests.
    pub reuse: bool,
    /// Connections open at the same time.
    pub max_connections: usize,
    /// Handlers running at the same time.
    pub max_handlers: usize,
    /// Whether that includes the ones that run on other threads.
    pub counts_elsewhere: bool,
    /// Whether the whole answer may run on any thread.
    pub shared: bool,
    /// Time a peer has to finish the handshake and send its request headers.
    pub header_timeout: Duration,
    /// Time admitted requests get after a shutdown request.
    pub drain_timeout: Duration,
    /// What each request may carry and how long its handler may take.
    pub server: ServerLimits,
}

/// Where the serving loop gets its connections.
pub(crate) trait Acceptor {
    /// Waits for the next peer; `None` when shutdown was requested.
    fn accept(
        &self,
        shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<Pending>, AcceptError>;
}

impl Acceptor for Listener {
    fn accept(
        &self,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<Pending>, AcceptError> {
        if *shutdown.borrow() {
            return Ok(None);
        }
        let socket = match self {
            Self::Tcp(listener) => listener.socket(),
            Self::Tls(listener) => listener.socket(),
        };
        let accepted = crate::network_future::block_on_current(async {
            tokio::select! {
                accepted = socket.accept() => accepted.map(Some),
                _ = shutdown.changed() => Ok(None),
            }
        })
        .map_err(|error| match error {
            crate::network_future::NetworkFutureError::Cancelled => AcceptError::Cancelled,
            crate::network_future::NetworkFutureError::CapacityExceeded => AcceptError::Backoff,
        })?
        .map_err(|error| classify_accept_error(&error))?;
        Ok(accepted.map(|(stream, peer)| match self {
            Self::Tcp(_) => Pending::Tcp(stream),
            Self::Tls(listener) => Pending::Tls(listener.pending(stream, peer)),
        }))
    }
}

/// Sleeps without unwinding, so a cancelled owner can still join its children.
/// Returns `false` once the owner has been asked to cancel.
fn pause(duration: Duration) -> bool {
    crate::network_future::block_on_current(async move { tokio::time::sleep(duration).await })
        .is_ok()
}

fn is_live(task: TaskId) -> bool {
    !crate::executor::task_is_terminal(task)
}

/// Connections that are looked at for each new one.
const FEW_TASKS: usize = 64;

/// Releases finished connection tasks.
fn reap(tasks: &mut Vec<TaskId>) {
    tasks.retain(|&task| {
        let live = is_live(task);
        if !live {
            crate::http_runtime::await_server_handler_task(task);
        }
        live
    });
}

thread_local! {
    /// The place of the last handler that started, with its task, for a server
    /// that does not count the handlers that run on other threads.
    static LAST_SLOT: RefCell<Option<(TaskId, Rc<HandlerSlot>)>> = const { RefCell::new(None) };
}

/// The place of a running handler among those that may run at the same time.
struct HandlerSlot(Cell<Option<OwnedSemaphorePermit>>);

impl HandlerSlot {
    /// Waits for a place, in order of arrival. `None` once the task is asked
    /// to cancel.
    fn acquire(places: &Arc<Semaphore>) -> Option<Self> {
        let place = match Arc::clone(places).try_acquire_owned() {
            Ok(place) => place,
            Err(_) => {
                let place = Arc::clone(places).acquire_owned();
                crate::network_future::block_on_current(place).ok()?.ok()?
            }
        };
        Some(Self(Cell::new(Some(place))))
    }

    /// Runs `handler` in this place, which it leaves early if it goes to
    /// another thread.
    fn run_leaving<T>(self, handler: impl FnOnce() -> T) -> T {
        /// However the handler ends, a cancellation included.
        struct Leave(TaskId, Rc<HandlerSlot>);

        impl Drop for Leave {
            fn drop(&mut self) {
                self.1.0.take();
                LAST_SLOT.with_borrow_mut(|last| last.take_if(|(owner, _)| *owner == self.0));
            }
        }

        let task = crate::executor::current_task();
        let slot = Rc::new(self);
        LAST_SLOT.set(Some((task, Rc::clone(&slot))));
        let _leave = Leave(task, slot);
        handler()
    }
}

/// The handler of the current task goes to another thread, so another one can
/// start on this one.
pub(crate) fn leave_handler_slot() {
    LAST_SLOT.with_borrow(|last| {
        if let Some((owner, slot)) = last
            && *owner == crate::executor::current_task()
        {
            slot.0.take();
        }
    });
}

/// Some systems let a program open 256 or 1,024 files, sockets included, until it
/// asks for more: too few for the connections of a server and its uploads.
fn allow_open_files() {
    #[cfg(unix)]
    {
        const ENOUGH: libc::rlim_t = 20_000;
        // Some versions of macOS refuse more than this.
        const LESS: libc::rlim_t = 10_240;
        static ASKED: std::sync::Once = std::sync::Once::new();
        ASKED.call_once(|| {
            let mut files = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: the call writes only the structure that it receives.
            if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut files) } != 0
                || files.rlim_cur >= ENOUGH
            {
                return;
            }
            let before = files.rlim_cur;
            for asked in [ENOUGH, LESS] {
                files.rlim_cur = files.rlim_max.min(asked).max(before);
                // SAFETY: the structure is valid. If the system refuses, the
                // server goes on with the files that it had.
                if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const files) } == 0 {
                    break;
                }
            }
        });
    }
}

/// Keeps close to what a server uses at each moment. Many clients that arrive
/// together would otherwise leave a container without memory, which ends it.
fn hold_little_memory() {
    // Linux may back any large region with pages of 2 MB, which fill at the
    // first touch. A server with many connections touches a little of
    // everything, so a third of its memory would hold nothing.
    // SAFETY: the call takes numbers alone. If the system refuses, the server
    // goes on as it was.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
    }
    // How long the allocator waits before it gives back what is free.
    #[cfg(target_env = "musl")]
    {
        unsafe extern "C" {
            fn mi_option_set(option: libc::c_int, value: libc::c_long);
        }
        const PURGE_DELAY: libc::c_int = 15;
        // Who sets the variable of the allocator knows better.
        if std::env::var_os("MIMALLOC_PURGE_DELAY").is_none() {
            // SAFETY: the library of this program's allocator has the function,
            // and the option is a number of milliseconds.
            unsafe {
                mi_option_set(
                    PURGE_DELAY,
                    kept_free(crate::machine_memory::bytes()) as libc::c_long,
                )
            };
        }
    }
}

/// For how many milliseconds free memory waits to be used again. Each piece that
/// goes back costs the system as much as filling it, so many uploads at once go
/// twice as fast with a wait, and take up to 40 MB more. A small container has
/// no room for those.
#[cfg(any(test, target_env = "musl"))]
fn kept_free(memory: Option<usize>) -> u32 {
    const ROOM: usize = 512 * 1024 * 1024;
    if memory.is_some_and(|memory| memory < ROOM) {
        1
    } else {
        20
    }
}

/// What one client takes at most while it waits for an answer: its buffers, a
/// task and what the system keeps of its socket.
pub(crate) const BYTES_PER_CONNECTION: usize = 58 * 1024;

/// What is left for the program itself.
const BYTES_OF_PROGRAM: usize = 24 * 1024 * 1024;

/// The connections that fit in `memory`, when the system says how much there is.
/// The next clients wait to be accepted instead of ending the program.
fn that_fit(connections: usize, memory: Option<usize>) -> usize {
    let most = memory.map_or(usize::MAX, |memory| {
        memory.saturating_sub(BYTES_OF_PROGRAM) / BYTES_PER_CONNECTION
    });
    connections.min(most.max(1))
}

/// Admits and serves connections until the admission bound, a shutdown request
/// or a listener that can no longer accept, then waits for the admitted ones.
/// Returns how many requests were admitted; a connection that fails still
/// counts as one.
pub(crate) fn serve_listener<H>(
    listener: &impl Acceptor,
    limits: &Limits,
    shutdown: tokio::sync::watch::Receiver<bool>,
    handler: H,
) -> Result<u64, HttpRuntimeError>
where
    H: Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + Sync + 'static,
{
    allow_open_files();
    hold_little_memory();
    let memory = crate::machine_memory::bytes();
    // From what was asked for, because fewer connections leave tasks for more.
    let streams = streams(limits.max_connections, limits.max_handlers, memory);
    let limits = &Limits {
        max_connections: that_fit(limits.max_connections, memory),
        server: limits.server.sharing(limits.max_handlers),
        ..*limits
    };
    let places = Arc::new(Semaphore::new(limits.max_handlers));
    if limits.shared {
        crate::network_future::answer_on_reactors();
    }
    // Connections open now, and the tasks that some of them have.
    let open = OpenConnections::default();
    let mut tasks = Vec::new();
    // Looking at every task for each new connection would take longer the more
    // there are, so they are looked at once they doubled.
    let mut look_at = FEW_TASKS;
    let budget = Budget::new(limits.max_accepted);
    let (phase, phase_updates) = tokio::sync::watch::channel(Phase::Open);
    let reuse = limits.reuse.then(|| Reuse {
        budget: Arc::clone(&budget),
        phase: phase_updates,
        streams: Arc::new(Semaphore::new(streams)),
        bodies: crate::http_body_memory::BodyMemory::new(&limits.server),
        here: limits.shared.then(|| {
            crate::http_here::Here::new(
                Arc::clone(&places),
                Arc::new(handler.clone()),
                limits.counts_elsewhere,
            )
        }),
    });
    // What of them waits for the program, and the task that attends to it.
    let (line, answers) = kept::line();
    if limits.reuse {
        let gated = in_place(&places, limits.counts_elsewhere, &handler);
        let server = limits.server;
        tasks.push(crate::executor::spawn(move || {
            answers.run(server, HTTP_SERVER_TRANSFER_TIMEOUT, gated);
            0
        }));
    }
    let enter = |next| {
        phase.send_if_modified(|current| std::mem::replace(current, next) != next);
    };
    let mut failure = None;
    let mut cancelled = false;
    while !*shutdown.borrow() {
        if tasks.len() >= look_at.min(limits.max_connections) || limits.max_accepted != u64::MAX {
            reap(&mut tasks);
            look_at = (tasks.len() * 2).max(FEW_TASKS);
        }
        // A kept connection returns the request it was promised, if it never
        // sends it, before it ends.
        let connected = open.count();
        let refundable = limits.reuse && connected > 0;
        let full = connected >= limits.max_connections;
        if full || !budget.take() {
            if !full && !refundable {
                break;
            }
            enter(Phase::Crowded);
            if !pause(POLL) {
                cancelled = true;
                break;
            }
            continue;
        }
        enter(Phase::Open);
        let accepted = listener.accept(shutdown.clone());
        if !matches!(accepted, Ok(Some(_))) {
            budget.refund();
        }
        let pending = match accepted {
            Ok(Some(pending)) => pending,
            Ok(None) => break,
            Err(AcceptError::Cancelled) => {
                cancelled = true;
                break;
            }
            Err(retry @ (AcceptError::Retry | AcceptError::Backoff)) => {
                let wait = if retry == AcceptError::Retry {
                    POLL
                } else {
                    ACCEPT_BACKOFF
                };
                if !pause(wait) {
                    cancelled = true;
                    break;
                }
                continue;
            }
            Err(AcceptError::Fatal(error)) => {
                failure = Some(match error {
                    NetworkTransportError::PermissionDenied => HttpRuntimeError::PermissionDenied,
                    NetworkTransportError::Timeout => HttpRuntimeError::Timeout,
                    _ => HttpRuntimeError::Transport,
                });
                break;
            }
        };
        let place = open.add();
        let connection = reuse.clone().map(|reuse| Connection {
            open: Arc::clone(&place),
            secure: matches!(pending, Pending::Tls(_)),
            header_timeout: limits.header_timeout,
            limits: limits.server,
            reuse,
            line: line.clone(),
        });
        let (pending, connection) = match (pending, connection) {
            (Pending::Tcp(stream), Some(connection)) => {
                connection.start(HttpServerIo::from(stream));
                continue;
            }
            other => other,
        };
        let gated = in_place(&places, limits.counts_elsewhere, &handler);
        let header_timeout = limits.header_timeout;
        let server = limits.server;
        // At executor task capacity the connection is dropped, which closes it.
        if let Ok(task) = crate::executor::try_spawn(move || {
            let _place = place;
            // A failure belongs to this connection: its peer has already been
            // answered or disconnected.
            let _ = serve_pending(pending, header_timeout, server, connection, gated);
            0
        }) {
            tasks.push(task);
        }
    }

    enter(Phase::Closing);
    drop(line);
    // Only a shutdown request bounds the drain; a finished admission bound or a
    // failed accept lets every admitted connection complete under its own
    // deadlines.
    let deadline = (*shutdown.borrow()).then(|| Instant::now() + limits.drain_timeout);
    while tasks.iter().any(|&task| is_live(task)) {
        // The bound of the whole program ends the drain too.
        let late = deadline.is_some_and(|deadline| Instant::now() >= deadline)
            || crate::executor::shutdown_time_left().is_some_and(|left| left.is_zero());
        if cancelled || late {
            for &task in tasks.iter().filter(|&&task| is_live(task)) {
                crate::executor::cancel_current(task);
            }
            crate::executor::yield_now();
        } else if !pause(POLL) {
            cancelled = true;
        }
    }
    reap(&mut tasks);

    if cancelled {
        return Err(HttpRuntimeError::Cancelled);
    }
    failure.map_or(Ok(budget.used()), Err)
}

/// `handler` with a place among those that may run at the same time.
fn in_place<H>(
    places: &Arc<Semaphore>,
    counts_elsewhere: bool,
    handler: &H,
) -> impl Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + 'static
where
    H: Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + Sync + 'static,
{
    let (places, handler) = (Arc::clone(places), handler.clone());
    move |request| match HandlerSlot::acquire(&places) {
        Some(_slot) if counts_elsewhere => handler(request),
        Some(slot) => slot.run_leaving(|| handler(request)),
        None => handler_expired(),
    }
}

/// Serves a connection that needs a task: one that starts with a handshake, or
/// that carries a single request. A kept one goes on without it after that.
fn serve_pending(
    pending: Pending,
    header_timeout: Duration,
    limits: ServerLimits,
    connection: Option<Connection>,
    handler: impl Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + 'static,
) -> Result<(), HttpRuntimeError> {
    let (stream, secure) = match pending {
        Pending::Tcp(stream) => (HttpServerIo::from(stream), false),
        Pending::Tls(pending) => (
            pending
                .handshake(header_timeout)
                .map_err(|error| match error {
                    NetworkTransportError::Timeout => HttpRuntimeError::Timeout,
                    NetworkTransportError::Cancelled => HttpRuntimeError::Cancelled,
                    _ => HttpRuntimeError::Protocol,
                })?,
            true,
        ),
    };
    match connection {
        Some(connection) => connection.serve(stream, handler),
        None => {
            let client = stream.client();
            let handler = move |mut request: HttpRequestValues| {
                request.client = client;
                handler(request)
            };
            crate::http_runtime::serve_connection(stream, secure, header_timeout, limits, handler)
        }
    }
}

/// Runs a test scenario on its own thread, so that a hang fails the test
/// instead of stalling the run.
#[cfg(test)]
pub(crate) fn within<T: Send + 'static>(
    limit: Duration,
    scenario: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (done, finished) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let _ = done.send(scenario());
    });
    match finished.recv_timeout(limit) {
        Ok(value) => value,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("the scenario did not finish within {limit:?}")
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            std::panic::resume_unwind(thread.join().unwrap_err())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::{Executor, await_task, spawn};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::{Read, Write};
    use std::sync::atomic::Ordering;

    enum Step {
        Fail(AcceptError),
        Admit,
    }

    /// Fails as scripted and otherwise admits real loopback connections; a
    /// finished script reads as a shutdown.
    struct Scripted {
        listener: tokio::net::TcpListener,
        steps: RefCell<VecDeque<Step>>,
    }

    impl Acceptor for Scripted {
        fn accept(
            &self,
            _shutdown: tokio::sync::watch::Receiver<bool>,
        ) -> Result<Option<Pending>, AcceptError> {
            match self.steps.borrow_mut().pop_front() {
                None => Ok(None),
                Some(Step::Fail(error)) => Err(error),
                Some(Step::Admit) => {
                    let (stream, _) =
                        crate::network_future::block_on_current(self.listener.accept())
                            .unwrap()
                            .unwrap();
                    Ok(Some(Pending::Tcp(stream)))
                }
            }
        }
    }

    fn serve_scripted(peers: usize, steps: Vec<Step>) -> Result<u64, HttpRuntimeError> {
        within(Duration::from_secs(30), move || {
            let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            socket.set_nonblocking(true).unwrap();
            let address = socket.local_addr().unwrap();
            let clients: Vec<_> = (0..peers)
                .map(|_| {
                    std::thread::spawn(move || {
                        let mut stream = std::net::TcpStream::connect(address).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(10)))
                            .unwrap();
                        stream
                            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
                            .unwrap();
                        let mut response = String::new();
                        stream.read_to_string(&mut response).unwrap();
                        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
                    })
                })
                .collect();
            let result = Arc::new(std::sync::Mutex::new(None));
            let report = Arc::clone(&result);
            Executor::new().run_with_root(move || {
                let server = spawn(move || {
                    let listener = crate::network_future::block_on_current(async move {
                        tokio::net::TcpListener::from_std(socket).unwrap()
                    })
                    .unwrap();
                    let scripted = Scripted {
                        listener,
                        steps: RefCell::new(steps.into()),
                    };
                    let limits = Limits {
                        shared: false,
                        max_accepted: 100,
                        reuse: false,
                        max_connections: 4,
                        max_handlers: 4,
                        counts_elsewhere: true,
                        header_timeout: Duration::from_secs(5),
                        drain_timeout: Duration::from_secs(5),
                        server: ServerLimits::default(),
                    };
                    let (_keep, never) = tokio::sync::watch::channel(false);
                    *report.lock().unwrap() =
                        Some(serve_listener(&scripted, &limits, never, |_| {
                            crate::http_runtime::simple_response(200, b"ok")
                        }));
                    0
                });
                await_task(server);
                0
            });
            for client in clients {
                client.join().unwrap();
            }
            result.lock().unwrap().take().unwrap()
        })
    }

    #[test]
    fn a_small_container_gets_its_free_memory_back_at_once() {
        const MIB: usize = 1024 * 1024;
        assert_eq!(kept_free(Some(256 * MIB)), 1);
        assert_eq!(kept_free(Some(512 * MIB)), 20);
        assert_eq!(kept_free(None), 20);
    }

    #[test]
    fn a_small_container_holds_fewer_connections() {
        let mib = 1024 * 1024;
        assert_eq!(that_fit(8_000, None), 8_000);
        assert_eq!(that_fit(8_000, Some(512 * mib)), 8_000);
        assert_eq!(that_fit(8_000, Some(256 * mib)), 4_096);
        assert_eq!(that_fit(8_000, Some(128 * mib)), 1_836);
        assert_eq!(that_fit(100, Some(256 * mib)), 100);
        assert_eq!(that_fit(8_000, Some(1)), 1);
        // Nor does it take more HTTP/2 requests because of that.
        let streams = [64, 256, 512, 4096].map(|memory| streams(8_000, 8_000, Some(memory * mib)));
        assert!(streams.is_sorted(), "{streams:?}");
        assert_eq!(streams[0], that_fit(8_000, Some(64 * mib)));
    }

    #[test]
    fn a_cancelled_wait_for_a_handler_slot_is_given_up() {
        let _gc_guard = crate::collector::test_support::test_guard();
        within(Duration::from_secs(30), || {
            crate::executor::Executor::new().run_with_root(|| {
                let refused = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let report = Arc::clone(&refused);
                let waiter = crate::executor::spawn(move || {
                    let slot = HandlerSlot::acquire(&Arc::new(Semaphore::new(0)));
                    report.store(slot.is_none(), Ordering::SeqCst);
                    0
                });
                crate::executor::sleep(20_000_000);
                crate::executor::cancel_current(waiter);
                while !crate::executor::task_is_terminal(waiter) {
                    crate::executor::sleep(1_000_000);
                }
                assert!(refused.load(Ordering::SeqCst));
                0
            });
        });
    }

    #[test]
    fn transient_accept_failures_do_not_end_serving() {
        let served = serve_scripted(
            2,
            vec![
                Step::Fail(AcceptError::Retry),
                Step::Admit,
                Step::Fail(AcceptError::Backoff),
                Step::Fail(AcceptError::Retry),
                Step::Admit,
            ],
        );
        assert_eq!(served, Ok(2));
    }

    #[test]
    fn an_unusable_listener_ends_serving_after_the_admitted_connections() {
        let served = serve_scripted(
            1,
            vec![
                Step::Admit,
                Step::Fail(AcceptError::Fatal(NetworkTransportError::Io)),
                Step::Admit,
            ],
        );
        assert_eq!(served, Err(HttpRuntimeError::Transport));
    }
}
