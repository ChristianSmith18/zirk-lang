//! `==` and `!=` over values that have members: enum cases with data, tuples,
//! records and their nullable members. Collections compare their elements
//! through [`FunctionLowering::emit_equals`].
//!
//! Each such type gets one function comparing two of its values, so nested and
//! recursive types are compared the same way at any depth and the comparison
//! is an ordinary call for every engine.

use super::*;

impl FunctionLowering<'_> {
    /// The checked type of an operand that is compared by content, when the
    /// comparison needs more than one instruction.
    pub(super) fn value_equality_type(&self, operand: &ast::Expr) -> Option<Type> {
        let checked = *self.checked.expr_types.get(&operand.span())?;
        let ty = substitute_specialized_type(self.checked, checked, &self.type_substitution);
        let ir = self.ir_type(ty);
        (ir == self.type_of(operand, operand.span()) && self.has_member_equality(ty, ir))
            .then_some(ty)
    }

    fn has_member_equality(&self, ty: Type, ir: IrType) -> bool {
        match ir {
            IrType::Value(_) | IrType::Enum(_) | IrType::Nullable(_) => true,
            IrType::ObjectAny => matches!(ty.base, Base::Shape(_)),
            _ => false,
        }
    }

    /// The checked element type of an array or list of type `ty`.
    pub(super) fn sequence_element_type(&self, ty: Type) -> Option<Type> {
        let element =
            match substitute_specialized_type(self.checked, ty, &self.type_substitution).base {
                Base::Array(id) => self.checked.array_types[id as usize],
                Base::List(id) => self.checked.list_types[id as usize],
                _ => return None,
            };
        Some(substitute_specialized_type(
            self.checked,
            element,
            &self.type_substitution,
        ))
    }

    /// Equality of two stored elements, the one `contains`, `remove` and `==`
    /// share.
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
        // Held whatever the right operand is: the comparison consumes both.
        let held = self.lower_and_hold(&expr.left, true);
        let right = self.lower_expr(&expr.right);
        let left = self.reload(held, expr.left.span());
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
        if self.has_member_equality(ty, ir) {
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
                if let Some((callee, parameter)) = self.equals_method(id) {
                    let right = match self.ir_type(parameter) {
                        expected @ IrType::Nullable(base) => {
                            self.emit(InstKind::Wrap { base, value: right }, expected, span)
                        }
                        _ => right,
                    };
                    return self.emit(
                        InstKind::Call {
                            callee,
                            args: vec![left, right],
                        },
                        IrType::Boolean,
                        span,
                    );
                }
                BinaryOp::Identical
            }
            IrType::ObjectAny
            | IrType::Contract(_)
            | IrType::Callable(_)
            | IrType::Closure(_)
            | IrType::Array(_)
            | IrType::List(_)
            | IrType::Map(_)
            | IrType::Set(_) => BinaryOp::Identical,
            _ => BinaryOp::Eq,
        };
        self.emit(InstKind::Binary { op, left, right }, IrType::Boolean, span)
    }

    /// The `_equals` of an object layout and the type it takes.
    fn equals_method(&self, object: u32) -> Option<(String, Type)> {
        let class = match self.checked.classes.get(object as usize) {
            Some(_) => object,
            None => {
                let instance = object.checked_sub(self.instance_base)?;
                self.checked.generic_instances.get(instance as usize)?.class
            }
        };
        let method = self.checked.classes[class as usize].method("_equals")?;
        let parameter = method.params.first()?.ty;
        Some((class_body_symbol(self.checked, class, method), parameter))
    }

    /// The symbol of the function comparing two values of `ty`, building it
    /// the first time it is asked for.
    fn equality_function(&mut self, ty: Type, ir: IrType, span: Span) -> String {
        let mut hasher = DefaultHasher::new();
        ty.hash(&mut hasher);
        let name = format!("equals${:016x}", hasher.finish());
        // Recorded before building, so a recursive type calls itself.
        if !self.module.equality_functions.insert(name.clone()) {
            return name;
        }
        let mut inner = FunctionLowering::new(
            self.module,
            self.checked,
            self.declarations,
            self.instance_base,
            self.enum_instance_base,
        );
        inner.return_type = IrType::Boolean;
        let entry = inner.new_block();
        inner.current = entry;
        inner.scopes.push(HashMap::new());
        let left = inner.declare_slot("<equals.left>", ir, span);
        let right = inner.declare_slot("<equals.right>", ir, span);
        inner.lower_equality_body(ty, ir, left, right, span);
        inner.scopes.pop();
        let nested = std::mem::take(&mut inner.lifted);
        let function = Function {
            name: name.clone(),
            params: vec![left, right],
            return_type: IrType::Boolean,
            gc_roots: gc_roots_of(inner.module, &inner.slots),
            slots: inner.slots,
            blocks: inner.blocks,
            entry,
            span,
        };
        self.lifted.extend(nested);
        self.lifted.push(function);
        name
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
            IrType::ObjectAny => self.equality_of_record(ty, left, right, span),
            other => unreachable!("{other:?} is compared by one instruction"),
        }
    }

    fn return_boolean(&mut self, value: bool, span: Span) {
        let value = self.emit(InstKind::ConstBool(value), IrType::Boolean, span);
        self.terminate(Terminator::Return(Some(value)));
    }

    /// Continues when `condition` holds and returns `false` otherwise.
    fn require(&mut self, condition: Operand, span: Span) {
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
        self.require(equal, span);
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
        self.require(condition, span);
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
        self.require(same, span);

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
            self.require(equal, span);
        }
        self.return_boolean(true, span);
    }
}
