//! The types a lambda leaves out, taken from the callable type its context
//! expects (`LANGUAGE_SPEC` section 6). Without a complete context its
//! parameters and the result of a block have to be written.

use super::*;

/// Whether `reference` stands for a type that was not written.
pub(super) fn omitted(reference: &TypeRef) -> bool {
    reference.name == "Unknown"
        && reference.arguments.is_empty()
        && reference.union_with.is_empty()
        && reference.intersection_with.is_empty()
}

/// Whether checking `expr` is better left until its expected type is known.
pub(super) fn needs_context(expr: &Expr) -> bool {
    matches!(expr, Expr::Lambda(lambda)
        if omitted(&lambda.return_type)
            || lambda.params.iter().any(|parameter| omitted(&parameter.ty)))
}

impl Checker<'_> {
    pub(super) fn require_lambda_types(&mut self, expr: &LambdaExpr, params: &[ParamInfo]) {
        for (parameter, info) in expr.params.iter().zip(params) {
            if omitted(&parameter.ty) && info.ty.is_unknown() {
                self.error(
                    codes::UNKNOWN_TYPE,
                    parameter.name.span,
                    format!("cannot infer the type of `{}`", parameter.name.name),
                    "nothing around this lambda says which type its parameter takes",
                    Some(format!(
                        "write it, as in `({}: Int32)`",
                        parameter.name.name
                    )),
                );
            }
        }
    }

    pub(super) fn require_written_result(&mut self, expr: &LambdaExpr) {
        self.error(
            codes::UNKNOWN_TYPE,
            expr.return_type.span,
            "cannot infer the result of this lambda",
            "nothing around it says what its block returns",
            Some("write it before the arrow, as in `(x: Int32): Int32 => { ... }`".into()),
        );
    }

    /// What the callable type `declared` gives a lambda with what is solved
    /// so far: the types of its parameters and of its result. A part that
    /// still names an unsolved type parameter is left unknown.
    pub(super) fn expected_callable(
        &mut self,
        declared: Type,
        substitution: &HashMap<u32, Type>,
        type_params: &[u32],
    ) -> Option<(Vec<Type>, Type)> {
        let Base::Function(id) = declared.without_null().base else {
            return None;
        };
        let shape = self.fn_types[id as usize].clone();
        let unsolved: Vec<u32> = type_params
            .iter()
            .copied()
            .filter(|parameter| !substitution.contains_key(parameter))
            .collect();
        let known = |checker: &mut Self, ty: Type| {
            if checker.type_references_any_param(ty, &unsolved) {
                Type::UNKNOWN
            } else {
                checker.substitute(ty, substitution)
            }
        };
        let params = shape
            .params
            .iter()
            .map(|&ty| known(self, ty))
            .collect::<Vec<_>>();
        let returns = known(self, shape.returns);
        Some((params, returns))
    }

    /// Checks the lambdas of a generic call that were left for later, with the
    /// type arguments the other arguments solved, and solves the rest from
    /// what they return.
    pub(super) fn type_deferred_lambdas(
        &mut self,
        expr: &CallExpr,
        signature: &Signature,
        slots: &mut [ArgSlot],
        substitution: &mut HashMap<u32, Type>,
    ) {
        for (slot, parameter) in slots.iter_mut().zip(&signature.params) {
            let ArgSlot::Given { ty, span } = slot else {
                continue;
            };
            let Some(argument) = expr.args.iter().find(|argument| argument.span == *span) else {
                continue;
            };
            if !ty.is_unknown()
                || !needs_context(&argument.value)
                || self.has_deferred_indexed_callback_type(parameter.ty)
            {
                continue;
            }
            let Some(expected) =
                self.expected_callable(parameter.ty, substitution, &signature.type_params)
            else {
                continue;
            };
            self.lambda_contexts.insert(argument.value.span(), expected);
            *ty = self.check_expr(&argument.value);
            self.unify_declared_with_actual(
                parameter.ty,
                *ty,
                substitution,
                expr.span,
                &signature.name,
            );
        }
    }

    /// Checks the callback of a built-in operation, which gives `params` to
    /// a lambda that leaves them out. `returns` is what the operation needs,
    /// or unknown when it takes whatever the callback returns.
    pub(super) fn check_callback(
        &mut self,
        argument: &Expr,
        params: &[Type],
        returns: Type,
    ) -> Type {
        if needs_context(argument) {
            self.lambda_contexts
                .insert(argument.span(), (params.to_vec(), returns));
        }
        self.check_expr(argument)
    }

    /// Checks an argument of a built-in operation that stores a value of
    /// `element`, which types a lambda that leaves types out.
    pub(super) fn check_expecting(&mut self, argument: &Expr, element: Type) -> Type {
        if needs_context(argument) {
            self.expected_type = Some(element);
        }
        self.check_expr(argument)
    }

    /// `value |> ((x) => ...)` calls the lambda itself: what it is called with
    /// is the context of its parameters.
    pub(super) fn type_called_lambda(&mut self, expr: &CallExpr) {
        let Expr::Lambda(lambda) = &*expr.callee else {
            return;
        };
        if !lambda.params.iter().any(|parameter| omitted(&parameter.ty)) {
            return;
        }
        let params = expr
            .args
            .iter()
            .map(|argument| self.check_expr(&argument.value))
            .collect();
        self.lambda_contexts
            .insert(lambda.span, (params, Type::UNKNOWN));
    }
}
