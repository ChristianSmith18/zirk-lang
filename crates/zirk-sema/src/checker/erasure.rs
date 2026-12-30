//! A position declared with a `Fn` type holds closures that capture different
//! things. What the checker answers about such a value no longer comes from one
//! closure's captures, so only a closure whose captures change none of those
//! answers may go into it.

use super::*;

impl Checker<'_> {
    /// Whether the closure that owns `fn_type` may be held as any closure of
    /// its signature: every capture can be cloned, and none is a borrowed view.
    pub(super) fn may_share_position(&mut self, fn_type: u32) -> bool {
        let Some(captures) = self
            .lambdas
            .values()
            .find(|info| info.fn_type == fn_type && !info.captures.is_empty())
            .map(|info| info.captures.clone())
        else {
            return true;
        };
        captures.iter().all(|capture| {
            capture.ty.borrowed_scope().is_none() && self.is_clone_type(capture.ty, &mut Vec::new())
        })
    }

    /// The type of a position that may later hold another closure than the
    /// one `ty` comes from. Any other type, and a closure that has to keep its
    /// own, is returned as it is.
    pub(super) fn shared_position_type(&mut self, ty: Type) -> Type {
        let Base::Function(id) = ty.base else {
            return ty;
        };
        if self.holds_any_closure(ty) || !self.may_share_position(id) {
            return ty;
        }
        let shape = self.fn_types[id as usize].clone();
        ty.with_base(Base::Function(self.intern_fn_type(shape)))
    }

    /// The function type that two values share when they differ only in what
    /// they capture.
    pub(super) fn shared_closure_type(&mut self, left: Type, right: Type) -> Option<Type> {
        let (Base::Function(first), Base::Function(second)) = (left.base, right.base) else {
            return None;
        };
        if left.nullable != right.nullable
            || !self.clashes_over_captures(left, right)
            || !self.fn_shapes_compatible(first, second)
            || !self.fn_shapes_compatible(second, first)
            || !self.may_share_position(first)
            || !self.may_share_position(second)
        {
            return None;
        }
        let shape = self.fn_types[first as usize].clone();
        Some(left.with_base(Base::Function(self.intern_fn_type(shape))))
    }

    pub(super) fn report_unshareable_closure(&mut self, span: Span) {
        self.error(
            codes::AMBIGUOUS_CAPTURING_CALLABLE,
            span,
            "this position cannot hold this closure",
            "it captures a value that cannot be cloned, or a borrowed view, so it keeps a type of its own",
            Some("write the closure where it is used, or capture a value that can be cloned".into()),
        );
    }

    pub(super) fn report_optional_callable(&mut self, span: Span) {
        self.error(
            codes::TYPE_MISMATCH,
            span,
            "a function type cannot be optional yet",
            "a `Fn` value that may be absent has no representation",
            Some("keep a function that does nothing in its place, or hold it in a class".into()),
        );
    }

    /// Whether putting `actual` where `expected` is would leave the position
    /// answering for one closure's captures while it holds another's, or hold
    /// a closure that has to keep its own type.
    pub(super) fn mixes_unshareable_closures(&mut self, expected: Type, actual: Type) -> bool {
        let (Base::Function(position), Base::Function(value)) = (expected.base, actual.base) else {
            return false;
        };
        if position == value || !self.fn_shapes_compatible(position, value) {
            return false;
        }
        !self.may_share_position(position) || !self.may_share_position(value)
    }

    /// A `Fn` parameter takes any closure written as its argument, and what
    /// the function does with it is not followed.
    pub(super) fn note_passed_closure(&mut self, ty: Type) {
        if let Base::Function(id) = ty.base
            && !self.may_share_position(id)
        {
            self.passed_unshareable.push(id);
        }
    }

    /// Whether a value of the function type `id`, not known to be one literal,
    /// may be a closure that cannot be cloned.
    pub(super) fn may_hold_unshareable_closure(&mut self, id: u32) -> bool {
        if self.passed_unshareable.is_empty()
            || self
                .lambdas
                .values()
                .any(|info| info.fn_type == id && !info.captures.is_empty())
        {
            return false;
        }
        self.passed_unshareable
            .clone()
            .into_iter()
            .any(|passed| self.fn_shapes_compatible(id, passed))
    }
}
