//! Content equality of collections and ranges: `==` compares arrays, lists,
//! deques, queues and stacks element by element, sets by membership, maps by
//! mapping and ranges by definition. A child module of `lower`, so it reads
//! the lowering state directly.

use super::*;

/// The blocks a comparison leaves through, and the slot that holds its answer.
struct Comparison {
    result: SlotId,
    differs: BlockId,
    done: BlockId,
}

impl FunctionLowering<'_> {
    /// Whether two values of `ty` compare through [`Self::lower_content_equality`].
    pub(super) fn has_content_equality(ty: IrType) -> bool {
        matches!(
            ty,
            IrType::Array(_) | IrType::List(_) | IrType::Set(_) | IrType::Map(_) | IrType::Range
        )
    }

    pub(super) fn lower_content_equality(
        &mut self,
        ty: IrType,
        left: Operand,
        right: Operand,
        span: Span,
    ) -> Operand {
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
                self.compare_sequences(&comparison, ty, left, right, span)
            }
            IrType::Set(id) => {
                let element = self.module.set_types[id as usize];
                self.compare_keys(&comparison, ty, (element, None), left, right, span)
            }
            IrType::Map(id) => {
                let (key, value) = self.module.map_types[id as usize];
                self.compare_keys(&comparison, ty, (key, Some(value)), left, right, span)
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
        left: SlotId,
        right: SlotId,
        span: Span,
    ) {
        let element = self.array_list_element_type(ty);
        let count = self.require_same_length(comparison, ty, left, right, span);
        self.each_index(comparison, ty, [left, right], count, span, |this, index| {
            let a = this.element_at(ty, element, left, index, span);
            let b = this.element_at(ty, element, right, index, span);
            let same = this.lower_tuple_field_equality(element, a, b, span);
            this.require_equal(comparison, same);
        });
    }

    /// Sets and maps: the same size, every key of the left one in the right
    /// one and, for a map, equal values under it.
    fn compare_keys(
        &mut self,
        comparison: &Comparison,
        ty: IrType,
        (key, value): (IrType, Option<IrType>),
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
            let Some(value) = value else { return };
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
            let same = this.lower_tuple_field_equality(value, values[0], values[1], span);
            this.require_equal(comparison, same);
        });
    }

    /// Absent equals absent; two present values compare by their own rule.
    pub(super) fn lower_nullable_equality(
        &mut self,
        ty: IrType,
        left: Operand,
        right: Operand,
        span: Span,
    ) -> Operand {
        let left = self.spill(left, ty, span);
        let right = self.spill(right, ty, span);
        let comparison = Comparison {
            result: self.declare_slot("<nullableeq>", IrType::Boolean, span),
            differs: self.new_block(),
            done: self.new_block(),
        };
        let absent = [left, right].map(|slot| {
            let value = self.emit(InstKind::Load(slot), ty, span);
            let absent = self.emit(InstKind::IsNull(value), IrType::Boolean, span);
            self.spill(absent, IrType::Boolean, span)
        });
        let flags = absent.map(|slot| self.emit(InstKind::Load(slot), IrType::Boolean, span));
        self.require_same(&comparison, flags[0], flags[1], span);
        let present = self.new_block();
        let both_absent = self.new_block();
        let flag = self.emit(InstKind::Load(absent[0]), IrType::Boolean, span);
        self.terminate(Terminator::Branch {
            condition: flag,
            then_block: both_absent,
            else_block: present,
        });
        self.current = both_absent;
        self.answer(&comparison, true, span);

        self.current = present;
        let inner = ty.unwrapped();
        let values = [left, right].map(|slot| {
            let value = self.emit(InstKind::Load(slot), ty, span);
            self.emit(InstKind::Unwrap(value), inner, span)
        });
        let same = self.lower_tuple_field_equality(inner, values[0], values[1], span);
        self.require_equal(&comparison, same);
        self.answer(&comparison, true, span);
        self.current = comparison.differs;
        self.answer(&comparison, false, span);
        self.current = comparison.done;
        self.emit(InstKind::Load(comparison.result), IrType::Boolean, span)
    }
}
