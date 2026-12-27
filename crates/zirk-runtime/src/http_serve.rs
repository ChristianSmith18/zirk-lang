//! The bounded, concurrent admission loop behind every HTTP listener entry
//! point for TCP and TLS.
//!
//! The owner task accepts; each connection runs on its own executor task, TLS
//! handshake included, so a peer that stalls or misbehaves holds only its own
//! slot. The loop returns once every admitted connection has finished, which
//! keeps the handler captures rooted on the owner's stack for as long as any
//! connection can reach them.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use zirk_runtime_core::http_values::HttpRequestValues;

use crate::http_runtime::{HttpResponseValues, HttpRuntimeError, HttpServerIo};
use crate::network_transport::{NetworkTransportError, PendingTlsStream, TcpListener, TlsListener};
use crate::task::TaskId;

/// How often the owner looks again while it waits for one of its connections.
const POLL: Duration = Duration::from_millis(2);

/// A listener the serving loop can admit connections from.
pub(crate) enum Listener {
    Tcp(TcpListener),
    Tls(TlsListener),
}

enum Pending {
    Tcp(tokio::net::TcpStream),
    Tls(PendingTlsStream),
}

/// Bounds of one serving call.
pub(crate) struct Limits {
    /// Connections admitted over the whole call.
    pub max_accepted: u64,
    /// Connections open at the same time.
    pub max_connections: usize,
    /// Handlers running at the same time.
    pub max_handlers: usize,
    /// Time a peer has to finish the handshake and send its request headers.
    pub header_timeout: Duration,
    /// Time admitted requests get after a shutdown request.
    pub drain_timeout: Duration,
}

impl Listener {
    /// Waits for the next peer; `None` when shutdown was requested.
    fn accept(
        &self,
        shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<Pending>, NetworkTransportError> {
        Ok(match self {
            Self::Tcp(listener) => listener
                .accept_until_shutdown(shutdown)?
                .map(|(stream, _)| Pending::Tcp(stream.into_inner())),
            Self::Tls(listener) => listener
                .accept_pending_until_shutdown(shutdown)?
                .map(Pending::Tls),
        })
    }
}

/// Sleeps without unwinding, so a cancelled owner can still join its children.
/// Returns `false` once the owner has been asked to cancel.
fn pause() -> bool {
    crate::network_future::block_on_current(async { tokio::time::sleep(POLL).await }).is_ok()
}

fn is_live(task: TaskId) -> bool {
    !crate::executor::task_is_terminal(task)
}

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

struct HandlerSlot(Arc<AtomicUsize>);

impl HandlerSlot {
    /// Waits cooperatively until fewer than `limit` handlers are running.
    fn acquire(running: &Arc<AtomicUsize>, limit: usize) -> Self {
        while running.load(Ordering::Acquire) >= limit {
            crate::executor::sleep(POLL.as_nanos() as i64);
        }
        running.fetch_add(1, Ordering::AcqRel);
        Self(Arc::clone(running))
    }
}

impl Drop for HandlerSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Admits and serves connections until the admission bound, a shutdown request
/// or an accept failure, then waits for the admitted ones. Returns how many
/// connections were served; a connection that fails still counts.
pub(crate) fn serve_listener<H>(
    listener: &Listener,
    limits: &Limits,
    shutdown: tokio::sync::watch::Receiver<bool>,
    handler: H,
) -> Result<u64, HttpRuntimeError>
where
    H: Fn(HttpRequestValues) -> HttpResponseValues + Clone + Send + 'static,
{
    let running = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::new();
    let mut accepted = 0_u64;
    let mut failure = None;
    let mut cancelled = false;
    while accepted < limits.max_accepted && !*shutdown.borrow() {
        reap(&mut tasks);
        if tasks.len() >= limits.max_connections {
            if !pause() {
                cancelled = true;
                break;
            }
            continue;
        }
        let pending = match listener.accept(shutdown.clone()) {
            Ok(Some(pending)) => pending,
            Ok(None) => break,
            Err(NetworkTransportError::Cancelled) => {
                cancelled = true;
                break;
            }
            Err(error) => {
                failure = Some(match error {
                    NetworkTransportError::PermissionDenied => HttpRuntimeError::PermissionDenied,
                    NetworkTransportError::Timeout => HttpRuntimeError::Timeout,
                    _ => HttpRuntimeError::Transport,
                });
                break;
            }
        };
        accepted += 1;
        let handler = handler.clone();
        let running = Arc::clone(&running);
        let max_handlers = limits.max_handlers;
        let header_timeout = limits.header_timeout;
        // At executor task capacity the connection is dropped, which closes it.
        if let Ok(task) = crate::executor::try_spawn(move || {
            let gated = move |request| {
                let _slot = HandlerSlot::acquire(&running, max_handlers);
                handler(request)
            };
            // A failure belongs to this connection: its peer has already been
            // answered or disconnected.
            let _ = serve_pending(pending, header_timeout, gated);
            0
        }) {
            tasks.push(task);
        }
    }

    // Only a shutdown request bounds the drain; a finished admission bound or a
    // failed accept lets every admitted connection complete under its own
    // deadlines.
    let deadline = (*shutdown.borrow()).then(|| Instant::now() + limits.drain_timeout);
    while tasks.iter().any(|&task| is_live(task)) {
        if cancelled || deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            for &task in tasks.iter().filter(|&&task| is_live(task)) {
                crate::executor::cancel_current(task);
            }
            crate::executor::yield_now();
        } else if !pause() {
            cancelled = true;
        }
    }
    reap(&mut tasks);

    if cancelled {
        return Err(HttpRuntimeError::Cancelled);
    }
    failure.map_or(Ok(accepted), Err)
}

fn serve_pending(
    pending: Pending,
    header_timeout: Duration,
    handler: impl FnOnce(HttpRequestValues) -> HttpResponseValues,
) -> Result<(), HttpRuntimeError> {
    let (stream, secure) =
        match pending {
            Pending::Tcp(stream) => (HttpServerIo::from(stream), false),
            Pending::Tls(pending) => (
                HttpServerIo::from(pending.handshake(header_timeout).map_err(
                    |error| match error {
                        NetworkTransportError::Timeout => HttpRuntimeError::Timeout,
                        NetworkTransportError::Cancelled => HttpRuntimeError::Cancelled,
                        _ => HttpRuntimeError::Protocol,
                    },
                )?),
                true,
            ),
        };
    crate::http_runtime::serve_connection(stream, secure, header_timeout, handler)
}
