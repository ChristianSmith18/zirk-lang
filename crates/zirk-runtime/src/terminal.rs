//! `std.terminal` on the host: capabilities, cursor and screen control, raw
//! input, and progress displays.
//!
//! Every change to the terminal is undone by [`restore_terminal`], which is
//! safe to call from a signal handler. It runs when a resource closes, at
//! process exit, before a fatal diagnostic, and on a termination signal.

use crate::filesystem::FilesystemOut;
use crate::input::{self, Answer, Want};
use crate::io::{Stream, wait_queued};
use crate::string;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Instant;
use zirk_runtime_core::terminal as core;
use zirk_runtime_core::terminal::{errors, ops};

#[path = "terminal_sys.rs"]
mod sys;

const RAW: u32 = 1;
const CURSOR_HIDDEN_OUT: u32 = 2;
const CURSOR_HIDDEN_ERROR: u32 = 4;
const ALTERNATE_OUT: u32 = 8;
const ALTERNATE_ERROR: u32 = 16;

/// What has to be undone before the process gives the terminal back.
static CHANGED: AtomicU32 = AtomicU32::new(0);
/// Serializes changes; the signal handler does not take it.
static CHANGES: Mutex<()> = Mutex::new(());

fn changes() -> MutexGuard<'static, ()> {
    CHANGES.lock().unwrap_or_else(|error| error.into_inner())
}

/// Puts the terminal back as the program found it. Uses only atomics and
/// async-signal-safe calls.
pub(crate) fn restore_terminal() {
    let changed = CHANGED.swap(0, Ordering::AcqRel);
    if changed == 0 {
        return;
    }
    for (bit, stream, sequence) in [
        (CURSOR_HIDDEN_OUT, Stream::Out, core::CONTROL_SHOW_CURSOR),
        (
            CURSOR_HIDDEN_ERROR,
            Stream::Error,
            core::CONTROL_SHOW_CURSOR,
        ),
        (ALTERNATE_OUT, Stream::Out, core::CONTROL_LEAVE_ALTERNATE),
        (
            ALTERNATE_ERROR,
            Stream::Error,
            core::CONTROL_LEAVE_ALTERNATE,
        ),
    ] {
        if changed & bit != 0 {
            sys::write_raw(stream, sequence.as_bytes());
        }
    }
    if changed & RAW != 0 {
        sys::restore_mode();
    }
}

/// The one place that readies the output streams for direct use of the
/// terminal: everything queued or buffered must be out first.
pub(crate) fn prepare_for_direct_terminal() {
    wait_queued(Stream::Out);
    wait_queued(Stream::Error);
    let _ = crate::io::flush_stdout();
}

fn mark_changed(bit: u32) {
    sys::guard_changes();
    CHANGED.fetch_or(bit, Ordering::AcqRel);
}

fn mark_restored(bit: u32) {
    if CHANGED.fetch_and(!bit, Ordering::AcqRel) & !bit == 0 {
        sys::release_guard();
    }
}

/// Keeps the shared input buffer off the host and the terminal in line mode
/// while a consent prompt reads its answer. What was typed before the prompt
/// appeared is dropped, since it cannot be an answer to it. The caller has
/// checked that standard input is a terminal.
pub(crate) struct PromptGuard {
    _paused: input::Paused,
    reenter: bool,
}

pub(crate) fn prompt_guard() -> PromptGuard {
    let paused = input::pause();
    prepare_for_direct_terminal();
    let reenter = CHANGED.load(Ordering::Acquire) & RAW != 0;
    if reenter {
        sys::restore_mode();
    }
    sys::discard_input();
    PromptGuard {
        _paused: paused,
        reenter,
    }
}

impl Drop for PromptGuard {
    fn drop(&mut self) {
        if self.reenter && CHANGED.load(Ordering::Acquire) & RAW != 0 {
            let _ = sys::enter_raw_mode();
        }
    }
}

