//! Several turns of a loop around one innermost loop, run side by side: their
//! inner loops share one induction variable, so that the sums of neighbouring
//! turns go through memory together.
//!
//! A turn is what comes before the inner loop, the loop, and what comes after
//! it. A group runs what comes before for every turn, then the inner loop of
//! all of them as one, and then what comes after, turn by turn. The first two
//! parts write no array, and only copies of the program's variables, so a
//! check that fails there leaves for the original loop with everything as the
//! group found it, and the original raises in the exact turn. What comes after writes the program's
//! variables and arrays in the order of the turns, and raises in place.

use super::*;

/// How many turns go side by side.
const TURNS: u32 = 8;
/// The most instructions a turn may have, which bounds what the group adds.
const JAM_SIZE: usize = 200;

/// The parts of a turn of a loop that runs in groups.
pub(super) struct Jam {
    /// The number of the inner loop in the unit.
    inner: usize,
    /// The blocks before the inner loop, of the inner loop's body and after
    /// it, each in the order they run.
    before: Vec<BlockId>,
    body: Vec<BlockId>,
    after: Vec<BlockId>,
    /// The variables written before and inside the inner loop, of which every
    /// turn of a group has its own.
    private: Vec<SlotId>,
    /// Arrays that must not be the same for the order of the turns not to
    /// show: one written after the inner loop and one read before or in it.
    distinct: Vec<(SlotId, SlotId)>,
}

/// The blocks from `from` up to `until`, when control has no choice on the way
/// but to raise an error.
pub(super) fn straight(shape: &Shape, from: BlockId, until: BlockId) -> Option<Vec<BlockId>> {
    let mut found = Vec::new();
    let mut block = from;
    while block != until {
        if found.contains(&block) {
            return None;
        }
        found.push(block);
        block = match shape.block(block).terminator {
            Some(Terminator::Jump(to)) => to,
            Some(Terminator::Branch { else_block, .. }) if shape.is_check(block) => else_block,
            _ => return None,
        };
    }
    Some(found)
}

/// The two ways out of a header.
pub(super) fn ways(shape: &Shape, header: BlockId) -> Option<(BlockId, BlockId)> {
    match shape.block(header).terminator {
        Some(Terminator::Branch {
            then_block,
            else_block,
            ..
        }) => Some((then_block, else_block)),
        _ => None,
    }
}

