//! Overflow checks that an array access has already excluded.
//!
//! An access that does not end the program leaves its index within one length
//! of zero on either side, and a length fits in `Int64`. One more or one less
//! than that index fits too, so as long as the variable that held the index is
//! not written, adding or subtracting one to it cannot overflow. An instruction
//! that names the variable, other than to read it, counts as writing it.

use std::collections::{HashMap, HashSet};

use crate::ir::*;

/// `function` without the overflow checks that its own array accesses make
/// redundant, or `None` when it has none.
pub(crate) fn without_excluded_checks(function: &Function) -> Option<Function> {
    // A pointer to a variable could write it unseen.
    if function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .any(|instruction| matches!(instruction.kind, InstKind::PointerFromSlot(_)))
    {
        return None;
    }
    // The variables known to hold an index on entry to each block reached.
    let blocks = function
        .blocks
        .iter()
        .map(|block| (block.id, block))
        .collect::<HashMap<_, _>>();
    let mut known: HashMap<BlockId, HashSet<SlotId>> =
        HashMap::from([(function.entry, HashSet::new())]);
    let mut pending = vec![function.entry];
    while let Some(id) = pending.pop() {
        let Some(&block) = blocks.get(&id) else {
            continue;
        };
        let (after, _) = walk(block, known[&id].clone());
        for to in block
            .terminator
            .as_ref()
            .map(Terminator::successors)
            .unwrap_or_default()
        {
            let changed = match known.get_mut(&to) {
                Some(there) => {
                    let before = there.len();
                    there.retain(|slot| after.contains(slot));
                    there.len() != before
                }
                None => {
                    known.insert(to, after.clone());
                    true
                }
            };
            if changed {
                pending.push(to);
            }
        }
    }

    let excluded = function
        .blocks
        .iter()
        .filter(|block| {
            known
                .get(&block.id)
                .is_some_and(|there| walk(block, there.clone()).1)
        })
        .map(|block| block.id)
        .collect::<HashSet<_>>();
    if excluded.is_empty() {
        return None;
    }
    let mut function = function.clone();
    for block in &mut function.blocks {
        if !excluded.contains(&block.id) {
            continue;
        }
        if let Some(Terminator::Branch { else_block, .. }) = block.terminator {
            block.terminator = Some(Terminator::Jump(else_block));
        }
    }
    Some(function)
}

/// Follows one block from the variables known on entry: what is known when it
/// ends, and whether it ends by checking a sum that cannot overflow.
fn walk(block: &Block, entry: HashSet<SlotId>) -> (HashSet<SlotId>, bool) {
    // Values and variables with the same number hold the same integer. The
    // number one has a number of its own.
    const ONE: u32 = 0;
    let mut next = ONE;
    let mut fresh = || {
        next += 1;
        next
    };
    let mut variables: HashMap<SlotId, u32> = HashMap::new();
    let mut values: HashMap<ValueId, u32> = HashMap::new();
    let mut index = HashSet::new();
    for slot in entry {
        let number = fresh();
        variables.insert(slot, number);
        index.insert(number);
    }
    let mut arrays = HashSet::new();
    let mut fits = HashSet::new();
    for instruction in &block.instructions {
        // A narrower integer says nothing about its own type.
        let wide = instruction.ty == IrType::Int(IntWidth::I64);
        match instruction.kind {
            InstKind::Load(slot) => {
                let Some(value) = instruction.result else {
                    continue;
                };
                if wide {
                    let number = *variables.entry(slot).or_insert_with(&mut fresh);
                    values.insert(value, number);
                } else if matches!(instruction.ty, IrType::Array(_)) {
                    arrays.insert(value);
                }
            }
            InstKind::Store(slot, value) => {
                let number = values.get(&value.0).copied().unwrap_or_else(&mut fresh);
                variables.insert(slot, number);
            }
            InstKind::ConstInt(1) if wide => {
                values.extend(instruction.result.map(|value| (value, ONE)));
            }
            InstKind::ArrayListLoad {
                receiver,
                index: at,
            }
            | InstKind::ArrayListStore {
                receiver,
                index: at,
                ..
            } => {
                // Only an `Array` ends the program on a bad index.
                if let Some(&number) = values.get(&at.0)
                    && arrays.contains(&receiver.0)
                {
                    index.insert(number);
                }
            }
            InstKind::CheckedArithmetic {
                op,
                left,
                right,
                signed: true,
            } => {
                let is = |value: Operand, set: &HashSet<u32>| {
                    values.get(&value.0).is_some_and(|n| set.contains(n))
                };
                let one = HashSet::from([ONE]);
                let excluded = match op {
                    BinaryOp::Add => {
                        is(left, &index) && is(right, &one) || is(left, &one) && is(right, &index)
                    }
                    BinaryOp::Sub => is(left, &index) && is(right, &one),
                    _ => false,
                };
                if excluded {
                    fits.extend(instruction.result);
                }
            }
            // Restores whichever variables were recorded.
            InstKind::JournalRollback { .. } => variables.clear(),
            _ => {}
        }
        // Any other instruction that names a variable may write it.
        if !matches!(instruction.kind, InstKind::Load(_) | InstKind::Store(..)) {
            for slot in instruction.kind.slots() {
                variables.remove(&slot);
            }
        }
    }
    let checks_it = matches!(
        block.terminator,
        Some(Terminator::Branch { condition, .. }) if fits.contains(&condition.0)
    );
    variables.retain(|_, number| index.contains(number));
    (variables.into_keys().collect(), checks_it)
}
