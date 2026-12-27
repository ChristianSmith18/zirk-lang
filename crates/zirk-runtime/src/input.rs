//! The one buffer behind every read of standard input.
//!
//! Synchronous reads, suspending reads, and key events queue here and are
//! answered in request order. A request takes bytes only when it can be
//! answered completely, so a cancelled one leaves the input for the next.

use std::collections::{HashMap, VecDeque};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zirk_runtime_core::stdin as core;
use zirk_runtime_core::terminal::{KeyEvent, decode_key, errors};

/// How long the reader sleeps before it looks at the requests again.
const POLL: Duration = Duration::from_millis(20);
/// How long an incomplete key sequence waits for the rest.
const KEY_SEQUENCE_WAIT: Duration = Duration::from_millis(50);
const CHUNK: usize = 8 * 1024;

#[derive(Debug, Clone, Copy)]
pub(crate) enum Want {
    Line,
    Char,
    Bytes(u64),
    Exact(u64),
    Key,
}

#[derive(Debug)]
pub(crate) enum Answer {
    Text(core::TextOutcome),
    Bytes(core::BytesOutcome),
    Exact(core::ExactOutcome),
    Key(Result<KeyEvent, i32>),
}

struct Done {
    answer: Answer,
    consumed: Vec<u8>,
}

#[derive(Default)]
struct Input {
    buffer: VecDeque<u8>,
    /// Bytes at the front already known to hold no line feed.
    scanned: usize,
    end: bool,
    failed: bool,
    received_at: Option<Instant>,
    queue: VecDeque<(u64, Want)>,
    done: HashMap<u64, Done>,
    next_ticket: u64,
    suspended: usize,
    paused: usize,
    filling: bool,
    reader_started: bool,
}

impl Input {
    fn push(&mut self, want: Want) -> u64 {
        self.next_ticket += 1;
        self.queue.push_back((self.next_ticket, want));
        self.next_ticket
    }

    fn take(&mut self, length: usize) -> Vec<u8> {
        self.scanned = 0;
        self.buffer.drain(..length).collect()
    }

    fn answer(&mut self, want: Want) -> Option<Done> {
        let closed = self.end || self.failed;
        match want {
            Want::Line => {
                let feed = self
                    .buffer
                    .iter()
                    .skip(self.scanned)
                    .position(|&byte| byte == b'\n')
                    .map(|offset| self.scanned + offset);
                let (length, broken) = match feed {
                    Some(at) => (at + 1, false),
                    None if closed => {
                        let broken = self.failed;
                        self.end = false;
                        self.failed = false;
                        (self.buffer.len(), broken)
                    }
                    None => {
                        self.scanned = self.buffer.len();
                        return None;
                    }
                };
                let consumed = self.take(length);
                let outcome = if broken {
                    core::TextOutcome::Error(core::ERROR_IO)
                } else {
                    core::read_line(&mut consumed.as_slice())
                };
                Some(Done {
                    answer: Answer::Text(outcome),
                    consumed,
                })
            }
            Want::Char => {
                let needed = match self.buffer.front() {
                    Some(0xc0..=0xdf) => 2,
                    Some(0xe0..=0xef) => 3,
                    Some(0xf0..=0xf7) => 4,
                    Some(_) => 1,
                    None if closed => 0,
                    None => return None,
                };
                if self.buffer.len() < needed && !closed {
                    return None;
                }
                let failed = self.failed;
                if self.buffer.len() < needed || needed == 0 {
                    self.end = false;
                    self.failed = false;
                }
                let consumed = self.take(needed.min(self.buffer.len()));
                let outcome = if consumed.is_empty() && failed {
                    core::TextOutcome::Error(core::ERROR_IO)
                } else {
                    core::read_char(&mut consumed.as_slice())
                };
                Some(Done {
                    answer: Answer::Text(outcome),
                    consumed,
                })
            }
            Want::Bytes(max) => {
                if max == 0 || max > core::MAX_STDIN_READ {
                    return Some(Done {
                        answer: Answer::Bytes(core::read_bytes(&mut std::io::empty(), max)),
                        consumed: Vec::new(),
                    });
                }
                if self.buffer.is_empty() {
                    if !closed {
                        return None;
                    }
                    let outcome = if self.failed {
                        core::BytesOutcome::Error(core::ERROR_IO)
                    } else {
                        core::BytesOutcome::End
                    };
                    self.end = false;
                    self.failed = false;
                    return Some(Done {
                        answer: Answer::Bytes(outcome),
                        consumed: Vec::new(),
                    });
                }
                let consumed = self.take(self.buffer.len().min(max as usize));
                Some(Done {
                    answer: Answer::Bytes(core::BytesOutcome::Value(consumed.clone())),
                    consumed,
                })
            }
            Want::Exact(count) => {
                let enough = self.buffer.len() as u64 >= count;
                if !enough && !closed {
                    return None;
                }
                let length = if enough {
                    count as usize
                } else {
                    self.buffer.len()
                };
                let failed = self.failed;
                if !enough {
                    self.end = false;
                    self.failed = false;
                }
                let consumed = self.take(length);
                let outcome = if enough {
                    core::ExactOutcome::Ok(consumed.clone())
                } else if failed {
                    core::ExactOutcome::Err(core::ERROR_IO)
                } else {
                    core::ExactOutcome::Err(core::ERROR_END_OF_STREAM)
                };
                Some(Done {
                    answer: Answer::Exact(outcome),
                    consumed,
                })
            }
            Want::Key => {
                if self.buffer.is_empty() {
                    if !closed {
                        return None;
                    }
                    let error = if self.failed {
                        errors::IO
                    } else {
                        errors::END_OF_INPUT
                    };
                    self.end = false;
                    self.failed = false;
                    return Some(Done {
                        answer: Answer::Key(Err(error)),
                        consumed: Vec::new(),
                    });
                }
                let expired = closed
                    || self
                        .received_at
                        .is_none_or(|at| at.elapsed() >= KEY_SEQUENCE_WAIT);
                let (event, used) = decode_key(self.buffer.make_contiguous(), expired)?;
                let consumed = self.take(used);
                Some(Done {
                    answer: Answer::Key(Ok(event)),
                    consumed,
                })
            }
        }
    }

