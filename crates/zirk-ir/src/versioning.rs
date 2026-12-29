//! Loop versioning: a counted loop whose indexes can be proved inside their
//! arrays before it starts runs without those checks, in blocks, with one
//! safepoint poll after each block instead of one in every turn.
//!
//! The loop is recognised from the shape of its IR, so `while` and `for` with
//! three clauses come out the same: a header that compares one variable with a
//! limit that the loop does not change, and one step upwards by an amount that
//! the loop does not change either, tested to be positive before it starts. A
//! loop over a
//! range does not have that shape, since its direction is decided when it
//! runs, and keeps its checks.
//!
//! The original loop stays. A block before it tests the range of every index
//! over the whole loop and enters the copy only when all of them hold, so an
//! error, its moment and everything written before it are those of the
//! original loop.
//!
//! A copy that writes no array goes further: a failed overflow or `NaN` check
//! does not leave it at once but marks the block of turns. A marked block
//! restores the variables it began with and runs again, with the rest of the
//! loop, in the original, which raises in the exact turn. Nothing outside the
//! function can tell, as the block only wrote variables.
//!
//! A range loop learns its direction and its stride when it starts. It first
//! gets a second copy for the common case, upwards one at a time, which is an
//! ordinary counted loop and is versioned as one.
//!
//! Only an optimized native build runs this: the interpreter and debug builds
//! keep the program as lowered.

use std::collections::{BTreeSet, HashMap, HashSet};

use zirk_diagnostics::Span;

use crate::dominators::Dominators;
use crate::excluded::without_excluded_checks;
use crate::ir::*;

/// Turns of the copy between two polls.
const BLOCK: i128 = 64;
/// Fewer turns than this are left to the original loop, which the proof and
/// the blocks would only slow down.
const SHORT: i128 = 12;
/// The most nodes a term may have. Terms are copied and written out as trees,
/// so one that used another twice would double with every step.
const TERM_NODES: usize = 16;

/// `module` with every loop that admits it versioned, or `None` when no loop
/// does.
pub fn version_loops(module: &Module) -> Option<Module> {
    let found = module
        .functions
        .iter()
        .map(|function| {
            // The checks an access excludes go first: a loop is simpler to
            // version without them.
            let excluded = without_excluded_checks(function);
            let current = excluded.as_ref().unwrap_or(function);
            let changed = with_forward_ranges(current).or(excluded);
            let plans = plans(changed.as_ref().unwrap_or(function));
            (changed, plans)
        })
        .collect::<Vec<_>>();
    if found
        .iter()
        .all(|(changed, plans)| changed.is_none() && plans.is_empty())
    {
        return None;
    }
    let mut module = module.clone();
    for (function, (forward, plans)) in module.functions.iter_mut().zip(found) {
        if let Some(forward) = forward {
            *function = forward;
        }
        let mut next = Next::after(function);
        for plan in plans {
            apply(function, &plan, &mut next);
        }
    }
    Some(module)
}

/// The parts of a range loop that decide which way and how far it walks.
struct Range {
    header: BlockId,
    blocks: BTreeSet<BlockId>,
    /// The comparison of the header for a walk upwards.
    within: ValueId,
    /// The end of the range, and whether it is one of its values.
    end: SlotId,
    inclusive: bool,
    /// The blocks that end by choosing the direction and by testing that the
    /// type has a next value, and where each goes when walking upwards.
    direction: (BlockId, BlockId),
    room: (BlockId, BlockId),
    /// Where the stride of this turn is read to be added.
    amount: (BlockId, ValueId),
    forward: SlotId,
    stride: SlotId,
}

/// `function` with an upwards-by-one copy of each range loop that can then be
/// versioned, or `None` when it has none.
fn with_forward_ranges(function: &Function) -> Option<Function> {
    let headers = function
        .blocks
        .iter()
        .map(|block| block.id)
        .collect::<Vec<_>>();
    let mut changed: Option<Function> = None;
    for header in headers {
        let current = changed.as_ref().unwrap_or(function);
        let Some(range) = range_at(current, header) else {
            continue;
        };
        let mut candidate = current.clone();
        let copy = specialize(&mut candidate, &range);
        if plans(&candidate).iter().any(|plan| plan.header == copy) {
            changed = Some(candidate);
        }
    }
    changed
}

/// The range loop whose header is `header`, as the lowering of `for` in a
/// range builds it.
fn range_at(function: &Function, header: BlockId) -> Option<Range> {
    let shape = Shape::new(function);
    let named = |slot: SlotId, name: &str| function.slots[slot.0 as usize].name == name;
    let loaded = |block, value| match shape.producer(block, value)?.kind {
        InstKind::Load(slot) => Some(slot),
        _ => None,
    };
    let binary = |block, value| match shape.producer(block, value)?.kind {
        InstKind::Binary { op, left, right } => Some((op, left, right)),
        _ => None,
    };
    let branch = |block| match shape.block(block).terminator {
        Some(Terminator::Branch {
            condition,
            then_block,
            else_block,
        }) => Some((condition, then_block, else_block)),
        _ => None,
    };

    // `(forward && within) || (!forward && within_backwards)`.
    let (condition, ..) = branch(header)?;
    let (BinaryOp::Or, upwards, _) = binary(header, condition)? else {
        return None;
    };
    let (BinaryOp::And, forward, within) = binary(header, upwards)? else {
        return None;
    };
    let forward = loaded(header, forward)?;
    let (comparison @ (BinaryOp::Lt | BinaryOp::LtEq), counter, bound) = binary(header, within)?
    else {
        return None;
    };
    let end = loaded(header, bound)?;
    let induction = loaded(header, counter)?;
    if !named(forward, "<range forward>") || !named(end, "<range end>") {
        return None;
    }

    let dominators = Dominators::new(function);
    let mut predecessors: HashMap<BlockId, Vec<BlockId>> = HashMap::new();
    for block in &function.blocks {
        for to in shape.successors(block.id) {
            predecessors.entry(to).or_default().push(block.id);
        }
    }
    let mut blocks = BTreeSet::from([header]);
    let mut pending = predecessors
        .get(&header)?
        .iter()
        .copied()
        .filter(|&from| dominators.dominates(header, from))
        .collect::<Vec<_>>();
    while let Some(block) = pending.pop() {
        if blocks.insert(block) {
            pending.extend(predecessors.get(&block).into_iter().flatten().copied());
        }
    }
    if !blocks.iter().all(|&block| shape.is_closed(block)) {
        return None;
    }

    let (direction, ascending) = blocks.iter().find_map(|&block| {
        let (condition, ascending, _) = branch(block)?;
        (loaded(block, condition) == Some(forward)).then_some((block, ascending))
    })?;
    let (_, go_on, _) = branch(ascending)?;
    let (stride, held) = shape.block(ascending).instructions.iter().find_map(|i| {
        let InstKind::Store(held, value) = i.kind else {
            return None;
        };
        let stride = loaded(ascending, value)?;
        named(stride, "<range step>").then_some((stride, held))
    })?;
    let amount = shape.block(go_on).instructions.iter().find_map(|i| {
        let InstKind::Store(slot, value) = i.kind else {
            return None;
        };
        let (BinaryOp::Add, counter, amount) = binary(go_on, value)? else {
            return None;
        };
        (slot == induction
            && loaded(go_on, counter) == Some(induction)
            && loaded(go_on, amount) == Some(held))
        .then_some(amount.0)
    })?;

    Some(Range {
        header,
        within: within.0,
        end,
        inclusive: comparison == BinaryOp::LtEq,
        direction: (direction, ascending),
        room: (ascending, go_on),
        amount: (go_on, amount),
        blocks,
        forward,
        stride,
    })
}

