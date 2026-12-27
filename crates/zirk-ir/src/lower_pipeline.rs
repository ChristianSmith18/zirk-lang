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
            .generic_function_specialization(call, &function)
            .expect("a pipeline call records concrete type arguments");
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
        let ast::Expr::Path(callee) = &*call.callee else {
            return None;
        };
        let name = callee.name.as_str();
        if !matches!(
            name,
            "__zirk_version"
                | "__zirk_fail_invalidated"
                | "__zirk_fail_argument"
                | "__zirk_range_length"
                | "__zirk_range_at"
                | "__zirk_compare"
                | "__zirk_equals"
                | "__zirk_add"
                | "__zirk_zero"
                | "__zirk_to_array"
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
            "__zirk_version" => {
                // `Deque`, `Queue`, `Stack` and `PriorityQueue` share one
                // representation, so the written type says which counter.
                let written = self
                    .checked
                    .expr_types
                    .get(&call.args[0].value.span())
                    .expect("a checked argument has a type")
                    .base;
                let source = self.lower_expr(&call.args[0].value);
                let kind = match written {
                    Base::List(_) => InstKind::ListVersion(source),
                    Base::Set(_) => InstKind::SetVersion(source),
                    Base::Map(_) => InstKind::MapVersion(source),
                    Base::PriorityQueue(_) => InstKind::PriorityQueueVersion(source),
                    _ => InstKind::DequeVersion(source),
                };
                self.emit(kind, IrType::Int(IntWidth::U64), span)
            }
            "__zirk_range_length" => {
                let source = self.lower_expr(&call.args[0].value);
                let source = self.spill(source, IrType::Range, span);
                let length = self.lower_checked_range_length(source, span);
                self.emit(InstKind::Load(length), i64_ty, span)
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
                if element_ty == i64_ty {
                    raw
                } else {
                    self.emit(InstKind::IntCast(raw), element_ty, span)
                }
            }
            "__zirk_to_array" => {
                let list = self.lower_expr(&call.args[0].value);
                let IrType::List(list_id) = self.type_of_operand(list) else {
                    unreachable!("`__zirk_to_array` takes a list");
                };
                let element_ty = self.module.list_types[list_id as usize];
                let array_id = self
                    .module
                    .array_types
                    .iter()
                    .position(|&candidate| candidate == element_ty)
                    .expect("the checker interned the array result") as u32;
                let size = self.const_int_at(
                    ir_abi_size(self.module, element_ty) as i128,
                    IrType::Int(IntWidth::U64),
                    span,
                );
                let align = self.const_int_at(
                    ir_abi_align(self.module, element_ty) as i128,
                    IrType::Int(IntWidth::U64),
                    span,
                );
                let managed = self.emit(
                    InstKind::ConstBool(element_ty.is_managed_reference(self.module)),
                    IrType::Boolean,
                    span,
                );
                self.emit(
                    InstKind::Call {
                        callee: "zirk_rt_array_from_list".into(),
                        args: vec![list, size, align, managed],
                    },
                    IrType::Array(array_id),
                    span,
                )
            }
            "__zirk_zero" => {
                let element_ty = self.ir_type(
                    *self
                        .checked
                        .expr_types
                        .get(&call.span)
                        .expect("a checked intrinsic call has a type"),
                );
                self.emit(InstKind::ConstInt(0), element_ty, span)
            }
            _ => {
                let left = self.lower_expr(&call.args[0].value);
                let element_ty = self.type_of_operand(left);
                let left_slot = self.spill(left, element_ty, span);
                let right = self.lower_expr_as(&call.args[1].value, element_ty);
                let right_slot = self.spill(right, element_ty, span);
                match name {
                    "__zirk_add" => {
                        self.pipeline_binary(BinaryOp::Add, left_slot, right_slot, element_ty, span)
                    }
                    "__zirk_equals" => self.pipeline_binary(
                        BinaryOp::Eq,
                        left_slot,
                        right_slot,
                        IrType::Boolean,
                        span,
                    ),
                    _ => self.pipeline_compare(left_slot, right_slot, span),
                }
            }
        })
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
