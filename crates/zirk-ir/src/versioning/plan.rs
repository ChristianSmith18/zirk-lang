//! Which loops can be versioned, and what each proof needs.

use super::*;

pub(super) struct Plan {
    pub(super) header: BlockId,
    pub(super) blocks: BTreeSet<BlockId>,
    pub(super) induction: SlotId,
    /// `true` for `<=`, `false` for `<`.
    pub(super) through: bool,
    pub(super) limit: Term,
    /// What each turn adds to the induction variable.
    pub(super) stride: Term,
    /// The array and the index of each access to prove.
    pub(super) accesses: Vec<(SlotId, Term)>,
    /// Checked operations of the body that the proof covers: their block,
    /// the value of its flag and the term to evaluate before the loop.
    pub(super) proven: Vec<(BlockId, ValueId, Term)>,
    /// Accesses of the body to lower without their check, as block and
    /// position in it.
    pub(super) unchecked: HashSet<(BlockId, usize)>,
    pub(super) deferred: Option<Deferred>,
    pub(super) span: Span,
}

/// The loops of `function` that can be versioned.
pub(super) fn plans(function: &Function) -> Vec<Plan> {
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

pub(super) fn plan(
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
