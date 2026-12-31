//! Writes the entry test and the copy of a planned unit of loops.

use super::*;

/// Appends the blocks that run before and around the copy of a unit.
pub(super) struct Writer<'a> {
    pub(super) function: &'a mut Function,
    pub(super) next_value: u32,
    pub(super) next_block: u32,
    pub(super) current: BlockId,
    pub(super) instructions: Vec<Instruction>,
    pub(super) span: Span,
}

const WIDE: IrType = IrType::Int(IntWidth::I64);

impl Writer<'_> {
    pub(super) fn block_id(&mut self) -> BlockId {
        self.next_block += 1;
        BlockId(self.next_block - 1)
    }

    pub(super) fn value_id(&mut self) -> ValueId {
        self.next_value += 1;
        ValueId(self.next_value - 1)
    }

    pub(super) fn slot(&mut self, name: &str, ty: IrType) -> SlotId {
        self.function.slots.push(Slot {
            name: name.to_owned(),
            ty,
            span: self.span,
        });
        SlotId(self.function.slots.len() as u32 - 1)
    }

    fn slot_type(&self, slot: SlotId) -> IrType {
        self.function.slots[slot.0 as usize].ty
    }

    pub(super) fn value(&mut self, kind: InstKind, ty: IrType) -> Operand {
        let result = self.value_id();
        self.instructions.push(Instruction {
            result: Some(result),
            kind,
            ty,
            span: self.span,
        });
        Operand(result)
    }

    pub(super) fn effect(&mut self, kind: InstKind) {
        self.instructions.push(Instruction {
            result: None,
            kind,
            ty: IrType::Void,
            span: self.span,
        });
    }

    pub(super) fn finish(&mut self, terminator: Terminator, next: BlockId) {
        self.function.blocks.push(Block {
            id: self.current,
            instructions: std::mem::take(&mut self.instructions),
            terminator: Some(terminator),
        });
        self.current = next;
    }

    /// Goes on in a new block when `condition` is false, and to `other` when
    /// it is true.
    pub(super) fn leave_if(&mut self, condition: Operand, other: BlockId) {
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

    pub(super) fn load(&mut self, slot: SlotId) -> Operand {
        let ty = self.slot_type(slot);
        self.value(InstKind::Load(slot), ty)
    }

    pub(super) fn compare(&mut self, op: BinaryOp, left: SlotId, right: SlotId) -> Operand {
        let left = self.load(left);
        let right = self.load(right);
        self.value(InstKind::Binary { op, left, right }, IrType::Boolean)
    }

    pub(super) fn kept(&mut self, kind: InstKind) -> SlotId {
        let value = self.value(kind, WIDE);
        let slot = self.slot("<proof>", WIDE);
        self.effect(InstKind::Store(slot, value));
        slot
    }

    pub(super) fn constant(&mut self, value: i128) -> SlotId {
        self.kept(InstKind::ConstInt(value))
    }

    /// What `slot` holds, as an `Int64`.
    pub(super) fn widened(&mut self, slot: SlotId) -> SlotId {
        if self.slot_type(slot) == WIDE {
            return slot;
        }
        let value = self.load(slot);
        self.kept(InstKind::IntCast(value))
    }

    /// Stores into `to` what the `Int64` in `from` holds, which fits it.
    pub(super) fn store_as(&mut self, to: SlotId, from: SlotId) {
        let ty = self.slot_type(to);
        let mut value = self.load(from);
        if ty != WIDE {
            value = self.value(InstKind::IntCast(value), ty);
        }
        self.effect(InstKind::Store(to, value));
    }

    /// Stores `left op right`, or goes to `slow` if that overflows.
    pub(super) fn checked(
        &mut self,
        op: BinaryOp,
        left: SlotId,
        right: SlotId,
        slow: BlockId,
    ) -> SlotId {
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
        self.known(op, left, right)
    }

    /// Stores `left op right`, which the proof has shown to fit.
    pub(super) fn known(&mut self, op: BinaryOp, left: SlotId, right: SlotId) -> SlotId {
        let left = self.load(left);
        let right = self.load(right);
        self.kept(InstKind::Binary { op, left, right })
    }

    /// Goes to `slow` unless the value in `slot` is one `width` has.
    pub(super) fn fits(&mut self, slot: SlotId, width: IntWidth, slow: BlockId) {
        let Some((low, high)) = limits(IrType::Int(width)) else {
            unreachable!("a planned term has a type the proof follows");
        };
        if width == IntWidth::I64 {
            return;
        }
        for (op, end) in [(BinaryOp::Lt, low), (BinaryOp::Gt, high)] {
            let end = self.constant(end);
            let outside = self.compare(op, slot, end);
            self.leave_if(outside, slow);
        }
    }

    /// How far on a loop of that stride asks for elements of `bytes`, or zero
    /// when it does not skip as [`SKIPS`] and [`LINE`] say.
    fn ahead(&mut self, stride: SlotId, bytes: i128) -> SlotId {
        let ahead = self.constant(0);
        let least = self.constant(SKIPS.start / bytes);
        let end = self.constant(SKIPS.end / bytes);
        let after = self.block_id();
        let short = self.compare(BinaryOp::Lt, stride, least);
        self.leave_if(short, after);
        let far = self.compare(BinaryOp::GtEq, stride, end);
        self.leave_if(far, after);
        let within = self.constant(LINE / bytes - 1);
        let within = self.known(BinaryOp::BitAnd, stride, within);
        let zero = self.constant(0);
        let whole = self.compare(BinaryOp::Eq, within, zero);
        self.leave_if(whole, after);
        let turns = self.constant(AHEAD);
        let distance = self.known(BinaryOp::Mul, turns, stride);
        let distance = self.load(distance);
        self.effect(InstKind::Store(ahead, distance));
        self.finish(Terminator::Jump(after), after);
        ahead
    }

    /// Whether either condition holds.
    pub(super) fn either(&mut self, left: Operand, right: Operand) -> Operand {
        self.value(
            InstKind::Binary {
                op: BinaryOp::Or,
                left,
                right,
            },
            IrType::Boolean,
        )
    }

    /// Whether a float is a `NaN`, the one value that differs from itself.
    pub(super) fn is_nan(&mut self, value: Operand) -> Operand {
        let same = self.value(
            InstKind::Binary {
                op: BinaryOp::Eq,
                left: value,
                right: value,
            },
            IrType::Boolean,
        );
        self.value(
            InstKind::Unary {
                op: UnaryOp::Not,
                operand: same,
            },
            IrType::Boolean,
        )
    }

    /// Whether `condition` holds or `slot` holds a `NaN`, the only value that
    /// differs from itself.
    pub(super) fn or_nan(&mut self, condition: Operand, slot: SlotId) -> Operand {
        let value = self.load(slot);
        let same = self.value(
            InstKind::Binary {
                op: BinaryOp::Eq,
                left: value,
                right: value,
            },
            IrType::Boolean,
        );
        let nan = self.value(
            InstKind::Unary {
                op: UnaryOp::Not,
                operand: same,
            },
            IrType::Boolean,
        );
        self.value(
            InstKind::Binary {
                op: BinaryOp::Or,
                left: condition,
                right: nan,
            },
            IrType::Boolean,
        )
    }

    /// Compares what `slot` holds with `limit`, in the type of `slot`.
    pub(super) fn compare_in(
        &mut self,
        op: BinaryOp,
        slot: SlotId,
        limit: &Term,
        inductions: &[SlotId],
    ) -> Operand {
        let limit = self.evaluate(limit, inductions, None);
        let slot = self.widened(slot);
        self.compare(op, slot, limit)
    }

    /// The value `term` has when the induction variable of each loop holds
    /// what its variable in `inductions` does. With `slow`, control goes
    /// there when that value cannot be had; without it, the proof has already
    /// shown that it can.
    pub(super) fn evaluate(
        &mut self,
        term: &Term,
        inductions: &[SlotId],
        slow: Option<BlockId>,
    ) -> SlotId {
        match term {
            Term::Induction(of) => self.widened(inductions[*of]),
            Term::Constant(value) => self.constant(*value),
            Term::Variable(slot) => self.widened(*slot),
            Term::Length(array) => {
                let array = self.load(*array);
                let unsigned = IrType::Int(IntWidth::U64);
                let length = self.value(InstKind::ArrayLength(array), unsigned);
                self.kept(InstKind::IntCast(length))
            }
            Term::Narrow(width, inner) => {
                let value = self.evaluate(inner, inductions, slow);
                if let Some(slow) = slow {
                    self.fits(value, *width, slow);
                }
                value
            }
            Term::Add(left, right) | Term::Sub(left, right) | Term::Mul(left, right) => {
                let op = match term {
                    Term::Add(..) => BinaryOp::Add,
                    Term::Sub(..) => BinaryOp::Sub,
                    _ => BinaryOp::Mul,
                };
                let moves = (left.moves(), right.moves());
                let a = self.evaluate(left, inductions, slow);
                let b = self.evaluate(right, inductions, slow);
                let Some(slow) = slow else {
                    return self.known(op, a, b);
                };
                // A factor of a moving term must not turn it round.
                if op == BinaryOp::Mul {
                    let factor = match moves {
                        (Some(true), _) => Some((right, b)),
                        (_, Some(true)) => Some((left, a)),
                        _ => None,
                    };
                    if let Some((factor, value)) = factor
                        && factor.range(&[]).is_none_or(|(low, _)| low < 0)
                        && !matches!(**factor, Term::Length(_))
                    {
                        let zero = self.constant(0);
                        let negative = self.compare(BinaryOp::Lt, value, zero);
                        self.leave_if(negative, slow);
                    }
                }
                self.checked(op, a, b, slow)
            }
        }
    }
}

