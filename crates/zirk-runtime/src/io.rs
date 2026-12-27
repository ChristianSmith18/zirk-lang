//! Standard output.
//!
//! `ZIRK_STDLIB_SPEC.md` section 3 defines `std.io` with three streams. Phase 1
//! only implements `print` and `println` on standard output, reached through
//! the `stdout` intrinsics while modules do not exist (design D4).

use crate::array;
use crate::input;
use crate::string;
use std::collections::{HashSet, VecDeque};
use std::ffi::c_void;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard};
use zirk_runtime_core::stdin as stdin_core;

/// The platform line break.
///
/// `ZIRK_STDLIB_SPEC.md` section 3 states that `println` writes "the platform
/// line break", so this is not Rust's `writeln!`, which always emits `\n`.
///
/// The consequence is real and worth stating: output piped from a Windows
/// program carries CRLF. That is what the spec asks for, and changing it is a
/// change to the spec, not to this file.
const LINE_BREAK: &str = if cfg!(windows) { "\r\n" } else { "\n" };

/// Which standard output stream a write goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stream {
    Out,
    Error,
}

fn write_host(stream: Stream, bytes: &[u8]) -> std::io::Result<()> {
    match stream {
        Stream::Out => {
            let mut out = std::io::stdout().lock();
            out.write_all(bytes)?;
            out.flush()
        }
        Stream::Error => {
            let mut out = std::io::stderr().lock();
            out.write_all(bytes)?;
            out.flush()
        }
    }
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<(u64, Vec<u8>)>,
    submitted: u64,
    written: u64,
    failed: HashSet<u64>,
    /// Unwritten tickets whose task no longer waits for the outcome.
    unwanted: HashSet<u64>,
    writer_started: bool,
}

impl Queue {
    fn abandoned(&mut self, ticket: u64) {
        if self.written >= ticket {
            self.failed.remove(&ticket);
        } else {
            self.unwanted.insert(ticket);
        }
    }

    fn finished(&mut self, ticket: u64, failed: bool) {
        self.written = ticket;
        if !self.unwanted.remove(&ticket) && failed {
            self.failed.insert(ticket);
        }
    }
}

/// Writes handed to a thread, so that only the calling task waits for a slow
/// destination. Synchronous writes to the same stream wait for them.
#[derive(Default)]
struct Output {
    queue: Mutex<Queue>,
    changed: Condvar,
    pending: AtomicUsize,
}

impl Output {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|error| error.into_inner())
    }
}

static OUTPUTS: LazyLock<[Output; 2]> = LazyLock::new(Default::default);

fn writer(stream: Stream) {
    let output = &OUTPUTS[stream as usize];
    let mut queue = output.lock();
    loop {
        let Some((ticket, bytes)) = queue.waiting.pop_front() else {
            queue = output
                .changed
                .wait(queue)
                .unwrap_or_else(|error| error.into_inner());
            continue;
        };
        drop(queue);
        let result = write_host(stream, &bytes);
        queue = output.lock();
        queue.finished(ticket, result.is_err());
        output.pending.fetch_sub(1, Ordering::AcqRel);
        output.changed.notify_all();
        crate::executor::notify_pool_event();
    }
}

/// Waits until every queued write of `stream` reached the host.
pub(crate) fn drain(stream: Stream) {
    // Nothing was ever queued in most programs, which then pay only this load.
    let Some(outputs) = LazyLock::get(&OUTPUTS) else {
        return;
    };
    let output = &outputs[stream as usize];
    if output.pending.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut queue = output.lock();
    while output.pending.load(Ordering::Acquire) != 0 {
        queue = output
            .changed
            .wait(queue)
            .unwrap_or_else(|error| error.into_inner());
    }
}

/// Queues `bytes` and suspends the calling task until they are written.
/// Returns 0 on success. A cancelled task stops waiting; its bytes are still
/// written, in order.
fn write_suspending(stream: Stream, bytes: Vec<u8>) -> i32 {
    let output = &OUTPUTS[stream as usize];
    let ticket = {
        let mut queue = output.lock();
        if !queue.writer_started {
            std::thread::Builder::new()
                .name("zirk-output".into())
                .spawn(move || writer(stream))
                .unwrap_or_else(|_| crate::failure::fatal("cannot start the output writer"));
            queue.writer_started = true;
        }
        queue.submitted += 1;
        let ticket = queue.submitted;
        queue.waiting.push_back((ticket, bytes));
        output.pending.fetch_add(1, Ordering::AcqRel);
        output.changed.notify_all();
        ticket
    };
    let in_task = crate::executor::in_executor_task();
    loop {
        let epoch = crate::executor::pool_event_epoch();
        {
            let mut queue = output.lock();
            if queue.written >= ticket {
                return i32::from(queue.failed.remove(&ticket));
            }
            if !in_task {
                drop(
                    output
                        .changed
                        .wait(queue)
                        .unwrap_or_else(|error| error.into_inner()),
                );
                continue;
            }
        }
        if crate::executor::current_task_is_cancelled() {
            output.lock().abandoned(ticket);
            return 1;
        }
        crate::executor::park_current_for_pool_event_if_unchanged(epoch);
    }
}