/// Copies a range loop for an upwards walk by one, chosen before it starts,
/// and returns the header of the copy.
fn specialize(function: &mut Function, range: &Range) -> BlockId {
    let mut next = Next::after(function);
    let original = function
        .blocks
        .iter()
        .filter(|block| range.blocks.contains(&block.id))
        .cloned()
        .collect::<Vec<_>>();
    let copy_of = original
        .iter()
        .zip(next.block..)
        .map(|(block, id)| (block.id, BlockId(id)))
        .collect::<HashMap<_, _>>();
    next.block += original.len() as u32;
    let entry = BlockId(next.block);
    let span = original
        .iter()
        .flat_map(|block| &block.instructions)
        .next()
        .map(|instruction| instruction.span)
        .expect("a loop has instructions");
    let mut fresh = || {
        next.value += 1;
        ValueId(next.value - 1)
    };

    // Every way in from outside takes the test first.
    for block in &mut function.blocks {
        if range.blocks.contains(&block.id) {
            continue;
        }
        if let Some(terminator) = &mut block.terminator {
            for to in terminator.successors_mut() {
                if *to == range.header {
                    *to = entry;
                }
            }
        }
    }
    if function.entry == range.header {
        function.entry = entry;
    }

    let mut values = HashMap::new();
    for block in &original {
        let mut instructions = block.instructions.clone();
        for instruction in &mut instructions {
            for operand in instruction.kind.operands_mut() {
                operand.0 = values[&operand.0];
            }
            if let Some(result) = instruction.result {
                let new = fresh();
                values.insert(result, new);
                instruction.result = Some(new);
            }
        }
        if block.id == range.amount.0 {
            for (instruction, before) in instructions.iter_mut().zip(&block.instructions) {
                if before.result == Some(range.amount.1) {
                    instruction.kind = InstKind::ConstInt(1);
                }
            }
        }
        let mut terminator = block.terminator.clone().expect("a finished block");
        if let Terminator::Branch {
            condition,
            then_block,
            else_block,
        } = terminator
        {
            let condition = Operand(values[&condition.0]);
            terminator = if block.id == range.header {
                Terminator::Branch {
                    condition: Operand(values[&range.within]),
                    then_block,
                    else_block,
                }
            } else if block.id == range.direction.0 {
                Terminator::Jump(range.direction.1)
            } else if block.id == range.room.0 {
                Terminator::Jump(range.room.1)
            } else {
                Terminator::Branch {
                    condition,
                    then_block,
                    else_block,
                }
            };
        }
        for to in terminator.successors_mut() {
            if let Some(&copy) = copy_of.get(to) {
                *to = copy;
            }
        }
        if block.id == range.header {
            // Only what the comparison upwards reads.
            let within = values[&range.within];
            let mut needed = HashSet::from([within]);
            for instruction in instructions.iter_mut().rev() {
                if instruction.result.is_some_and(|v| needed.contains(&v)) {
                    for operand in instruction.kind.operands_mut() {
                        needed.insert(operand.0);
                    }
                }
            }
            instructions.retain(|i| i.result.is_some_and(|v| needed.contains(&v)));
        }
        function.blocks.push(Block {
            id: copy_of[&block.id],
            instructions,
            terminator: Some(terminator),
        });
    }

    let mut instructions = Vec::new();
    let mut push = |kind, ty| {
        let result = fresh();
        instructions.push(Instruction {
            result: Some(result),
            kind,
            ty,
            span,
        });
        Operand(result)
    };
    let ty = function.slots[range.stride.0 as usize].ty;
    let forward = push(InstKind::Load(range.forward), IrType::Boolean);
    let stride = push(InstKind::Load(range.stride), ty);
    let one = push(InstKind::ConstInt(1), ty);
    let by_one = push(
        InstKind::Binary {
            op: BinaryOp::Eq,
            left: stride,
            right: one,
        },
        IrType::Boolean,
    );
    let common = push(
        InstKind::Binary {
            op: BinaryOp::And,
            left: forward,
            right: by_one,
        },
        IrType::Boolean,
    );
    // The copy does not test that the type has a next value. A turn below an
    // end it stops short of always has one; so has a turn up to an end it
    // includes, unless that end is the last value.
    let common = match ty {
        IrType::Int(width) if range.inclusive => {
            let ignored = if width.signed() { 1 } else { 0 };
            let last = push(
                InstKind::ConstInt((u128::MAX >> (128 - width.bits() + ignored)) as i128),
                ty,
            );
            let end = push(InstKind::Load(range.end), ty);
            let is_last = push(
                InstKind::Binary {
                    op: BinaryOp::Eq,
                    left: end,
                    right: last,
                },
                IrType::Boolean,
            );
            let before_last = push(
                InstKind::Unary {
                    op: UnaryOp::Not,
                    operand: is_last,
                },
                IrType::Boolean,
            );
            push(
                InstKind::Binary {
                    op: BinaryOp::And,
                    left: common,
                    right: before_last,
                },
                IrType::Boolean,
            )
        }
        _ => common,
    };
    function.blocks.push(Block {
        id: entry,
        instructions,
        terminator: Some(Terminator::Branch {
            condition: common,
            then_block: copy_of[&range.header],
            else_block: range.header,
        }),
    });
    // A copy of the backward blocks is left with nothing that reaches it.
    remove_unreachable(function);
    copy_of[&range.header]
}

/// Drops the blocks control cannot get to.
fn remove_unreachable(function: &mut Function) {
    let dominators = Dominators::new(function);
    function
        .blocks
        .retain(|block| dominators.is_reachable(block.id));
}

/// The first value and block identifiers a function does not use yet.
struct Next {
    value: u32,
    block: u32,
}

impl Next {
    fn after(function: &Function) -> Self {
        Self {
            value: function
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .filter_map(|instruction| instruction.result)
                .map(|value| value.0 + 1)
                .max()
                .unwrap_or(0),
            block: function
                .blocks
                .iter()
                .map(|block| block.id.0 + 1)
                .max()
                .unwrap_or(0),
        }
    }
}

/// What an integer computed in the loop is, in terms of what is known before
/// it starts.
#[derive(Clone, Debug, PartialEq)]
enum Term {
    /// The induction variable.
    Index,
    Constant(i128),
    /// A variable the loop does not write.
    Variable(SlotId),
    /// The length of the array held by a variable the loop does not write.
    Length(SlotId),
    Add(Box<Term>, Box<Term>),
    Sub(Box<Term>, Box<Term>),
    Mul(Box<Term>, Box<Term>),
}

