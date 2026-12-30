//! `==` and `!=` over values that have content: enum cases with data, tuples,
//! records and nullable members, and collections and ranges. Arrays, lists,
//! deques, queues and stacks compare element by element, sets by membership,
//! maps by mapping and ranges by definition.
//!
//! Each such type gets one function comparing two of its values, so nested and
//! recursive types are compared the same way at any depth and the comparison
//! is an ordinary call for every engine. [`FunctionLowering::emit_equals`] is
//! the one way in. A child module of `lower`, so it reads the lowering state
//! directly.

use super::*;

/// The blocks a comparison leaves through, and the slot that holds its answer.
struct Comparison {
    result: SlotId,
    differs: BlockId,
    done: BlockId,
}

impl FunctionLowering<'_> {
    /// The checked type of an operand that is compared by content, when the
    /// comparison needs more than one instruction.
    pub(super) fn value_equality_type(&self, operand: &ast::Expr) -> Option<Type> {
        let checked = *self.checked.expr_types.get(&operand.span())?;
        let ty = substitute_specialized_type(self.checked, checked, &self.type_substitution);
        let ir = self.ir_type(ty);
        (ir == self.type_of(operand, operand.span()) && self.has_content(ty, ir)).then_some(ty)
    }

    /// Whether `other` can be one of the two values a comparison of `ty`
    /// takes. A union takes a union, or a value one of its members holds; a
    /// literal that tells records apart is compared directly.
    pub(super) fn compares_with(&self, ty: Type, other: &ast::Expr) -> bool {
        let IrType::Union(target) = self.ir_type(ty) else {
            return true;
        };
        let Some(&checked) = self.checked.expr_types.get(&other.span()) else {
            return false;
        };
        let other = substitute_specialized_type(self.checked, checked, &self.type_substitution);
        if matches!(other.base, Base::Union(_)) {
            return true;
        }
        let (_, alternatives) = self.union_alternatives(target);
        let members: Vec<_> = alternatives.iter().map(|a| a.member).collect();
        let first = self.checked.enums.len() - self.checked.unions.len();
        self.member_holding(target - first as u32, &members, other.base)
            .is_some()
    }

    fn has_content(&self, ty: Type, ir: IrType) -> bool {
        match ir {
            IrType::Value(_)
            | IrType::Enum(_)
            | IrType::Nullable(_)
            | IrType::Array(_)
            | IrType::List(_)
            | IrType::Set(_)
            | IrType::Map(_)
            | IrType::Range
            | IrType::Union(_) => true,
            IrType::ObjectAny => matches!(ty.base, Base::Shape(_)),
            _ => false,
        }
    }

    /// The checked type of the elements of a collection, or of the values of
    /// a map, of type `ty`.
    pub(super) fn element_sema_type(&self, ty: Type) -> Option<Type> {
        let element =
            match substitute_specialized_type(self.checked, ty, &self.type_substitution).base {
                Base::Array(id) => self.checked.array_types[id as usize],
                Base::List(id) | Base::Deque(id) | Base::Queue(id) | Base::Stack(id) => {
                    self.checked.list_types[id as usize]
                }
                Base::Set(id) => self.checked.set_types[id as usize],
                Base::Map(id) => self.checked.map_types[id as usize].value,
                _ => return None,
            };
        Some(substitute_specialized_type(
            self.checked,
            element,
            &self.type_substitution,
        ))
    }

    /// Equality of two values of which only the IR type is certain: by content
    /// when their checked type is known to match it.
    pub(super) fn emit_element_equals(
        &mut self,
        (element_ty, element_sema): (IrType, Option<Type>),
        left: Operand,
        right: Operand,
        span: Span,
    ) -> Operand {
        match element_sema {
            Some(ty) if self.ir_type(ty) == element_ty => self.emit_equals(ty, left, right, span),
            _ => self.emit(
                InstKind::Binary {
                    op: BinaryOp::Eq,
                    left,
                    right,
                },
                IrType::Boolean,
                span,
            ),
        }
    }

    pub(super) fn lower_value_equality(
        &mut self,
        expr: &ast::BinaryExpr,
        ty: Type,
        span: Span,
    ) -> Operand {
        let left = self.lower_expr(&expr.left);
        let right = self.lower_expr_as(&expr.right, self.ir_type(ty));
        let result = self.emit_equals(ty, left, right, span);
        if expr.op == ast::BinaryOp::NotEq {
            return self.emit(
                InstKind::Unary {
                    op: UnaryOp::Not,
                    operand: result,
                },
                IrType::Boolean,
                span,
            );
        }
        result
    }

    /// Whether two values of `ty` are equal. A class compares through
    /// `_equals` when it declares it and by identity otherwise.
    pub(super) fn emit_equals(
        &mut self,
        ty: Type,
        left: Operand,
        right: Operand,
        span: Span,
    ) -> Operand {
        let ir = self.ir_type(ty);
        if self.has_content(ty, ir) {
            let callee = self.equality_function(ty, ir, span);
            return self.emit(
                InstKind::Call {
                    callee,
                    args: vec![left, right],
                },
                IrType::Boolean,
                span,
            );
        }
        let op = match ir {
            IrType::Object(id) => {
                if let Some((callee, parameter, slot)) = self.equals_method(id) {
                    let right = match self.ir_type(parameter) {
                        expected @ IrType::Nullable(base) => {
                            self.emit(InstKind::Wrap { base, value: right }, expected, span)
                        }
                        _ => right,
                    };
                    return self.emit_operator_call(
                        callee,
                        slot,
                        left,
                        right,
                        IrType::Boolean,
                        span,
                    );
                }
                BinaryOp::Identical
            }
            IrType::ObjectAny | IrType::Contract(_) | IrType::Callable(_) | IrType::Closure(_) => {
                BinaryOp::Identical
            }
            _ => BinaryOp::Eq,
        };
        self.emit(InstKind::Binary { op, left, right }, IrType::Boolean, span)
    }

    /// The `_equals` of an object layout, the type it takes, and its slot in
    /// the object's table when a subclass overrides it.
    fn equals_method(&self, object: u32) -> Option<(String, Type, Option<u32>)> {
        let class = match self.checked.classes.get(object as usize) {
            Some(_) => object,
            None => {
                let instance = object.checked_sub(self.instance_base)?;
                self.checked.generic_instances.get(instance as usize)?.class
            }
        };
        let method = self.checked.classes[class as usize].method("_equals")?;
        let parameter = method.params.first()?.ty;
        Some((
            class_body_symbol(self.checked, class, method),
            parameter,
            method.overridden.then_some(method.index as u32),
        ))
    }

    /// The symbol of the function comparing two values of `ty`, building it
    /// the first time it is asked for.
    fn equality_function(&mut self, ty: Type, ir: IrType, span: Span) -> String {
        let mut hasher = DefaultHasher::new();
        ty.hash(&mut hasher);
        // Inside a generic body the same type stands for different ones.
        let mut substitution: Vec<(&u32, &Type)> = self.type_substitution.iter().collect();
        substitution.sort_by_key(|(parameter, _)| **parameter);
        substitution.hash(&mut hasher);
        let name = format!("equals${:016x}", hasher.finish());
        // Recorded before building, so a recursive type calls itself.
        let functions = &mut self.module.equality_functions;
        if functions.requested.insert(name.clone()) {
            functions.pending.push(PendingEquality {
                name: name.clone(),
                ty,
                ir,
                substitution: self.type_substitution.clone(),
                span,
            });
        }
        name
    }

    /// The function `pending` asked for, and the lambdas lifted from its body.
    pub(super) fn run_equality(mut self, pending: PendingEquality) -> (Function, Vec<Function>) {
        let PendingEquality {
            name,
            ty,
            ir,
            substitution,
            span,
        } = pending;
        self.return_type = IrType::Boolean;
        self.type_substitution = substitution;
        let entry = self.new_block();
        self.current = entry;
        self.scopes.push(HashMap::new());
        let left = self.declare_slot("<equals.left>", ir, span);
        let right = self.declare_slot("<equals.right>", ir, span);
        self.lower_equality_body(ty, ir, left, right, span);
        self.scopes.pop();
        let function = Function {
            name,
            params: vec![left, right],
            return_type: IrType::Boolean,
            gc_roots: gc_roots(self.module, &self.slots),
            slots: self.slots,
            blocks: self.blocks,
            entry,
            span,
        };
        (function, self.lifted)
    }

    fn lower_equality_body(
        &mut self,
        ty: Type,
        ir: IrType,
        left: SlotId,
        right: SlotId,
        span: Span,
    ) {
        match ir {
            IrType::Nullable(_) => self.equality_of_nullable(ty, ir, left, right, span),
            IrType::Value(id) => {
                let fields = self.module.values[id as usize].fields.clone();
                let Base::Tuple(tuple) = ty.base else {
                    unreachable!("a value layout compared by content is a tuple")
                };
                let types = self.checked.tuple_types[tuple as usize].elements.clone();
                for (index, (field, element)) in fields.iter().zip(types).enumerate() {
                    self.require_equal_fields(
                        element,
                        (left, right, ir),
                        (index as u32, field.ty),
                        span,
                    );
                }
                self.return_boolean(true, span);
            }
            IrType::Enum(id) => self.equality_of_enum(ty, id, left, right, span),
            IrType::Union(_) => self.equality_of_union(left, right, span),
            IrType::ObjectAny => self.equality_of_record(ty, left, right, span),
            IrType::Array(_)
            | IrType::List(_)
            | IrType::Set(_)
            | IrType::Map(_)
            | IrType::Range => {
                let l = self.emit(InstKind::Load(left), ir, span);
                let r = self.emit(InstKind::Load(right), ir, span);
                let equal = self.lower_content_equality(ty, ir, l, r, span);
                self.terminate(Terminator::Return(Some(equal)));
            }
            other => unreachable!("{other:?} is compared by one instruction"),
        }
    }

    fn return_boolean(&mut self, value: bool, span: Span) {
        let value = self.emit(InstKind::ConstBool(value), IrType::Boolean, span);
        self.terminate(Terminator::Return(Some(value)));
    }

    /// Continues when `condition` holds and returns `false` otherwise.
    fn require_member(&mut self, condition: Operand, span: Span) {
        let next = self.new_block();
        let differs = self.new_block();
        self.terminate(Terminator::Branch {
            condition,
            then_block: next,
            else_block: differs,
        });
        self.current = differs;
        self.return_boolean(false, span);
        self.current = next;
    }

    fn require_equal_fields(
        &mut self,
        ty: Type,
        (left, right, object_ty): (SlotId, SlotId, IrType),
        (index, field_ty): (u32, IrType),
        span: Span,
    ) {
        let [l, r] = [left, right].map(|slot| {
            let object = self.emit(InstKind::Load(slot), object_ty, span);
            self.emit(InstKind::LoadField { object, index }, field_ty, span)
        });
        let equal = self.emit_equals(ty, l, r, span);
        self.require_member(equal, span);
    }

    fn equality_of_nullable(
        &mut self,
        ty: Type,
        ir: IrType,
        left: SlotId,
        right: SlotId,
        span: Span,
    ) {
        let [left_absent, right_absent] = [left, right].map(|slot| {
            let value = self.emit(InstKind::Load(slot), ir, span);
            let absent = self.emit(InstKind::IsNull(value), IrType::Boolean, span);
            self.spill(absent, IrType::Boolean, span)
        });
        let condition = self.emit(InstKind::Load(left_absent), IrType::Boolean, span);
        let absent = self.new_block();
        let present = self.new_block();
        self.terminate(Terminator::Branch {
            condition,
            then_block: absent,
            else_block: present,
        });
        self.current = absent;
        let result = self.emit(InstKind::Load(right_absent), IrType::Boolean, span);
        self.terminate(Terminator::Return(Some(result)));

        self.current = present;
        let condition = self.emit(InstKind::Load(right_absent), IrType::Boolean, span);
        let condition = self.emit(
            InstKind::Unary {
                op: UnaryOp::Not,
                operand: condition,
            },
            IrType::Boolean,
            span,
        );
        self.require_member(condition, span);
        let inner = ir.unwrapped();
        let [l, r] = [left, right].map(|slot| {
            let value = self.emit(InstKind::Load(slot), ir, span);
            self.emit(InstKind::Unwrap(value), inner, span)
        });
        let equal = self.emit_equals(ty.without_null(), l, r, span);
        self.terminate(Terminator::Return(Some(equal)));
    }

    fn equality_of_enum(&mut self, ty: Type, id: u32, left: SlotId, right: SlotId, span: Span) {
        let (enum_id, arguments) = match ty.base {
            Base::Enum(enum_id) => (enum_id, Vec::new()),
            Base::EnumInstance(instance) => {
                let instance = &self.checked.enum_instances[instance as usize];
                (instance.enum_id, instance.args.clone())
            }
            _ => unreachable!("an enum layout compared by content is an enum"),
        };
        let item = &self.checked.enums[enum_id as usize];
        let substitution: HashMap<u32, Type> =
            item.type_params.iter().copied().zip(arguments).collect();
        let variant_types: Vec<Vec<Type>> = item
            .variants
            .iter()
            .map(|variant| {
                variant
                    .associated
                    .iter()
                    .map(|field| substitute_specialized_type(self.checked, field.ty, &substitution))
                    .collect()
            })
            .collect();

        let object_ty = IrType::Enum(id);
        let tag_ty = IrType::Int(IntWidth::I32);
        let [left_tag, right_tag] = [left, right].map(|slot| {
            let value = self.emit(InstKind::Load(slot), object_ty, span);
            let tag = self.emit(InstKind::Discriminant(value), tag_ty, span);
            self.spill(tag, tag_ty, span)
        });
        let l = self.emit(InstKind::Load(left_tag), tag_ty, span);
        let r = self.emit(InstKind::Load(right_tag), tag_ty, span);
        let same = self.emit(
            InstKind::Binary {
                op: BinaryOp::Eq,
                left: l,
                right: r,
            },
            IrType::Boolean,
            span,
        );
        self.require_member(same, span);

        let layout = self.module.enums[id as usize].clone();
        for (tag, types) in variant_types.into_iter().enumerate() {
            if types.is_empty() {
                continue;
            }
            let found = self.emit(InstKind::Load(left_tag), tag_ty, span);
            let expected = self.emit(InstKind::ConstInt(tag as i128), tag_ty, span);
            let matches = self.emit(
                InstKind::Binary {
                    op: BinaryOp::Eq,
                    left: found,
                    right: expected,
                },
                IrType::Boolean,
                span,
            );
            let fields = self.new_block();
            let next = self.new_block();
            self.terminate(Terminator::Branch {
                condition: matches,
                then_block: fields,
                else_block: next,
            });
            self.current = fields;
            for (&index, element) in layout.variants[tag].iter().zip(types) {
                let field_ty = layout.fields[index as usize].ty;
                self.require_equal_fields(
                    element,
                    (left, right, object_ty),
                    (index, field_ty),
                    span,
                );
            }
            self.return_boolean(true, span);
            self.current = next;
        }
        self.return_boolean(true, span);
    }

    /// Unions are equal when they hold the same member and its values are.
    fn equality_of_union(&mut self, left: SlotId, right: SlotId, span: Span) {
        let union_ty = self.slot_type(left);
        let tag_ty = IrType::Int(IntWidth::U32);
        let [left_tag, right_tag] = [left, right].map(|slot| {
            let value = self.emit(InstKind::Load(slot), union_ty, span);
            let tag = self.emit(InstKind::UnionTag(value), tag_ty, span);
            self.spill(tag, tag_ty, span)
        });
        let l = self.emit(InstKind::Load(left_tag), tag_ty, span);
        let r = self.emit(InstKind::Load(right_tag), tag_ty, span);
        let same = self.emit(
            InstKind::Binary {
                op: BinaryOp::Eq,
                left: l,
                right: r,
            },
            IrType::Boolean,
            span,
        );
        self.require_member(same, span);

        self.for_each_alternative(left, span, |this, index, alternative, payload| {
            let payload_ty = alternative.payload;
            let held = this.spill(payload, payload_ty, span);
            let union_id = this
                .union_id_for_ir_type(union_ty)
                .expect("a union value has a layout");
            let value = this.emit(InstKind::Load(right), union_ty, span);
            let other = this.emit(
                InstKind::UnionProject {
                    value,
                    union_id,
                    alternative: index as u32,
                },
                payload_ty,
                span,
            );
            let payload = this.emit(InstKind::Load(held), payload_ty, span);
            let ty = Type::of(union_member_storage_base(alternative.member, this.checked));
            let equal = this.emit_equals(ty, payload, other, span);
            this.terminate(Terminator::Return(Some(equal)));
        });
        self.terminate(Terminator::Unreachable);
    }

    /// Records are compared by the properties their type declares.
    fn equality_of_record(&mut self, ty: Type, left: SlotId, right: SlotId, span: Span) {
        let Base::Shape(shape) = ty.base else {
            unreachable!("an object compared by content has a record type")
        };
        let properties = self.checked.structural_types[shape as usize]
            .properties
            .clone();
        for property in &properties {
            let [l, r] = [left, right].map(|slot| {
                let key = self.const_string(&property.name, span);
                let object = self.emit(InstKind::Load(slot), IrType::ObjectAny, span);
                let value =
                    self.lower_shape_property_get(object, key, property, &property.name, span);
                let value_ty = self.type_of_operand(value);
                self.spill(value, value_ty, span)
            });
            let element = if property.optional {
                property.ty.as_nullable()
            } else {
                property.ty
            };
            let [l, r] = [l, r].map(|slot| {
                let value_ty = self.slot_type(slot);
                self.emit(InstKind::Load(slot), value_ty, span)
            });
            let equal = self.emit_equals(element, l, r, span);
            self.require_member(equal, span);
        }
        self.return_boolean(true, span);
    }

    fn lower_content_equality(
        &mut self,
        sema: Type,
        ty: IrType,
        left: Operand,
        right: Operand,
        span: Span,
    ) -> Operand {
        let element_sema = self.element_sema_type(sema);
        let element_sema = || element_sema.expect("a collection has an element type");
        let left = self.spill(left, ty, span);
        let right = self.spill(right, ty, span);
        let comparison = Comparison {
            result: self.declare_slot("<contenteq>", IrType::Boolean, span),
            differs: self.new_block(),
            done: self.new_block(),
        };
        match ty {
            IrType::Range => self.compare_ranges(&comparison, left, right, span),
            IrType::Array(_) | IrType::List(_) => {
                self.compare_sequences(&comparison, ty, element_sema(), left, right, span)
            }
            IrType::Set(id) => {
                let element = self.module.set_types[id as usize];
                self.compare_keys(&comparison, ty, (element, None), left, right, span)
            }
            IrType::Map(id) => {
                let (key, value) = self.module.map_types[id as usize];
                let value = Some((value, element_sema()));
                self.compare_keys(&comparison, ty, (key, value), left, right, span)
            }
            _ => unreachable!("guarded by `has_content_equality`"),
        }
        self.answer(&comparison, true, span);
        self.current = comparison.differs;
        self.answer(&comparison, false, span);
        self.current = comparison.done;
        self.emit(InstKind::Load(comparison.result), IrType::Boolean, span)
    }

    fn answer(&mut self, comparison: &Comparison, equal: bool, span: Span) {
        let value = self.emit(InstKind::ConstBool(equal), IrType::Boolean, span);
        self.emit_effect(InstKind::Store(comparison.result, value), span);
        self.terminate(Terminator::Jump(comparison.done));
    }

    /// Goes on only when `condition` holds; otherwise the values differ.
    fn require_equal(&mut self, comparison: &Comparison, condition: Operand) {
        let next = self.new_block();
        self.terminate(Terminator::Branch {
            condition,
            then_block: next,
            else_block: comparison.differs,
        });
        self.current = next;
    }

    fn require_same(&mut self, comparison: &Comparison, left: Operand, right: Operand, span: Span) {
        let same = self.emit(
            InstKind::Binary {
                op: BinaryOp::Eq,
                left,
                right,
            },
            IrType::Boolean,
            span,
        );
        self.require_equal(comparison, same);
    }

    fn compare_ranges(&mut self, comparison: &Comparison, left: SlotId, right: SlotId, span: Span) {
        for part in [
            "zirk_range_start",
            "zirk_range_end",
            "zirk_range_step",
            "zirk_range_inclusive",
        ] {
            let parts = [left, right].map(|slot| {
                let range = self.emit(InstKind::Load(slot), IrType::Range, span);
                self.emit(
                    InstKind::Call {
                        callee: part.to_string(),
                        args: vec![range],
                    },
                    IrType::Int(IntWidth::I64),
                    span,
                )
            });
            self.require_same(comparison, parts[0], parts[1], span);
        }
    }

    /// Both sides start with one size, which is returned in a slot.
    fn require_same_length(
        &mut self,
        comparison: &Comparison,
        ty: IrType,
        left: SlotId,
        right: SlotId,
        span: Span,
    ) -> SlotId {
        let lengths = [left, right].map(|slot| {
            let value = self.emit(InstKind::Load(slot), ty, span);
            self.collection_length(ty, value, span)
        });
        let count = self.declare_slot("<contenteq.count>", IrType::Int(IntWidth::U64), span);
        self.emit_effect(InstKind::Store(count, lengths[0]), span);
        self.require_same(comparison, lengths[0], lengths[1], span);
        count
    }

    fn collection_length(&mut self, ty: IrType, value: Operand, span: Span) -> Operand {
        let kind = match ty {
            IrType::Array(_) => InstKind::ArrayLength(value),
            IrType::Set(_) => InstKind::SetLength(value),
            IrType::Map(_) => InstKind::MapLength(value),
            _ => InstKind::ListLength(value),
        };
        self.emit(kind, IrType::Int(IntWidth::U64), span)
    }

    /// Runs `body` for the positions below `count`. A comparison may run user
    /// code (`_equals`), so every turn, and the end of the loop, first
    /// requires both operands to still have their starting size: operands
    /// that change size while they are compared are different.
    fn each_index(
        &mut self,
        comparison: &Comparison,
        ty: IrType,
        operands: [SlotId; 2],
        count: SlotId,
        span: Span,
        mut body: impl FnMut(&mut Self, SlotId),
    ) {
        let u64_ty = IrType::Int(IntWidth::U64);
        let index = self.declare_slot("<contenteq.index>", u64_ty, span);
        let zero = self.const_int_at(0, u64_ty, span);
        self.emit_effect(InstKind::Store(index, zero), span);
        let header = self.new_block();
        let inside = self.new_block();
        let after = self.new_block();
        self.terminate(Terminator::Jump(header));

        self.current = header;
        for slot in operands {
            let operand = self.emit(InstKind::Load(slot), ty, span);
            let length = self.collection_length(ty, operand, span);
            let expected = self.emit(InstKind::Load(count), u64_ty, span);
            self.require_same(comparison, length, expected, span);
        }
        let position = self.emit(InstKind::Load(index), u64_ty, span);
        let length = self.emit(InstKind::Load(count), u64_ty, span);
        let more = self.emit(
            InstKind::Binary {
                op: BinaryOp::Lt,
                left: position,
                right: length,
            },
            IrType::Boolean,
            span,
        );
        self.terminate(Terminator::Branch {
            condition: more,
            then_block: inside,
            else_block: after,
        });

        self.current = inside;
        body(self, index);
        let position = self.emit(InstKind::Load(index), u64_ty, span);
        let one = self.const_int_at(1, u64_ty, span);
        let next = self.emit(
            InstKind::Binary {
                op: BinaryOp::Add,
                left: position,
                right: one,
            },
            u64_ty,
            span,
        );
        self.emit_effect(InstKind::Store(index, next), span);
        self.terminate(Terminator::Jump(header));
        self.current = after;
    }

    fn element_at(
        &mut self,
        ty: IrType,
        element: IrType,
        slot: SlotId,
        index: SlotId,
        span: Span,
    ) -> Operand {
        let receiver = self.emit(InstKind::Load(slot), ty, span);
        let index = self.emit(InstKind::Load(index), IrType::Int(IntWidth::U64), span);
        self.emit(InstKind::ArrayListLoad { receiver, index }, element, span)
    }

    fn compare_sequences(
        &mut self,
        comparison: &Comparison,
        ty: IrType,
        element_sema: Type,
        left: SlotId,
        right: SlotId,
        span: Span,
    ) {
        let element = self.array_list_element_type(ty);
        let count = self.require_same_length(comparison, ty, left, right, span);
        self.each_index(comparison, ty, [left, right], count, span, |this, index| {
            let a = this.element_at(ty, element, left, index, span);
            let b = this.element_at(ty, element, right, index, span);
            let same = this.emit_equals(element_sema, a, b, span);
            this.require_equal(comparison, same);
        });
    }

    /// Sets and maps: the same size, every key of the left one in the right
    /// one and, for a map, equal values under it.
    fn compare_keys(
        &mut self,
        comparison: &Comparison,
        ty: IrType,
        (key, value): (IrType, Option<(IrType, Type)>),
        left: SlotId,
        right: SlotId,
        span: Span,
    ) {
        let count = self.require_same_length(comparison, ty, left, right, span);
        let keys_ty = IrType::Array(self.array_id_for(key));
        let source = self.emit(InstKind::Load(left), ty, span);
        let keys = if value.is_some() {
            InstKind::MapKeys(source)
        } else {
            InstKind::SetValues(source)
        };
        let keys = self.emit(keys, keys_ty, span);
        let keys = self.spill(keys, keys_ty, span);
        self.each_index(comparison, ty, [left, right], count, span, |this, index| {
            // An earlier comparison may have removed the key from either side.
            for slot in [left, right] {
                let found = this.element_at(keys_ty, key, keys, index, span);
                let receiver = this.emit(InstKind::Load(slot), ty, span);
                let contains = match value {
                    Some(_) => InstKind::MapContainsKey {
                        receiver,
                        key: found,
                    },
                    None => InstKind::SetContains {
                        receiver,
                        value: found,
                    },
                };
                let contains = this.emit(contains, IrType::Boolean, span);
                this.require_equal(comparison, contains);
            }
            let Some((value, value_sema)) = value else {
                return;
            };
            let values = [left, right].map(|slot| {
                let found = this.element_at(keys_ty, key, keys, index, span);
                let receiver = this.emit(InstKind::Load(slot), ty, span);
                this.emit(
                    InstKind::MapGet {
                        receiver,
                        key: found,
                    },
                    value,
                    span,
                )
            });
            let same = this.emit_equals(value_sema, values[0], values[1], span);
            this.require_equal(comparison, same);
        });
    }
}
