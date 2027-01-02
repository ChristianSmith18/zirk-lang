//! What the executor asks of the network, reached through functions that the
//! network leaves here when the program first uses it. The linker leaves out
//! of a program what nothing names, so a program without network does not
//! carry it only because the executor cleans up after every task.

use std::sync::OnceLock;
use std::time::Duration;

use crate::task::TaskId;

/// What runs the operations of the network.
pub(crate) struct Driver {
    pub wake: fn(),
    /// Runs them on this thread for the first time at most, looking at signals
    /// every second one. Returns `false` at once if someone else has to.
    pub run_while_idle: fn(Duration, Duration) -> bool,
    /// Runs them on this thread without waiting, while the program has more to
    /// run.
    pub run_between_tasks: fn(),
    /// Ends what the program stopped, before the process does.
    pub settle: fn(),
}

static DRIVER: OnceLock<Driver> = OnceLock::new();
static SOCKETS: OnceLock<fn(TaskId)> = OnceLock::new();
static SECURE_CLIENTS: OnceLock<fn(TaskId)> = OnceLock::new();
static SECURE_SERVERS: OnceLock<fn(TaskId)> = OnceLock::new();
static HTTP: OnceLock<fn(TaskId)> = OnceLock::new();
static HTTP_CLIENTS: OnceLock<fn(u64)> = OnceLock::new();

pub(crate) fn driver() -> Option<&'static Driver> {
    DRIVER.get()
}

/// Called before the first operation can start.
pub(crate) fn set_driver(driver: Driver) {
    let _ = DRIVER.set(driver);
}

/// Called before the first handle of `std.net` exists.
pub(crate) fn on_task_end_close_sockets(close: fn(TaskId)) {
    let _ = SOCKETS.set(close);
}

/// Called before the first connection of a TLS client exists.
pub(crate) fn on_task_end_close_secure_clients(close: fn(TaskId)) {
    let _ = SECURE_CLIENTS.set(close);
}

/// Called before the first handle of a TLS server exists.
pub(crate) fn on_task_end_close_secure_servers(close: fn(TaskId)) {
    let _ = SECURE_SERVERS.set(close);
}

/// Called before the first handle of `std.http` that belongs to a task exists.
pub(crate) fn on_task_end_close_http(close: fn(TaskId)) {
    let _ = HTTP.set(close);
}

/// Called before the first HTTP client, which belongs to an executor, exists.
pub(crate) fn on_executor_end_close_clients(close: fn(u64)) {
    let _ = HTTP_CLIENTS.set(close);
}

/// Closes what a task that ended left open.
pub(crate) fn task_ended(task: TaskId) {
    for close in [
        SOCKETS.get(),
        SECURE_CLIENTS.get(),
        SECURE_SERVERS.get(),
        HTTP.get(),
    ]
    .into_iter()
    .flatten()
    {
        close(task);
    }
}

pub(crate) fn executor_ended(executor_id: u64) {
    if let Some(close) = HTTP_CLIENTS.get() {
        close(executor_id);
    }
}
