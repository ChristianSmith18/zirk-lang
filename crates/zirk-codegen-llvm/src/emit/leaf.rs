//! Functions small enough to run without a stack check of their own.
//!
//! The limit of a stack leaves at least a quarter of it, up to 256 KiB, free
//! below. A function that calls no Zirk code, directly or through the runtime,
//! and whose frame is small runs within that room after a caller that was
//! checked, so it cannot be what exhausts the stack.

use super::*;

/// The most machine words the values and variables of such a function may
/// take: 4 KiB.
const WORD_BUDGET: usize = 512;

/// Whether `function` can leave out its stack check.
///
/// Its calls are only those that compute a `Float` and those that raise a
/// native failure, whose functions call no Zirk code either. Everything else
/// it does is in this list, so that an instruction added to the IR keeps the
/// check until it is known not to need it.
pub(super) fn needs_no_check(
    context: &Context,
    module: &ir::Module,
    function: &ir::Function,
) -> bool {
    use ir::InstKind as I;
    let words = |ty: ir::IrType| {
        storage_type_in(context, ty, &module.closures, &module.values, &module.enums)
            .map_or(0, levels::words_of)
    };
    let mut frame = function
        .slots
        .iter()
        .map(|slot| words(slot.ty))
        .fold(0usize, usize::saturating_add);
    for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
        let within = match &instruction.kind {
            I::Call { callee, .. } => {
                ir::is_float_intrinsic(callee) || ir::is_native_raiser(callee)
            }
            I::SafepointPoll
            | I::ConstInt(_)
            | I::ConstBool(_)
            | I::ConstString(_)
            | I::ConstChar(_)
            | I::ConstFloat(..)
            | I::HasPendingException
            | I::IsCancelled
            | I::StackExhausted
            | I::Load(_)
            | I::Store(..)
            | I::Alloc(_)
            | I::LoadField { .. }
            | I::StoreField { .. }
            | I::IntCast(_)
            | I::FloatCast(_)
            | I::IntToFloat(_)
            | I::FloatToInt(_)
            | I::Unary { .. }
            | I::Binary { .. }
            | I::CheckedArithmetic { .. }
            | I::IndexOutside { .. }
            | I::ArrayLength(_)
            | I::ListLength(_)
            | I::ArrayListLoad { .. }
            | I::ArrayListStore { .. }
            | I::ArrayLoadInBounds { .. }
            | I::ScanBlock { .. }
            | I::ScanSelect { .. }
            | I::ArrayStoreInBounds { .. } => true,
            _ => false,
        };
        if !within {
            return false;
        }
        if instruction.result.is_some() {
            frame = frame.saturating_add(words(instruction.ty).max(1));
        }
    }
    frame <= WORD_BUDGET
}