/// How the loop `outer` of a unit can run in groups of turns, if it can.
fn jam_of(
    shape: &Shape,
    loops: &[Loop],
    outer: usize,
    arrays: &HashMap<Place, SlotId>,
) -> Option<Jam> {
    let of = &loops[outer];
    let mut children = (0..loops.len()).filter(|&k| loops[k].parent == Some(outer));
    let inner = children.next()?;
    let k = &loops[inner];
    if children.next().is_some()
        || loops.iter().any(|other| other.parent == Some(inner))
        || of.strip.is_some()
        || of.stride != Term::Constant(1)
        || k.strip.as_ref()?.deferred.is_none()
        || k.turns.is_some_and(|turns| turns < SHORT)
    {
        return None;
    }
    // Every turn of a group makes the same turns of the inner loop.
    if [k.start.as_ref()?, &k.limit, &k.stride]
        .iter()
        .any(|term| term.mentions(outer))
    {
        return None;
    }

    let (enter, _) = ways(shape, of.header)?;
    let (turn, exit) = ways(shape, k.header)?;
    let before = straight(shape, enter, k.header)?;
    let body = straight(shape, turn, k.header)?;
    let after = straight(shape, exit, of.header)?;
    if before.len() + body.len() + after.len() + 2 != of.blocks.len() {
        return None;
    }
    let size = of
        .blocks
        .iter()
        .map(|&id| shape.block(id).instructions.len())
        .sum::<usize>();
    if size > JAM_SIZE {
        return None;
    }

    let stored = |blocks: &[BlockId]| {
        blocks
            .iter()
            .flat_map(|&id| &shape.block(id).instructions)
            .filter_map(|i| match i.kind {
                InstKind::Store(slot, _) => Some(slot),
                _ => None,
            })
            .collect::<BTreeSet<_>>()
    };
    let in_before = stored(&before);
    let changed = in_before
        .union(&stored(&body))
        .copied()
        .collect::<BTreeSet<_>>();
    let in_after = stored(&after);
    // Every variable of the program that a turn writes has a copy per turn,
    // given back before what comes after it, which may raise and be caught
    // where any of them is read. What holds a reference cannot be copied, so
    // it has to be a temporary of the lowering that only passes a value along
    // within its part.
    let scalar = |slot: &SlotId| {
        matches!(
            shape.function.slots[slot.0 as usize].ty,
            IrType::Int(_) | IrType::Float(_) | IrType::Boolean
        )
    };
    let temporary = |slot: &SlotId| shape.function.slots[slot.0 as usize].name.starts_with('<');
    // Whether `blocks` read `slot` before they write it.
    let exposed = |blocks: &[BlockId], slot: SlotId| {
        blocks
            .iter()
            .flat_map(|&id| &shape.block(id).instructions)
            .find_map(|i| match i.kind {
                InstKind::Load(from) if from == slot => Some(true),
                InstKind::Store(to, _) if to == slot => Some(false),
                _ => None,
            })
            .unwrap_or(false)
    };
    let mut turning = vec![k.header];
    turning.extend(&body);
    let private = changed.iter().copied().filter(scalar).collect::<Vec<_>>();
    if changed.contains(&of.induction)
        // Without turns of the inner loop, what only it and what comes after
        // write would be given back over what the turn before left.
        || private
            .iter()
            .any(|slot| in_after.contains(slot) && !in_before.contains(slot))
        || changed.iter().any(|&slot| {
            !scalar(&slot)
                && (!temporary(&slot) || exposed(&turning, slot) || exposed(&after, slot))
        })
    {
        return None;
    }

    // Nothing goes from a turn to the next but its number, and nothing before
    // the end of a turn reads what comes after the inner loop writes.
    let mut written = HashSet::new();
    let mut read = BTreeSet::new();
    for &id in before.iter().chain([&k.header]).chain(&body) {
        for (at, instruction) in shape.block(id).instructions.iter().enumerate() {
            match instruction.kind {
                InstKind::Load(slot) => {
                    let carried = if changed.contains(&slot) {
                        !written.contains(&slot)
                    } else {
                        slot != of.induction && in_after.contains(&slot)
                    };
                    if carried {
                        return None;
                    }
                }
                InstKind::Store(slot, _) => {
                    written.insert(slot);
                }
                InstKind::ArrayListStore { .. } => return None,
                InstKind::ArrayListLoad { .. } => {
                    read.insert(*arrays.get(&(id, at))?);
                }
                _ => {}
            }
        }
    }
    let mut distinct = BTreeSet::new();
    for &id in &after {
        for (at, instruction) in shape.block(id).instructions.iter().enumerate() {
            if !matches!(instruction.kind, InstKind::ArrayListStore { .. }) {
                continue;
            }
            let to = *arrays.get(&(id, at))?;
            for &from in &read {
                if from == to {
                    return None;
                }
                distinct.insert((to, from));
            }
        }
    }

    Some(Jam {
        inner,
        before,
        body,
        after,
        private,
        distinct: distinct.into_iter().collect(),
    })
}

/// Marks every loop of a unit that can run in groups.
pub(super) fn plan_jams(shape: &Shape, loops: &mut [Loop], arrays: &HashMap<Place, SlotId>) {
    for outer in 0..loops.len() {
        loops[outer].jam = jam_of(shape, loops, outer, arrays);
    }
}

/// What writing a group needs at hand.
struct Group<'a> {
    plan: &'a Plan,
    of: &'a Loop,
    original: HashMap<BlockId, &'a Block>,
    /// The variables of each turn of the group.
    own: Vec<HashMap<SlotId, SlotId>>,
}