unsafe fn text_bytes(handle: *const c_void, line: bool) -> Vec<u8> {
    let mut bytes = match unsafe { string::borrow(handle) } {
        Some(string) => unsafe { string.as_str() }.as_bytes().to_vec(),
        None => Vec::new(),
    };
    if line {
        bytes.extend_from_slice(LINE_BREAK.as_bytes());
    }
    bytes
}

macro_rules! write_async {
    ($name:ident, $stream:expr, $line:expr) => {
        /// `write_async` and the line form behind `print_async` and
        /// `println_async`.
        ///
        /// # Safety
        ///
        /// `handle` must come from `zirk_str_from_utf8`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(handle: *const c_void) -> i32 {
            // Copied before the task suspends.
            write_suspending($stream, unsafe { text_bytes(handle, $line) })
        }
    };
}

write_async!(zirk_io_print_async, Stream::Out, false);
write_async!(zirk_io_println_async, Stream::Out, true);
write_async!(zirk_io_eprint_async, Stream::Error, false);
write_async!(zirk_io_eprintln_async, Stream::Error, true);

/// `stdout.flush_async()`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_io_stdout_flush_async() -> i32 {
    write_suspending(Stream::Out, Vec::new())
}

/// `stderr.flush_async()`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_io_stderr_flush_async() -> i32 {
    write_suspending(Stream::Error, Vec::new())
}

/// Writes a `String` to standard output followed by a line break.
///
/// # Safety
///
/// `handle` must come from `zirk_str_from_utf8` and must not have been
/// released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_io_println(handle: *const c_void) {
    let text = match unsafe { string::borrow(handle) } {
        Some(string) => unsafe { string.as_str() },
        None => "",
    };

    drain(Stream::Out);
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    // A failed write is not turned into a panic: standard output can legitimately
    // be closed —a pipe that ended— and that is not a program error. Typed I/O
    // errors arrive with `std.io` proper in Phase 7.
    let _ = write!(out, "{text}{LINE_BREAK}");
}

/// Writes a `String` to standard output without a line break.
///
/// # Safety
///
/// `handle` must come from `zirk_str_from_utf8` and must not have been
/// released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_io_print(handle: *const c_void) {
    let text = match unsafe { string::borrow(handle) } {
        Some(string) => unsafe { string.as_str() },
        None => "",
    };

    drain(Stream::Out);
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let _ = write!(out, "{text}");
}

/// Writes a `String` to standard error followed by a line break.
///
/// # Safety
///
/// `handle` must come from `zirk_str_from_utf8` and must not have been
/// released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_io_eprintln(handle: *const c_void) {
    let text = match unsafe { string::borrow(handle) } {
        Some(string) => unsafe { string.as_str() },
        None => "",
    };
    drain(Stream::Error);
    let stderr = std::io::stderr();
    let mut out = stderr.lock();
    let _ = write!(out, "{text}{LINE_BREAK}");
}

/// Writes a `String` to standard error without a line break.
///
/// # Safety
///
/// `handle` must come from `zirk_str_from_utf8` and must not have been
/// released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_io_eprint(handle: *const c_void) {
    let text = match unsafe { string::borrow(handle) } {
        Some(string) => unsafe { string.as_str() },
        None => "",
    };
    drain(Stream::Error);
    let stderr = std::io::stderr();
    let mut out = stderr.lock();
    let _ = write!(out, "{text}");
}

/// Flushes the output streams.
///
/// Step 6 of the ordered shutdown in `ZIRK_RUNTIME_SPEC.md` section 11.
pub(crate) fn flush() {
    drain(Stream::Out);
    drain(Stream::Error);
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
}

