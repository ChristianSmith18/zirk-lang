//! Checks that a copy tests once per block of turns.

use super::*;

/// How a copy that writes no array tests its checks once per block of turns.
pub(super) struct Deferred {
    /// The variables a block of turns may change that are read again.
    pub(super) saved: Vec<SlotId>,
    /// The flags of the checks that mark the block when they fail.
    pub(super) flagged: HashSet<ValueId>,
    /// The flags of the `NaN` checks that need no mark, because a `NaN` they
    /// would report reaches an accumulator.
    pub(super) carried: HashSet<ValueId>,
    /// The accumulators to test for `NaN` after each block.
    pub(super) accumulators: BTreeSet<SlotId>,
}

/// An instruction, as its block and position in it.
pub(super) type Place = (BlockId, usize);

/// What uses a value of the loop.
#[derive(Clone, Copy)]
pub(super) enum User {
    Operation(Place),
    /// Stored, in a block, into a variable that is read again.
    Variable(SlotId, BlockId),
}

/// Follows the values of a loop to find which `NaN` checks an accumulator
/// makes redundant.
pub(super) struct Flow<'a> {
    pub(super) shape: &'a Shape<'a>,
    pub(super) dominators: &'a Dominators,
    pub(super) writes: &'a HashMap<SlotId, Vec<Place>>,
    pub(super) header: BlockId,
    pub(super) latch: BlockId,
    pub(super) users: HashMap<Place, Vec<User>>,
    /// Whether a `NaN` in the value of each instruction reaches an accumulator.
    pub(super) carried: HashMap<Place, bool>,
    pub(super) accumulators: BTreeSet<SlotId>,
}

impl Flow<'_> {
    /// The instruction `value` comes from, looking through the variables that
    /// only pass a value from one block of a turn to another.
    pub(super) fn origin(&self, mut block: BlockId, mut value: Operand) -> Option<Place> {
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

    pub(super) fn instruction(&self, (block, at): Place) -> &Instruction {
        &self.shape.block(block).instructions[at]
    }

    /// Whether `slot` carries a value from one turn to the next or out of the
    /// loop: whether it can be read, from the header on, before it is written.
    pub(super) fn is_read_again(&self, slot: SlotId) -> bool {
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

    pub(super) fn deferred(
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
    pub(super) fn nan_checked(&self, block: BlockId, condition: Operand) -> Option<Place> {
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
    pub(super) fn reaches_accumulator(&mut self, place: Place) -> bool {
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
    pub(super) fn is_accumulator(&mut self, slot: SlotId) -> bool {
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
