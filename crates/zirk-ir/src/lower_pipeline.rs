//! Lowering for the bundled collection pipeline: the calls the checker routes
//! to it, and the few operations its Zirk source cannot express.

use super::*;

impl FunctionLowering<'_> {
    /// `receiver.name(args)` served by the pipeline: a call to the
    /// specialized generic function, with the receiver first.
    pub(super) fn lower_pipeline_call(
        &mut self,
        call: &ast::CallExpr,
        span: Span,
    ) -> Option<Operand> {
        let function = self.checked.pipeline_calls.get(&call.span)?.clone();
        let ast::Expr::Field(field) = &*call.callee else {
            unreachable!("a pipeline call has a receiver");
        };
        let (name, signature) = self
            .generic_function_specialization(call.span, &function)
            .unwrap_or_else(|| {
                panic!(
                    "`{function}` has no concrete type arguments at {:?}: {:?}",
                    call.span,
                    self.checked.generic_call_substitutions.get(&call.span)
                )
            });
        let receiver_ty = self.ir_type(signature.params[0].ty);
        let receiver = self.lower_expr_as(&field.object, receiver_ty);
        // An argument may open blocks, and values do not cross them.
        let receiver_slot = self.spill(receiver, receiver_ty, span);
        let rest = self.lower_args_for_params(call, &signature.params[1..]);
        let mut args = vec![self.emit(InstKind::Load(receiver_slot), receiver_ty, span)];
        args.extend(rest);
        let returns = self.ir_type(signature.returns);
        let result = self.emit(InstKind::Call { callee: name, args }, returns, span);
        Some(self.lower_throws_check(result, returns, span))
    }

    /// The operations the pipeline declares with placeholder bodies.
    pub(super) fn lower_pipeline_intrinsic(
        &mut self,
        call: &ast::CallExpr,
        span: Span,
    ) -> Option<Operand> {
        if !self.checked.pipeline_intrinsics.contains(&call.span) {
            return None;
        }
        let ast::Expr::Path(callee) = &*call.callee else {
            unreachable!("a pipeline intrinsic is called by name");
        };
        let name = callee.name.as_str();
        if !matches!(
            name,
            "__zirk_version"
                | "__zirk_fail_invalidated"
                | "__zirk_fail_view"
                | "__zirk_fail_argument"
                | "__zirk_remove_index"
                | "__zirk_list_length"
                | "__zirk_range_length"
                | "__zirk_range_at"
                | "__zirk_deque_get"
                | "__zirk_compare"
                | "__zirk_equals"
                | "__zirk_add"
                | "__zirk_zero"
        ) {
            return None;
        }
        let i64_ty = IrType::Int(IntWidth::I64);
        Some(match name {
            "__zirk_fail_invalidated" => {
                let native = self
                    .checked
                    .native_exceptions
                    .expect("iterator invalidation registers its native error");
                self.throw_native_failure(
                    native.iterator_invalidated,
                    "collection changed during iteration",
                    span,
                );
                self.emit(InstKind::Undefined, IrType::Void, span)
            }
            "__zirk_fail_view" => {
                let native = self
                    .checked
                    .native_exceptions
                    .expect("views register their native error");
                self.throw_native_failure(
                    native.view_invalidated,
                    "collection changed under a view",
                    span,
                );
                self.emit(InstKind::Undefined, IrType::Void, span)
            }
            "__zirk_fail_argument" => {
                let message = match &call.args[0].value {
                    ast::Expr::Str(literal) => literal.value.clone(),
                    _ => unreachable!("the pipeline passes a literal message"),
                };
                let native = self
                    .checked
                    .native_exceptions
                    .expect("an invalid argument registers its native error");
                self.throw_native_failure(native.invalid_argument, &message, span);
                self.emit(InstKind::Undefined, IrType::Void, span)
            }
            "__zirk_remove_index" => {
                let source = self.lower_expr(&call.args[0].value);
                let source_ty = self.type_of_operand(source);
                let source = self.spill(source, source_ty, span);
                let index = self.lower_expr_as(&call.args[1].value, i64_ty);
                let receiver = self.emit(InstKind::Load(source), source_ty, span);
                self.emit(InstKind::ListRemove { receiver, index }, IrType::Void, span)
            }
            "__zirk_list_length" => {
                let source = self.lower_expr(&call.args[0].value);
                let length = self.emit(
                    InstKind::ListLength(source),
                    IrType::Int(IntWidth::U64),
                    span,
                );
                self.emit(InstKind::IntCast(length), i64_ty, span)
            }
            "__zirk_version" => {
                // `Deque`, `Queue`, `Stack` and `PriorityQueue` share one
                // representation, so the written type says which counter.
                let written = *self
                    .checked
                    .expr_types
                    .get(&call.args[0].value.span())
                    .expect("a checked argument has a type");
                let written =
                    substitute_specialized_type(self.checked, written, &self.type_substitution);
                let source = self.lower_expr(&call.args[0].value);
                let kind = match written.base {
                    Base::List(_) => InstKind::ListVersion(source),
                    Base::Set(_) => InstKind::SetVersion(source),
                    Base::Map(_) => InstKind::MapVersion(source),
                    Base::PriorityQueue(_) => InstKind::PriorityQueueVersion(source),
                    Base::Deque(_) | Base::Queue(_) | Base::Stack(_) => {
                        InstKind::DequeVersion(source)
                    }
                    other => unreachable!("the pipeline versions no {other:?}"),
                };
                self.emit(kind, IrType::Int(IntWidth::U64), span)
            }
            "__zirk_range_length" => {
                let source = self.lower_expr(&call.args[0].value);
                let source = self.spill(source, IrType::Range, span);
                let length = self.lower_checked_range_length(source, span);
                self.emit(InstKind::Load(length), i64_ty, span)
            }
            "__zirk_deque_get" => {
                let element_ty = self.ir_type(
                    *self
                        .checked
                        .expr_types
                        .get(&call.span)
                        .expect("a checked intrinsic call has a type"),
                );
                let source_ty = self.ir_type(
                    *self
                        .checked
                        .expr_types
                        .get(&call.args[0].value.span())
                        .expect("a checked argument has a type"),
                );
                let source = self.lower_expr(&call.args[0].value);
                let source = self.spill(source, source_ty, span);
                let index = self.lower_expr_as(&call.args[1].value, IrType::Int(IntWidth::U64));
                let receiver = self.emit(InstKind::Load(source), source_ty, span);
                self.emit(
                    InstKind::ArrayListLoad { receiver, index },
                    element_ty,
                    span,
                )
            }
            "__zirk_range_at" => {
                let element_ty = self.ir_type(
                    *self
                        .checked
                        .expr_types
                        .get(&call.span)
                        .expect("a checked intrinsic call has a type"),
                );
                let source = self.lower_expr(&call.args[0].value);
                let source = self.spill(source, IrType::Range, span);
                let index = self.lower_expr_as(&call.args[1].value, i64_ty);
                let source = self.emit(InstKind::Load(source), IrType::Range, span);
                let raw = self.emit(
                    InstKind::Call {
                        callee: "zirk_range_element_at".into(),
                        args: vec![source, index],
                    },
                    i64_ty,
                    span,
                );
                self.range_word_to_element(raw, element_ty, span)
            }
            "__zirk_zero" => {
                let element_ty = self.ir_type(
                    *self
                        .checked
                        .expr_types
                        .get(&call.span)
                        .expect("a checked intrinsic call has a type"),
                );
                self.default_value(element_ty, span)
                    .expect("numeric sum element has a zero value")
            }
            _ => {
                let left = self.lower_expr(&call.args[0].value);
                let element_ty = self.type_of_operand(left);
                let left_slot = self.spill(left, element_ty, span);
                let right = self.lower_expr_as(&call.args[1].value, element_ty);
                let right_slot = self.spill(right, element_ty, span);
                match name {
                    "__zirk_add" => {
                        let left = self.emit(InstKind::Load(left_slot), element_ty, span);
                        let right = self.emit(InstKind::Load(right_slot), element_ty, span);
                        self.add_as_operator(left, right, element_ty, span)
                    }
                    "__zirk_equals" => {
                        let left = self.emit(InstKind::Load(left_slot), element_ty, span);
                        let right = self.emit(InstKind::Load(right_slot), element_ty, span);
                        let element_sema = self.pipeline_argument_type(&call.args[0].value);
                        self.emit_element_equals((element_ty, element_sema), left, right, span)
                    }
                    _ => self.pipeline_compare(left_slot, right_slot, span),
                }
            }
        })
    }

    fn pipeline_argument_type(&self, argument: &ast::Expr) -> Option<Type> {
        let checked = *self.checked.expr_types.get(&argument.span())?;
        Some(substitute_specialized_type(
            self.checked,
            checked,
            &self.type_substitution,
        ))
    }

    fn pipeline_binary(
        &mut self,
        op: BinaryOp,
        left: SlotId,
        right: SlotId,
        result: IrType,
        span: Span,
    ) -> Operand {
        let element_ty = self.slot_type(left);
        let left = self.emit(InstKind::Load(left), element_ty, span);
        let right = self.emit(InstKind::Load(right), element_ty, span);
        self.emit(InstKind::Binary { op, left, right }, result, span)
    }

    /// -1, 0 or 1 by the natural order of the two values.
    fn pipeline_compare(&mut self, left: SlotId, right: SlotId, span: Span) -> Operand {
        let i32_ty = IrType::Int(IntWidth::I32);
        let result = self.declare_slot("<compare>", i32_ty, span);
        let zero = self.const_int_at(0, i32_ty, span);
        self.emit_effect(InstKind::Store(result, zero), span);
        let done = self.new_block();
        for (op, value) in [(BinaryOp::Lt, -1), (BinaryOp::Gt, 1)] {
            let holds = self.pipeline_binary(op, left, right, IrType::Boolean, span);
            let store = self.new_block();
            let next = self.new_block();
            self.terminate(Terminator::Branch {
                condition: holds,
                then_block: store,
                else_block: next,
            });
            self.current = store;
            let value = self.const_int_at(value, i32_ty, span);
            self.emit_effect(InstKind::Store(result, value), span);
            self.terminate(Terminator::Jump(done));
            self.current = next;
        }
        self.terminate(Terminator::Jump(done));
        self.current = done;
        self.emit(InstKind::Load(result), i32_ty, span)
    }
}