impl Term {
    fn nodes(&self) -> usize {
        match self {
            Term::Add(left, right) | Term::Sub(left, right) | Term::Mul(left, right) => {
                1 + left.nodes() + right.nodes()
            }
            _ => 1,
        }
    }

    /// How many times the induction variable is added in: none or once. A
    /// term that moves any other way has no answer, so its ends would not be
    /// enough to bound it.
    fn step(&self) -> Option<u8> {
        match self {
            Term::Index => Some(1),
            Term::Constant(_) | Term::Variable(_) | Term::Length(_) => Some(0),
            Term::Add(left, right) => Some(left.step()? + right.step()?).filter(|&s| s <= 1),
            Term::Sub(left, right) => (right.step()? == 0).then(|| left.step()).flatten(),
            Term::Mul(left, right) => (left.step()? == 0 && right.step()? == 0).then_some(0),
        }
    }
}

struct Plan {
    header: BlockId,
    blocks: BTreeSet<BlockId>,
    induction: SlotId,
    /// `true` for `<=`, `false` for `<`.
    through: bool,
    limit: Term,
    /// What each turn adds to the induction variable.
    stride: Term,
    /// The array and the index of each access to prove.
    accesses: Vec<(SlotId, Term)>,
    /// Checked operations of the body that the proof covers: their block,
    /// the value of its flag and the term to evaluate before the loop.
    proven: Vec<(BlockId, ValueId, Term)>,
    /// Accesses of the body to lower without their check, as block and
    /// position in it.
    unchecked: HashSet<(BlockId, usize)>,
    deferred: Option<Deferred>,
    span: Span,
}

/// How a copy that writes no array tests its checks once per block of turns.
struct Deferred {
    /// The variables a block of turns may change that are read again.
    saved: Vec<SlotId>,
    /// The flags of the checks that mark the block when they fail.
    flagged: HashSet<ValueId>,
    /// The flags of the `NaN` checks that need no mark, because a `NaN` they
    /// would report reaches an accumulator.
    carried: HashSet<ValueId>,
    /// The accumulators to test for `NaN` after each block.
    accumulators: BTreeSet<SlotId>,
}

/// The blocks of a function, and where each value is produced.
struct Shape<'a> {
    function: &'a Function,
    at: HashMap<BlockId, usize>,
    produced: HashMap<ValueId, (BlockId, usize)>,
}

impl<'a> Shape<'a> {
    fn new(function: &'a Function) -> Self {
        let mut at = HashMap::new();
        let mut produced = HashMap::new();
        for (index, block) in function.blocks.iter().enumerate() {
            at.insert(block.id, index);
            for (position, instruction) in block.instructions.iter().enumerate() {
                if let Some(value) = instruction.result {
                    produced.insert(value, (block.id, position));
                }
            }
        }
        Self {
            function,
            at,
            produced,
        }
    }

    fn block(&self, id: BlockId) -> &'a Block {
        &self.function.blocks[self.at[&id]]
    }

    fn successors(&self, id: BlockId) -> Vec<BlockId> {
        self.block(id)
            .terminator
            .as_ref()
            .map(|t| t.successors())
            .unwrap_or_default()
    }

    /// Where in `block` the instruction producing `value` is.
    fn position(&self, block: BlockId, value: Operand) -> Option<usize> {
        self.produced
            .get(&value.0)
            .filter(|(at, _)| *at == block)
            .map(|&(_, position)| position)
    }

    /// The instruction of `block` that produces `value`.
    fn producer(&self, block: BlockId, value: Operand) -> Option<&'a Instruction> {
        self.position(block, value)
            .map(|position| &self.block(block).instructions[position])
    }

    /// Whether `block` takes the square root of what `slot` holds.
    fn takes_root_of(&self, block: BlockId, slot: SlotId) -> bool {
        self.block(block).instructions.iter().any(|i| {
            matches!(&i.kind, InstKind::Call { callee, args }
                if callee == "zirk_float_sqrt"
                    && args.first().and_then(|&arg| self.producer(block, arg))
                        .is_some_and(|from| matches!(from.kind, InstKind::Load(loaded) if loaded == slot)))
        })
    }

    /// Whether `block` ends by testing for an overflow, for a `NaN` or for the
    /// square root of a negative value, and leaves by its first edge to raise
    /// the error. The test for a `NaN` that
    /// the lowering adds compares one value with itself; `x == x` in a program
    /// reads `x` twice.
    fn is_check(&self, block: BlockId) -> bool {
        let Some(Terminator::Branch {
            condition,
            else_block,
            ..
        }) = &self.block(block).terminator
        else {
            return false;
        };
        let kind = |value| self.producer(block, value).map(|i| &i.kind);
        match kind(*condition) {
            // The guard of `sqrt`: the value it takes the root of on the
            // other side, below zero.
            Some(InstKind::Binary {
                op: BinaryOp::Lt,
                left,
                right,
            }) => {
                matches!(kind(*right), Some(InstKind::ConstFloat(_, zero)) if zero == "0.0")
                    && self.block(block).instructions.iter().any(|i| {
                        matches!(i.kind, InstKind::Store(spill, stored)
                            if stored == *left && self.takes_root_of(*else_block, spill))
                    })
            }
            Some(InstKind::CheckedArithmetic { .. }) => true,
            Some(InstKind::Unary {
                op: UnaryOp::Not,
                operand,
            }) => matches!(
                kind(*operand),
                Some(InstKind::Binary { op: BinaryOp::Eq, left, right })
                    if left == right
            ),
            _ => false,
        }
    }

    /// Whether every operand of `block` is a value the block itself produces,
    /// which the copy of the block relies on.
    fn is_closed(&self, block: BlockId) -> bool {
        let contents = self.block(block);
        let own = |operand: Operand| self.position(block, operand).is_some();
        contents.instructions.iter().all(|instruction| {
            instruction
                .kind
                .clone()
                .operands_mut()
                .iter()
                .all(|operand| own(**operand))
        }) && match contents.terminator {
            Some(Terminator::Branch { condition, .. }) => own(condition),
            Some(Terminator::Jump(_)) => true,
            _ => false,
        }
    }
}

/// The `Float` helpers that only compute, which native code lowers to
/// instructions of its own.
pub fn is_float_intrinsic(callee: &str) -> bool {
    matches!(
        callee.strip_prefix("zirk_float_"),
        Some(
            "abs"
                | "floor"
                | "ceil"
                | "round"
                | "truncate"
                | "fraction"
                | "sqrt"
                | "sign"
                | "is_zero"
                | "is_finite"
                | "is_infinite"
                | "is_negative"
        )
    )
}