/// The blocks around the copy of a loop that runs in blocks of turns.
struct Blocks {
    strip: BlockId,
    whole: BlockId,
    rest: BlockId,
    after: BlockId,
    /// Where the turns of one block end.
    end: BlockId,
    bound: SlotId,
    reach: SlotId,
    /// How far on the elements to ask for are, or zero not to ask, and the
    /// copy of the loop that does.
    ahead: Option<(SlotId, HashMap<BlockId, BlockId>)>,
    saved: Vec<(SlotId, SlotId)>,
    marked: Option<SlotId>,
}

/// Where the blocks of a unit go in its copy.
struct Targets<'a> {
    plan: &'a Plan,
    copies: HashMap<BlockId, BlockId>,
    strips: Vec<Option<Blocks>>,
    /// Where each loop that runs in groups is entered.
    groups: Vec<Option<BlockId>>,
    /// Where each loop that takes two turns at a time starts to.
    pairs: Vec<Option<BlockId>>,
}

impl Targets<'_> {
    /// What the edge from `from` to `to` becomes: entering a loop that runs in
    /// blocks goes to where a block starts.
    fn of(&self, from: Option<BlockId>, to: BlockId) -> BlockId {
        for (of, group) in self.plan.loops.iter().zip(&self.groups) {
            if of.header == to
                && let Some(group) = group
                && from.is_none_or(|from| !of.blocks.contains(&from))
            {
                return *group;
            }
        }
        for (of, blocks) in self.plan.loops.iter().zip(&self.strips) {
            if of.header == to
                && let Some(blocks) = blocks
                && from.is_none_or(|from| !of.blocks.contains(&from))
            {
                return blocks.strip;
            }
        }
        for ((of, pair), blocks) in self.plan.loops.iter().zip(&self.pairs).zip(&self.strips) {
            // A loop in blocks enters its pairs from where a block starts.
            if of.header == to
                && blocks.is_none()
                && let Some(pair) = pair
                && from.is_none_or(|from| !of.blocks.contains(&from))
            {
                return *pair;
            }
        }
        self.copies.get(&to).copied().unwrap_or(to)
    }

    /// The innermost loop that holds `block`.
    fn holding(&self, block: BlockId) -> usize {
        self.plan
            .loops
            .iter()
            .rposition(|of| of.blocks.contains(&block))
            .expect("a block of the unit")
    }
}

