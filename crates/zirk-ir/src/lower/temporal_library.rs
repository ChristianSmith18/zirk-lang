//! Lowering of the `std.time` members the compiler provides on the built-in
//! temporal types. The checker has already validated every call.

use super::*;

/// The runtime externs these members call.
pub(super) fn externs() -> Vec<ExternFn> {
    use IrType::{Boolean, String as Text};
    let i32ty = IrType::Int(IntWidth::I32);
    let i64ty = IrType::Int(IntWidth::I64);
    let i128ty = IrType::Int(IntWidth::I128);
    let extern_fn = |name: &str, params: Vec<IrType>, return_type: IrType| ExternFn {
        name: name.to_string(),
        params,
        return_type,
    };
    let duration = vec![i128ty, i128ty, Text, Text, Text];
    let change = vec![Text, i32ty, i128ty, Text, Text];
    let mut externs = vec![
        extern_fn("zirk_rt_temporal_name", vec![i32ty, i32ty], Text),
        extern_fn(
            "zirk_rt_period_combine_ok",
            vec![i128ty, i128ty, Boolean],
            Boolean,
        ),
        extern_fn(
            "zirk_rt_period_combine_value",
            vec![i128ty, i128ty, Boolean],
            i128ty,
        ),
        extern_fn("zirk_rt_period_scale_ok", vec![i128ty, i64ty], Boolean),
        extern_fn("zirk_rt_period_scale_value", vec![i128ty, i64ty], i128ty),
        extern_fn(
            "zirk_rt_period_add_date_strict_ok",
            vec![i64ty, i128ty],
            Boolean,
        ),
        extern_fn(
            "zirk_rt_period_duration_error_kind",
            duration.clone(),
            i32ty,
        ),
        extern_fn("zirk_rt_period_duration_value", duration, i64ty),
        extern_fn(
            "zirk_rt_zoned_datetime_change_error_kind",
            change.clone(),
            i32ty,
        ),
        extern_fn("zirk_rt_zoned_datetime_change_value", change, Text),
        extern_fn(
            "zirk_rt_zoned_datetime_format_locale_ok",
            vec![Text, Text, Text],
            Boolean,
        ),
        extern_fn(
            "zirk_rt_zoned_datetime_format_locale_value",
            vec![Text, Text, Text],
            Text,
        ),
        extern_fn("zirk_rt_date_month_name_ok", vec![i64ty, Text], Boolean),
        extern_fn("zirk_rt_date_month_name_value", vec![i64ty, Text], Text),
        extern_fn("zirk_rt_timezone_system_ok", Vec::new(), Boolean),
        extern_fn("zirk_rt_timezone_system_value", Vec::new(), Text),
    ];
    for (kind, value) in [("date", i64ty), ("time", i64ty), ("datetime", i128ty)] {
        externs.push(extern_fn(
            &format!("zirk_rt_{kind}_parse_pattern_ok"),
            vec![Text, Text],
            Boolean,
        ));
        externs.push(extern_fn(
            &format!("zirk_rt_{kind}_parse_pattern_value"),
            vec![Text, Text],
            value,
        ));
    }
    externs
}

/// Whether `member` on a value of type `base` is one of these members.
pub(super) fn is_member(base: Base, member: &str) -> bool {
    matches!(
        (base, member),
        (Base::Duration, "min" | "max" | "clamp")
            | (Base::Period, "to_duration")
            | (
                Base::Date,
                "month_name" | "add" | "add_strict" | "at" | "to_datetime"
            )
            | (Base::Instant, "utc")
            | (
                Base::ZonedDateTime,
                "with_date" | "with_time" | "add" | "subtract" | "format" | "format_locale"
            )
    )
}

