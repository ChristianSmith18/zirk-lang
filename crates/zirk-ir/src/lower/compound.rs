//! A compound assignment names its place once. The parser writes it as
//! `place = place <op> value`, so the parts of the place that do something are
//! evaluated here first and both halves of that form read what they gave.

use super::*;

impl FunctionLowering<'_> {
    /// Evaluates, left to right, the parts of a compound assignment's place
    /// and returns the spans to release once the assignment is lowered.
    pub(super) fn pin_compound_place(&mut self, stmt: &ast::AssignStmt) -> Vec<Span> {
        let mut pinned = Vec::new();
        let (place, parts): (Span, Vec<&ast::Expr>) = match &stmt.target {
            ast::AssignTarget::Field(field) => (field.span, vec![&field.object]),
            ast::AssignTarget::Index(index) => (index.span, vec![&index.receiver, &index.index]),
            ast::AssignTarget::Name(_) | ast::AssignTarget::Slice(_) => return pinned,
        };
        if reads(&stmt.value, place) {
            for part in parts {
                self.pin(part, &mut pinned);
            }
        }
        pinned
    }

    pub(super) fn release_pins(&mut self, pinned: Vec<Span>) {
        for span in pinned {
            self.present_receivers.remove(&span);
        }
    }

    /// Names, literals and the reads that only walk through them stay where
    /// they are, so that a record is still written in place. Anything else is
    /// evaluated whole, which keeps a branch that is not taken unevaluated.
    fn pin(&mut self, expr: &ast::Expr, pinned: &mut Vec<Span>) {
        match expr {
            ast::Expr::Int(_)
            | ast::Expr::Float(_)
            | ast::Expr::Duration(_)
            | ast::Expr::Char(_)
            | ast::Expr::Str(_)
            | ast::Expr::Bool(_)
            | ast::Expr::Null(_)
            | ast::Expr::Path(_)
            | ast::Expr::This(_) => {}
            ast::Expr::Field(field) if !field.safe => self.pin(&field.object, pinned),
            ast::Expr::Index(index) => {
                self.pin(&index.receiver, pinned);
                self.pin(&index.index, pinned);
            }
            ast::Expr::Unary(unary) => self.pin(&unary.operand, pinned),
            ast::Expr::Binary(binary)
                if !matches!(
                    binary.op,
                    ast::BinaryOp::And | ast::BinaryOp::Or | ast::BinaryOp::Coalesce
                ) =>
            {
                self.pin(&binary.left, pinned);
                self.pin(&binary.right, pinned);
            }
            _ => {
                let value = self.lower_expr(expr);
                let ty = self.type_of_operand(value);
                if ty != IrType::Void {
                    let slot = self.declare_slot("<compound_place>", ty, expr.span());
                    self.emit_effect(InstKind::Store(slot, value), expr.span());
                    self.present_receivers.insert(expr.span(), slot);
                    pinned.push(expr.span());
                }
            }
        }
    }
}

/// Whether `value` is the form a compound assignment stands for: it reads the
/// very place written at `place`, which no expression in the source can do.
fn reads(value: &ast::Expr, place: Span) -> bool {
    match value {
        ast::Expr::Binary(binary) => binary.left.span() == place,
        // `**=`.
        ast::Expr::Call(call) => matches!(
            &*call.callee,
            ast::Expr::Field(field) if field.object.span() == place
        ),
        _ => false,
    }
}