impl Group<'_> {
    /// Writes the instructions of `id` for the turn `turn` of the group. Before
    /// and inside the inner loop, `private`, the turn has its own number and
    /// variables. Returns the condition the block ends on, if it has one.
    fn copy(
        &self,
        writer: &mut Writer,
        id: BlockId,
        turn: usize,
        private: bool,
        skip: Option<usize>,
    ) -> Option<(ValueId, Operand)> {
        let block = self.original[&id];
        let mut values = HashMap::new();
        for (at, instruction) in block.instructions.iter().enumerate() {
            let last = turn + 1 == TURNS as usize;
            if Some(at) == skip
                || (instruction.kind == InstKind::SafepointPoll
                    && (private || !self.of.polls || !last))
            {
                continue;
            }
            let mut copy = instruction.clone();
            if self.plan.unchecked.contains(&(id, at)) {
                copy.kind = without_check(copy.kind);
            }
            for operand in copy.kind.operands_mut() {
                operand.0 = values[&operand.0];
            }
            let mut number = false;
            if private {
                match &mut copy.kind {
                    InstKind::Load(slot) => {
                        number = *slot == self.of.induction && turn != 0;
                        if let Some(&own) = self.own[turn].get(slot) {
                            *slot = own;
                        }
                    }
                    InstKind::Store(slot, _) => {
                        if let Some(&own) = self.own[turn].get(slot) {
                            *slot = own;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(result) = copy.result {
                let new = writer.value_id();
                values.insert(result, new);
                copy.result = Some(new);
            }
            let (ty, loaded) = (copy.ty, copy.result);
            writer.instructions.push(copy);
            if number && let (Some(result), Some(loaded)) = (instruction.result, loaded) {
                let ahead = writer.value(InstKind::ConstInt(turn as i128), ty);
                let sum = writer.value(
                    InstKind::Binary {
                        op: BinaryOp::Add,
                        left: Operand(loaded),
                        right: ahead,
                    },
                    ty,
                );
                values.insert(result, sum.0);
            }
        }
        match block.terminator {
            Some(Terminator::Branch { condition, .. }) => {
                Some((condition.0, Operand(values[&condition.0])))
            }
            _ => None,
        }
    }

    /// Whether the proof covers the check that ends `id`.
    fn proven(&self, flag: ValueId) -> bool {
        self.plan.proven.iter().any(|(_, value, _)| *value == flag)
    }
}

/// Writes the groups of the loop `outer` of a unit. Control enters at the block
/// returned and goes on to `rest`, the copy of its header, for the turns that
/// do not make a group.
pub(super) fn write_jam(
    writer: &mut Writer,
    plan: &Plan,
    outer: usize,
    original: &[Block],
    inductions: &[SlotId],
    entry: BlockId,
    rest: BlockId,
) {
    let of = &plan.loops[outer];
    let Some(jam) = &of.jam else {
        return;
    };
    let k = &plan.loops[jam.inner];
    let Some(deferred) = k.strip.as_ref().and_then(|strip| strip.deferred.as_ref()) else {
        return;
    };
    let turns = TURNS as usize;
    let own = (0..turns)
        .map(|_| {
            jam.private
                .iter()
                .map(|&slot| {
                    let ty = writer.function.slots[slot.0 as usize].ty;
                    (slot, writer.slot("<turn>", ty))
                })
                .collect()
        })
        .collect();
    let mut group = Group {
        plan,
        of,
        original: original.iter().map(|block| (block.id, block)).collect(),
        own,
    };

    writer.current = entry;
    for &(written, read) in &jam.distinct {
        let left = writer.load(written);
        let right = writer.load(read);
        let same = writer.value(
            InstKind::Binary {
                op: BinaryOp::Identical,
                left,
                right,
            },
            IrType::Boolean,
        );
        writer.leave_if(same, rest);
    }
    let head = writer.block_id();
    writer.finish(Terminator::Jump(head), head);

    // A whole group is left, or the copy takes the turns one at a time. The
    // difference of two numbers in order is only negative when it wraps, which
    // the second test sends to the copy too.
    let turn = writer.widened(of.induction);
    let limit = writer.evaluate(&of.limit, inductions, None);
    let within = if of.through {
        BinaryOp::LtEq
    } else {
        BinaryOp::Lt
    };
    let more = writer.compare(within, turn, limit);
    let done = writer.value(
        InstKind::Unary {
            op: UnaryOp::Not,
            operand: more,
        },
        IrType::Boolean,
    );
    writer.leave_if(done, rest);
    let left = writer.known(BinaryOp::Sub, limit, turn);
    let needed = writer.constant(i128::from(TURNS) - i128::from(of.through));
    let few = writer.compare(BinaryOp::Lt, left, needed);
    writer.leave_if(few, rest);

    for own in &group.own {
        for &slot in &jam.private {
            let value = writer.load(slot);
            writer.effect(InstKind::Store(own[&slot], value));
        }
    }
    // What comes before the inner loop. A check that fails leaves for the
    // original, which has lost nothing.
    for turn in 0..turns {
        for &id in &jam.before {
            let Some((flag, condition)) = group.copy(writer, id, turn, true, None) else {
                continue;
            };
            if !group.proven(flag) {
                writer.leave_if(condition, of.header);
            }
        }
    }

    // The inner loop of every turn, in blocks of turns, with the induction
    // variable of the first.
    let counter = group.own[0][&k.induction];
    let block_turns = writer.constant(BLOCK / i128::from(TURNS));
    let stride = writer.evaluate(&k.stride, inductions, None);
    let mut reach = writer.known(BinaryOp::Mul, block_turns, stride);
    if k.through {
        let one = writer.constant(1);
        reach = writer.known(BinaryOp::Sub, reach, one);
    }
    let ty = writer.function.slots[k.induction.0 as usize].ty;
    let bound = writer.slot("<block>", ty);
    let marked = writer.slot("<marked>", IrType::Boolean);
    let [strip, whole, short, header, turns_body, end, poll, suffix] =
        [(); 8].map(|()| writer.block_id());
    writer.finish(Terminator::Jump(strip), strip);

    let clear = writer.value(InstKind::ConstBool(false), IrType::Boolean);
    writer.effect(InstKind::Store(marked, clear));
    let limit = writer.evaluate(&k.limit, inductions, None);
    let at = writer.widened(counter);
    let left = writer.known(BinaryOp::Sub, limit, at);
    let more = writer.compare(BinaryOp::Gt, left, reach);
    writer.finish(
        Terminator::Branch {
            condition: more,
            then_block: whole,
            else_block: short,
        },
        whole,
    );
    let stop = writer.known(BinaryOp::Add, at, reach);
    writer.store_as(bound, stop);
    writer.finish(Terminator::Jump(header), short);
    writer.store_as(bound, limit);
    writer.finish(Terminator::Jump(header), header);

    let through = if k.through {
        BinaryOp::LtEq
    } else {
        BinaryOp::Lt
    };
    let again = writer.compare(through, counter, bound);
    writer.finish(
        Terminator::Branch {
            condition: again,
            then_block: turns_body,
            else_block: end,
        },
        turns_body,
    );
    // What comes before has given each turn the same start.
    for own in &mut group.own {
        own.insert(k.induction, counter);
    }
    for turn in 0..turns {
        for &id in &jam.body {
            // The last turn of the group steps the variable they share.
            let skip = (turn + 1 < turns)
                .then(|| step_in(group.original[&id], k.induction))
                .flatten();
            let Some((flag, condition)) = group.copy(writer, id, turn, true, skip) else {
                continue;
            };
            if deferred.flagged.contains(&flag) {
                let before = writer.load(marked);
                let after = writer.value(
                    InstKind::Binary {
                        op: BinaryOp::Or,
                        left: before,
                        right: condition,
                    },
                    IrType::Boolean,
                );
                writer.effect(InstKind::Store(marked, after));
            }
        }
    }
    writer.finish(Terminator::Jump(header), end);

    let mut failed = writer.load(marked);
    for own in &group.own {
        for &slot in &deferred.accumulators {
            failed = writer.or_nan(failed, own[&slot]);
        }
    }
    writer.finish(
        Terminator::Branch {
            condition: failed,
            then_block: of.header,
            else_block: poll,
        },
        poll,
    );
    writer.effect(InstKind::SafepointPoll);
    let again = writer.compare_in(through, counter, &k.limit, inductions);
    writer.finish(
        Terminator::Branch {
            condition: again,
            then_block: strip,
            else_block: suffix,
        },
        suffix,
    );

    // What comes after, one turn after another, with the variables the turn
    // had.
    for turn in 0..turns {
        for &slot in &jam.private {
            let value = writer.load(group.own[turn][&slot]);
            writer.effect(InstKind::Store(slot, value));
        }
        for &id in &jam.after {
            let Some((flag, condition)) = group.copy(writer, id, turn, false, None) else {
                continue;
            };
            if !group.proven(flag) {
                let Some(Terminator::Branch { then_block, .. }) = group.original[&id].terminator
                else {
                    unreachable!("a block with a condition branches");
                };
                writer.leave_if(condition, then_block);
            }
        }
    }
    let next = writer.block_id();
    writer.finish(Terminator::Jump(head), next);
}

/// Where `block` stores into `induction`.
fn step_in(block: &Block, induction: SlotId) -> Option<usize> {
    block
        .instructions
        .iter()
        .position(|i| matches!(i.kind, InstKind::Store(to, _) if to == induction))
}
