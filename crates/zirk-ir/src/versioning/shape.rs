//! The blocks of a function as the pass reads them.

use super::*;

/// The blocks of a function, and where each value is produced.
pub(super) struct Shape<'a> {
    pub(super) function: &'a Function,
    pub(super) at: HashMap<BlockId, usize>,
    pub(super) produced: HashMap<ValueId, (BlockId, usize)>,
}

impl<'a> Shape<'a> {
    pub(super) fn new(function: &'a Function) -> Self {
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

    pub(super) fn block(&self, id: BlockId) -> &'a Block {
        &self.function.blocks[self.at[&id]]
    }

    /// How much of `block` counts against the limits on the code written again.
    /// An index check costs one comparison, so what lowering writes to make
    /// one does not count: its own instruction, the two it reads, and the
    /// spill and reload that carry the index past it.
    pub(super) fn size(&self, id: BlockId) -> usize {
        let instructions = &self.block(id).instructions;
        let checks = instructions
            .iter()
            .filter(|i| matches!(i.kind, InstKind::IndexOutside { .. }))
            .count();
        instructions.len().saturating_sub(5 * checks)
    }

    pub(super) fn successors(&self, id: BlockId) -> Vec<BlockId> {
        self.block(id)
            .terminator
            .as_ref()
            .map(|t| t.successors())
            .unwrap_or_default()
    }

    /// Where in `block` the instruction producing `value` is.
    pub(super) fn position(&self, block: BlockId, value: Operand) -> Option<usize> {
        self.produced
            .get(&value.0)
            .filter(|(at, _)| *at == block)
            .map(|&(_, position)| position)
    }

    /// The instruction of `block` that produces `value`.
    pub(super) fn producer(&self, block: BlockId, value: Operand) -> Option<&'a Instruction> {
        self.position(block, value)
            .map(|position| &self.block(block).instructions[position])
    }

    /// Whether `block` takes the square root of what `slot` holds.
    pub(super) fn takes_root_of(&self, block: BlockId, slot: SlotId) -> bool {
        self.block(block).instructions.iter().any(|i| {
            matches!(&i.kind, InstKind::Call { callee, args }
                if callee == "zirk_float_sqrt"
                    && args.first().and_then(|&arg| self.producer(block, arg))
                        .is_some_and(|from| matches!(from.kind, InstKind::Load(loaded) if loaded == slot)))
        })
    }

    /// Whether `block` ends by testing for an overflow, for an index outside
    /// its array, for a `NaN` or for the square root of a negative value, and
    /// leaves by its first edge to raise the error. The test for a `NaN` that
    /// the lowering adds compares one value with itself; `x == x` in a program
    /// reads `x` twice.
    pub(super) fn is_check(&self, block: BlockId) -> bool {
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
            Some(InstKind::CheckedArithmetic { .. } | InstKind::IndexOutside { .. }) => true,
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
    pub(super) fn is_closed(&self, block: BlockId) -> bool {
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
pub(super) fn is_plain(kind: &InstKind) -> bool {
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
            | InstKind::IndexOutside { .. }
            | InstKind::ArrayListLoad { .. }
            | InstKind::ArrayListStore { .. }
            | InstKind::SafepointPoll
    )
}
