//! What a program that `zirk watch` runs is doing, for the functions that it
//! replaces: one that ran while the program started would not run again.

use std::sync::atomic::{AtomicU8, Ordering};

const STARTING: u8 = 1;
/// It answers requests: what runs for the first time from here on is not what
/// prepared the server.
const SERVING: u8 = 2;
/// It started a second server, so some of what ran while the first one
/// answered may have prepared this one.
const UNKNOWN: u8 = 3;

/// The generated code reads it when a function runs for the first time. It is
/// never zero.
#[unsafe(no_mangle)]
pub static ZIRK_PROGRAM_PHASE: AtomicU8 = AtomicU8::new(STARTING);

/// Called when a server is about to answer.
pub(crate) fn serving() {
    let first =
        ZIRK_PROGRAM_PHASE.compare_exchange(STARTING, SERVING, Ordering::AcqRel, Ordering::Acquire);
    if first.is_err() {
        ZIRK_PROGRAM_PHASE.store(UNKNOWN, Ordering::Release);
    }
}
