//! The platform cause of the calling task's last failed network operation:
//! a stable category and the operating system's code, never an address, a
//! name, or a credential.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::sync::{Mutex, OnceLock};

use crate::network_transport::NetworkTransportError;
use crate::task::TaskId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlatformCause {
    pub category: &'static str,
    /// The operating-system error number, or 0 when the host reported none.
    pub code: i32,
}

#[derive(Default)]
struct Causes {
    /// Recorded by the operation in progress.
    pending: Vec<PlatformCause>,
    /// What the last failed operation published.
    last: Vec<PlatformCause>,
}

const MAX_CAUSES: usize = 16;

/// Entries of tasks, freed when the task exits.
fn tasks() -> std::sync::MutexGuard<'static, HashMap<TaskId, Causes>> {
    static CAUSES: OnceLock<Mutex<HashMap<TaskId, Causes>>> = OnceLock::new();
    CAUSES
        .get_or_init(|| {
            crate::network_hooks::on_task_end_close_sockets(
                crate::network_api::close_task_streams,
            );
            Mutex::default()
        })
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

thread_local! {
    /// The single entry of work outside any task, freed with its thread.
    static OUTSIDE_TASKS: std::cell::RefCell<Causes> = std::cell::RefCell::default();
}

fn with_causes<R>(action: impl FnOnce(&mut Causes) -> R) -> R {
    match crate::executor::try_current_task() {
        Some(task) => action(tasks().entry(task).or_default()),
        None => OUTSIDE_TASKS.with_borrow_mut(action),
    }
}

fn category(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::ConnectionRefused => "connection_refused",
        ErrorKind::ConnectionReset => "connection_reset",
        ErrorKind::ConnectionAborted => "connection_aborted",
        ErrorKind::NotConnected => "not_connected",
        ErrorKind::AddrInUse => "address_in_use",
        ErrorKind::AddrNotAvailable => "address_not_available",
        ErrorKind::NetworkUnreachable => "network_unreachable",
        ErrorKind::HostUnreachable => "host_unreachable",
        ErrorKind::NetworkDown => "network_down",
        ErrorKind::BrokenPipe => "broken_pipe",
        ErrorKind::TimedOut => "timed_out",
        ErrorKind::PermissionDenied => "permission_denied",
        ErrorKind::NotFound => "not_found",
        ErrorKind::UnexpectedEof => "unexpected_end",
        _ => "other",
    }
}

/// Starts a `std.net` operation: what other users of the transport recorded on
/// this task is not part of it.
pub(crate) fn begin() {
    with_causes(|causes| causes.pending.clear());
}

/// Notes one operating-system failure and returns the transport error for it.
pub(crate) fn io(error: std::io::Error) -> NetworkTransportError {
    let cause = PlatformCause {
        category: category(error.kind()),
        code: error.raw_os_error().unwrap_or(0),
    };
    with_causes(|causes| {
        if causes.pending.len() < MAX_CAUSES {
            causes.pending.push(cause);
        }
    });
    NetworkTransportError::Io
}

/// Ends the current operation: a failure publishes what it recorded, and a
/// success leaves nothing to report.
pub(crate) fn settle(failed: bool) {
    with_causes(|causes| {
        let pending = std::mem::take(&mut causes.pending);
        causes.last = if failed { pending } else { Vec::new() };
    });
}

pub(crate) fn last() -> Vec<PlatformCause> {
    with_causes(|causes| causes.last.clone())
}

pub(crate) fn forget(task: TaskId) {
    tasks().remove(&task);
}

#[cfg(test)]
pub(crate) fn recorded(task: TaskId) -> bool {
    tasks().contains_key(&task)
}

#[cfg(test)]
pub(crate) fn record_for_test() {
    with_causes(|_| ());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    const REFUSED: i32 = libc::ECONNREFUSED;
    #[cfg(unix)]
    const IN_USE: i32 = libc::EADDRINUSE;
    // `WSAECONNREFUSED` and `WSAEADDRINUSE`.
    #[cfg(windows)]
    const REFUSED: i32 = 10061;
    #[cfg(windows)]
    const IN_USE: i32 = 10048;

    #[test]
    fn a_cause_carries_only_a_category_and_a_code() {
        let error = std::io::Error::from_raw_os_error(REFUSED);
        assert_eq!(io(error), NetworkTransportError::Io);
        settle(true);
        assert_eq!(
            last(),
            vec![PlatformCause {
                category: "connection_refused",
                code: REFUSED
            }]
        );
        settle(false);
        assert!(last().is_empty());
    }

    #[test]
    fn an_operation_does_not_inherit_what_other_users_of_the_transport_recorded() {
        // An HTTP request fails on the same task and never settles.
        io(std::io::Error::from_raw_os_error(REFUSED));
        begin();
        io(std::io::Error::from_raw_os_error(IN_USE));
        settle(true);
        assert_eq!(
            last(),
            vec![PlatformCause {
                category: "address_in_use",
                code: IN_USE
            }]
        );
    }
}
