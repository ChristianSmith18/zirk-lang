//! Strings that never leave the function that builds them, so that codegen can
//! keep them in its frame instead of the heap.
//!
//! A String qualifies when its longest text is known when compiling (integer
//! conversions and ASCII literals, joined), and every use of it only reads it
//! before the use returns: joining it, printing it, or looking it up in or
//! adding it to a `Map` or `Set`, which copy the text of a key. It may pass
//! through a local whose every load is used that way. Anything else, including
//! any kind of instruction not listed here, keeps it in the heap.
//!
//! Each creation site has one buffer, so a site may not run again while a
//! local that received its result can still be read.

use std::collections::{HashMap, HashSet};

use crate::{Function, InstKind, IntWidth, IrType, Module, ROOT_SLOT, SlotId, Terminator, ValueId};

/// The longest text kept in a frame, in bytes.
const CAPACITY: u32 = 64;
/// The most buffers one function has, so that they stay a small part of the
/// stack it may use.
const SITES: usize = 32;

/// The instruction results of `function` that may live in its frame, each with
/// the most bytes its text takes.
pub fn stack_strings(module: &Module, function: &Function) -> HashMap<ValueId, u32> {
    let mut found = bounded_strings(module, function);
    if found.is_empty() {
        return found;
    }
    let uses = Uses::of(function, &found);
    found.retain(|value, _| !uses.escaping.contains(value));
    if found.is_empty() {
        return found;
    }
    let overtaken = overtaken_sites(function, &found, &uses);
    found.retain(|value, _| !overtaken.contains(value));
    if found.len() > SITES {
        let mut values: Vec<_> = found.keys().copied().collect();
        values.sort_unstable_by_key(|value| value.0);
        for value in &values[SITES..] {
            found.remove(value);
        }
    }
    found
}

/// The conversions and joins of `function` whose text is ASCII by construction
/// and never longer than [`CAPACITY`].
fn bounded_strings(module: &Module, function: &Function) -> HashMap<ValueId, u32> {
    let mut types = HashMap::new();
    let mut literals = HashMap::new();
    let mut found = HashMap::new();
    for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
        let Some(result) = instruction.result else {
            continue;
        };
        types.insert(result, instruction.ty);
        let length_of = |value: ValueId, found: &HashMap<ValueId, u32>| {
            literals.get(&value).or_else(|| found.get(&value)).copied()
        };
        let length = match &instruction.kind {
            InstKind::ConstString(id) => {
                let text = &module.strings[id.0 as usize];
                if text.is_ascii() && text.len() <= CAPACITY as usize {
                    literals.insert(result, text.len() as u32);
                }
                continue;
            }
            InstKind::ToString(operand) => match types.get(&operand.0) {
                Some(IrType::Int(width)) => digits(*width),
                _ => None,
            },
            InstKind::Concat { left, right } => length_of(left.0, &found)
                .zip(length_of(right.0, &found))
                .map(|(left, right)| left + right),
            InstKind::ConcatParts(parts) => parts
                .iter()
                .try_fold(0, |sum, part| Some(sum + length_of(part.0, &found)?)),
            _ => None,
        };
        if let Some(length) = length.filter(|length| *length <= CAPACITY) {
            found.insert(result, length);
        }
    }
    found
}

/// The most bytes an integer of `width` is written with, sign included, for the
/// widths codegen writes into a frame.
fn digits(width: IntWidth) -> Option<u32> {
    match width {
        IntWidth::I8 => Some(4),
        IntWidth::U8 => Some(3),
        IntWidth::I16 => Some(6),
        IntWidth::U16 => Some(5),
        IntWidth::I32 => Some(11),
        IntWidth::U32 => Some(10),
        IntWidth::I64 | IntWidth::U64 => Some(20),
        IntWidth::I128 | IntWidth::U128 => None,
    }
}

/// The operands of `kind` that are only read, and not kept, when they are
/// Strings.
fn read_operands(kind: &InstKind) -> Vec<ValueId> {
    match kind {
        InstKind::Concat { left, right } => vec![left.0, right.0],
        InstKind::ConcatParts(parts) => parts.iter().map(|part| part.0).collect(),
        InstKind::Keep(value) => vec![value.0],
        InstKind::Println(value)
        | InstKind::Print(value)
        | InstKind::PrintlnStderr(value)
        | InstKind::PrintStderr(value) => vec![value.0],
        InstKind::MapSet { key, .. }
        | InstKind::MapContainsKey { key, .. }
        | InstKind::MapGet { key, .. }
        | InstKind::MapFind { key, .. }
        | InstKind::MapRemove { key, .. } => vec![key.0],
        InstKind::SetAdd { value, .. }
        | InstKind::SetContains { value, .. }
        | InstKind::SetRemove { value, .. } => vec![value.0],
        _ => Vec::new(),
    }
}