/// `stdout.flush()`/`stderr.flush()` (`add-stdin-stdout-standard-library`):
/// `0` on success, `1` on a real host failure — the caller (codegen) maps
/// `1` to `IoError.Io`, the only failure this operation can report.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_io_stdout_flush() -> i32 {
    drain(Stream::Out);
    match std::io::stdout().flush() {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// See [`zirk_io_stdout_flush`].
#[unsafe(no_mangle)]
pub extern "C" fn zirk_io_stderr_flush() -> i32 {
    drain(Stream::Error);
    match std::io::stderr().flush() {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// The uniform out-parameter shape every `stdin.read_*` FFI operation writes,
/// consumed directly by LLVM codegen (`add-stdin-stdout-standard-library`).
///
/// `kind` is the outer outcome: for `ReadResult<T>`-shaped operations
/// (`read_line_result`, `read_char`, `read_bytes`) `0 = Value`, `1 = End`,
/// `2 = Error`; for the `Result<T, IoError>`-shaped `read_exact`, `0 = Ok`,
/// `1 = Err`. `error` is one of `zirk_runtime_core::stdin::ERROR_*` and is
/// only meaningful when `kind` denotes an error. `payload` is an
/// already-built Zirk `String`/`Char`/`Array<Byte>` handle when `kind`
/// denotes a value, and a null pointer otherwise — codegen inserts it into
/// the tagged result unconditionally, but a null/never-read field is sound
/// the same way an unused `BuildEnum` field already is
/// (`crates/zirk-codegen-llvm/src/emit.rs`'s own `BuildEnum` arm).
#[repr(C)]
pub struct StdinReadOut {
    pub kind: i32,
    pub error: i32,
    pub payload: *mut c_void,
}

fn write_text_outcome(out: *mut StdinReadOut, outcome: stdin_core::TextOutcome) {
    let result = match outcome {
        stdin_core::TextOutcome::Value(text) => StdinReadOut {
            kind: 0,
            error: 0,
            payload: string::alloc_owned(&text),
        },
        stdin_core::TextOutcome::End => StdinReadOut {
            kind: 1,
            error: 0,
            payload: std::ptr::null_mut(),
        },
        stdin_core::TextOutcome::Error(code) => StdinReadOut {
            kind: 2,
            error: code,
            payload: std::ptr::null_mut(),
        },
    };
    unsafe { *out = result };
}

fn write_bytes_outcome(out: *mut StdinReadOut, outcome: stdin_core::BytesOutcome) {
    let result = match outcome {
        stdin_core::BytesOutcome::Value(bytes) => StdinReadOut {
            kind: 0,
            error: 0,
            payload: array::alloc_byte_array(&bytes),
        },
        stdin_core::BytesOutcome::End => StdinReadOut {
            kind: 1,
            error: 0,
            payload: std::ptr::null_mut(),
        },
        stdin_core::BytesOutcome::Error(code) => StdinReadOut {
            kind: 2,
            error: code,
            payload: std::ptr::null_mut(),
        },
    };
    unsafe { *out = result };
}

fn write_exact_outcome(out: *mut StdinReadOut, outcome: stdin_core::ExactOutcome) {
    let result = match outcome {
        stdin_core::ExactOutcome::Ok(bytes) => StdinReadOut {
            kind: 0,
            error: 0,
            payload: array::alloc_byte_array(&bytes),
        },
        stdin_core::ExactOutcome::Err(code) => StdinReadOut {
            kind: 1,
            error: code,
            payload: std::ptr::null_mut(),
        },
    };
    unsafe { *out = result };
}

fn write_answer(out: *mut StdinReadOut, answer: Option<input::Answer>) {
    match answer {
        Some(input::Answer::Text(outcome)) => write_text_outcome(out, outcome),
        Some(input::Answer::Bytes(outcome)) => write_bytes_outcome(out, outcome),
        Some(input::Answer::Exact(outcome)) => write_exact_outcome(out, outcome),
        // Cancelled: the task never sees this value, it only has to be valid.
        Some(input::Answer::Key(_)) | None => {
            write_exact_outcome(out, stdin_core::ExactOutcome::Err(stdin_core::ERROR_IO))
        }
    }
}

macro_rules! stdin_read {
    ($(#[$doc:meta])* $blocking:ident, $suspending:ident, ($($name:ident)?), $want:expr) => {
        $(#[$doc])*
        ///
        /// # Safety
        ///
        /// `out` must point at valid, writable `StdinReadOut` storage.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $blocking($($name: u64,)? out: *mut StdinReadOut) {
            write_answer(out, Some(input::read_blocking($want)));
        }

        /// The suspending form of the read above.
        ///
        /// # Safety
        ///
        /// `out` must point at valid, writable `StdinReadOut` storage.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $suspending($($name: u64,)? out: *mut StdinReadOut) {
            write_answer(out, input::read_suspending($want));
        }
    };
}

stdin_read!(
    /// `stdin.read_line_result()`.
    zirk_io_stdin_read_line, zirk_io_stdin_read_line_async, (), input::Want::Line
);
stdin_read!(
    /// `stdin.read_char()`: one Unicode scalar value.
    zirk_io_stdin_read_char, zirk_io_stdin_read_char_async, (), input::Want::Char
);
stdin_read!(
    /// `stdin.read_bytes(max)`: one bounded read.
    zirk_io_stdin_read_bytes, zirk_io_stdin_read_bytes_async, (max), input::Want::Bytes(max)
);
stdin_read!(
    /// `stdin.read_exact(count)`.
    zirk_io_stdin_read_exact, zirk_io_stdin_read_exact_async, (count), input::Want::Exact(count)
);

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn an_abandoned_write_leaves_no_record() {
        let mut queue = Queue::default();
        queue.finished(1, true);
        queue.abandoned(1);
        queue.abandoned(2);
        queue.finished(2, true);
        queue.abandoned(3);
        queue.finished(3, false);
        assert!(queue.failed.is_empty() && queue.unwanted.is_empty());
        queue.finished(4, true);
        assert!(queue.failed.contains(&4));
    }

    #[test]
    fn the_line_break_is_the_platform_one() {
        // `ZIRK_STDLIB_SPEC.md` section 3 requires the platform line break, not
        // an unconditional `\n`.
        if cfg!(windows) {
            assert_eq!(LINE_BREAK, "\r\n");
        } else {
            assert_eq!(LINE_BREAK, "\n");
        }
    }

    fn out_slot() -> StdinReadOut {
        StdinReadOut {
            kind: -1,
            error: -1,
            payload: std::ptr::null_mut(),
        }
    }

    fn read_payload_text(payload: *mut c_void) -> String {
        let handle = unsafe { string::borrow(payload) }.expect("a text payload handle");
        unsafe { handle.as_str() }.to_string()
    }

    fn read_payload_bytes(payload: *mut c_void, len: usize) -> Vec<u8> {
        assert_eq!(unsafe { array::zirk_rt_array_length(payload) }, len);
        (0..len)
            .map(|i| unsafe { *(array::zirk_rt_array_element(payload, i as i64, 1) as *const u8) })
            .collect()
    }

    #[test]
    fn read_line_result_reports_value_end_and_decoding_error() {
        let mut out = out_slot();
        write_text_outcome(
            &mut out,
            stdin_core::read_line(&mut Cursor::new(b"hi\n".to_vec())),
        );
        assert_eq!(out.kind, 0);
        assert_eq!(read_payload_text(out.payload), "hi");

        let mut out = out_slot();
        write_text_outcome(
            &mut out,
            stdin_core::read_line(&mut Cursor::new(Vec::new())),
        );
        assert_eq!(out.kind, 1);
        assert!(out.payload.is_null());

        let mut out = out_slot();
        write_text_outcome(
            &mut out,
            stdin_core::read_line(&mut Cursor::new(vec![0xFF, b'\n'])),
        );
        assert_eq!(out.kind, 2);
        assert_eq!(out.error, stdin_core::ERROR_DECODING);
    }

    #[test]
    fn read_bytes_reports_value_end_and_limit_error() {
        let mut out = out_slot();
        write_bytes_outcome(
            &mut out,
            stdin_core::read_bytes(&mut Cursor::new(b"abc".to_vec()), 8),
        );
        assert_eq!(out.kind, 0);
        assert_eq!(read_payload_bytes(out.payload, 3), b"abc");

        let mut out = out_slot();
        write_bytes_outcome(
            &mut out,
            stdin_core::read_bytes(&mut Cursor::new(Vec::new()), 4),
        );
        assert_eq!(out.kind, 1);

        let mut out = out_slot();
        write_bytes_outcome(
            &mut out,
            stdin_core::read_bytes(&mut Cursor::new(Vec::new()), stdin_core::MAX_STDIN_READ + 1),
        );
        assert_eq!(out.kind, 2);
        assert_eq!(out.error, stdin_core::ERROR_LIMIT);
    }

    #[test]
    fn read_exact_reports_ok_and_premature_end_of_stream() {
        let mut out = out_slot();
        write_exact_outcome(
            &mut out,
            stdin_core::read_exact(&mut Cursor::new(b"abcd".to_vec()), 4),
        );
        assert_eq!(out.kind, 0);
        assert_eq!(read_payload_bytes(out.payload, 4), b"abcd");

        let mut out = out_slot();
        write_exact_outcome(
            &mut out,
            stdin_core::read_exact(&mut Cursor::new(b"ab".to_vec()), 4),
        );
        assert_eq!(out.kind, 1);
        assert_eq!(out.error, stdin_core::ERROR_END_OF_STREAM);
    }
}
