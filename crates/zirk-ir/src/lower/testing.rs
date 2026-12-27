//! Lowering of `std.testing` calls.
//!
//! The checker replaces each assertion with the statements that carry it out,
//! so equality, rendering, iteration and `catch` are the ones every program
//! uses, and only their placement is decided here. The test registry also
//! calls a few runtime functions by names no source can write.

use super::*;

/// The runtime functions behind the names the test registry calls.
fn intrinsic(callee: &ast::Expr) -> Option<ExternFn> {
    let ast::Expr::Path(name) = callee else {
        return None;
    };
    let int = IrType::Int(IntWidth::I32);
    let (name, params, return_type) = match name.name.as_str() {
        "$test_init" => ("zirk_rt_test_init", vec![], IrType::Void),
        "$test_next" => ("zirk_rt_test_next", vec![], int),
        "$test_event" => (
            "zirk_rt_test_event",
            vec![
                int,
                int,
                IrType::String,
                IrType::String,
                IrType::String,
                IrType::String,
            ],
            IrType::Void,
        ),
        "$test_snapshot" => (
            "zirk_rt_test_snapshot",
            vec![IrType::String, IrType::String],
            int,
        ),
        "$test_bench_batch" => ("zirk_rt_bench_batch", vec![], IrType::Int(IntWidth::I64)),
        _ => return None,
    };
    Some(ExternFn {
        name: name.to_string(),
        params,
        return_type,
    })
}

/// Keeps the value of its argument, whatever its type.
fn is_keep(callee: &ast::Expr) -> bool {
    matches!(callee, ast::Expr::Path(name) if name.name == "$test_keep")
}

/// The declarations a program that carries a test registry needs.
pub(super) fn externs() -> impl Iterator<Item = ExternFn> {
    [
        "$test_init",
        "$test_next",
        "$test_event",
        "$test_snapshot",
        "$test_bench_batch",
    ]
    .into_iter()
    .filter_map(|name| intrinsic(&ast::Expr::Path(ast::Ident::new(name, Span::new(0, 0)))))
}

impl FunctionLowering<'_> {
    pub(super) fn is_testing_call(&self, call: &ast::CallExpr) -> bool {
        self.checked.testing_calls.contains_key(&call.span)
            || intrinsic(&call.callee).is_some()
            || is_keep(&call.callee)
    }

    pub(super) fn lower_testing_call(&mut self, call: &ast::CallExpr) -> Operand {
        let span = call.span;
        if is_keep(&call.callee) {
            let value = self.lower_expr(&call.args[0].value);
            if self.type_of_operand(value) != IrType::Void {
                self.emit_effect(InstKind::Keep(value), span);
            }
        } else if let Some(function) = intrinsic(&call.callee) {
            let args = self.lower_typed_args(&call.args, &function.params);
            let kind = InstKind::Call {
                callee: function.name,
                args,
            };
            if function.return_type != IrType::Void {
                return self.emit(kind, function.return_type, span);
            }
            self.emit_effect(kind, span);
        } else {
            let block = self.checked.testing_calls[&span].clone();
            self.lower_block(&block);
        }
        self.emit(InstKind::Undefined, IrType::Void, span)
    }
}