    /// Answers requests from the front of the queue while the buffer allows.
    fn pump(&mut self) -> bool {
        let mut answered = false;
        while let Some(&(ticket, want)) = self.queue.front() {
            let Some(done) = self.answer(want) else {
                break;
            };
            self.queue.pop_front();
            self.done.insert(ticket, done);
            answered = true;
        }
        answered
    }

    fn receive(&mut self, read: Read) {
        match read {
            Read::Nothing => {}
            Read::Bytes(bytes) => {
                self.buffer.extend(bytes);
                self.received_at = Some(Instant::now());
            }
            Read::End => self.end = true,
            Read::Failed => self.failed = true,
        }
    }

    /// Gives a request up. Bytes it had already been given go back to the
    /// front, so the next read sees them.
    fn abandon(&mut self, ticket: u64) {
        self.queue.retain(|&(queued, _)| queued != ticket);
        if let Some(done) = self.done.remove(&ticket) {
            for &byte in done.consumed.iter().rev() {
                self.buffer.push_front(byte);
            }
            self.scanned = 0;
        }
    }
}

enum Read {
    Nothing,
    Bytes(Vec<u8>),
    End,
    Failed,
}

/// Whether standard input becomes readable within [`POLL`], or `None` when it
/// is closed.
#[cfg(unix)]
fn select_input() -> Option<bool> {
    let mut timeout = libc::timeval {
        tv_sec: 0,
        tv_usec: POLL.as_micros() as libc::suseconds_t,
    };
    // SAFETY: zero is a valid empty set, and descriptor 0 is within its range.
    let ready = unsafe {
        let mut set: libc::fd_set = std::mem::zeroed();
        libc::FD_SET(0, &mut set);
        libc::select(
            1,
            &mut set,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut timeout,
        )
    };
    if ready < 0 {
        let interrupted = std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted;
        return interrupted.then_some(false);
    }
    Some(ready > 0)
}

