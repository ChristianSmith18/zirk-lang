//! Which way a check almost never goes, so that LLVM lays the other out as the
//! straight path.

use std::collections::HashMap;

use inkwell::context::Context;
use inkwell::values::InstructionValue;
use zirk_ir as ir;

/// How much more often the other side is taken. Enough to lay it out as the
/// straight path; a far larger ratio also makes the register allocator favour
/// that path so strongly that a floating-point loop loses.
const LIKELY: u64 = 16;

/// Tells the optimizer that `branch` almost never takes its first target.
pub(super) fn seldom_first(context: &Context, branch: InstructionValue) {
    weigh(context, branch, 1, LIKELY);
}

/// Tells the optimizer that `branch` almost never takes its second target.
pub(super) fn seldom_second(context: &Context, branch: InstructionValue) {
    weigh(context, branch, LIKELY, 1);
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

/// The conditions of `function` whose branch leads to a failure by one side,
/// each with whether that side is the first.
///
/// A side fails when its block raises. A question about a pending exception, a
/// cancellation or an exhausted stack fails when the answer is yes.
pub(super) fn seldom_sides(function: &ir::Function) -> HashMap<ir::ValueId, bool> {
    let raising = function
        .blocks
        .iter()
        .filter(|block| {
            block
                .instructions
                .iter()
                .any(|instruction| match &instruction.kind {
                    ir::InstKind::Call { callee, .. } => ir::is_native_raiser(callee),
                    ir::InstKind::Throw(_) => true,
                    _ => false,
                })
        })
        .map(|block| block.id)
        .collect::<std::collections::HashSet<_>>();
    function
        .blocks
        .iter()
        .filter_map(|block| {
            let Some(ir::Terminator::Branch {
                condition,
                then_block,
                else_block,
            }) = &block.terminator
            else {
                return None;
            };
            let asks = block.instructions.iter().any(|instruction| {
                instruction.result == Some(condition.0)
                    && matches!(
                        instruction.kind,
                        ir::InstKind::HasPendingException
                            | ir::InstKind::IsCancelled
                            | ir::InstKind::StackExhausted
                    )
            });
            let (first, second) = (raising.contains(then_block), raising.contains(else_block));
            if asks {
                Some((condition.0, true))
            } else {
                (first != second).then_some((condition.0, first))
            }
        })
        .collect()
}
