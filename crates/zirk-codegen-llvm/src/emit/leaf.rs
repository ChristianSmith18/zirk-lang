//! Functions small enough to run without a stack check of their own.
//!
//! The limit of a stack leaves at least a quarter of it, up to 256 KiB, free
//! below. A function that calls no Zirk code but functions like itself, directly
//! or through the runtime, and whose frame is small together with theirs, runs
//! within that room after a caller that was checked, so it cannot be what
//! exhausts the stack.

use std::collections::HashSet;

use super::*;

/// The most machine words the values and variables of such a function and of
/// those it calls may take: 4 KiB.
const WORD_BUDGET: usize = 512;
/// How many calls deep such functions may go: a constructor is called by the
/// function that allocates its object, and may call its parent's.
const CALL_DEPTH: usize = 4;

/// The functions of `module` that can leave out their stack check.
pub(super) fn unchecked<'a>(context: &Context, module: &'a ir::Module) -> HashSet<&'a str> {
    // The words each one takes with those it calls.
    let mut words: HashMap<&str, usize> = HashMap::new();
    for _ in 0..=CALL_DEPTH {
        // Only calls to those of the rounds before count, so a cycle never does.
        let found = module
            .functions
            .iter()
            .filter(|function| !words.contains_key(function.name.as_str()))
            .filter_map(|function| {
                let frame = frame_words(context, module, function, &words)?;
                Some((function.name.as_str(), frame))
            })
            .collect::<Vec<_>>();
        if found.is_empty() {
            break;
        }
        words.extend(found);
    }
    words.into_keys().collect()
}

/// The machine words of `function` and what it calls, when it can leave out its
/// stack check.
///
/// Its calls are only those to functions in `known`, those that compute a
/// `Float` and those that raise a native failure, whose functions call no Zirk
/// code either. Everything else
/// it does is in this list, so that an instruction added to the IR keeps the
/// check until it is known not to need it.
fn frame_words(
    context: &Context,
    module: &ir::Module,
    function: &ir::Function,
    known: &HashMap<&str, usize>,
) -> Option<usize> {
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
    let mut deepest = 0;
    for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
        let within = match &instruction.kind {
            I::Call { callee, .. } => match known.get(callee.as_str()) {
                Some(&words) => {
                    deepest = deepest.max(words);
                    true
                }
                None => ir::is_float_intrinsic(callee) || ir::is_native_raiser(callee),
            },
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
            | I::Undefined
            | I::NullValue(_)
            | I::Wrap { .. }
            | I::IsNull(_)
            | I::Unwrap(_)
            | I::Retype(_)
            | I::BuildValue { .. }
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
            | I::ArrayPrefetch { .. }
            | I::ArrayStoreInBounds { .. } => true,
            _ => false,
        };
        if !within {
            return None;
        }
        if instruction.result.is_some() {
            frame = frame.saturating_add(words(instruction.ty).max(1));
        }
    }
    let words = frame.saturating_add(deepest);
    (words <= WORD_BUDGET).then_some(words)
}
