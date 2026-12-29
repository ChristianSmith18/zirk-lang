//! The shape of a counted loop: a header that only compares, and one step
//! upwards at the end of each turn.

use super::*;

/// What the shape of a loop says, before its values are read as terms.
pub(super) struct Counted {
    pub(super) induction: SlotId,
    /// `true` for `<=`, `false` for `<`.
    pub(super) through: bool,
    /// The right side of the comparison, produced in the header.
    pub(super) bound: Operand,
    /// Where the induction variable takes its next value.
    pub(super) step: Place,
    /// Where an inner loop is given its first value.
    pub(super) init: Option<Place>,
}

impl Forest<'_> {
    /// The shape of `natural`, a loop of a unit directly inside `parent`, or
    /// `None` when it does not count upwards.
    pub(super) fn counted(
        &self,
        natural: &Natural,
        parent: Option<&Natural>,
        writes: &HashMap<SlotId, Vec<Place>>,
    ) -> Option<Counted> {
        let shape = &self.shape;
        let Natural {
            header,
            latch,
            ref blocks,
            ..
        } = *natural;

        // Leaves only by the header, to the loop around it, or to raise a
        // failed check.
        let head = shape.block(header);
        let Some(Terminator::Branch {
            condition,
            then_block,
            else_block,
        }) = head.terminator
        else {
            return None;
        };
        if !blocks.contains(&then_block)
            || blocks.contains(&else_block)
            || parent.is_some_and(|around| !around.blocks.contains(&else_block))
        {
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
        let ty = shape.function.slots[induction.0 as usize].ty;
        limits(ty)?;
        if shape.producer(header, right)?.ty != ty {
            return None;
        }

        // One write in the loop, the step, and for an inner loop one more
        // before it, in the loop around it.
        let stores = |&(block, at): &Place| {
            matches!(
                shape.block(block).instructions[at].kind,
                InstKind::Store(..)
            )
        };
        let (inside, outside): (Vec<Place>, Vec<Place>) = writes
            .get(&induction)?
            .iter()
            .partition(|(block, _)| blocks.contains(block));
        let &[step @ (step_block, step_at)] = inside.as_slice() else {
            return None;
        };
        let init = match (parent, outside.as_slice()) {
            (None, []) => None,
            (Some(around), &[init]) => {
                let (block, _) = init;
                let in_a_sibling = self.loops.iter().any(|other| {
                    other.blocks.len() < around.blocks.len()
                        && around.blocks.contains(&other.header)
                        && other.blocks.contains(&block)
                });
                if !stores(&init)
                    || !around.blocks.contains(&block)
                    || in_a_sibling
                    || !self.dominators.dominates(block, header)
                {
                    return None;
                }
                Some(init)
            }
            _ => return None,
        };
        // The step runs in every turn, or the copy could turn without
        // advancing.
        if !stores(&step) || !self.dominators.dominates(step_block, latch) {
            return None;
        }
        // The step ends the turn: from it control only goes on to the header,
        // and nothing reads the variable on the way.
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

        Some(Counted {
            induction,
            through,
            bound: right,
            step,
            init,
        })
    }

    /// The constant `slot` holds whenever the loop is entered from outside.
    pub(super) fn constant_on_entry(&self, natural: &Natural, slot: SlotId) -> Option<i128> {
        let before = |block: BlockId| {
            let from = self.predecessors.get(&block)?;
            let mut outside = from.iter().filter(|id| !natural.blocks.contains(id));
            let only = *outside.next()?;
            outside.next().is_none().then_some(only)
        };
        let mut block = before(natural.header)?;
        for _ in 0..self.shape.function.blocks.len() {
            for instruction in self.shape.block(block).instructions.iter().rev() {
                match instruction.kind {
                    InstKind::Store(to, value) if to == slot => {
                        return match self.shape.producer(block, value)?.kind {
                            InstKind::ConstInt(value) => Some(value),
                            _ => None,
                        };
                    }
                    InstKind::Load(_) => {}
                    _ if instruction.kind.slots().contains(&slot) => return None,
                    _ => {}
                }
            }
            block = before(block)?;
        }
        None
    }
}
