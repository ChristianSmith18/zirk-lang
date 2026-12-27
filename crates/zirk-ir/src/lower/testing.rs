//! Lowering of `std.testing` calls.
//!
//! The checker replaces each assertion with the statements that carry it out,
//! so equality, rendering, iteration and `catch` are the ones every program
//! uses, and only their placement is decided here.

use super::*;

impl FunctionLowering<'_> {
    pub(super) fn lower_testing_call(&mut self, span: Span) -> Operand {
        let block = self.checked.testing_calls[&span].clone();
        self.lower_block(&block);
        self.emit(InstKind::Undefined, IrType::Void, span)
    }
}
