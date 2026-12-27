//! The platform cause of the calling task's last failed network operation:
//! a stable category and the operating system's code, never an address, a
//! name, or a credential.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::sync::{Mutex, OnceLock};

use crate::network_transport::NetworkTransportError;
use crate::task::TaskId;

/// A task, or the thread itself for work outside any task.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Owner {
    Task(TaskId),
    Thread(std::thread::ThreadId),
}

fn owner() -> Owner {
    match crate::executor::try_current_task() {
        Some(task) => Owner::Task(task),
        None => Owner::Thread(std::thread::current().id()),
    }
}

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

fn causes() -> std::sync::MutexGuard<'static, HashMap<Owner, Causes>> {
    static CAUSES: OnceLock<Mutex<HashMap<Owner, Causes>>> = OnceLock::new();
    CAUSES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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

/// Notes one operating-system failure and returns the transport error for it.
pub(crate) fn io(error: std::io::Error) -> NetworkTransportError {
    let cause = PlatformCause {
        category: category(error.kind()),
        code: error.raw_os_error().unwrap_or(0),
    };
    let mut causes = causes();
    let pending = &mut causes.entry(owner()).or_default().pending;
    if pending.len() < MAX_CAUSES {
        pending.push(cause);
    }
    NetworkTransportError::Io
}

/// Ends the current operation: a failure publishes what it recorded, and a
/// success leaves nothing to report.
pub(crate) fn settle(failed: bool) {
    let task = owner();
    let mut causes = causes();
    let Some(entry) = causes.get_mut(&task) else {
        return;
    };
    let pending = std::mem::take(&mut entry.pending);
    entry.last = if failed { pending } else { Vec::new() };
    if entry.last.is_empty() {
        causes.remove(&task);
    }
}

pub(crate) fn last() -> Vec<PlatformCause> {
    causes()
        .get(&owner())
        .map(|entry| entry.last.clone())
        .unwrap_or_default()
}

pub(crate) fn forget(task: TaskId) {
    causes().remove(&Owner::Task(task));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cause_carries_only_a_category_and_a_code() {
        let error = std::io::Error::from_raw_os_error(libc::ECONNREFUSED);
        assert_eq!(io(error), NetworkTransportError::Io);
        settle(true);
        assert_eq!(
            last(),
            vec![PlatformCause {
                category: "connection_refused",
                code: libc::ECONNREFUSED
            }]
        );
        settle(false);
        assert!(last().is_empty());
    }
}
