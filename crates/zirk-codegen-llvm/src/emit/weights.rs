//! Which way a branch almost never goes, so that LLVM lays the other out as
//! the straight path.

use inkwell::context::Context;
use inkwell::values::InstructionValue;

/// How much more often a check succeeds. Enough to lay that side out as the
/// straight path; a far larger ratio also makes the register allocator favour
/// that path so strongly that a floating-point loop loses.
const LIKELY: u64 = 16;

/// The same for a question to the runtime behind a flag, which is asked only
/// while something unusual is going on.
const ASKED: u64 = 2000;

/// Tells the optimizer that the check of `branch` almost never fails towards
/// its first target.
pub(super) fn seldom_first(context: &Context, branch: InstructionValue) {
    weigh(context, branch, 1, LIKELY);
}

/// The same for a check that fails towards its second target.
pub(super) fn seldom_second(context: &Context, branch: InstructionValue) {
    weigh(context, branch, LIKELY, 1);
}

/// Tells the optimizer that `branch` almost never has to ask the runtime, its
/// first target.
pub(super) fn seldom_asked(context: &Context, branch: InstructionValue) {
    weigh(context, branch, 1, ASKED);
}

fn weigh(context: &Context, branch: InstructionValue, first: u64, second: u64) {
    let weight = |value| context.i32_type().const_int(value, false).into();
    let weights = context.metadata_node(&[
        context.metadata_string("branch_weights").into(),
        weight(first),
        weight(second),
    ]);
    branch
        .set_metadata(weights, context.get_kind_id("prof"))
        .expect("weigh a branch");
}