/// Whether control cannot leave this thread of execution at `kind`, so that
/// whatever the frame holds is read back by the same run.
fn stays_in_frame(kind: &InstKind) -> bool {
    matches!(
        kind,
        InstKind::Load(_)
            | InstKind::Store(..)
            | InstKind::ConstInt(_)
            | InstKind::ConstBool(_)
            | InstKind::ConstString(_)
            | InstKind::ConstChar(_)
            | InstKind::ConstFloat(..)
            | InstKind::Unary { .. }
            | InstKind::Binary { .. }
            | InstKind::CheckedArithmetic { .. }
            | InstKind::IndexOutside { .. }
            | InstKind::IntCast(_)
            | InstKind::Retype(_)
            | InstKind::Keep(_)
            | InstKind::Undefined
            | InstKind::NullValue(_)
            | InstKind::Wrap { .. }
            | InstKind::IsNull(_)
            | InstKind::Unwrap(_)
            | InstKind::HasPendingException
            | InstKind::SafepointPoll
            | InstKind::ToString(_)
            | InstKind::Concat { .. }
            | InstKind::ConcatParts(_)
            | InstKind::Println(_)
            | InstKind::Print(_)
            | InstKind::PrintlnStderr(_)
            | InstKind::PrintStderr(_)
            | InstKind::MapSet { .. }
            | InstKind::MapContainsKey { .. }
            | InstKind::MapGet { .. }
            | InstKind::MapFind { .. }
            | InstKind::MapRemove { .. }
            | InstKind::MapLength(_)
            | InstKind::SetAdd { .. }
            | InstKind::SetContains { .. }
            | InstKind::SetRemove { .. }
            | InstKind::SetLength(_)
    )
}

struct Uses {
    /// Candidates that some use may keep.
    escaping: HashSet<ValueId>,
    /// The candidates each local may hold, directly or copied from another.
    holders: HashMap<SlotId, HashSet<ValueId>>,
}

impl Uses {
    fn of(function: &Function, candidates: &HashMap<ValueId, u32>) -> Self {
        // A local can carry a candidate only when nothing but its loads and
        // stores names it, and every load is only read, or copied into another
        // such local.
        let mut unsafe_slots: HashSet<SlotId> = function.params.iter().copied().collect();
        let mut loaded = HashMap::new();
        for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
            match instruction.kind {
                InstKind::Load(slot) => {
                    if let Some(result) = instruction.result {
                        loaded.insert(result, slot);
                    }
                }
                InstKind::Store(..) => {}
                ref kind => unsafe_slots.extend(kind.slots()),
            }
        }

        let mut escaping = HashSet::new();
        let mut stores = Vec::new();
        let mut copies = Vec::new();
        for block in &function.blocks {
            for instruction in &block.instructions {
                if let InstKind::Store(slot, value) = instruction.kind {
                    // A root slot is never read: it only keeps a value alive,
                    // which a value in the frame does not need.
                    if function.slots[slot.0 as usize].name != ROOT_SLOT {
                        if let Some(&from) = loaded.get(&value.0) {
                            copies.push((from, slot));
                        } else if candidates.contains_key(&value.0) {
                            stores.push((value.0, slot));
                        }
                    }
                    continue;
                }
                let mut read = read_operands(&instruction.kind);
                for operand in instruction.kind.clone().operands_mut() {
                    if let Some(at) = read.iter().position(|value| *value == operand.0) {
                        read.swap_remove(at);
                        continue;
                    }
                    escaping.insert(operand.0);
                    if let Some(&from) = loaded.get(&operand.0) {
                        unsafe_slots.insert(from);
                    }
                }
            }
            let read = match &block.terminator {
                Some(
                    Terminator::Return(Some(value))
                    | Terminator::Branch {
                        condition: value, ..
                    }
                    | Terminator::UnionDispatch { value, .. },
                ) => Some(value),
                Some(
                    Terminator::Return(None)
                    | Terminator::Cancel
                    | Terminator::Unreachable
                    | Terminator::Jump(_),
                )
                | None => None,
            };
            if let Some(value) = read {
                escaping.insert(value.0);
                if let Some(&from) = loaded.get(&value.0) {
                    unsafe_slots.insert(from);
                }
            }
        }