/// Waits at most [`POLL`] for input, and takes what is there.
#[cfg(unix)]
fn read_host() -> Read {
    let mut descriptor = libc::pollfd {
        fd: 0,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd.
    let ready = unsafe { libc::poll(&mut descriptor, 1, POLL.as_millis() as libc::c_int) };
    if ready <= 0 {
        return Read::Nothing;
    }
    // macOS cannot poll some devices, `/dev/tty` among them, and reports them
    // as if the descriptor were closed.
    if descriptor.revents & libc::POLLNVAL != 0 {
        match select_input() {
            Some(true) => {}
            Some(false) => return Read::Nothing,
            None => return Read::End,
        }
    }
    let mut chunk = vec![0u8; CHUNK];
    // SAFETY: the buffer is writable for its whole length.
    let count = unsafe { libc::read(0, chunk.as_mut_ptr().cast(), chunk.len()) };
    match count {
        0 => Read::End,
        count if count > 0 => {
            chunk.truncate(count as usize);
            Read::Bytes(chunk)
        }
        _ => match std::io::Error::last_os_error().kind() {
            std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock => Read::Nothing,
            _ => Read::Failed,
        },
    }
}

/// This read blocks until input arrives. Only the reader thread and
/// synchronous reads make it, so no task is held by it.
#[cfg(not(unix))]
fn read_host() -> Read {
    use std::io::Read as _;
    let mut chunk = vec![0u8; CHUNK];
    match std::io::stdin().read(&mut chunk) {
        Ok(0) => Read::End,
        Ok(count) => {
            chunk.truncate(count);
            Read::Bytes(chunk)
        }
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => Read::Nothing,
        Err(_) => Read::Failed,
    }
}

static INPUT: std::sync::LazyLock<(Mutex<Input>, Condvar)> =
    std::sync::LazyLock::new(Default::default);

fn lock() -> MutexGuard<'static, Input> {
    INPUT.0.lock().unwrap_or_else(|error| error.into_inner())
}

