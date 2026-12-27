//! Union values: widening one into a union that holds its members, and
//! reading the member a value holds. A child module of `lower`, so it reads
//! the lowering state directly.

use super::*;

/// One alternative of a union's layout.
pub(super) struct Alternative {
    /// The checked type of the member.
    pub(super) member: Base,
    /// The type its payload is stored as.
    pub(super) payload: IrType,
}

impl FunctionLowering<'_> {
    /// The layout of the union stored as `representation`, and its
    /// alternatives in tag order.
    pub(super) fn union_alternatives(&self, representation: u32) -> (u32, Vec<Alternative>) {
        let (union_id, layout) = self
            .module
            .union_type_for_representation(representation)
            .expect("a union value has a layout");
        let first = self.checked.enums.len() - self.checked.unions.len();
        let members = &self.checked.unions[representation as usize - first];
        let alternatives = layout
            .canonical_alternatives
            .iter()
            .zip(&layout.alternatives)
            .map(|(key, &payload)| Alternative {
                member: *members
                    .iter()
                    .find(|member| union_member_canonical_key(**member, self.checked) == *key)
                    .expect("every alternative is a checked member"),
                payload,
            })
            .collect();
        (union_id, alternatives)
    }

    /// Runs `arm` once per alternative of the union in `slot`, with the
    /// payload of that alternative. Each arm must leave its block by itself or
    /// fall through to the returned join.
    pub(super) fn for_each_alternative(
        &mut self,
        slot: SlotId,
        span: Span,
        mut arm: impl FnMut(&mut Self, usize, &Alternative, Operand),
    ) {
        let union_ty = self.slot_type(slot);
        let IrType::Union(representation) = union_ty else {
            unreachable!("only a union value is dispatched by its member")
        };
        let (union_id, alternatives) = self.union_alternatives(representation);
        let join = self.new_block();
        let targets: Vec<_> = alternatives.iter().map(|_| self.new_block()).collect();
        let value = self.emit(InstKind::Load(slot), union_ty, span);
        self.terminate(Terminator::UnionDispatch {
            value,
            union_id,
            targets: targets.clone(),
        });
        for (index, (block, alternative)) in targets.into_iter().zip(&alternatives).enumerate() {
            self.current = block;
            let value = self.emit(InstKind::Load(slot), union_ty, span);
            let payload = self.emit(
                InstKind::UnionProject {
                    value,
                    union_id,
                    alternative: index as u32,
                },
                alternative.payload,
                span,
            );
            arm(self, index, alternative, payload);
            if !self.is_terminated(self.current) {
                self.terminate(Terminator::Jump(join));
            }
        }
        self.current = join;
    }

    /// The member of `members` that holds a value of type `source`.
    fn member_holding(&self, members: &[Base], source: Base) -> Option<Base> {
        let storage = union_member_storage_base(source, self.checked);
        let numeric = |base| matches!(base, Base::Int(_) | Base::Float(_) | Base::Decimal);
        members
            .iter()
            .find(|&&member| member == source)
            .or_else(|| members.iter().find(|&&member| member == storage))
            .or_else(|| {
                members.iter().find(|&&member| {
                    numeric(member)
                        && numeric(storage)
                        && Type::of(member).accepts(Type::of(storage))
                })
            })
            // A variant written on its own has the enum's declared type.
            .or_else(|| {
                members.iter().find(|&&member| match (member, source) {
                    (Base::EnumInstance(instance), Base::Enum(item)) => {
                        self.checked.enum_instances[instance as usize].enum_id == item
                    }
                    _ => false,
                })
            })
            // A subclass or an implementation: the checker proved that some
            // reference member accepts it.
            .or_else(|| {
                let mut class = match source {
                    Base::Class(id) => Some(id),
                    _ => None,
                };
                while let Some(id) = class {
                    if let Some(member) = members.iter().find(|&&m| m == Base::Class(id)) {
                        return Some(member);
                    }
                    class = self.checked.classes[id as usize].base;
                }
                members.iter().find(|&&member| {
                    matches!(
                        member,
                        Base::Contract(_) | Base::ContractInstance(_) | Base::Intersection(_)
                    )
                })
            })
            .copied()
    }

    /// `value` as the alternative of `target` that holds `source`.
    fn inject_into_union(
        &mut self,
        value: Operand,
        source: Base,
        target: u32,
        span: Span,
    ) -> Option<Operand> {
        let (union_id, alternatives) = self.union_alternatives(target);
        let members: Vec<_> = alternatives.iter().map(|a| a.member).collect();
        let member = self.member_holding(&members, source)?;
        let alternative = members.iter().position(|&m| m == member)?;
        let expected = alternatives[alternative].payload;
        let actual = self.type_of_operand(value);
        let payload = if actual == expected {
            value
        } else if is_reference(actual) && is_reference(expected) {
            self.emit(InstKind::Retype(value), expected, span)
        } else {
            self.convert_numeric(value, actual, expected, span)
        };
        Some(self.emit(
            InstKind::UnionInject {
                union_id,
                alternative: alternative as u32,
                payload,
            },
            IrType::Union(target),
            span,
        ))
    }

    /// `value`, of checked type `actual`, as a value of the union or nullable
    /// union `expected`.
    pub(super) fn widen_into_union(
        &mut self,
        value: Operand,
        actual: Type,
        expected: IrType,
        span: Span,
    ) -> Operand {
        let value_ty = self.type_of_operand(value);
        if value_ty == expected {
            return value;
        }
        let IrType::Union(target) = expected.unwrapped() else {
            unreachable!("only a union widens here")
        };

        if let IrType::Nullable(inner) = value_ty {
            if !matches!(expected, IrType::Nullable(_)) {
                // Flow analysis proved the value present.
                let present = self.emit(InstKind::Unwrap(value), inner.inner(), span);
                return self.widen_into_union(present, actual.without_null(), expected, span);
            }
            let slot = self.spill(value, value_ty, span);
            let result = self.declare_slot("<widened>", expected, span);
            let held = self.emit(InstKind::Load(slot), value_ty, span);
            let absent = self.emit(InstKind::IsNull(held), IrType::Boolean, span);
            let empty = self.new_block();
            let full = self.new_block();
            let join = self.new_block();
            self.terminate(Terminator::Branch {
                condition: absent,
                then_block: empty,
                else_block: full,
            });
            self.current = empty;
            let IrType::Nullable(base) = expected else {
                unreachable!("checked above")
            };
            let null = self.emit(InstKind::NullValue(base), expected, span);
            self.emit_effect(InstKind::Store(result, null), span);
            self.terminate(Terminator::Jump(join));
            self.current = full;
            let held = self.emit(InstKind::Load(slot), value_ty, span);
            let present = self.emit(InstKind::Unwrap(held), inner.inner(), span);
            let widened = self.widen_into_union(present, actual.without_null(), expected, span);
            self.emit_effect(InstKind::Store(result, widened), span);
            self.terminate(Terminator::Jump(join));
            self.current = join;
            return self.emit(InstKind::Load(result), expected, span);
        }

        let union_ty = IrType::Union(target);
        let widened = match value_ty {
            IrType::Union(source) if source == target => value,
            IrType::Union(_) => {
                let slot = self.spill(value, value_ty, span);
                let result = self.declare_slot("<widened>", union_ty, span);
                self.for_each_alternative(slot, span, |this, _, alternative, payload| {
                    match this.inject_into_union(payload, alternative.member, target, span) {
                        Some(widened) => {
                            this.emit_effect(InstKind::Store(result, widened), span);
                        }
                        // Flow analysis proved this member cannot be held.
                        None => this.terminate(Terminator::Unreachable),
                    }
                });
                self.emit(InstKind::Load(result), union_ty, span)
            }
            _ => self
                .inject_into_union(value, actual.without_null().base, target, span)
                .expect("the checker admits only members of the union"),
        };
        match expected {
            IrType::Nullable(base) => self.emit(
                InstKind::Wrap {
                    base,
                    value: widened,
                },
                expected,
                span,
            ),
            _ => widened,
        }
    }

    /// The text of the member a union value holds.
    pub(super) fn lower_union_to_string(&mut self, operand: Operand, span: Span) -> Operand {
        let union_ty = self.type_of_operand(operand);
        let slot = self.spill(operand, union_ty, span);
        let result = self.declare_slot("<union.text>", IrType::String, span);
        self.for_each_alternative(slot, span, |this, _, alternative, payload| {
            let ty = Type::of(union_member_storage_base(alternative.member, this.checked));
            let text = this.lower_to_string_of(payload, ty, span);
            this.emit_effect(InstKind::Store(result, text), span);
        });
        self.emit(InstKind::Load(result), IrType::String, span)
    }
}