fn raw_enter() -> Result<(), i32> {
    let _changes = changes();
    if CHANGED.load(Ordering::Acquire) & RAW != 0 {
        return Err(errors::BUSY);
    }
    if !sys::is_terminal(core::STREAM_STDIN) {
        return Err(errors::NOT_A_TERMINAL);
    }
    prepare_for_direct_terminal();
    sys::save_mode()?;
    // Marked first, so a signal during the change still restores.
    mark_changed(RAW);
    if let Err(error) = sys::enter_raw_mode() {
        sys::restore_mode();
        mark_restored(RAW);
        return Err(error);
    }
    Ok(())
}

fn raw_leave() {
    let _changes = changes();
    if CHANGED.load(Ordering::Acquire) & RAW != 0 {
        sys::restore_mode();
        mark_restored(RAW);
    }
}

fn output_of(stream: u64) -> Result<Stream, i32> {
    match stream {
        core::STREAM_STDOUT => Ok(Stream::Out),
        core::STREAM_STDERR => Ok(Stream::Error),
        _ => Err(errors::UNSUPPORTED),
    }
}

fn write_stream(stream: Stream, text: &str) -> Result<(), i32> {
    if text.is_empty() {
        return Ok(());
    }
    wait_queued(stream);
    if stream == Stream::Error {
        let _ = crate::io::flush_stdout();
    }
    crate::io::write_host(stream, text.as_bytes()).map_err(|_| errors::IO)
}

fn control(stream: u64, operation: u64, first: u64, second: u64) -> Result<(), i32> {
    let destination = output_of(stream)?;
    if !sys::is_terminal(stream) {
        return Err(errors::NOT_A_TERMINAL);
    }
    let sequence = core::control_sequence(operation, first, second).ok_or(errors::UNSUPPORTED)?;
    sys::enable_sequences(stream)?;
    let _changes = changes();
    let out = destination == Stream::Out;
    let hidden = if out {
        CURSOR_HIDDEN_OUT
    } else {
        CURSOR_HIDDEN_ERROR
    };
    let alternate = if out { ALTERNATE_OUT } else { ALTERNATE_ERROR };
    match operation {
        5 => mark_changed(hidden),
        11 => mark_changed(alternate),
        _ => {}
    }
    write_stream(destination, &sequence)?;
    match operation {
        6 => mark_restored(hidden),
        12 => mark_restored(alternate),
        _ => {}
    }
    Ok(())
}

fn color_level(stream: u64) -> core::ColorLevel {
    let variable =
        |name: &str| std::env::var_os(name).map(|value| value.to_string_lossy().into_owned());
    let terminal = sys::is_terminal(stream) && sys::enable_sequences(stream).is_ok();
    let term = variable("TERM").or_else(|| sys::DEFAULT_TERM.map(str::to_owned));
    core::color_level(
        terminal && stream != core::STREAM_STDIN,
        variable("NO_COLOR").as_deref(),
        term.as_deref(),
        variable("COLORTERM").as_deref(),
    )
}

struct Display {
    progress: core::Progress,
    stream: Stream,
}

static DISPLAYS: LazyLock<Mutex<(u64, HashMap<u64, Display>)>> = LazyLock::new(Default::default);
static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);

fn now_millis() -> u64 {
    STARTED.elapsed().as_millis() as u64
}

fn displays() -> MutexGuard<'static, (u64, HashMap<u64, Display>)> {
    DISPLAYS.lock().unwrap_or_else(|error| error.into_inner())
}

fn progress_new(total: u64, has_total: bool, stream: u64, label: &str) -> u64 {
    let destination = output_of(stream).unwrap_or(Stream::Error);
    let interactive = sys::is_terminal(stream) && sys::enable_sequences(stream).is_ok();
    let columns = sys::size(stream).map_or(0, |(columns, _)| u64::from(columns));
    let mut displays = displays();
    displays.0 += 1;
    let handle = displays.0;
    displays.1.insert(
        handle,
        Display {
            progress: core::Progress::new(has_total.then_some(total), label, interactive, columns),
            stream: destination,
        },
    );
    handle
}

/// `operation`: 0 advance, 1 set, 2 finish, 3 close.
fn progress_update(handle: u64, operation: u64, value: u64) -> Result<(), i32> {
    let (stream, text) = {
        let mut displays = displays();
        let display = displays.1.get_mut(&handle).ok_or(errors::CLOSED)?;
        let now = now_millis();
        let text = match operation {
            0 => display.progress.advance(value, now),
            1 => display.progress.set(value, now),
            2 => display.progress.finish(),
            _ => display.progress.close(),
        };
        let stream = display.stream;
        if operation == 3 {
            displays.1.remove(&handle);
        }
        (stream, text)
    };
    write_stream(stream, &text)
}