/// Whether the copy of a loop may hold `kind`: nothing that calls, allocates,
/// suspends or can be seen from outside the function but a write to an array.
fn is_plain(kind: &InstKind) -> bool {
    if let InstKind::Call { callee, .. } = kind {
        return is_float_intrinsic(callee);
    }
    matches!(
        kind,
        InstKind::Load(_)
            | InstKind::Store(..)
            | InstKind::ConstInt(_)
            | InstKind::ConstBool(_)
            | InstKind::ConstFloat(..)
            | InstKind::ConstChar(_)
            | InstKind::Binary { .. }
            | InstKind::Unary { .. }
            | InstKind::CheckedArithmetic { .. }
            | InstKind::IntCast(_)
            | InstKind::FloatCast(_)
            | InstKind::WordCast(_)
            | InstKind::ArrayLength(_)
            | InstKind::ArrayListLoad { .. }
            | InstKind::ArrayListStore { .. }
            | InstKind::SafepointPoll
    )
}

/// The loops of `function` that can be versioned.
fn plans(function: &Function) -> Vec<Plan> {
    if !function
        .blocks
        .iter()
        .any(|block| block.id == function.entry)
    {
        return Vec::new();
    }
    // A pointer to a variable could write it behind the proof's back. A
    // closure cannot: it holds copies.
    if function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .any(|instruction| matches!(instruction.kind, InstKind::PointerFromSlot(_)))
    {
        return Vec::new();
    }
    let shape = Shape::new(function);
    let dominators = Dominators::new(function);
    let mut predecessors: HashMap<BlockId, Vec<BlockId>> = HashMap::new();
    let mut latches: HashMap<BlockId, Vec<BlockId>> = HashMap::new();
    for block in &function.blocks {
        if !dominators.is_reachable(block.id) {
            continue;
        }
        for to in shape.successors(block.id) {
            predecessors.entry(to).or_default().push(block.id);
            if dominators.dominates(to, block.id) {
                latches.entry(to).or_default().push(block.id);
            }
        }
    }

    let mut loops = latches
        .iter()
        .filter_map(|(&header, latches)| {
            let &[latch] = latches.as_slice() else {
                return None;
            };
            let mut blocks = BTreeSet::from([header]);
            let mut pending = vec![latch];
            while let Some(block) = pending.pop() {
                if blocks.insert(block) {
                    pending.extend(predecessors.get(&block).into_iter().flatten().copied());
                }
            }
            Some((header, latch, blocks))
        })
        .collect::<Vec<_>>();
    // In the order of the function, so that the result does not depend on the
    // order of a hash table.
    loops.sort_by_key(|(header, ..)| header.0);

    loops
        .iter()
        .filter(|(header, _, blocks)| {
            // Only a loop with no loop inside.
            blocks
                .iter()
                .all(|block| block == header || !latches.contains_key(block))
        })
        .filter_map(|(header, latch, blocks)| plan(&shape, &dominators, *header, *latch, blocks))
        .collect()
}

fn plan(
    shape: &Shape,
    dominators: &Dominators,
    header: BlockId,
    latch: BlockId,
    blocks: &BTreeSet<BlockId>,
) -> Option<Plan> {
    let function = shape.function;
    // What each variable is written by in the loop.
    let mut writes: HashMap<SlotId, Vec<(BlockId, usize)>> = HashMap::new();
    for &id in blocks {
        if !shape.is_closed(id) {
            return None;
        }
        for (at, instruction) in shape.block(id).instructions.iter().enumerate() {
            if !is_plain(&instruction.kind) {
                return None;
            }
            if let InstKind::Store(slot, _) = instruction.kind {
                writes.entry(slot).or_default().push((id, at));
            }
        }
    }

    // Leaves only by the header, or to raise a failed check.
    let head = shape.block(header);
    let Some(Terminator::Branch {
        condition,
        then_block,
        else_block,
    }) = head.terminator
    else {
        return None;
    };
    if !blocks.contains(&then_block) || blocks.contains(&else_block) {
        return None;
    }
    for &id in blocks.iter().filter(|&&id| id != header) {
        for to in shape.successors(id) {
            let raises = shape.is_check(id)
                && matches!(
                    shape.block(id).terminator,
                    Some(Terminator::Branch { then_block, .. }) if then_block == to
                );
            if !blocks.contains(&to) && !raises {
                return None;
            }
        }
    }
    // The header only compares.
    if head.instructions.iter().any(|i| {
        !matches!(
            i.kind,
            InstKind::Load(_)
                | InstKind::ConstInt(_)
                | InstKind::ArrayLength(_)
                | InstKind::IntCast(_)
                | InstKind::Binary { .. }
        )
    }) {
        return None;
    }
    let InstKind::Binary { op, left, right } = shape.producer(header, condition)?.kind else {
        return None;
    };
    let through = match op {
        BinaryOp::Lt => false,
        BinaryOp::LtEq => true,
        _ => return None,
    };
    let InstKind::Load(induction) = shape.producer(header, left)?.kind else {
        return None;
    };
    let wide = IrType::Int(IntWidth::I64);
    if function.slots[induction.0 as usize].ty != wide || shape.producer(header, right)?.ty != wide
    {
        return None;
    }
    let &[(step_block, step_at)] = writes.get(&induction)?.as_slice() else {
        return None;
    };
    // The step runs in every turn, or the copy could turn without advancing.
    if !dominators.dominates(step_block, latch) {
        return None;
    }
    // The step ends the turn: from it control only goes on to the header, and
    // nothing reads the variable on the way.
    let reads_after = |block: BlockId, from: usize| {
        shape.block(block).instructions[from..]
            .iter()
            .any(|i| i.kind == InstKind::Load(induction))
    };
    if reads_after(step_block, step_at + 1) {
        return None;
    }
    let mut last = step_block;
    while last != latch {
        let Some(Terminator::Jump(next)) = shape.block(last).terminator else {
            return None;
        };
        if next == header || !blocks.contains(&next) || reads_after(next, 0) {
            return None;
        }
        last = next;
    }

    let mut terms = Terms {
        shape,
        dominators,
        writes: &writes,
        induction,
        slots: HashMap::new(),
    };
    let limit = terms.of(header, right).filter(|t| t.step() == Some(0))?;
    let InstKind::Store(_, next) = shape.block(step_block).instructions[step_at].kind else {
        return None;
    };
    let stride = match terms.of(step_block, next)? {
        Term::Add(left, right) if *left == Term::Index && right.step() == Some(0) => *right,
        Term::Add(left, right) if *right == Term::Index && left.step() == Some(0) => *left,
        _ => return None,
    };
    if matches!(stride, Term::Constant(value) if value < 1) {
        return None;
    }

    let mut accesses = Vec::new();
    let mut unchecked = HashSet::new();
    let mut proven = Vec::new();
    // Only what runs in every turn: a proof for an access under a condition
    // would read variables the loop might never have touched.
    for &id in blocks.iter().filter(|&&id| dominators.dominates(id, latch)) {
        let block = shape.block(id);
        for (at, instruction) in block.instructions.iter().enumerate() {
            match instruction.kind {
                InstKind::ArrayListLoad { receiver, index }
                | InstKind::ArrayListStore {
                    receiver, index, ..
                } => {
                    if !matches!(shape.producer(id, receiver)?.ty, IrType::Array(_))
                        || shape.producer(id, index)?.ty != wide
                    {
                        continue;
                    }
                    let array = terms.of(id, receiver);
                    let index = terms.of(id, index).filter(|t| t.step().is_some());
                    if let (Some(Term::Variable(array)), Some(index)) = (array, index) {
                        accesses.push((array, index));
                        unchecked.insert((id, at));
                    }
                }
                InstKind::CheckedArithmetic {
                    op,
                    left,
                    right,
                    signed: true,
                } => {
                    if shape.producer(id, left)?.ty != wide {
                        continue;
                    }
                    let (Some(left), Some(right)) = (terms.of(id, left), terms.of(id, right))
                    else {
                        continue;
                    };
                    if let Some(term) = combine(op, left, right).filter(|t| t.step().is_some()) {
                        proven.push((id, instruction.result?, term));
                    }
                }
                _ => {}
            }
        }
    }
    if accesses.is_empty() {
        return None;
    }
    let deferred = Flow {
        shape,
        dominators,
        writes: &writes,
        header,
        latch,
        users: HashMap::new(),
        carried: HashMap::new(),
        accumulators: BTreeSet::new(),
    }
    .deferred(blocks, &unchecked, &proven);
    let span = head.instructions.first()?.span;
    Some(Plan {
        header,
        blocks: blocks.clone(),
        induction,
        through,
        limit,
        stride,
        accesses,
        proven,
        unchecked,
        deferred,
        span,
    })
}

