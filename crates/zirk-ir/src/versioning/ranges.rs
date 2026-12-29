//! The copy of a range loop for an upwards walk by one.

use super::*;

/// The parts of a range loop that decide which way and how far it walks.
pub(super) struct Range {
    pub(super) header: BlockId,
    pub(super) blocks: BTreeSet<BlockId>,
    /// The comparison of the header for a walk upwards.
    pub(super) within: ValueId,
    /// The end of the range, and whether it is one of its values.
    pub(super) end: SlotId,
    pub(super) inclusive: bool,
    /// The blocks that end by choosing the direction and by testing that the
    /// type has a next value, and where each goes when walking upwards.
    pub(super) direction: (BlockId, BlockId),
    pub(super) room: (BlockId, BlockId),
    /// Where the stride of this turn is read to be added.
    pub(super) amount: (BlockId, ValueId),
    pub(super) forward: SlotId,
    pub(super) stride: SlotId,
}

/// `function` with an upwards-by-one copy of each range loop that can then be
/// versioned, or `None` when it has none.
pub(super) fn with_forward_ranges(function: &Function) -> Option<Function> {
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
        let versioned = plans(&candidate)
            .iter()
            .any(|plan| plan.loops.iter().any(|of| of.header == copy));
        if versioned {
            changed = Some(candidate);
        }
    }
    changed
}

/// The range loop whose header is `header`, as the lowering of `for` in a
/// range builds it.
pub(super) fn range_at(function: &Function, header: BlockId) -> Option<Range> {
    let shape = Shape::new(function);
    // Making an earlier copy drops the blocks nothing reaches any more.
    shape.at.get(&header)?;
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
pub(super) fn specialize(function: &mut Function, range: &Range) -> BlockId {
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
pub(super) fn remove_unreachable(function: &mut Function) {
    let dominators = Dominators::new(function);
    function
        .blocks
        .retain(|block| dominators.is_reachable(block.id));
}
