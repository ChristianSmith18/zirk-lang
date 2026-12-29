//! Overflow checks that an array access has already excluded.
//!
//! An access that does not end the program leaves its index within one length
//! of zero on either side, and a length fits in `Int64`. One more or one less
//! than that index fits too, so as long as the variable that held the index is
//! not written, adding or subtracting one to it cannot overflow. An instruction
//! that names the variable, other than to read it, counts as writing it. The
//! check that raises for a bad index says the same of the edge it admits.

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
        let Walked {
            after, admitted, ..
        } = walk(block, known[&id].clone());
        let admitting = match block.terminator {
            Some(Terminator::Branch { else_block, .. }) => Some(else_block),
            _ => None,
        };
        for to in block
            .terminator
            .as_ref()
            .map(Terminator::successors)
            .unwrap_or_default()
        {
            let mut arriving = after.clone();
            if admitting == Some(to) {
                arriving.extend(&admitted);
            }
            let changed = match known.get_mut(&to) {
                Some(there) => {
                    let before = there.len();
                    there.retain(|slot| arriving.contains(slot));
                    there.len() != before
                }
                None => {
                    known.insert(to, arriving);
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
                .is_some_and(|there| walk(block, there.clone()).excludes)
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

/// What a block says about the variables that hold an index.
struct Walked {
    /// Those that do when it ends, whichever way it goes.
    after: HashSet<SlotId>,
    /// Those that do besides on the edge its index check admits.
    admitted: HashSet<SlotId>,
    /// Whether it ends by checking a sum that cannot overflow.
    excludes: bool,
}

/// Follows one block from the variables known on entry.
fn walk(block: &Block, entry: HashSet<SlotId>) -> Walked {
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
    // The check the block ends on, and the number of the index it tests.
    let mut checked = None;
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
                // Only an `Array` cannot shrink after the access.
                if let Some(&number) = values.get(&at.0)
                    && arrays.contains(&receiver.0)
                {
                    index.insert(number);
                }
            }
            InstKind::IndexOutside {
                receiver,
                index: at,
            } => {
                checked = values
                    .get(&at.0)
                    .filter(|_| arrays.contains(&receiver.0))
                    .and_then(|&number| Some((instruction.result?, number)));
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
    let condition = match block.terminator {
        Some(Terminator::Branch { condition, .. }) => Some(condition.0),
        _ => None,
    };
    let admitted = checked
        .filter(|&(result, _)| condition == Some(result))
        .map(|(_, number)| {
            variables
                .iter()
                .filter(|&(_, &held)| held == number)
                .map(|(&slot, _)| slot)
                .collect()
        })
        .unwrap_or_default();
    variables.retain(|_, number| index.contains(number));
    Walked {
        after: variables.into_keys().collect(),
        admitted,
        excludes: condition.is_some_and(|condition| fits.contains(&condition)),
    }
}