/// Writes the test of every range the unit walks. It leaves for `slow` before
/// the unit has done anything, and returns the variables that hold the least
/// and the greatest value of each induction variable.
fn prove(writer: &mut Writer, plan: &Plan, slow: BlockId) -> (Vec<SlotId>, Vec<SlotId>) {
    let mut lows: Vec<SlotId> = Vec::new();
    let mut highs: Vec<SlotId> = Vec::new();
    for of in &plan.loops {
        let one = writer.constant(1);
        let low = match &of.start {
            Some(start) => writer.evaluate(start, &lows, Some(slow)),
            None => writer.widened(of.induction),
        };
        // The greatest value the start and the limit can have.
        let latest = match &of.start {
            Some(start) if start.moves() == Some(true) => {
                writer.evaluate(start, &highs, Some(slow))
            }
            _ => low,
        };
        let least = writer.evaluate(&of.limit, &lows, Some(slow));
        let most = if of.limit.moves() == Some(true) {
            writer.evaluate(&of.limit, &highs, Some(slow))
        } else {
            least
        };
        if of.parent.is_none() {
            // A loop with no turn at all, as an inner loop often has, leaves
            // before the rest of the proof.
            let through = if of.through {
                BinaryOp::Lt
            } else {
                BinaryOp::LtEq
            };
            let none = writer.compare(through, least, low);
            writer.leave_if(none, slow);
            // At least one turn, and for a loop alone enough of them to be
            // worth it.
            let count = writer.checked(BinaryOp::Sub, least, low, slow);
            let worth = if plan.loops.len() == 1 && of.turns.is_none_or(|turns| turns > BLOCK) {
                SHORT
            } else {
                1
            };
            let worth = writer.constant(worth - i128::from(of.through));
            let too_short = writer.compare(BinaryOp::Lt, count, worth);
            writer.leave_if(too_short, slow);
        }
        // No turn starts above `high`, so what holds there holds in the last.
        let high = if of.through {
            most
        } else {
            writer.checked(BinaryOp::Sub, most, one, slow)
        };

        // The step upwards fits there, so the variable never wraps, whether or
        // not the program checks it.
        let stride = writer.evaluate(&of.stride, &lows, Some(slow));
        if !matches!(of.stride, Term::Constant(_)) {
            let not_upwards = writer.compare(BinaryOp::Lt, stride, one);
            writer.leave_if(not_upwards, slow);
        }
        let past = writer.checked(BinaryOp::Add, high, stride, slow);
        let IrType::Int(width) = writer.slot_type(of.induction) else {
            unreachable!("an induction variable is an integer");
        };
        writer.fits(past, width, slow);
        // An inner loop starts wherever its start says, above its limit too,
        // so what a block of turns subtracts must fit as well.
        if of.strip.is_some() && of.parent.is_some() {
            writer.checked(BinaryOp::Sub, most, low, slow);
            writer.checked(BinaryOp::Sub, least, latest, slow);
            writer.checked(BinaryOp::Sub, least, past, slow);
        }
        lows.push(low);
        highs.push(high);
    }

    // The checks the copy drops hold at both ends, and so everywhere between.
    for (_, _, term) in &plan.proven {
        writer.evaluate(term, &lows, Some(slow));
        if term.moves() == Some(true) {
            writer.evaluate(term, &highs, Some(slow));
        }
    }
    for (array, index) in &plan.accesses {
        let low = writer.evaluate(index, &lows, Some(slow));
        let zero = writer.constant(0);
        let below = writer.compare(BinaryOp::Lt, low, zero);
        writer.leave_if(below, slow);
        let high = if index.moves() == Some(true) {
            writer.evaluate(index, &highs, Some(slow))
        } else {
            low
        };
        let length = writer.evaluate(&Term::Length(*array), &lows, Some(slow));
        let outside = writer.compare(BinaryOp::GtEq, high, length);
        writer.leave_if(outside, slow);
    }
    (lows, highs)
}