fn combine(op: BinaryOp, left: Term, right: Term) -> Option<Term> {
    // Both are within the limit, so counting them is cheap.
    if 1 + left.nodes() + right.nodes() > TERM_NODES {
        return None;
    }
    let (left, right) = (Box::new(left), Box::new(right));
    match op {
        BinaryOp::Add => Some(Term::Add(left, right)),
        BinaryOp::Sub => Some(Term::Sub(left, right)),
        BinaryOp::Mul => Some(Term::Mul(left, right)),
        _ => None,
    }
}

/// Reads the term each value of a loop stands for.
struct Terms<'a> {
    shape: &'a Shape<'a>,
    dominators: &'a Dominators,
    writes: &'a HashMap<SlotId, Vec<(BlockId, usize)>>,
    induction: SlotId,
    /// The term of each variable the loop writes once, once known. `None`
    /// while it is being worked out, which also ends a variable defined by
    /// itself.
    slots: HashMap<SlotId, Option<Term>>,
}

impl Terms<'_> {
    /// The term of `value`, produced in `block`.
    fn of(&mut self, block: BlockId, value: Operand) -> Option<Term> {
        let contents = self.shape.block(block);
        let at = self.shape.position(block, value)?;
        let instruction = &contents.instructions[at];
        match instruction.kind {
            InstKind::ConstInt(value) => Some(Term::Constant(value)),
            InstKind::Load(slot) => self.load(slot, block, at),
            InstKind::ArrayLength(array) => match self.of(block, array)? {
                Term::Variable(slot) => Some(Term::Length(slot)),
                _ => None,
            },
            // Lengths are unsigned and indexes signed; neither direction
            // changes a length. A narrower type would.
            InstKind::IntCast(operand)
                if matches!(instruction.ty, IrType::Int(IntWidth::I64 | IntWidth::U64)) =>
            {
                let term = self.of(block, operand)?;
                matches!(term, Term::Length(_)).then_some(term)
            }
            InstKind::Binary { op, left, right } => {
                if instruction.ty != IrType::Int(IntWidth::I64) {
                    return None;
                }
                let left = self.of(block, left)?;
                let right = self.of(block, right)?;
                combine(op, left, right)
            }
            _ => None,
        }
    }

    fn load(&mut self, slot: SlotId, block: BlockId, at: usize) -> Option<Term> {
        if slot == self.induction {
            return Some(Term::Index);
        }
        let Some(writes) = self.writes.get(&slot) else {
            return Some(Term::Variable(slot));
        };
        // The read must see this turn's write.
        let (written_in, written_at) = reads_the_turn(self.dominators, writes, block, at)?;
        if let Some(known) = self.slots.get(&slot) {
            return known.clone();
        }
        self.slots.insert(slot, None);
        let InstKind::Store(_, value) = self.shape.block(written_in).instructions[written_at].kind
        else {
            return None;
        };
        let term = self.of(written_in, value);
        self.slots.insert(slot, term.clone());
        term
    }
}

/// Whether this turn's write of a variable the loop writes once is what a read
/// at `block` and `at` sees.
fn reads_the_turn(
    dominators: &Dominators,
    writes: &[(BlockId, usize)],
    block: BlockId,
    at: usize,
) -> Option<(BlockId, usize)> {
    let &[(written_in, written_at)] = writes else {
        return None;
    };
    let after = if written_in == block {
        written_at < at
    } else {
        dominators.dominates(written_in, block)
    };
    after.then_some((written_in, written_at))
}

/// An instruction, as its block and position in it.
type Place = (BlockId, usize);

/// What uses a value of the loop.
#[derive(Clone, Copy)]
enum User {
    Operation(Place),
    /// Stored, in a block, into a variable that is read again.
    Variable(SlotId, BlockId),
}

/// Follows the values of a loop to find which `NaN` checks an accumulator
/// makes redundant.
struct Flow<'a> {
    shape: &'a Shape<'a>,
    dominators: &'a Dominators,
    writes: &'a HashMap<SlotId, Vec<Place>>,
    header: BlockId,
    latch: BlockId,
    users: HashMap<Place, Vec<User>>,
    /// Whether a `NaN` in the value of each instruction reaches an accumulator.
    carried: HashMap<Place, bool>,
    accumulators: BTreeSet<SlotId>,
}