        loop {
            let before = unsafe_slots.len();
            for &(from, to) in &copies {
                if unsafe_slots.contains(&to) {
                    unsafe_slots.insert(from);
                }
            }
            if unsafe_slots.len() == before {
                break;
            }
        }

        let mut holders: HashMap<SlotId, HashSet<ValueId>> = HashMap::new();
        for (value, slot) in stores {
            if unsafe_slots.contains(&slot) {
                escaping.insert(value);
            } else {
                holders.entry(slot).or_default().insert(value);
            }
        }
        loop {
            let mut changed = false;
            for &(from, to) in &copies {
                let carried: Vec<_> = holders.get(&from).into_iter().flatten().copied().collect();
                for value in carried {
                    changed |= holders.entry(to).or_default().insert(value);
                }
            }
            if !changed {
                break;
            }
        }
        Uses { escaping, holders }
    }
}

/// The candidates that need more than their frame buffer gives: a site that
/// runs while a local or a loaded value still refers to what it built before,
/// or a result still wanted across an instruction that may leave the frame.
fn overtaken_sites(
    function: &Function,
    candidates: &HashMap<ValueId, u32>,
    uses: &Uses,
) -> HashSet<ValueId> {
    let holders: HashMap<SlotId, Vec<ValueId>> = uses
        .holders
        .iter()
        .filter_map(|(&slot, held)| {
            let held: Vec<_> = held
                .iter()
                .copied()
                .filter(|value| candidates.contains_key(value))
                .collect();
            (!held.is_empty()).then_some((slot, held))
        })
        .collect();

    // The locals holding a candidate that may still be loaded at the start of
    // each block.
    let index: HashMap<_, _> = function
        .blocks
        .iter()
        .enumerate()
        .map(|(at, block)| (block.id, at))
        .collect();
    let mut live_in: Vec<HashSet<SlotId>> = vec![HashSet::new(); function.blocks.len()];
    let live_out = |at: usize, live_in: &[HashSet<SlotId>]| {
        let mut live = HashSet::new();
        for successor in function.blocks[at]
            .terminator
            .iter()
            .flat_map(Terminator::successors)
        {
            live.extend(live_in[index[&successor]].iter().copied());
        }
        live
    };
    loop {
        let mut changed = false;
        for (at, block) in function.blocks.iter().enumerate().rev() {
            let mut live = live_out(at, &live_in);
            for instruction in block.instructions.iter().rev() {
                match instruction.kind {
                    InstKind::Load(slot) if holders.contains_key(&slot) => {
                        live.insert(slot);
                    }
                    InstKind::Store(slot, _) => {
                        live.remove(&slot);
                    }
                    _ => {}
                }
            }
            if live != live_in[at] {
                live_in[at] = live;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let loaded: HashMap<ValueId, SlotId> = function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| match instruction.kind {
            InstKind::Load(slot) => Some((instruction.result?, slot)),
            _ => None,
        })
        .collect();
    let mut overtaken = HashSet::new();
    for (at, block) in function.blocks.iter().enumerate() {
        let mut live = live_out(at, &live_in);
        // The values of this block still to be read, each with the
        // candidates it may be.
        let mut wanted: HashMap<ValueId, Vec<ValueId>> = HashMap::new();
        for instruction in block.instructions.iter().rev() {
            if let Some(result) = instruction.result {
                wanted.remove(&result);
                if candidates.contains_key(&result) {
                    // Running this site rewrites its buffer.
                    let held = live
                        .iter()
                        .any(|slot| holders.get(slot).is_some_and(|held| held.contains(&result)));
                    let read_later = wanted.values().any(|held| held.contains(&result));
                    if held || read_later {
                        overtaken.insert(result);
                    }
                }
            }
            if !stays_in_frame(&instruction.kind) {
                overtaken.extend(live.iter().flat_map(|slot| &holders[slot]).copied());
                overtaken.extend(wanted.values().flatten().copied());
            }
            match instruction.kind {
                InstKind::Load(slot) if holders.contains_key(&slot) => {
                    live.insert(slot);
                }
                InstKind::Store(slot, _) => {
                    live.remove(&slot);
                }
                _ => {}
            }
            for operand in instruction.kind.clone().operands_mut() {
                // A loaded value stands for whatever its local may hold.
                let held = if candidates.contains_key(&operand.0) {
                    Some(vec![operand.0])
                } else {
                    loaded
                        .get(&operand.0)
                        .and_then(|slot| holders.get(slot))
                        .cloned()
                };
                if let Some(held) = held {
                    wanted.insert(operand.0, held);
                }
            }
        }
    }
    overtaken
}