pub(super) fn apply(function: &mut Function, plan: &Plan, next: &mut Next) {
    let unit = &plan.loops[0];
    let original = function
        .blocks
        .iter()
        .filter(|block| unit.blocks.contains(&block.id))
        .cloned()
        .collect::<Vec<_>>();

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
    let slow = unit.header;

    // Every edge that came into the unit from outside now comes here.
    for block in &mut writer.function.blocks {
        if unit.blocks.contains(&block.id) {
            continue;
        }
        if let Some(terminator) = &mut block.terminator {
            for target in terminator.successors_mut() {
                if *target == unit.header {
                    *target = entrance;
                }
            }
        }
    }
    if writer.function.entry == unit.header {
        writer.function.entry = entrance;
    }

    prove(&mut writer, plan, slow);

    let inductions = plan.loops.iter().map(|of| of.induction).collect::<Vec<_>>();
    let copies = original
        .iter()
        .map(|block| (block.id, writer.block_id()))
        .collect::<HashMap<_, _>>();
    let mut strips = Vec::new();
    for of in &plan.loops {
        let Some(strip) = &of.strip else {
            strips.push(None);
            continue;
        };
        // One block of turns: up to the limit, or a whole block of them.
        let turns = writer.constant(strip.turns);
        // The stride does not move, so no induction variable is read.
        let stride = writer.evaluate(&of.stride, &inductions, None);
        let mut reach = writer.checked(BinaryOp::Mul, turns, stride, slow);
        if of.through {
            let one = writer.constant(1);
            reach = writer.known(BinaryOp::Sub, reach, one);
        }
        let ahead = strip.ahead.as_ref().map(|ahead| {
            let distance = writer.ahead(stride, ahead.bytes);
            let copies = of.blocks.iter().map(|&id| (id, writer.block_id()));
            (distance, copies.collect())
        });
        let ty = writer.slot_type(of.induction);
        let bound = writer.slot("<block>", ty);
        let [start, whole, rest, after] = [(); 4].map(|()| writer.block_id());
        let end = if strip.deferred.is_some() {
            writer.block_id()
        } else {
            after
        };
        let saved = strip
            .deferred
            .iter()
            .flat_map(|deferred| &deferred.saved)
            .map(|&slot| {
                let ty = writer.slot_type(slot);
                (slot, writer.slot("<saved>", ty))
            })
            .collect();
        let marked = strip
            .deferred
            .as_ref()
            .map(|_| writer.slot("<marked>", IrType::Boolean));
        strips.push(Some(Blocks {
            strip: start,
            whole,
            rest,
            after,
            end,
            bound,
            reach,
            ahead,
            saved,
            marked,
        }));
    }
    let groups = plan
        .loops
        .iter()
        .map(|of| of.jam.as_ref().map(|_| writer.block_id()))
        .collect::<Vec<_>>();
    let pairs = plan
        .loops
        .iter()
        .map(|of| of.pair.as_ref().map(|_| writer.block_id()))
        .collect::<Vec<_>>();
    let targets = Targets {
        plan,
        copies,
        strips,
        groups,
        pairs,
    };
    let first = targets.of(None, unit.header);
    writer.finish(Terminator::Jump(first), first);

    for ((of, blocks), pair) in plan.loops.iter().zip(&targets.strips).zip(&targets.pairs) {
        let (Some(strip), Some(blocks)) = (&of.strip, blocks) else {
            continue;
        };
        let head = pair.unwrap_or(targets.copies[&of.header]);
        write_blocks(&mut writer, &targets, of, strip, blocks, head, &inductions);
    }
    for (at, pair) in targets.pairs.iter().enumerate() {
        if let Some(entry) = *pair {
            let of = &plan.loops[at];
            let bound = targets.strips[at].as_ref().map(|blocks| blocks.bound);
            let rest = targets.copies[&of.header];
            write_pair(
                &mut writer,
                plan,
                at,
                &original,
                &inductions,
                bound,
                entry,
                rest,
            );
        }
    }
    for block in &original {
        copy_block(&mut writer, &targets, block, false);
        let strip = targets.strips[targets.holding(block.id)].as_ref();
        if strip.is_some_and(|blocks| blocks.ahead.is_some()) {
            copy_block(&mut writer, &targets, block, true);
        }
    }
    for (outer, group) in targets.groups.iter().enumerate() {
        if let Some(entry) = *group {
            let rest = targets.copies[&plan.loops[outer].header];
            write_jam(
                &mut writer,
                plan,
                outer,
                &original,
                &inductions,
                entry,
                rest,
            );
        }
    }

    let targets_copy = targets.copies;
    next.value = writer.next_value;
    next.block = writer.next_block;
    // The original stands as it was, so the plans of its loops still hold. A
    // marked block of turns that runs again there goes in through them too.
    for inner in &plan.fallback {
        apply(function, inner, next);
    }
    // So do the loops the copy holds as they were.
    let again = plan
        .again
        .iter()
        .map(|header| targets_copy[header])
        .collect::<Vec<_>>();
    if !again.is_empty() {
        for inner in plans_at(function, &again) {
            apply(function, &inner, next);
        }
    }
}

