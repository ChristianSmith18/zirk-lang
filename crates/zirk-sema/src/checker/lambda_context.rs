//! The types a lambda leaves out, taken from the callable type its context
//! expects (`LANGUAGE_SPEC` section 6). Without a complete context its
//! parameters and the result of a block have to be written.

use super::*;

/// Whether checking `expr` is better left until its expected type is known.
pub(super) fn needs_context(expr: &Expr) -> bool {
    matches!(expr, Expr::Lambda(lambda)
        if lambda.return_type.omitted
            || lambda.params.iter().any(|parameter| parameter.ty.omitted))
}

impl Checker<'_> {
    /// Reports a parameter that was left out and that nothing can type. A
    /// borrowed view only reaches the parameter of the lock that lends it, so
    /// `skip` names that one.
    pub(super) fn require_lambda_types(
        &mut self,
        expr: &LambdaExpr,
        params: &mut [ParamInfo],
        skip: usize,
    ) {
        for (parameter, info) in expr.params.iter().zip(params).skip(skip) {
            if parameter.ty.omitted && info.ty.borrowed_scope().is_some() {
                self.borrowed_view_escape(parameter.name.span, "passed to a closure");
                info.ty = Type::UNKNOWN;
                continue;
            }
            if parameter.ty.omitted && info.ty.is_unknown() {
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

    /// The result of an expression body that nothing else fixes is the type
    /// of the expression, held to the same rules as a returned value.
    pub(super) fn infer_lambda_result(&mut self, expr: &LambdaExpr, body: &Expr) -> Type {
        let outer = self.inferred_returns.replace(ReturnCollection::default());
        let result = self.check_expr(body);
        let returns = std::mem::replace(&mut self.inferred_returns, outer).unwrap_or_default();
        if !returns.valued.is_empty() || !returns.bare.is_empty() {
            self.require_written_result(expr);
        }
        if result.borrowed_scope().is_some() {
            self.borrowed_view_escape(body.span(), "returned from a function or closure");
            return Type::UNKNOWN;
        }
        result
    }

    pub(super) fn require_written_result(&mut self, expr: &LambdaExpr) {
        self.error(
            codes::UNKNOWN_TYPE,
            expr.return_type.span,
            "cannot infer the result of this lambda",
            "nothing around it says what it returns",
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
        if !lambda.params.iter().any(|parameter| parameter.ty.omitted) {
            return;
        }
        let params: Vec<Type> = expr
            .args
            .iter()
            .map(|argument| self.check_expr(&argument.value))
            .collect();
        // The call that follows takes these instead of checking them again,
        // which in a chain of steps would double the work at every link.
        self.called_lambda_arguments
            .insert(lambda.span, params.clone());
        self.lambda_contexts
            .insert(lambda.span, (params, Type::UNKNOWN));
    }
}
