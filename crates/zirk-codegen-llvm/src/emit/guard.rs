//! The elements a bounds check has already found.
//!
//! Lowering writes `IndexOutside`, a branch that raises on it, and the access in
//! a block of its own that reads the array and the index again from the same
//! variables. The access takes what the check found instead of testing the
//! index a second time.

use std::collections::{HashMap, HashSet};

use inkwell::values::{IntValue, PointerValue};
use zirk_ir as ir;

/// Where the element a check admitted is.
#[derive(Clone, Copy)]
pub(super) enum Element<'ctx> {
    /// Its position in an `Array`.
    Position(IntValue<'ctx>),
    /// Its address in a `List`.
    Address(PointerValue<'ctx>),
}

/// One checked access: the variables it names and where the element is.
struct Guard<P> {
    array: ir::SlotId,
    index: ir::SlotId,
    position: P,
    /// Whether what `position` names can move: an address inside a `List`, as
    /// opposed to a position in an `Array`.
    movable: bool,
}

pub(super) struct Guards<P> {
    /// How many edges reach each block.
    edges: HashMap<ir::BlockId, usize>,
    /// Variables whose address the function takes, which a write need not name.
    exposed: HashSet<ir::SlotId>,
    /// The check of the block being emitted, before its branch is known.
    pending: Option<(ir::ValueId, Guard<P>)>,
    /// What is known on entry to each block still to be emitted.
    ahead: HashMap<ir::BlockId, Guard<P>>,
    /// The values of the current block that still are what their variable holds.
    reads: HashMap<ir::ValueId, ir::SlotId>,
    /// The check that still holds at the instruction being emitted.
    held: Option<Guard<P>>,
}

/// The guards of no function.
impl<P> Default for Guards<P> {
    fn default() -> Self {
        Self {
            edges: HashMap::new(),
            exposed: HashSet::new(),
            pending: None,
            ahead: HashMap::new(),
            reads: HashMap::new(),
            held: None,
        }
    }
}

/// Whether nothing `kind` does can move the storage of a list. There is no
/// guessing: what is not listed may.
fn keeps_elements_in_place(kind: &ir::InstKind) -> bool {
    use ir::InstKind as Kind;
    matches!(
        kind,
        Kind::Load(_)
            | Kind::ConstInt(_)
            | Kind::ConstBool(_)
            | Kind::ConstString(_)
            | Kind::ConstChar(_)
            | Kind::ConstFloat(..)
            | Kind::ConstDecimal(_)
            | Kind::IntCast(_)
            | Kind::WordCast(_)
            | Kind::FloatCast(_)
            | Kind::IntToFloat(_)
            | Kind::FloatToInt(_)
            | Kind::Unary { .. }
            | Kind::Binary { .. }
    )
}

impl<P: Copy> Guards<P> {
    pub(super) fn of(function: &ir::Function) -> Self {
        let mut guards = Self::default();
        for block in &function.blocks {
            for target in block.terminator.iter().flat_map(ir::Terminator::successors) {
                *guards.edges.entry(target).or_insert(0) += 1;
            }
            guards
                .exposed
                .extend(block.instructions.iter().filter_map(
                    |instruction| match instruction.kind {
                        ir::InstKind::PointerFromSlot(slot) => Some(slot),
                        _ => None,
                    },
                ));
        }
        guards
    }

    pub(super) fn enter(&mut self, block: &ir::Block) {
        self.pending = None;
        self.held = self.ahead.remove(&block.id);
        self.reads.clear();
    }

    /// Follows the current block, one instruction at a time: any instruction
    /// but a load may change a variable it names, after which neither a value
    /// read from it nor a check of it says anything about what it holds.
    pub(super) fn pass(&mut self, instruction: &ir::Instruction) {
        if let ir::InstKind::Load(slot) = instruction.kind {
            if !self.exposed.contains(&slot) {
                self.reads
                    .extend(instruction.result.map(|value| (value, slot)));
            }
            return;
        }
        let accessed = |held: &Guard<P>| match instruction.kind {
            ir::InstKind::ArrayListLoad { receiver, index }
            | ir::InstKind::ArrayListStore {
                receiver, index, ..
            } => {
                self.reads.get(&receiver.0) == Some(&held.array)
                    && self.reads.get(&index.0) == Some(&held.index)
            }
            _ => false,
        };
        // Anything else may grow a list, naming no variable of it.
        if !keeps_elements_in_place(&instruction.kind) {
            self.held.take_if(|held| held.movable && !accessed(held));
        }
        for slot in instruction.kind.slots() {
            self.reads.retain(|_, read| *read != slot);
            self.held
                .take_if(|held| held.array == slot || held.index == slot);
        }
    }

    /// Records the check `result`, of the element at `position`.
    pub(super) fn checked(
        &mut self,
        result: ir::ValueId,
        array: ir::Operand,
        index: ir::Operand,
        position: P,
        movable: bool,
    ) {
        if let (Some(&array), Some(&index)) = (self.reads.get(&array.0), self.reads.get(&index.0)) {
            let guard = Guard {
                array,
                index,
                position,
                movable,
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
    pub(super) fn position(&self, array: ir::Operand, index: ir::Operand) -> Option<P> {
        let held = self.held.as_ref()?;
        (self.reads.get(&array.0) == Some(&held.array)
            && self.reads.get(&index.0) == Some(&held.index))
        .then_some(held.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zirk_diagnostics::Span;

    const ARRAY: ir::SlotId = ir::SlotId(0);
    const INDEX: ir::SlotId = ir::SlotId(1);

    fn instruction(result: Option<u32>, kind: ir::InstKind) -> ir::Instruction {
        ir::Instruction {
            result: result.map(ir::ValueId),
            kind,
            ty: ir::IrType::Void,
            span: Span::new(0, 1),
        }
    }

    fn load(value: u32, slot: ir::SlotId) -> ir::Instruction {
        instruction(Some(value), ir::InstKind::Load(slot))
    }

    fn operand(value: u32) -> ir::Operand {
        ir::Operand(ir::ValueId(value))
    }

    /// The position the access gets when `between` runs after the variables are
    /// read for the check, and `admitted` in the admitted block before the access.
    fn position(between: &[ir::InstKind], admitted: &[ir::InstKind]) -> Option<u32> {
        found(false, between, admitted)
    }

    /// The same for an address inside a list.
    fn address(admitted: &[ir::InstKind]) -> Option<u32> {
        found(true, &[], admitted)
    }

    fn found(movable: bool, between: &[ir::InstKind], admitted: &[ir::InstKind]) -> Option<u32> {
        let block = |id, terminator| ir::Block {
            id: ir::BlockId(id),
            instructions: vec![],
            terminator: Some(terminator),
        };
        let blocks = vec![
            block(
                0,
                ir::Terminator::Branch {
                    condition: operand(2),
                    then_block: ir::BlockId(1),
                    else_block: ir::BlockId(2),
                },
            ),
            block(1, ir::Terminator::Return(None)),
            block(2, ir::Terminator::Return(None)),
        ];
        let function = ir::Function {
            name: "f".into(),
            params: vec![],
            return_type: ir::IrType::Void,
            slots: vec![],
            blocks,
            entry: ir::BlockId(0),
            span: Span::new(0, 1),
            gc_roots: vec![],
        };
        let mut guards = Guards::of(&function);
        let effect = |kind: &ir::InstKind| instruction(None, kind.clone());
        guards.enter(&function.blocks[0]);
        guards.pass(&load(0, ARRAY));
        guards.pass(&load(1, INDEX));
        between.iter().for_each(|kind| guards.pass(&effect(kind)));
        guards.checked(ir::ValueId(2), operand(0), operand(1), 7, movable);
        guards.leave(function.blocks[0].terminator.as_ref().expect("a branch"));
        guards.enter(&function.blocks[2]);
        admitted.iter().for_each(|kind| guards.pass(&effect(kind)));
        guards.pass(&load(3, ARRAY));
        guards.pass(&load(4, INDEX));
        guards.position(operand(3), operand(4))
    }

    #[test]
    fn a_check_stops_holding_once_a_variable_of_it_may_change() {
        let store = |slot| ir::InstKind::Store(slot, operand(9));
        let other = ir::SlotId(2);
        assert_eq!(position(&[], &[]), Some(7));
        assert_eq!(position(&[store(other)], &[store(other)]), Some(7));
        for slot in [ARRAY, INDEX] {
            assert_eq!(position(&[store(slot)], &[]), None);
            assert_eq!(position(&[], &[store(slot)]), None);
            let exposed = ir::InstKind::PointerFromSlot(slot);
            assert_eq!(position(std::slice::from_ref(&exposed), &[]), None);
            assert_eq!(position(&[], &[exposed]), None);
        }
    }

    #[test]
    fn an_address_in_a_list_lasts_only_past_what_cannot_move_it() {
        let call = ir::InstKind::Call {
            callee: "f".into(),
            args: Vec::new(),
        };
        let add = ir::InstKind::ListAdd {
            receiver: operand(8),
            value: operand(9),
        };
        let other = ir::InstKind::ArrayListStore {
            receiver: operand(8),
            index: operand(9),
            value: operand(9),
        };
        assert_eq!(address(&[]), Some(7));
        assert_eq!(address(&[ir::InstKind::ConstInt(1)]), Some(7));
        for moving in [call, add, other] {
            assert_eq!(address(std::slice::from_ref(&moving)), None);
            // A position in an array is good whatever runs.
            assert_eq!(position(&[], &[moving]), Some(7));
        }
    }
}
