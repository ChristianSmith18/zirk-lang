//! The element positions a bounds check has already found.
//!
//! Lowering writes `IndexOutside`, a branch that raises on it, and the access in
//! a block of its own that reads the array and the index again from the same
//! variables. The access takes the position the check computed instead of
//! testing the index a second time.

use std::collections::HashMap;

use inkwell::values::IntValue;
use zirk_ir as ir;

/// One checked access: the variables it names and where the element is.
struct Guard<'ctx> {
    array: ir::SlotId,
    index: ir::SlotId,
    position: IntValue<'ctx>,
}

#[derive(Default)]
pub(super) struct Guards<'ctx> {
    /// How many edges reach each block.
    edges: HashMap<ir::BlockId, usize>,
    /// The check of the block being emitted, before its branch is known.
    pending: Option<(ir::ValueId, Guard<'ctx>)>,
    /// What is known on entry to each block still to be emitted.
    ahead: HashMap<ir::BlockId, Guard<'ctx>>,
    /// Which variable each value of the current block was read from.
    reads: HashMap<ir::ValueId, ir::SlotId>,
    /// What is known on entry to the current block.
    held: Option<Guard<'ctx>>,
}

impl<'ctx> Guards<'ctx> {
    pub(super) fn of(function: &ir::Function) -> Self {
        let mut edges = HashMap::new();
        for target in function
            .blocks
            .iter()
            .filter_map(|block| block.terminator.as_ref())
            .flat_map(ir::Terminator::successors)
        {
            *edges.entry(target).or_insert(0) += 1;
        }
        Self {
            edges,
            ..Self::default()
        }
    }

    pub(super) fn enter(&mut self, block: &ir::Block) {
        self.pending = None;
        self.held = self.ahead.remove(&block.id);
        self.reads.clear();
        for instruction in &block.instructions {
            match instruction.kind {
                ir::InstKind::Load(slot) => {
                    self.reads
                        .extend(instruction.result.map(|value| (value, slot)));
                }
                // What is read after a write is not what was checked.
                ir::InstKind::Store(slot, _)
                    if self
                        .held
                        .as_ref()
                        .is_some_and(|held| slot == held.array || slot == held.index) =>
                {
                    break;
                }
                _ => {}
            }
        }
    }

    /// Records the check `result`, of the element at `position`.
    pub(super) fn checked(
        &mut self,
        result: ir::ValueId,
        array: ir::Operand,
        index: ir::Operand,
        position: IntValue<'ctx>,
    ) {
        if let (Some(&array), Some(&index)) = (self.reads.get(&array.0), self.reads.get(&index.0)) {
            let guard = Guard {
                array,
                index,
                position,
            };
            self.pending = Some((result, guard));
        }
    }

    /// Hands the check to the block its branch admits, when nothing else
    /// reaches that block.
    pub(super) fn leave(&mut self, terminator: &ir::Terminator) {
        if let Some((result, guard)) = self.pending.take()
            && let ir::Terminator::Branch {
                condition,
                else_block,
                ..
            } = terminator
            && condition.0 == result
            && self.edges.get(else_block) == Some(&1)
        {
            self.ahead.insert(*else_block, guard);
        }
    }

    /// The position of `array[index]`, when the way here has checked it.
    pub(super) fn position(
        &self,
        array: ir::Operand,
        index: ir::Operand,
    ) -> Option<IntValue<'ctx>> {
        let held = self.held.as_ref()?;
        (self.reads.get(&array.0) == Some(&held.array)
            && self.reads.get(&index.0) == Some(&held.index))
        .then_some(held.position)
    }
}
