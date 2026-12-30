//! Unrecoverable failure handlers.
//!
//! These are the ones the generated code calls when a check fails. They
//! correspond to `fatalError` in `ZIRK_LANGUAGE_SPEC.md` section 9: an
//! unrecoverable state that terminates the process after emitting a diagnostic.
//!
//! `ZIRK_LANGUAGE_SPEC.md` section 13 requires that an index error, a division
//! by zero or an invalid state never become undefined behaviour. These handlers
//! are what keeps that promise.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::io;

/// Exit code for an unrecoverable failure.
///
/// 70 is `EX_SOFTWARE` from `sysexits.h`: an internal software error, which is
/// what these cases are from the point of view of whoever runs the program.
const FATAL_EXIT_CODE: i32 = 70;

pub(crate) fn fatal(reason: &str) -> ! {
    report_once();
    // What the program printed comes before the report of why it stopped.
    io::flush_stdout_at_exit();
    // Before the diagnostic, so it is printed on an ordinary screen.
    crate::terminal::restore_terminal();
    if std::env::var_os("ZIRK_RUNTIME_DIAGNOSTIC_JSON").is_some_and(|value| value == "1") {
        let diagnostic =
            zirk_diagnostics::Diagnostic::error(zirk_diagnostics::codes::RUNTIME_FAILURE, reason);
        eprintln!("[{}]", diagnostic.render_json());
    } else {
        eprintln!("fatal error: {reason}");
    }
    // The streams are flushed before terminating so the diagnostic is not lost.
    io::flush();
    std::process::exit(FATAL_EXIT_CODE);
}

/// Lets one thread report: `parallel` workers often fail the same way at once,
/// and the program ends with the first. The others wait for that exit.
fn report_once() {
    static REPORTED: AtomicBool = AtomicBool::new(false);
    thread_local! {
        static REPORTING: Cell<bool> = const { Cell::new(false) };
    }
    if !REPORTING.replace(true) && REPORTED.swap(true, Ordering::SeqCst) {
        loop {
            std::thread::park();
        }
    }
}

/// Reports an arithmetic overflow and terminates.
///
/// `ZIRK_LANGUAGE_SPEC.md` section 3: ordinary overflow produces a controlled
/// error. The wrapping, saturating and checked variants are explicit operations
/// that do not exist in the Phase 1 subset.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_overflow() -> ! {
    fatal("arithmetic overflow")
}

/// Reports a division by zero and terminates.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_division_by_zero() -> ! {
    fatal("division by zero")
}

/// Reports an invalid string repetition count and terminates.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_invalid_repeat() -> ! {
    fatal("a string can only be repeated a non-negative number of times")
}

/// Reports a shift by a negative amount, or by at least the operand's own
/// bit width, and terminates (roadmap task 3b: bitwise and shift operators).
///
/// Neither has a defined result: LLVM's shift instructions are themselves
/// undefined behaviour past the operand's width, so this is checked before
/// the shift ever reaches the native instruction, not after.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_invalid_shift() -> ! {
    fatal("a shift amount must be non-negative and less than the operand's bit width")
}

/// Reports that an object does not carry a contract it was said to satisfy.
///
/// Unreachable in a well-formed program: the checker proved conformance and
/// codegen emitted the table. It exists so a compiler bug fails loudly instead
/// of jumping through whatever the memory happened to hold.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_missing_contract() -> ! {
    fatal("internal error: an object does not carry a contract it satisfies")
}

/// Reports that an object could not be allocated and terminates.
///
/// Returning null instead would hand the generated code a pointer it has no
/// way to check: there is no nullable object type at the point an object is
/// built, so nothing downstream would look.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_allocation_failed() -> ! {
    fatal("could not allocate an object")
}

/// Reports a `clone()` that reached a value with no copy and terminates.
pub(crate) fn zirk_rt_clone_unsupported() -> ! {
    fatal("this value holds something that cannot be cloned")
}

/// Reports an out-of-bounds array/list index and terminates.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_index_out_of_bounds() -> ! {
    fatal("index out of bounds")
}

/// Reports a checked cast (`as`) whose runtime type does not match and
/// terminates (roadmap task 11.6).
///
/// There is no exception machinery yet — `try`/`catch` is Phase 4 — so a
/// failed cast is a controlled process termination, the same as any other
/// checked invariant this module guards, per `ZIRK_LANGUAGE_SPEC.md` section
/// 13's promise that an invalid state never becomes undefined behaviour.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_invalid_cast() -> ! {
    fatal("invalid cast: the value's runtime type is not the target type")
}

/// Reports a corrupt compiler-generated tagged-union discriminant and
/// terminates before generated code reads the corresponding payload.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_invalid_union_tag() -> ! {
    fatal("internal error: a tagged union contains an invalid alternative tag")
}

/// Reports a `Float` operation that would produce `NaN` and terminates
/// (roadmap Phase 3b, design decision D2).
///
/// `ZIRK_LANGUAGE_SPEC.md` section 3: `Float` has no valid `NaN`. An infinite
/// result is a valid, explicit value and is never checked here — only a
/// result IEEE 754 defines as `NaN` (`0.0 / 0.0`, `Infinity - Infinity`, and
/// so on) reaches this handler, checked immediately after the arithmetic
/// operation that produced it.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_float_nan() -> ! {
    fatal("Float operation produced an indeterminate result (NaN)")
}

/// Reports an exact-decimal `Float` operation outside its domain — a negative
/// `sqrt`, or a `pow` whose result is not a finite real — and terminates.
///
/// `Float` has no `NaN` and no infinity, so unlike `Float` there is no
/// special value to produce: an out-of-domain operation is a controlled stop.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_decimal_domain() -> ! {
    fatal(
        "Float operation is outside its domain (for example, the square root of a negative value)",
    )
}

/// Reports a program-supplied `fatalError(message)` and terminates (roadmap
/// Phase 4a, `ZIRK_LANGUAGE_SPEC.md` section 9).
///
/// The only handler in this module whose message comes from the program
/// rather than a fixed compiler-chosen cause — every other one already knows
/// exactly what went wrong (an overflow, a division by zero, …) and says so
/// on the caller's behalf.
///
/// # Safety
///
/// `message` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_fatal_error(message: *const std::ffi::c_void) -> ! {
    let text = match unsafe { crate::string::borrow(message) } {
        Some(string) => unsafe { string.as_str() }.to_string(),
        None => String::new(),
    };
    fatal(&text)
}

#[cfg(test)]
mod tests {
    use super::zirk_rt_invalid_union_tag;
    use std::process::Command;

    const INVALID_UNION_TAG_CHILD: &str = "ZIRK_TEST_INVALID_UNION_TAG_CHILD";

    #[test]
    fn invalid_union_tag_handler_reports_controlled_internal_failure() {
        if std::env::var_os(INVALID_UNION_TAG_CHILD).is_some() {
            zirk_rt_invalid_union_tag();
        }

        let output = Command::new(std::env::current_exe().expect("test executable"))
            .arg("--exact")
            .arg("failure::tests::invalid_union_tag_handler_reports_controlled_internal_failure")
            .arg("--nocapture")
            .env(INVALID_UNION_TAG_CHILD, "1")
            .output()
            .expect("run invalid union tag failure in a subprocess");

        assert_eq!(output.status.code(), Some(70));
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("internal error: a tagged union contains an invalid alternative tag"),
            "unexpected stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