fn progress_println(handle: u64, line: &str) -> Result<(), i32> {
    let (stream, text) = {
        let mut displays = displays();
        let display = displays.1.get_mut(&handle).ok_or(errors::CLOSED)?;
        (display.stream, display.progress.println(line, now_millis()))
    };
    write_stream(stream, &text)
}

fn value(scalar: u64, payload: *mut c_void) -> FilesystemOut {
    FilesystemOut {
        kind: 0,
        error: 0,
        scalar,
        payload,
    }
}

fn failure(error: i32) -> FilesystemOut {
    FilesystemOut {
        kind: 1,
        error,
        scalar: 0,
        payload: std::ptr::null_mut(),
    }
}

fn unit(result: Result<(), i32>) -> FilesystemOut {
    match result {
        Ok(()) => value(0, std::ptr::null_mut()),
        Err(error) => failure(error),
    }
}

fn key(answer: Option<Answer>) -> FilesystemOut {
    match answer {
        Some(Answer::Key(Ok(event))) => value(0, string::alloc_owned(&event.encode())),
        Some(Answer::Key(Err(error))) => failure(error),
        // Cancelled: the task never sees this value.
        _ => failure(errors::CLOSED),
    }
}

/// The text of a `String` argument, copied out of the managed heap.
unsafe fn text(word: i64) -> String {
    match unsafe { string::borrow(word as usize as *const c_void) } {
        Some(string) => unsafe { string.as_str() }.to_string(),
        None => String::new(),
    }
}

/// # Safety
///
/// `args` holds the words code generation packs for `operation`, and any
/// `String` among them is a live managed handle.
unsafe fn execute(operation: i32, args: &[i64]) -> FilesystemOut {
    let word = |index: usize| args.get(index).copied().unwrap_or(0) as u64;
    let nothing = std::ptr::null_mut();
    match operation {
        ops::IS_TERMINAL => value(u64::from(sys::is_terminal(word(0))), nothing),
        ops::COLOR_LEVEL => value(color_level(word(0)) as u64, nothing),
        ops::SIZE => value(
            sys::size(word(0)).map_or(0, |(columns, rows)| {
                u64::from(if word(1) == 0 { columns } else { rows })
            }),
            nothing,
        ),
        ops::RENDER => {
            let content = unsafe { text(word(0) as i64) };
            let rendered = core::render(&content, word(1), word(2), word(3), color_level(word(4)));
            value(0, string::alloc_owned(&rendered))
        }
        ops::CONTROL => unit(control(word(0), word(1), word(2), word(3))),
        ops::RAW_ENTER => unit(raw_enter()),
        ops::RAW_LEAVE => {
            raw_leave();
            unit(Ok(()))
        }
        ops::READ_KEY => key(Some(input::read_blocking(Want::Key))),
        ops::READ_KEY_ASYNC => key(input::read_suspending(Want::Key)),
        ops::PROGRESS_NEW => {
            let label = unsafe { text(word(3) as i64) };
            value(
                progress_new(word(0), word(1) != 0, word(2), &label),
                nothing,
            )
        }
        ops::PROGRESS_UPDATE => unit(progress_update(word(0), word(1), word(2))),
        ops::PROGRESS_PRINTLN => {
            let line = unsafe { text(word(1) as i64) };
            unit(progress_println(word(0), &line))
        }
        _ => failure(errors::UNSUPPORTED),
    }
}

/// The host entry for `std.terminal`.
///
/// # Safety
///
/// `args` must hold `arg_count` words as code generation packs them, and `out`
/// must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_term_call(
    operation: i32,
    args: *const i64,
    arg_count: u64,
    out: *mut FilesystemOut,
) {
    if out.is_null() {
        return;
    }
    let args = if args.is_null() || arg_count > 8 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(args, arg_count as usize) }
    };
    let outcome = unsafe { execute(operation, args) };
    unsafe { *out = outcome };
}