impl Flow<'_> {
    /// The instruction `value` comes from, looking through the variables that
    /// only pass a value from one block of a turn to another.
    fn origin(&self, mut block: BlockId, mut value: Operand) -> Option<Place> {
        loop {
            let at = self.shape.position(block, value)?;
            let InstKind::Load(slot) = self.shape.block(block).instructions[at].kind else {
                return Some((block, at));
            };
            let written = self
                .writes
                .get(&slot)
                .and_then(|writes| reads_the_turn(self.dominators, writes, block, at));
            let Some((written_in, written_at)) = written else {
                return Some((block, at));
            };
            let InstKind::Store(_, stored) =
                self.shape.block(written_in).instructions[written_at].kind
            else {
                return Some((block, at));
            };
            (block, value) = (written_in, stored);
        }
    }

    fn instruction(&self, (block, at): Place) -> &Instruction {
        &self.shape.block(block).instructions[at]
    }

    /// Whether `slot` carries a value from one turn to the next or out of the
    /// loop: whether it can be read, from the header on, before it is written.
    fn is_read_again(&self, slot: SlotId) -> bool {
        let mut pending = vec![self.header];
        let mut seen = HashSet::new();
        while let Some(block) = pending.pop() {
            if !seen.insert(block) {
                continue;
            }
            let first = self
                .shape
                .block(block)
                .instructions
                .iter()
                .find_map(|i| match i.kind {
                    InstKind::Store(to, _) if to == slot => Some(false),
                    // Anything else that names it may read it.
                    _ => i.kind.slots().contains(&slot).then_some(true),
                });
            match first {
                Some(true) => return true,
                Some(false) => {}
                None => pending.extend(self.shape.successors(block)),
            }
        }
        false
    }

    fn deferred(
        mut self,
        blocks: &BTreeSet<BlockId>,
        unchecked: &HashSet<Place>,
        proven: &[(BlockId, ValueId, Term)],
    ) -> Option<Deferred> {
        // A block that is run again must not have written an array, and an
        // access that keeps its check could fail on a wrapped index.
        for &id in blocks {
            for (at, instruction) in self.shape.block(id).instructions.iter().enumerate() {
                match instruction.kind {
                    InstKind::ArrayListStore { .. } => return None,
                    InstKind::ArrayListLoad { .. } if !unchecked.contains(&(id, at)) => {
                        return None;
                    }
                    _ => {}
                }
            }
        }
        let mut saved = self
            .writes
            .keys()
            .copied()
            .filter(|&slot| self.is_read_again(slot))
            .collect::<Vec<_>>();
        saved.sort_unstable();
        // A saved variable may not have been assigned yet, which only a value
        // the collector does not follow allows.
        if saved.iter().any(|&slot| {
            !matches!(
                self.shape.function.slots[slot.0 as usize].ty,
                IrType::Int(_) | IrType::Float(_) | IrType::Boolean
            )
        }) {
            return None;
        }
        for &id in blocks {
            for (at, instruction) in self.shape.block(id).instructions.iter().enumerate() {
                match instruction.kind {
                    InstKind::Load(_) => {}
                    InstKind::Store(slot, value) => {
                        if saved.binary_search(&slot).is_ok() {
                            let origin = self.origin(id, value)?;
                            self.users
                                .entry(origin)
                                .or_default()
                                .push(User::Variable(slot, id));
                        }
                    }
                    _ => {
                        for operand in instruction.kind.clone().operands_mut() {
                            let origin = self.origin(id, *operand)?;
                            self.users
                                .entry(origin)
                                .or_default()
                                .push(User::Operation((id, at)));
                        }
                    }
                }
            }
        }

        let mut flagged = HashSet::new();
        let mut carried = HashSet::new();
        for &id in blocks {
            if !self.shape.is_check(id) {
                continue;
            }
            let Some(Terminator::Branch { condition, .. }) = self.shape.block(id).terminator else {
                continue;
            };
            if proven.iter().any(|(_, value, _)| *value == condition.0) {
                continue;
            }
            match self.nan_checked(id, condition) {
                Some(value) if self.reaches_accumulator(value) => carried.insert(condition.0),
                _ => flagged.insert(condition.0),
            };
        }
        if flagged.is_empty() && carried.is_empty() {
            return None;
        }
        Some(Deferred {
            saved,
            flagged,
            carried,
            accumulators: self.accumulators,
        })
    }

    /// The value a `NaN` check tests.
    fn nan_checked(&self, block: BlockId, condition: Operand) -> Option<Place> {
        let kind = |value| self.shape.producer(block, value).map(|i| &i.kind);
        let Some(InstKind::Unary { operand, .. }) = kind(condition) else {
            return None;
        };
        let Some(InstKind::Binary { left, .. }) = kind(*operand) else {
            return None;
        };
        self.origin(block, *left)
    }

    /// Whether a `NaN` in the value made at `place` is sure to be in an
    /// accumulator when the turn ends.
    fn reaches_accumulator(&mut self, place: Place) -> bool {
        if let Some(&known) = self.carried.get(&place) {
            return known;
        }
        self.carried.insert(place, false);
        let users = self.users.get(&place).cloned().unwrap_or_default();
        let mut used = false;
        let mut all = true;
        for user in users {
            let reaches = match user {
                User::Operation(at) => {
                    let instruction = self.instruction(at);
                    let float = matches!(instruction.ty, IrType::Float(_));
                    match instruction.kind.clone() {
                        // The check itself.
                        InstKind::Binary {
                            op: BinaryOp::Eq,
                            left,
                            right,
                        } if self.origin(at.0, left) == Some(place)
                            && self.origin(at.0, right) == Some(place) =>
                        {
                            continue;
                        }
                        InstKind::Binary {
                            op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div,
                            ..
                        } if float => {
                            self.dominators.dominates(at.0, self.latch)
                                && self.reaches_accumulator(at)
                        }
                        _ => false,
                    }
                }
                // The accumulator has no other write, so this value is the
                // one the turn leaves in it.
                User::Variable(slot, block) => {
                    self.dominators.dominates(block, self.latch) && self.is_accumulator(slot)
                }
            };
            used = true;
            all &= reaches;
        }
        let reaches = used && all;
        self.carried.insert(place, reaches);
        reaches
    }

    /// Whether the loop writes `slot` in one place, which adds to it or
    /// subtracts from it, so that a `NaN` stays. A second write could put back
    /// a value read before the first one.
    fn is_accumulator(&mut self, slot: SlotId) -> bool {
        if !matches!(
            self.shape.function.slots[slot.0 as usize].ty,
            IrType::Float(_)
        ) {
            return false;
        }
        let &[(block, at)] = self.writes[&slot].as_slice() else {
            return false;
        };
        let adds = (|| {
            let InstKind::Store(_, value) = self.shape.block(block).instructions[at].kind else {
                return false;
            };
            let Some(origin) = self.origin(block, value) else {
                return false;
            };
            let InstKind::Binary {
                op: BinaryOp::Add | BinaryOp::Sub,
                left,
                right,
            } = self.instruction(origin).kind
            else {
                return false;
            };
            [left, right].into_iter().any(|operand| {
                self.origin(origin.0, operand)
                    .is_some_and(|from| self.instruction(from).kind == InstKind::Load(slot))
            })
        })();
        if adds {
            self.accumulators.insert(slot);
        }
        adds
    }
}

/// Appends the blocks that run before the copy of a loop.
struct Writer<'a> {
    function: &'a mut Function,
    next_value: u32,
    next_block: u32,
    current: BlockId,
    instructions: Vec<Instruction>,
    span: Span,
}

