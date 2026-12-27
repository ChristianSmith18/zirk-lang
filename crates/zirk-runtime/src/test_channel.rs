//! The child side of `zirk test`: which cases to run, and what happened to
//! them.
//!
//! Results and printed text travel on an inherited pipe, never on standard
//! output, so what a test prints cannot be mistaken for a result and arrives
//! in the order it was written. A program that no runner started has no pipe
//! and no case to run.
//!
//! Only Unix passes a file descriptor. Windows would pass an inheritable
//! handle instead; that is not written yet, so there the channel stays closed.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::fs::File;
use std::io::Write;
use std::sync::{Mutex, OnceLock, PoisonError};

use zirk_runtime_core::test_protocol as protocol;

use crate::string;

static CHANNEL: OnceLock<Mutex<File>> = OnceLock::new();
static CASES: Mutex<VecDeque<u32>> = Mutex::new(VecDeque::new());

#[cfg(unix)]
fn inherited_channel() -> Option<File> {
    use std::os::fd::FromRawFd;
    let descriptor: i32 = std::env::var(protocol::CHANNEL_VARIABLE)
        .ok()?
        .parse()
        .ok()?;
    if descriptor <= 2 {
        return None;
    }
    // Processes a test starts must not hold the pipe open.
    // SAFETY: `fcntl` only reads the number, and fails on one that is not open.
    if unsafe { libc::fcntl(descriptor, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        return None;
    }
    // SAFETY: the runner opened this descriptor for this process and nothing
    // else in it uses the number.
    Some(unsafe { File::from_raw_fd(descriptor) })
}

#[cfg(not(unix))]
fn inherited_channel() -> Option<File> {
    None
}

/// Sends one record if a runner is listening. Returns whether one is.
pub(crate) fn send(kind: u8, case: u32, fields: [&str; 4]) -> bool {
    let Some(channel) = CHANNEL.get() else {
        return false;
    };
    let record = protocol::encode(kind, case, fields);
    // A runner that stopped listening is not an error of the test.
    let _ = channel
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .write_all(&record);
    true
}

/// Sends printed text to the runner. Returns `false` outside a test run.
pub(crate) fn output(kind: u8, parts: &[&str]) -> bool {
    if CHANNEL.get().is_none() {
        return false;
    }
    let text = parts.concat();
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let mut end = rest.len().min(protocol::FIELD_LIMIT);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        send(kind, 0, [&rest[..end], "", "", ""]);
        rest = &rest[end..];
    }
    true
}

/// Called before the first case of a test program.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_test_init() {
    let Some(channel) = inherited_channel() else {
        return;
    };
    // Text printed before this point is still in the output buffer.
    let _ = crate::io::flush_stdout();
    if CHANNEL.set(Mutex::new(channel)).is_ok() {
        let list = std::env::var(protocol::CASES_VARIABLE).unwrap_or_default();
        CASES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(list.split(',').filter_map(|case| case.parse::<u32>().ok()));
    }
}

/// The next case to run, or `-1` when none is left.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_test_next() -> i32 {
    CASES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .pop_front()
        .and_then(|case| i32::try_from(case).ok())
        .unwrap_or(-1)
}

/// Sends what happened to `case`.
///
/// # Safety
///
/// The four handles must be live Zirk strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_test_event(
    kind: i32,
    case: i32,
    first: *const c_void,
    second: *const c_void,
    third: *const c_void,
    fourth: *const c_void,
) {
    let fields = [first, second, third, fourth].map(|handle| {
        // SAFETY: the caller passes live Zirk strings.
        match unsafe { string::borrow(handle) } {
            Some(string) => unsafe { string.as_str() },
            None => "",
        }
    });
    send(kind as u8, case as u32, fields);
}
