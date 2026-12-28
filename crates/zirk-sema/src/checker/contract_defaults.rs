//! Checking of the code a trait, or a method signature without a body, writes
//! for the classes that complete it.

use super::*;

impl Checker<'_> {
    /// Checks every trait default with `this` typed by the trait, which is all
    /// the body may rely on. It runs once, however many classes adopt it, and
    /// records what lowering and the permission rules need from the body.
    pub(super) fn check_contract_defaults(&mut self, program: &Program) {
        for decl in &program.contracts {
            let Some(id) = self.contract_id(&decl.name.name) else {
                continue;
            };
            self.enter_type_params(&decl.type_params);
            let outer = self.bound_type_params(&decl.type_params);
            for method in &decl.methods {
                let Some(body) = &method.body else {
                    self.check_signature_defaults(Type::of(Base::Contract(id)), method);
                    continue;
                };
                // Return-type inference already checked this body.
                if self
                    .inferred_bodies
                    .contains(&InferKey::Contract(id, method.name.name.clone()))
                {
                    continue;
                }
                let Some(returns) = self.contracts[id as usize]
                    .method(&method.name.name)
                    .map(|m| m.returns)
                else {
                    continue;
                };
                self.enter_type_params(&method.type_params);
                let method_outer = self.bound_type_params(&method.type_params);
                let outer_pending = std::mem::take(&mut self.pending_throws);
                self.current_throws = self.resolve_throws_clause(&method.throws);
                let name = &method.name.name;
                self.check_member_body(
                    Type::of(Base::Contract(id)),
                    &method.params,
                    returns,
                    !method.is_static,
                    method.span,
                    |checker| {
                        let always_returns = checker.check_block(body);
                        if returns != Type::VOID && !returns.is_unknown() && !always_returns {
                            let declared = checker.name(returns);
                            checker.error(
                                codes::MISSING_RETURN,
                                body.span,
                                format!("not every path of `{name}` returns a value"),
                                format!("the method declares `{declared}` as its return type"),
                                Some("add a `return` at the end of the method".into()),
                            );
                        }
                    },
                );
                self.report_uncaught_throws(body.span, name);
                self.pending_throws = outer_pending;
                self.restore_bounds(method_outer);
                self.leave_type_params();
            }
            self.restore_bounds(outer);
            self.leave_type_params();
        }
    }

    /// Gives a body what its type parameters promise, such as `T from Clone`.
    /// A trait's declaration does not record them, so they hold only while its
    /// bodies are checked; [`Self::restore_bounds`] ends that.
    fn bound_type_params(&mut self, params: &[TypeParam]) -> Vec<(u32, Vec<Type>)> {
        params
            .iter()
            .map(|param| {
                let id = self.type_param_ids[&param.span];
                let bounds = param
                    .constraints
                    .iter()
                    .map(|constraint| self.resolve_type(constraint))
                    .collect();
                let outer =
                    std::mem::replace(&mut self.type_params[id as usize].constraints, bounds);
                (id, outer)
            })
            .collect()
    }

    fn restore_bounds(&mut self, outer: Vec<(u32, Vec<Type>)>) {
        for (id, bounds) in outer {
            self.type_params[id as usize].constraints = bounds;
        }
    }

    /// Checks the parameter defaults of a method that has no body: a call
    /// through this signature runs them, so they are code like any other.
    pub(super) fn check_signature_defaults(&mut self, this_type: Type, method: &MethodDecl) {
        self.enter_type_params(&method.type_params);
        self.check_member_body(
            this_type,
            &method.params,
            Type::VOID,
            !method.is_static,
            method.span,
            |_| {},
        );
        self.leave_type_params();
    }
}