impl Writer<'_> {
    fn block_id(&mut self) -> BlockId {
        self.next_block += 1;
        BlockId(self.next_block - 1)
    }

    fn value_id(&mut self) -> ValueId {
        self.next_value += 1;
        ValueId(self.next_value - 1)
    }

    fn slot(&mut self, name: &str, ty: IrType) -> SlotId {
        self.function.slots.push(Slot {
            name: name.to_owned(),
            ty,
            span: self.span,
        });
        SlotId(self.function.slots.len() as u32 - 1)
    }

    fn value(&mut self, kind: InstKind, ty: IrType) -> Operand {
        let result = self.value_id();
        self.instructions.push(Instruction {
            result: Some(result),
            kind,
            ty,
            span: self.span,
        });
        Operand(result)
    }

    fn effect(&mut self, kind: InstKind) {
        self.instructions.push(Instruction {
            result: None,
            kind,
            ty: IrType::Void,
            span: self.span,
        });
    }

    fn finish(&mut self, terminator: Terminator, next: BlockId) {
        self.function.blocks.push(Block {
            id: self.current,
            instructions: std::mem::take(&mut self.instructions),
            terminator: Some(terminator),
        });
        self.current = next;
    }

    /// Goes on in a new block when `condition` is false, and to `other` when
    /// it is true.
    fn leave_if(&mut self, condition: Operand, other: BlockId) {
        let next = self.block_id();
        self.finish(
            Terminator::Branch {
                condition,
                then_block: other,
                else_block: next,
            },
            next,
        );
    }

    fn load(&mut self, slot: SlotId) -> Operand {
        let ty = self.function.slots[slot.0 as usize].ty;
        self.value(InstKind::Load(slot), ty)
    }

    fn compare(&mut self, op: BinaryOp, left: SlotId, right: SlotId) -> Operand {
        let left = self.load(left);
        let right = self.load(right);
        self.value(InstKind::Binary { op, left, right }, IrType::Boolean)
    }

    fn kept(&mut self, kind: InstKind) -> SlotId {
        let wide = IrType::Int(IntWidth::I64);
        let value = self.value(kind, wide);
        let slot = self.slot("<proof>", wide);
        self.effect(InstKind::Store(slot, value));
        slot
    }

    /// Stores `left op right`, or goes to `slow` if that overflows.
    fn checked(&mut self, op: BinaryOp, left: SlotId, right: SlotId, slow: BlockId) -> SlotId {
        let l = self.load(left);
        let r = self.load(right);
        let overflowed = self.value(
            InstKind::CheckedArithmetic {
                op,
                left: l,
                right: r,
                signed: true,
            },
            IrType::Boolean,
        );
        self.leave_if(overflowed, slow);
        let left = self.load(left);
        let right = self.load(right);
        self.kept(InstKind::Binary { op, left, right })
    }

    /// Stores `left op right`, which the proof has shown to fit.
    fn known(&mut self, op: BinaryOp, left: SlotId, right: SlotId) -> SlotId {
        let left = self.load(left);
        let right = self.load(right);
        self.kept(InstKind::Binary { op, left, right })
    }

    /// The value `term` has when the induction variable holds what `index`
    /// does.
    fn evaluate(&mut self, term: &Term, index: SlotId, slow: BlockId) -> SlotId {
        match term {
            Term::Index => index,
            Term::Constant(value) => self.kept(InstKind::ConstInt(*value)),
            Term::Variable(slot) => *slot,
            Term::Length(array) => {
                let array = self.load(*array);
                let unsigned = IrType::Int(IntWidth::U64);
                let length = self.value(InstKind::ArrayLength(array), unsigned);
                self.kept(InstKind::IntCast(length))
            }
            Term::Add(left, right) | Term::Sub(left, right) | Term::Mul(left, right) => {
                let op = match term {
                    Term::Add(..) => BinaryOp::Add,
                    Term::Sub(..) => BinaryOp::Sub,
                    _ => BinaryOp::Mul,
                };
                let left = self.evaluate(left, index, slow);
                let right = self.evaluate(right, index, slow);
                self.checked(op, left, right, slow)
            }
        }
    }
}