/// Writes what starts and ends each block of turns of the loop `of`.
fn write_blocks(
    writer: &mut Writer,
    targets: &Targets,
    of: &Loop,
    strip: &Strip,
    blocks: &Blocks,
    head: BlockId,
    inductions: &[SlotId],
) {
    let original = writer
        .function
        .blocks
        .iter()
        .find(|block| block.id == of.header)
        .expect("the header of a planned loop");
    let exit = match original.terminator {
        Some(Terminator::Branch { else_block, .. }) => else_block,
        _ => unreachable!("a planned loop has a header that branches"),
    };

    writer.current = blocks.strip;
    for &(slot, copy) in &blocks.saved {
        let value = writer.load(slot);
        writer.effect(InstKind::Store(copy, value));
    }
    if let Some(marked) = blocks.marked {
        let clear = writer.value(InstKind::ConstBool(false), IrType::Boolean);
        writer.effect(InstKind::Store(marked, clear));
    }
    let limit = writer.evaluate(&of.limit, inductions, None);
    let turn = writer.widened(of.induction);
    let left = writer.known(BinaryOp::Sub, limit, turn);
    let more = writer.compare(BinaryOp::Gt, left, blocks.reach);
    writer.finish(
        Terminator::Branch {
            condition: more,
            then_block: blocks.whole,
            else_block: blocks.rest,
        },
        blocks.whole,
    );
    let end = writer.known(BinaryOp::Add, turn, blocks.reach);
    writer.store_as(blocks.bound, end);
    if let Some((distance, copies)) = &blocks.ahead {
        let zero = writer.constant(0);
        let near = writer.compare(BinaryOp::Eq, *distance, zero);
        writer.leave_if(near, head);
        writer.finish(Terminator::Jump(copies[&of.header]), blocks.rest);
    } else {
        writer.finish(Terminator::Jump(head), blocks.rest);
    }
    writer.store_as(blocks.bound, limit);
    writer.finish(Terminator::Jump(head), blocks.after);

    writer.effect(InstKind::SafepointPoll);
    let turn = writer.widened(of.induction);
    let limit = writer.evaluate(&of.limit, inductions, None);
    let through = if of.through {
        BinaryOp::LtEq
    } else {
        BinaryOp::Lt
    };
    let again = writer.compare(through, turn, limit);
    let exit = targets.of(Some(of.header), exit);
    writer.finish(
        Terminator::Branch {
            condition: again,
            then_block: blocks.strip,
            else_block: exit,
        },
        blocks.end,
    );

    let (Some(deferred), Some(marked)) = (&strip.deferred, blocks.marked) else {
        return;
    };
    let mut failed = writer.load(marked);
    for &slot in &deferred.accumulators {
        failed = writer.or_nan(failed, slot);
    }
    let again = writer.block_id();
    writer.finish(
        Terminator::Branch {
            condition: failed,
            then_block: again,
            else_block: blocks.after,
        },
        again,
    );
    for &(slot, copy) in &blocks.saved {
        let value = writer.load(copy);
        writer.effect(InstKind::Store(slot, value));
    }
    // The original loop takes it from here, and the loops around it with it.
    writer.finish(Terminator::Jump(of.header), again);
}

