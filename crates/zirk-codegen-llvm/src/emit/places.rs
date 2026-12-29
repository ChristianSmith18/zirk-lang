//! The array elements whose address a block has already checked.
//!
//! An `Array` never changes its length and the collector never moves it, so an
//! element reached once stays where it is while the same array and the same
//! index are meant. Lowering passes a value from local to local before using
//! it, so values are numbered through loads and stores. An index out of bounds
//! does not return: a number pair with an address was found admitted.
//!
//! An address is only kept up to the next instruction that may collect or
//! write a local by another way than a store.

use std::collections::HashMap;

use inkwell::values::PointerValue;
use zirk_ir as ir;

#[derive(Default)]
pub(super) struct Places<'ctx> {
    values: HashMap<ir::ValueId, u32>,
    locals: HashMap<ir::SlotId, u32>,
    next: u32,
    /// Element addresses, by the numbers of the array and of the index.
    pub(super) found: HashMap<(u32, u32), PointerValue<'ctx>>,
}

impl Places<'_> {
    pub(super) fn number(&mut self, operand: ir::Operand) -> u32 {
        let next = &mut self.next;
        *self.values.entry(operand.0).or_insert_with(|| {
            *next += 1;
            *next
        })
    }

    /// Accounts for `instruction`, which is emitted next. Anything not listed
    /// forgets every address.
    pub(super) fn pass(&mut self, instruction: &ir::Instruction) {
        match instruction.kind {
            ir::InstKind::Load(slot) => {
                if let Some(result) = instruction.result {
                    let next = &mut self.next;
                    let number = *self.locals.entry(slot).or_insert_with(|| {
                        *next += 1;
                        *next
                    });
                    self.values.insert(result, number);
                }
            }
            ir::InstKind::Store(slot, value) => {
                let number = self.number(value);
                self.locals.insert(slot, number);
            }
            ir::InstKind::ArrayListLoad { .. }
            | ir::InstKind::ArrayListStore { .. }
            | ir::InstKind::ConstInt(_)
            | ir::InstKind::ConstBool(_)
            | ir::InstKind::Unary { .. }
            | ir::InstKind::Binary { .. } => {}
            _ => {
                self.locals.clear();
                self.found.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass(places: &mut Places, result: Option<u32>, kind: ir::InstKind) {
        places.pass(&ir::Instruction {
            result: result.map(ir::ValueId),
            kind,
            ty: ir::IrType::Void,
            span: zirk_diagnostics::Span::new(0, 0),
        });
    }

    #[test]
    fn a_value_keeps_its_number_through_locals_until_something_may_change_them() {
        let (first, second) = (ir::SlotId(0), ir::SlotId(1));
        let operand = |value| ir::Operand(ir::ValueId(value));
        let mut places = Places::default();
        pass(&mut places, Some(1), ir::InstKind::Load(first));
        pass(&mut places, None, ir::InstKind::Store(second, operand(1)));
        pass(&mut places, Some(2), ir::InstKind::Load(second));
        assert_eq!(places.number(operand(1)), places.number(operand(2)));

        pass(&mut places, Some(3), ir::InstKind::ConstInt(1));
        pass(&mut places, None, ir::InstKind::Store(second, operand(3)));
        pass(&mut places, Some(4), ir::InstKind::Load(second));
        assert_ne!(places.number(operand(1)), places.number(operand(4)));

        pass(&mut places, None, ir::InstKind::SafepointPoll);
        pass(&mut places, Some(5), ir::InstKind::Load(first));
        assert_ne!(places.number(operand(1)), places.number(operand(5)));
    }
}