fn wait(guard: MutexGuard<'static, Input>) -> MutexGuard<'static, Input> {
    INPUT
        .1
        .wait_timeout(guard, POLL)
        .unwrap_or_else(|error| error.into_inner())
        .0
}

/// Reads once from the host without holding the lock.
fn fill(mut guard: MutexGuard<'static, Input>) -> MutexGuard<'static, Input> {
    guard.filling = true;
    drop(guard);
    let read = read_host();
    let mut guard = lock();
    guard.filling = false;
    guard.receive(read);
    if guard.pump() {
        crate::executor::notify_pool_event();
    }
    INPUT.1.notify_all();
    guard
}

/// Answers `want`, blocking the calling thread.
pub(crate) fn read_blocking(want: Want) -> Answer {
    // A prompt must be visible before the program waits for its answer.
    let _ = crate::io::flush_stdout();
    let mut input = lock();
    let ticket = input.push(want);
    loop {
        if input.pump() {
            crate::executor::notify_pool_event();
            INPUT.1.notify_all();
        }
        if let Some(done) = input.done.remove(&ticket) {
            return done.answer;
        }
        input = if input.filling || input.paused != 0 {
            wait(input)
        } else {
            fill(input)
        };
    }
}

fn reader() {
    let mut input = lock();
    loop {
        input =
            if input.suspended == 0 || input.queue.is_empty() || input.filling || input.paused != 0
            {
                wait(input)
            } else {
                fill(input)
            };
    }
}

/// Answers `want`, suspending only the calling task. `None` means the task was
/// cancelled, and no input was taken.
pub(crate) fn read_suspending(want: Want) -> Option<Answer> {
    if !crate::executor::in_executor_task() {
        return Some(read_blocking(want));
    }
    let _ = crate::io::flush_stdout();
    let ticket = {
        let mut input = lock();
        if !input.reader_started {
            std::thread::Builder::new()
                .name("zirk-stdin".into())
                .spawn(reader)
                .unwrap_or_else(|_| crate::failure::fatal("cannot start the input reader"));
            input.reader_started = true;
        }
        input.suspended += 1;
        let ticket = input.push(want);
        INPUT.1.notify_all();
        ticket
    };
    loop {
        let epoch = crate::executor::pool_event_epoch();
        {
            let mut input = lock();
            if crate::executor::current_task_is_cancelled() {
                input.abandon(ticket);
                input.suspended -= 1;
                if input.pump() {
                    crate::executor::notify_pool_event();
                }
                return None;
            }
            if input.pump() {
                crate::executor::notify_pool_event();
            }
            if let Some(done) = input.done.remove(&ticket) {
                input.suspended -= 1;
                return Some(done.answer);
            }
        }
        crate::executor::park_current_for_pool_event_if_unchanged(epoch);
    }
}

/// Stops the shared buffer from reading the host, for a reader that must get
/// the next input itself.
pub(crate) struct Paused(());

pub(crate) fn pause() -> Paused {
    let mut input = lock();
    input.paused += 1;
    while input.filling {
        input = wait(input);
    }
    Paused(())
}

impl Drop for Paused {
    fn drop(&mut self) {
        lock().paused -= 1;
        INPUT.1.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(bytes: &[u8]) -> Input {
        let mut input = Input::default();
        input.receive(Read::Bytes(bytes.to_vec()));
        input
    }

    fn text(done: Option<Done>) -> core::TextOutcome {
        match done.expect("an answer").answer {
            Answer::Text(outcome) => outcome,
            other => panic!("not text: {other:?}"),
        }
    }

    #[test]
    fn a_partial_line_takes_nothing() {
        let mut input = input(b"par");
        let ticket = input.push(Want::Line);
        assert!(!input.pump());
        input.abandon(ticket);
        input.receive(Read::Bytes(b"tial\nrest".to_vec()));
        assert_eq!(
            text(input.answer(Want::Line)),
            core::TextOutcome::Value("partial".into())
        );
        assert_eq!(input.buffer, b"rest");
    }

    #[test]
    fn requests_are_answered_in_order() {
        let mut input = input("é".as_bytes().split_at(1).0);
        let first = input.push(Want::Char);
        let second = input.push(Want::Line);
        assert!(!input.pump());
        input.receive(Read::Bytes([&"é".as_bytes()[1..], b"tail\n"].concat()));
        assert!(input.pump());
        assert_eq!(
            text(input.done.remove(&first)),
            core::TextOutcome::Value("é".into())
        );
        assert_eq!(
            text(input.done.remove(&second)),
            core::TextOutcome::Value("tail".into())
        );
    }

    #[test]
    fn an_abandoned_answer_goes_back() {
        let mut input = input(b"one\ntwo\n");
        let ticket = input.push(Want::Line);
        input.pump();
        input.abandon(ticket);
        assert_eq!(
            text(input.answer(Want::Line)),
            core::TextOutcome::Value("one".into())
        );
    }

    #[test]
    fn the_end_is_reported_once_and_keeps_the_last_line() {
        let mut input = input(b"last");
        input.receive(Read::End);
        assert_eq!(
            text(input.answer(Want::Line)),
            core::TextOutcome::Value("last".into())
        );
        assert!(input.answer(Want::Line).is_none());
        input.receive(Read::End);
        assert_eq!(text(input.answer(Want::Line)), core::TextOutcome::End);
    }

    #[test]
    fn bounded_and_exact_reads() {
        let mut input = input(b"abc");
        assert!(input.answer(Want::Exact(4)).is_none());
        match input.answer(Want::Bytes(2)).unwrap().answer {
            Answer::Bytes(core::BytesOutcome::Value(bytes)) => assert_eq!(bytes, b"ab"),
            other => panic!("{other:?}"),
        }
        input.receive(Read::End);
        match input.answer(Want::Exact(4)).unwrap().answer {
            Answer::Exact(outcome) => {
                assert_eq!(outcome, core::ExactOutcome::Err(core::ERROR_END_OF_STREAM))
            }
            other => panic!("{other:?}"),
        }
        assert!(input.buffer.is_empty());
    }

    #[test]
    fn a_lone_escape_waits_for_the_rest() {
        let mut input = input(b"\x1b");
        assert!(input.answer(Want::Key).is_none());
        input.receive(Read::Bytes(b"[A".to_vec()));
        match input.answer(Want::Key).unwrap().answer {
            Answer::Key(Ok(event)) => assert_eq!(event.encode(), "U0"),
            other => panic!("{other:?}"),
        }
    }
}