impl FunctionLowering<'_> {
    fn call_runtime(
        &mut self,
        callee: &str,
        args: Vec<Operand>,
        returns: IrType,
        span: Span,
    ) -> Operand {
        self.emit(
            InstKind::Call {
                callee: callee.to_string(),
                args,
            },
            returns,
            span,
        )
    }

    /// Lowers `expressions` in order into slots, so that they survive any
    /// branch a later one, or the operation itself, opens.
    fn spill_values(&mut self, values: &[(&ast::Expr, IrType)]) -> Vec<(SlotId, IrType)> {
        values
            .iter()
            .map(|&(expr, ty)| {
                let value = self.lower_expr(expr);
                (self.spill(value, ty, expr.span()), ty)
            })
            .collect()
    }

    fn load_all(&mut self, slots: &[(SlotId, IrType)], span: Span) -> Vec<Operand> {
        slots
            .iter()
            .map(|&(slot, ty)| self.emit(InstKind::Load(slot), ty, span))
            .collect()
    }

    /// Continues when `ok` is true and otherwise throws `class_id`.
    fn require(&mut self, ok: Operand, class_id: u32, message: &str, span: Span) {
        let fail = self.new_block();
        let cont = self.new_block();
        self.terminate(Terminator::Branch {
            condition: ok,
            then_block: cont,
            else_block: fail,
        });
        self.current = fail;
        self.throw_native_failure(class_id, message, span);
        self.current = cont;
    }

    fn native(&self) -> zirk_sema::NativeExceptions {
        self.checked
            .native_exceptions
            .expect("the exception hierarchy is registered")
    }

    fn const_text(&mut self, text: &str, span: Span) -> Operand {
        let id = self.module.intern_string(text);
        self.emit(InstKind::ConstString(id), IrType::String, span)
    }

    /// An argument that is a string, or a typed `std.time` value naming one.
    pub(super) fn lower_name_argument(&mut self, expr: &ast::Expr) -> Operand {
        let span = expr.span();
        let Some(Base::Enum(id)) = self.semantic_type(expr).map(|ty| ty.base) else {
            return self.lower_expr(expr);
        };
        let table = match self.checked.enums[id as usize].name.as_str() {
            "CalendarUnit" => 0,
            "Overlap" => 1,
            _ => 2,
        };
        // An enum without associated data is its `Int32` discriminant.
        let discriminant = self.lower_expr(expr);
        let i32ty = IrType::Int(IntWidth::I32);
        let table = self.const_int_at(table, i32ty, span);
        self.call_runtime(
            "zirk_rt_temporal_name",
            vec![table, discriminant],
            IrType::String,
            span,
        )
    }

    fn spill_name_argument(&mut self, expr: &ast::Expr) -> (SlotId, IrType) {
        let value = self.lower_name_argument(expr);
        (
            self.spill(value, IrType::String, expr.span()),
            IrType::String,
        )
    }

    /// The `Result` of a zone resolution, keeping the concrete `LocaleError`
    /// subtype. `error_kind` is zero on success.
    fn zoned_result(
        &mut self,
        call: &ast::CallExpr,
        span: Span,
        error_kind: &str,
        slots: Vec<(SlotId, IrType)>,
        value: &'static str,
        value_ty: IrType,
    ) -> Operand {
        let i32ty = IrType::Int(IntWidth::I32);
        let args = self.load_all(&slots, span);
        let code = self.call_runtime(error_kind, args, i32ty, span);
        let code_slot = self.spill(code, i32ty, span);
        let code = self.emit(InstKind::Load(code_slot), i32ty, span);
        let zero = self.const_int_at(0, i32ty, span);
        let ok = self.emit(
            InstKind::Binary {
                op: BinaryOp::Eq,
                left: code,
                right: zero,
            },
            IrType::Boolean,
            span,
        );
        let code = self.emit(InstKind::Load(code_slot), i32ty, span);
        let native = self.native();
        self.build_result_from_flag_with_error_codes(
            call,
            span,
            ok,
            code,
            move |lower| {
                let args = lower.load_all(&slots, span);
                lower.call_runtime(value, args, value_ty, span)
            },
            &[
                (2, native.unknown_time_zone, "unknown time-zone identifier"),
                (
                    3,
                    native.invalid_time_zone,
                    "invalid fixed time-zone offset",
                ),
                (4, native.ambiguous_local_time, "local time is ambiguous"),
                (
                    5,
                    native.nonexistent_local_time,
                    "local time does not exist",
                ),
                (
                    6,
                    native.invalid_dst_policy,
                    "invalid daylight-saving policy",
                ),
                (
                    8,
                    native.temporal_range,
                    "local time is outside the supported range",
                ),
            ],
            "the zoned operation is unsupported",
        )
    }

    /// The `Result` of an operation with `_ok` and `_value` entry points.
    fn probed_result(
        &mut self,
        call: &ast::CallExpr,
        span: Span,
        symbol: String,
        slots: Vec<(SlotId, IrType)>,
        value_ty: IrType,
        message: &str,
    ) -> Operand {
        let args = self.load_all(&slots, span);
        let ok = self.call_runtime(&format!("{symbol}_ok"), args, IrType::Boolean, span);
        self.build_result_from_flag(
            call,
            span,
            ok,
            move |lower| {
                let args = lower.load_all(&slots, span);
                lower.call_runtime(&format!("{symbol}_value"), args, value_ty, span)
            },
            message,
        )
    }

    /// `receiver.member(...)` for the members [`is_member`] lists.
    pub(super) fn lower_temporal_library_member(
        &mut self,
        call: &ast::CallExpr,
        base: Base,
        span: Span,
    ) -> Operand {
        let ast::Expr::Field(field) = &*call.callee else {
            unreachable!("a method call has a field callee")
        };
        let member = field.name.name.as_str();
        let i64ty = IrType::Int(IntWidth::I64);
        let i128ty = IrType::Int(IntWidth::I128);
        let text = IrType::String;
        let receiver_ty = match base {
            Base::Duration | Base::Date => i64ty,
            Base::ZonedDateTime => text,
            _ => i128ty,
        };
        let receiver = self.lower_expr(&field.object);
        let receiver = (self.spill(receiver, receiver_ty, span), receiver_ty);
        let arg = |index: usize| &call.args[index].value;

        match (base, member) {
            (Base::Duration, "min" | "max") => {
                let other = self.spill_values(&[(arg(0), i64ty)])[0];
                let op = if member == "min" {
                    BinaryOp::Lt
                } else {
                    BinaryOp::Gt
                };
                self.pick(other, receiver, op, span)
            }
            (Base::Duration, "clamp") => {
                let bounds = self.spill_values(&[(arg(0), i64ty), (arg(1), i64ty)]);
                let (low, high) = (bounds[0], bounds[1]);
                let args = self.load_all(&[low, high], span);
                let ordered = self.emit(
                    InstKind::Binary {
                        op: BinaryOp::LtEq,
                        left: args[0],
                        right: args[1],
                    },
                    IrType::Boolean,
                    span,
                );
                let invalid = self.native().invalid_argument;
                self.require(
                    ordered,
                    invalid,
                    "`clamp` requires the lower bound not to exceed the upper bound",
                    span,
                );
                let raised = self.pick(low, receiver, BinaryOp::Gt, span);
                let raised = (self.spill(raised, i64ty, span), i64ty);
                self.pick(high, raised, BinaryOp::Lt, span)
            }
            (Base::Period, "to_duration") => {
                let mut slots = self.spill_values(&[(arg(0), i128ty)]);
                slots.push(receiver);
                slots.extend(self.spill_values(&[(arg(1), text)]));
                slots.push(self.spill_name_argument(arg(2)));
                slots.push(self.spill_name_argument(arg(3)));
                self.zoned_result(
                    call,
                    span,
                    "zirk_rt_period_duration_error_kind",
                    slots,
                    "zirk_rt_period_duration_value",
                    i64ty,
                )
            }
            (Base::Date, "month_name") => {
                let locale = if call.args.is_empty() {
                    let locale = self.const_text("en", span);
                    (self.spill(locale, text, span), text)
                } else {
                    self.spill_values(&[(arg(0), text)])[0]
                };
                let slots = [receiver, locale];
                let args = self.load_all(&slots, span);
                let ok =
                    self.call_runtime("zirk_rt_date_month_name_ok", args, IrType::Boolean, span);
                let error = self.native().locale_error;
                self.require(
                    ok,
                    error,
                    "the locale is not supported for month names",
                    span,
                );
                let args = self.load_all(&slots, span);
                self.call_runtime("zirk_rt_date_month_name_value", args, text, span)
            }
            (Base::Date, "add") => {
                let period = self.spill_values(&[(arg(0), i128ty)]);
                let args = self.load_all(&[receiver, period[0]], span);
                self.lower_period_arithmetic(base, args[0], args[1], false, span)
            }
            (Base::Date, "add_strict") => {
                let period = self.spill_values(&[(arg(0), i128ty)])[0];
                let args = self.load_all(&[receiver, period], span);
                let ok = self.call_runtime(
                    "zirk_rt_period_add_date_strict_ok",
                    args,
                    IrType::Boolean,
                    span,
                );
                self.build_result_from_flag(
                    call,
                    span,
                    ok,
                    move |lower| {
                        let mut args = lower.load_all(&[receiver, period], span);
                        args.push(lower.emit(InstKind::ConstBool(false), IrType::Boolean, span));
                        lower.call_runtime("zirk_rt_period_add_date_value", args, i64ty, span)
                    },
                    "the target day does not exist or is out of range",
                )
            }
            (Base::Date, "at" | "to_datetime") => {
                let time = self.spill_values(&[(arg(0), i64ty)])[0];
                let args = self.load_all(&[receiver, time], span);
                self.call_runtime("zirk_rt_datetime_new", args, i128ty, span)
            }
            (Base::Instant, "utc") => {
                let zone = self.utc_zone(span);
                let zone = (self.spill(zone, text, span), text);
                let args = self.load_all(&[receiver, zone], span);
                self.call_runtime("zirk_rt_zoned_datetime_from_instant", args, text, span)
            }
            (Base::ZonedDateTime, "with_date" | "with_time" | "add" | "subtract") => {
                let (operation, operand_ty) = match member {
                    "with_date" => (0, i64ty),
                    "with_time" => (1, i64ty),
                    "add" => (2, i128ty),
                    _ => (3, i128ty),
                };
                let mut operand = self.lower_expr(arg(0));
                if operand_ty != i128ty {
                    operand = self.convert_numeric(operand, operand_ty, i128ty, span);
                }
                let operand = (self.spill(operand, i128ty, span), i128ty);
                let i32ty = IrType::Int(IntWidth::I32);
                let operation = self.const_int_at(operation, i32ty, span);
                let operation = (self.spill(operation, i32ty, span), i32ty);
                let overlap = self.spill_name_argument(arg(1));
                let gap = self.spill_name_argument(arg(2));
                self.zoned_result(
                    call,
                    span,
                    "zirk_rt_zoned_datetime_change_error_kind",
                    vec![receiver, operation, operand, overlap, gap],
                    "zirk_rt_zoned_datetime_change_value",
                    text,
                )
            }
            (Base::ZonedDateTime, "format") => {
                let pattern = self.spill_values(&[(arg(0), text)])[0];
                let value = self.load_all(&[receiver], span);
                let local =
                    self.call_runtime("zirk_rt_zoned_datetime_local_datetime", value, i128ty, span);
                let pattern = self.load_all(&[pattern], span);
                self.call_runtime(
                    "zirk_rt_datetime_format",
                    vec![local, pattern[0]],
                    text,
                    span,
                )
            }
            (Base::ZonedDateTime, "format_locale") => {
                let mut slots = vec![receiver];
                slots.extend(self.spill_values(&[(arg(0), text), (arg(1), text)]));
                self.probed_result(
                    call,
                    span,
                    "zirk_rt_zoned_datetime_format_locale".to_string(),
                    slots,
                    text,
                    "the locale or style is not supported",
                )
            }
            _ => unreachable!("`is_member` lists every member"),
        }
    }

    /// `candidate` when `candidate <op> current`, otherwise `current`.
    fn pick(
        &mut self,
        candidate: (SlotId, IrType),
        current: (SlotId, IrType),
        op: BinaryOp,
        span: Span,
    ) -> Operand {
        let ty = current.1;
        let args = self.load_all(&[candidate, current], span);
        let condition = self.emit(
            InstKind::Binary {
                op,
                left: args[0],
                right: args[1],
            },
            IrType::Boolean,
            span,
        );
        let result = self.declare_slot("<picked>", ty, span);
        let take = self.new_block();
        let keep = self.new_block();
        let cont = self.new_block();
        self.terminate(Terminator::Branch {
            condition,
            then_block: take,
            else_block: keep,
        });
        for (block, source) in [(take, candidate), (keep, current)] {
            self.current = block;
            let value = self.load_all(&[source], span);
            self.emit_effect(InstKind::Store(result, value[0]), span);
            self.terminate(Terminator::Jump(cont));
        }
        self.current = cont;
        self.emit(InstKind::Load(result), ty, span)
    }

    fn utc_zone(&mut self, span: Span) -> Operand {
        let name = self.const_text("UTC", span);
        self.call_runtime(
            "zirk_rt_timezone_parse_value",
            vec![name],
            IrType::String,
            span,
        )
    }

    /// `TimeZone.UTC` and `Duration.ZERO`.
    pub(super) fn lower_temporal_library_property(
        &mut self,
        expr: &ast::FieldExpr,
        span: Span,
    ) -> Option<Operand> {
        let ast::Expr::Path(base) = &*expr.object else {
            return None;
        };
        if !self.checked.scalar_static_accesses.contains(&expr.span) {
            return None;
        }
        match (base.name.as_str(), expr.name.name.as_str()) {
            ("TimeZone", "UTC") => Some(self.utc_zone(span)),
            ("Duration", "ZERO") => Some(self.const_int_at(0, IrType::Int(IntWidth::I64), span)),
            _ => None,
        }
    }

    /// `d.weekday`: the ISO day number as the `std.time` `Weekday`, whose
    /// variants have no associated data and start at `Monday = 0`.
    pub(super) fn lower_weekday(&mut self, days: Operand, span: Span) -> Operand {
        let i32ty = IrType::Int(IntWidth::I32);
        let number = self.call_runtime("zirk_rt_date_day_of_week", vec![days], i32ty, span);
        let one = self.const_int_at(1, i32ty, span);
        self.emit(
            InstKind::Binary {
                op: BinaryOp::Sub,
                left: number,
                right: one,
            },
            i32ty,
            span,
        )
    }

    /// The statics among these members. `None` for any other static call.
    pub(super) fn lower_temporal_library_static(
        &mut self,
        call: &ast::CallExpr,
        type_name: &str,
        member: &str,
        span: Span,
    ) -> Option<Operand> {
        let i128ty = IrType::Int(IntWidth::I128);
        let text = IrType::String;
        match (type_name, member) {
            ("TimeZone", "system") => Some(self.probed_result(
                call,
                span,
                "zirk_rt_timezone_system".to_string(),
                Vec::new(),
                text,
                "the host has no valid time zone configuration",
            )),
            ("ZonedDateTime", "now") => {
                let zone = self.spill_values(&[(&call.args[0].value, text)])[0];
                let instant = match self.checked.clock_reads.get(&call.span) {
                    Some(&class_id) => {
                        let clock =
                            self.lower_expr_as(&call.args[1].value, IrType::Object(class_id));
                        let clock = self.spill(clock, IrType::Object(class_id), span);
                        self.call_clock_method(class_id, clock, "now", None, i128ty, span)
                    }
                    None => self.call_runtime("zirk_rt_instant_now", Vec::new(), i128ty, span),
                };
                let zone = self.load_all(&[zone], span);
                Some(self.call_runtime(
                    "zirk_rt_zoned_datetime_from_instant",
                    vec![instant, zone[0]],
                    text,
                    span,
                ))
            }
            ("Date", "today")
                if call.args.len() == 1 && !self.checked.clock_reads.contains_key(&call.span) =>
            {
                let zone = self.spill_values(&[(&call.args[0].value, text)])[0];
                let instant = self.call_runtime("zirk_rt_instant_now", Vec::new(), i128ty, span);
                let zone = self.load_all(&[zone], span);
                let local = self.call_runtime(
                    "zirk_rt_timezone_local_datetime",
                    vec![zone[0], instant],
                    i128ty,
                    span,
                );
                Some(self.call_runtime(
                    "zirk_rt_datetime_days",
                    vec![local],
                    IrType::Int(IntWidth::I64),
                    span,
                ))
            }
            ("Date" | "Time" | "DateTime", "parse") if call.args.len() == 2 => {
                let value_ty = if type_name == "DateTime" {
                    i128ty
                } else {
                    IrType::Int(IntWidth::I64)
                };
                let slots =
                    self.spill_values(&[(&call.args[0].value, text), (&call.args[1].value, text)]);
                let kind = type_name.to_ascii_lowercase();
                Some(self.probed_result(
                    call,
                    span,
                    format!("zirk_rt_{kind}_parse_pattern"),
                    slots,
                    value_ty,
                    "the text does not match the pattern",
                ))
            }
            _ => None,
        }
    }

    /// `Period + Period`, `Period - Period`, and `Period * Int` in either
    /// order. Overflow of any component throws `ArithmeticOverflowError`.
    pub(super) fn lower_period_composition(
        &mut self,
        expr: &ast::BinaryExpr,
        left: Operand,
        right: Operand,
        span: Span,
    ) -> Operand {
        let i64ty = IrType::Int(IntWidth::I64);
        let i128ty = IrType::Int(IntWidth::I128);
        let is_period = |ty: Option<Type>| ty.is_some_and(|ty| ty.base == Base::Period);
        if expr.op == ast::BinaryOp::Mul {
            let (period, factor) = if is_period(self.semantic_type(&expr.left)) {
                (left, right)
            } else {
                (right, left)
            };
            let factor_ty = self.type_of_operand(factor);
            let factor = self.convert_numeric(factor, factor_ty, i64ty, span);
            return self.scale_period(period, factor, span);
        }
        let subtract = expr.op == ast::BinaryOp::Sub;
        let slots = [
            (self.spill(left, i128ty, span), i128ty),
            (self.spill(right, i128ty, span), i128ty),
        ];
        let flag = self.emit(InstKind::ConstBool(subtract), IrType::Boolean, span);
        let mut args = self.load_all(&slots, span);
        args.push(flag);
        let ok = self.call_runtime("zirk_rt_period_combine_ok", args, IrType::Boolean, span);
        let overflow = self.native().arithmetic_overflow;
        self.require(ok, overflow, "a Period component is out of range", span);
        let mut args = self.load_all(&slots, span);
        args.push(self.emit(InstKind::ConstBool(subtract), IrType::Boolean, span));
        self.call_runtime("zirk_rt_period_combine_value", args, i128ty, span)
    }

    pub(super) fn scale_period(&mut self, period: Operand, factor: Operand, span: Span) -> Operand {
        let i64ty = IrType::Int(IntWidth::I64);
        let i128ty = IrType::Int(IntWidth::I128);
        let slots = [
            (self.spill(period, i128ty, span), i128ty),
            (self.spill(factor, i64ty, span), i64ty),
        ];
        let args = self.load_all(&slots, span);
        let ok = self.call_runtime("zirk_rt_period_scale_ok", args, IrType::Boolean, span);
        let overflow = self.native().arithmetic_overflow;
        self.require(ok, overflow, "a Period component is out of range", span);
        let args = self.load_all(&slots, span);
        self.call_runtime("zirk_rt_period_scale_value", args, i128ty, span)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_declared_symbol_is_a_known_runtime_extern() {
        for symbol in super::externs() {
            assert!(
                crate::runtime_externs::is_runtime_extern(&symbol.name),
                "`{}` is missing from RUNTIME_EXTERNS",
                symbol.name
            );
        }
    }
}
