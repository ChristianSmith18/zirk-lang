//! Writes the entry test and the copy of a planned loop.

use super::*;

/// Appends the blocks that run before the copy of a loop.
pub(super) struct Writer<'a> {
    pub(super) function: &'a mut Function,
    pub(super) next_value: u32,
    pub(super) next_block: u32,
    pub(super) current: BlockId,
    pub(super) instructions: Vec<Instruction>,
    pub(super) span: Span,
}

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
        let ty = self.function.slots[slot.0 as usize].ty;
        self.value(InstKind::Load(slot), ty)
    }

    pub(super) fn compare(&mut self, op: BinaryOp, left: SlotId, right: SlotId) -> Operand {
        let left = self.load(left);
        let right = self.load(right);
        self.value(InstKind::Binary { op, left, right }, IrType::Boolean)
    }

    pub(super) fn kept(&mut self, kind: InstKind) -> SlotId {
        let wide = IrType::Int(IntWidth::I64);
        let value = self.value(kind, wide);
        let slot = self.slot("<proof>", wide);
        self.effect(InstKind::Store(slot, value));
        slot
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
        let left = self.load(left);
        let right = self.load(right);
        self.kept(InstKind::Binary { op, left, right })
    }

    /// Stores `left op right`, which the proof has shown to fit.
    pub(super) fn known(&mut self, op: BinaryOp, left: SlotId, right: SlotId) -> SlotId {
        let left = self.load(left);
        let right = self.load(right);
        self.kept(InstKind::Binary { op, left, right })
    }

    /// The value `term` has when the induction variable holds what `index`
    /// does.
    pub(super) fn evaluate(&mut self, term: &Term, index: SlotId, slow: BlockId) -> SlotId {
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

pub(super) fn apply(function: &mut Function, plan: &Plan, next: &mut Next) {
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