fn apply(function: &mut Function, plan: &Plan, next: &mut Next) {
    let original = function
        .blocks
        .iter()
        .filter(|block| plan.blocks.contains(&block.id))
        .cloned()
        .collect::<Vec<_>>();
    let exit = match original
        .iter()
        .find(|block| block.id == plan.header)
        .and_then(|block| block.terminator.as_ref())
    {
        Some(Terminator::Branch { else_block, .. }) => *else_block,
        _ => unreachable!("a planned loop has a header that branches"),
    };
    let through = if plan.through {
        BinaryOp::LtEq
    } else {
        BinaryOp::Lt
    };

    let mut writer = Writer {
        next_value: next.value,
        next_block: next.block,
        current: BlockId(0),
        instructions: Vec::new(),
        span: plan.span,
        function,
    };
    let entrance = writer.block_id();
    writer.current = entrance;
    let slow = plan.header;
    let wide = IrType::Int(IntWidth::I64);

    // Every edge that came into the loop from outside now comes here.
    for block in &mut writer.function.blocks {
        if plan.blocks.contains(&block.id) {
            continue;
        }
        if let Some(terminator) = &mut block.terminator {
            for target in terminator.successors_mut() {
                if *target == plan.header {
                    *target = entrance;
                }
            }
        }
    }
    if writer.function.entry == plan.header {
        writer.function.entry = entrance;
    }

    // Long enough to be worth it, which also means at least one turn.
    let first = plan.induction;
    let zero = writer.kept(InstKind::ConstInt(0));
    let limit = writer.evaluate(&plan.limit, first, slow);
    let count = writer.checked(BinaryOp::Sub, limit, first, slow);
    let short = writer.kept(InstKind::ConstInt(SHORT - i128::from(plan.through)));
    let too_short = writer.compare(BinaryOp::Lt, count, short);
    writer.leave_if(too_short, slow);
    let one = writer.kept(InstKind::ConstInt(1));
    let last = if plan.through {
        limit
    } else {
        writer.checked(BinaryOp::Sub, limit, one, slow)
    };

    // No turn starts above `last`, so what holds there holds in the last one.
    // The step upwards fits there, so the variable never wraps, whether or
    // not the program checks it.
    let stride = writer.evaluate(&plan.stride, first, slow);
    if !matches!(plan.stride, Term::Constant(_)) {
        let not_upwards = writer.compare(BinaryOp::Lt, stride, one);
        writer.leave_if(not_upwards, slow);
    }
    writer.checked(BinaryOp::Add, last, stride, slow);

    // The checks the copy drops hold at both ends, and so everywhere between.
    for (_, _, term) in &plan.proven {
        writer.evaluate(term, first, slow);
        if term.step() == Some(1) {
            writer.evaluate(term, last, slow);
        }
    }
    for (array, index) in &plan.accesses {
        let low = writer.evaluate(index, first, slow);
        let below = writer.compare(BinaryOp::Lt, low, zero);
        writer.leave_if(below, slow);
        let high = if index.step() == Some(1) {
            writer.evaluate(index, last, slow)
        } else {
            low
        };
        let length = writer.evaluate(&Term::Length(*array), first, slow);
        let outside = writer.compare(BinaryOp::GtEq, high, length);
        writer.leave_if(outside, slow);
    }

    // One block of turns: up to the limit, or a whole block of them.
    let turns = writer.kept(InstKind::ConstInt(BLOCK));
    let mut reach = writer.checked(BinaryOp::Mul, turns, stride, slow);
    if plan.through {
        reach = writer.known(BinaryOp::Sub, reach, one);
    }
    let bound = writer.slot("<block>", wide);
    let strip = writer.block_id();
    let whole = writer.block_id();
    let rest = writer.block_id();
    let after = writer.block_id();
    // Where the turns of one block end.
    let end_of_block = if plan.deferred.is_some() {
        writer.block_id()
    } else {
        after
    };
    let saved = plan
        .deferred
        .iter()
        .flat_map(|deferred| &deferred.saved)
        .map(|&slot| {
            let ty = writer.function.slots[slot.0 as usize].ty;
            (slot, writer.slot("<saved>", ty))
        })
        .collect::<Vec<_>>();
    let marked = plan
        .deferred
        .as_ref()
        .map(|_| writer.slot("<marked>", IrType::Boolean));
    writer.finish(Terminator::Jump(strip), strip);

    for &(slot, copy) in &saved {
        let value = writer.load(slot);
        writer.effect(InstKind::Store(copy, value));
    }
    if let Some(marked) = marked {
        let clear = writer.value(InstKind::ConstBool(false), IrType::Boolean);
        writer.effect(InstKind::Store(marked, clear));
    }
    let left = writer.known(BinaryOp::Sub, limit, first);
    let more = writer.compare(BinaryOp::Gt, left, reach);
    writer.finish(
        Terminator::Branch {
            condition: more,
            then_block: whole,
            else_block: rest,
        },
        whole,
    );

    let copies = original
        .iter()
        .map(|block| (block.id, writer.block_id()))
        .collect::<HashMap<_, _>>();
    let head = copies[&plan.header];

    let end = writer.known(BinaryOp::Add, first, reach);
    let end = writer.load(end);
    writer.effect(InstKind::Store(bound, end));
    writer.finish(Terminator::Jump(head), rest);
    let end = writer.load(limit);
    writer.effect(InstKind::Store(bound, end));
    writer.finish(Terminator::Jump(head), after);

    writer.effect(InstKind::SafepointPoll);
    let again = writer.compare(through, first, limit);
    writer.finish(
        Terminator::Branch {
            condition: again,
            then_block: strip,
            else_block: exit,
        },
        after,
    );

    if let (Some(deferred), Some(marked)) = (&plan.deferred, marked) {
        writer.current = end_of_block;
        let mut failed = writer.load(marked);
        for &slot in &deferred.accumulators {
            // Only a `NaN` differs from itself.
            let value = writer.load(slot);
            let same = writer.value(
                InstKind::Binary {
                    op: BinaryOp::Eq,
                    left: value,
                    right: value,
                },
                IrType::Boolean,
            );
            let nan = writer.value(
                InstKind::Unary {
                    op: UnaryOp::Not,
                    operand: same,
                },
                IrType::Boolean,
            );
            failed = writer.value(
                InstKind::Binary {
                    op: BinaryOp::Or,
                    left: failed,
                    right: nan,
                },
                IrType::Boolean,
            );
        }
        let again = writer.block_id();
        writer.finish(
            Terminator::Branch {
                condition: failed,
                then_block: again,
                else_block: after,
            },
            again,
        );
        for &(slot, copy) in &saved {
            let value = writer.load(copy);
            writer.effect(InstKind::Store(slot, value));
        }
        writer.finish(Terminator::Jump(slow), again);
    }

    for block in &original {
        let mut values = HashMap::new();
        let mut instructions = Vec::new();
        for (at, instruction) in block.instructions.iter().enumerate() {
            if instruction.kind == InstKind::SafepointPoll {
                continue;
            }
            let mut copy = instruction.clone();
            if plan.unchecked.contains(&(block.id, at)) {
                copy.kind = match copy.kind {
                    InstKind::ArrayListLoad { receiver, index } => {
                        InstKind::ArrayLoadInBounds { receiver, index }
                    }
                    InstKind::ArrayListStore {
                        receiver,
                        index,
                        value,
                    } => InstKind::ArrayStoreInBounds {
                        receiver,
                        index,
                        value,
                    },
                    other => other,
                };
            }
            for operand in copy.kind.operands_mut() {
                operand.0 = values[&operand.0];
            }
            if let Some(result) = copy.result {
                let new = writer.value_id();
                values.insert(result, new);
                copy.result = Some(new);
            }
            instructions.push(copy);
        }
        let mut terminator = block.terminator.clone().expect("a finished block");
        let proven = matches!(
            terminator,
            Terminator::Branch { condition, .. }
                if plan.proven.iter().any(|(_, value, _)| *value == condition.0)
        );
        if let Terminator::Branch { condition, .. } = &mut terminator {
            condition.0 = values[&condition.0];
        }
        if block.id == plan.header {
            // The turns of one block end at its bound, and go on to the poll.
            let Terminator::Branch {
                condition,
                else_block,
                ..
            } = &mut terminator
            else {
                unreachable!("a planned loop has a header that branches");
            };
            *else_block = end_of_block;
            let index = writer.value_id();
            let end = writer.value_id();
            let compare = instructions
                .iter_mut()
                .find(|i| i.result == Some(condition.0))
                .expect("the header compares");
            compare.kind = InstKind::Binary {
                op: through,
                left: Operand(index),
                right: Operand(end),
            };
            let at = instructions
                .iter()
                .position(|i| i.result == Some(condition.0))
                .expect("the header compares");
            for (result, slot) in [(end, bound), (index, first)] {
                instructions.insert(
                    at,
                    Instruction {
                        result: Some(result),
                        kind: InstKind::Load(slot),
                        ty: wide,
                        span: plan.span,
                    },
                );
            }
        } else if let Terminator::Branch {
            condition,
            else_block,
            ..
        } = terminator
        {
            // The terminator still names the original flag.
            let original_flag = block.terminator.as_ref().and_then(|t| match t {
                Terminator::Branch { condition, .. } => Some(condition.0),
                _ => None,
            });
            let in_set = |set: &HashSet<ValueId>| original_flag.is_some_and(|f| set.contains(&f));
            let carried = plan.deferred.as_ref().is_some_and(|d| in_set(&d.carried));
            let flagged = plan.deferred.as_ref().is_some_and(|d| in_set(&d.flagged));
            if let (true, Some(marked)) = (flagged, marked) {
                let before = writer.value_id();
                let after_it = writer.value_id();
                for (result, kind) in [
                    (Some(before), InstKind::Load(marked)),
                    (
                        Some(after_it),
                        InstKind::Binary {
                            op: BinaryOp::Or,
                            left: Operand(before),
                            right: condition,
                        },
                    ),
                    (None, InstKind::Store(marked, Operand(after_it))),
                ] {
                    instructions.push(Instruction {
                        result,
                        kind,
                        ty: if result.is_some() {
                            IrType::Boolean
                        } else {
                            IrType::Void
                        },
                        span: plan.span,
                    });
                }
            }
            if proven || carried || flagged {
                terminator = Terminator::Jump(else_block);
            }
        }
        for target in terminator.successors_mut() {
            if let Some(&copy) = copies.get(target) {
                *target = copy;
            }
        }
        writer.function.blocks.push(Block {
            id: copies[&block.id],
            instructions,
            terminator: Some(terminator),
        });
    }

    next.value = writer.next_value;
    next.block = writer.next_block;
}