/// An access the proof covers, as it is written without its check.
pub(super) fn without_check(kind: InstKind) -> InstKind {
    match kind {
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
    }
}

/// Writes the copy of one block of the unit, or with `ahead` its copy in the
/// loop that asks for what it writes some turns later.
fn copy_block(writer: &mut Writer, targets: &Targets, block: &Block, ahead: bool) {
    let plan = targets.plan;
    let holding = targets.holding(block.id);
    let of = &plan.loops[holding];
    let strip = targets.strips[holding].as_ref().zip(of.strip.as_ref());

    let ahead = strip
        .filter(|_| ahead)
        .and_then(|(blocks, _)| blocks.ahead.as_ref());
    let target = |to: BlockId| {
        ahead
            .and_then(|(_, copies)| copies.get(&to).copied())
            .unwrap_or_else(|| targets.of(Some(block.id), to))
    };

    let mut values = HashMap::new();
    let mut instructions = Vec::new();
    for (at, instruction) in block.instructions.iter().enumerate() {
        if instruction.kind == InstKind::SafepointPoll
            && !of.polls
            && !plan.held.contains(&block.id)
        {
            continue;
        }
        let mut copy = instruction.clone();
        if plan.unchecked.contains(&(block.id, at)) {
            copy.kind = without_check(copy.kind);
        }
        for operand in copy.kind.operands_mut() {
            operand.0 = values[&operand.0];
        }
        if let Some(result) = copy.result {
            let new = writer.value_id();
            values.insert(result, new);
            copy.result = Some(new);
        }
        if let Some((distance, _)) = ahead
            && let Some((_, strip)) = strip
            && let Some(asked) = &strip.ahead
            && asked.writes.contains(&(block.id, at))
        {
            let InstKind::ArrayStoreInBounds {
                receiver, index, ..
            } = copy.kind
            else {
                unreachable!("a planned write is an unchecked one");
            };
            let [ahead, later] = [(); 2].map(|()| writer.value_id());
            let kinds = [
                (Some(ahead), InstKind::Load(*distance)),
                (
                    Some(later),
                    InstKind::Binary {
                        op: BinaryOp::Add,
                        left: index,
                        right: Operand(ahead),
                    },
                ),
                (
                    None,
                    InstKind::ArrayPrefetch {
                        receiver,
                        index: Operand(later),
                    },
                ),
            ];
            for (result, kind) in kinds {
                instructions.push(Instruction {
                    result,
                    kind,
                    ty: if result.is_some() { WIDE } else { IrType::Void },
                    span: plan.span,
                });
            }
        }
        instructions.push(copy);
    }

    let mut terminator = block.terminator.clone().expect("a finished block");
    let flag = match terminator {
        Terminator::Branch { condition, .. } => Some(condition.0),
        _ => None,
    };
    if let Terminator::Branch { condition, .. } = &mut terminator {
        condition.0 = values[&condition.0];
    }
    let header = strip.filter(|_| block.id == of.header);
    if let Some((blocks, _)) = header {
        // The turns of one block end at its bound, and go on to the poll.
        let Terminator::Branch { condition, .. } = terminator else {
            unreachable!("a planned loop has a header that branches");
        };
        let at = instructions
            .iter()
            .position(|i| i.result == Some(condition.0))
            .expect("the header compares");
        let InstKind::Binary { left, .. } = instructions[at].kind else {
            unreachable!("the header compares");
        };
        let end = writer.value_id();
        instructions[at].kind = InstKind::Binary {
            op: if of.through {
                BinaryOp::LtEq
            } else {
                BinaryOp::Lt
            },
            left,
            right: Operand(end),
        };
        instructions.insert(
            at,
            Instruction {
                result: Some(end),
                kind: InstKind::Load(blocks.bound),
                ty: writer.slot_type(blocks.bound),
                span: plan.span,
            },
        );
    } else if let Terminator::Branch {
        condition,
        else_block,
        ..
    } = terminator
    {
        let proven = plan.proven.iter().any(|(_, value, _)| Some(*value) == flag);
        let deferred =
            strip.and_then(|(blocks, strip)| Some((blocks.marked?, strip.deferred.as_ref()?)));
        let in_set = |set: &HashSet<ValueId>| flag.is_some_and(|f| set.contains(&f));
        let carried = deferred.is_some_and(|(_, d)| in_set(&d.carried));
        let flagged = deferred.filter(|(_, d)| in_set(&d.flagged));
        if let Some((marked, _)) = flagged {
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
        if proven || carried || flagged.is_some() {
            terminator = Terminator::Jump(else_block);
        }
    }

    match &mut terminator {
        // A loop that runs in blocks ends one before it goes on.
        Terminator::Branch {
            then_block,
            else_block,
            ..
        } if header.is_some() => {
            *then_block = target(*then_block);
            *else_block = header.expect("a header").0.end;
        }
        other => {
            for to in other.successors_mut() {
                *to = target(*to);
            }
        }
    }
    let copies = ahead.map_or(&targets.copies, |(_, copies)| copies);
    writer.function.blocks.push(Block {
        id: copies[&block.id],
        instructions,
        terminator: Some(terminator),
    });
}
