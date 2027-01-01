//! `fn gen` and `yield`.
//!
//! The written return type of a `fn gen` is the type of each value. A call
//! answers a `Generator<T>`, which is an `Iterator<T>` and an `Iterable<T>`,
//! and the body runs only when a value is asked for.

use super::*;

/// `name(): Void`, which a native contract asks of an iterator.
pub(super) fn closing_method(name: &str, index: usize) -> ContractMethod {
    ContractMethod {
        name: name.into(),
        type_params: Vec::new(),
        type_param_constraints: Vec::new(),
        params: Vec::new(),
        returns: Type::VOID,
        span: Span::empty(0),
        has_default: false,
        index,
        throws: Vec::new(),
        is_static: false,
    }
}

impl Checker<'_> {
    /// Registers `Generator<T>`, which adds a way to finish one early.
    pub(super) fn register_native_generator_contract(
        &mut self,
        iterable: u32,
        iterator: u32,
    ) -> u32 {
        let at = Span::empty(0);
        let element = self.type_params.len() as u32;
        self.type_params.push(TypeParamInfo {
            name: "T".into(),
            constraints: Vec::new(),
            variance: Variance::Invariant,
            default: None,
            span: at,
        });
        let of_element = |contract| GenericContractInstance {
            contract,
            args: vec![Type::of(Base::Param(element))],
        };
        self.contracts.push(ContractType {
            name: "Generator".into(),
            kind: ContractKind::Contract,
            properties: Vec::new(),
            methods: vec![closing_method("close", 0)],
            implements: vec![of_element(iterator), of_element(iterable)],
            type_params: vec![element],
            shared: true,
            span: at,
        });
        self.contracts.len() as u32 - 1
    }

    /// The type a call to a `fn gen` of `element` answers.
    pub(super) fn generator_type(&mut self, element: Type) -> Type {
        let Some(native) = self.native_iteration else {
            return Type::UNKNOWN;
        };
        if element.is_unknown() {
            return Type::UNKNOWN;
        }
        // Each `next()` answers one of these.
        self.intern_enum_instance(GenericEnumInstance {
            enum_id: native.iteration,
            args: vec![element],
        });
        Type::of(Base::ContractInstance(self.intern_contract_instance(
            GenericContractInstance {
                contract: native.generator,
                args: vec![element],
            },
        )))
    }

    /// The element of a value whose type is `Generator<T>`.
    pub(super) fn generator_element(&self, ty: Type) -> Option<Type> {
        let Base::ContractInstance(instance) = ty.base else {
            return None;
        };
        let instance = &self.contract_instances[instance as usize];
        (instance.contract == self.native_iteration?.generator).then(|| instance.args[0])
    }

    /// The signature's return type of `f`, once its written type is resolved.
    pub(super) fn declared_generator_return(
        &mut self,
        f: &FnDecl,
        params: &[ParamInfo],
        element: Type,
    ) -> Type {
        let Some(written) = &f.return_type else {
            self.error(
                codes::INVALID_GENERATOR,
                f.name.span,
                format!("`{}` needs the type of its values", f.name.name),
                "a `fn gen` declares the type of each value it yields",
                Some(format!("write `fn gen {}(...): Int32`", f.name.name)),
            );
            return Type::UNKNOWN;
        };
        let mut reject = |what: &str, cause: &str, help: &str| {
            self.error(
                codes::INVALID_GENERATOR,
                f.name.span,
                what.to_owned(),
                cause.to_owned(),
                Some(help.to_owned()),
            );
        };
        if matches!(element.base, Base::Void | Base::Never) {
            reject(
                "a generator cannot yield `Void` or `Never`",
                "each `yield` gives a value to whoever asked for it",
                "declare the type of the values, such as `Int32`",
            );
            return Type::UNKNOWN;
        }
        if f.is_unsafe {
            reject(
                "`unsafe` cannot modify a `fn gen`",
                "an unsafe block ends before the values are asked for",
                "open `unsafe { }` inside the body, between two `yield`",
            );
        }
        if f.is_const {
            reject(
                "`const` cannot modify a `fn gen`",
                "a generator runs while it is iterated, not while compiling",
                "remove `const`",
            );
        }
        if !f.decorators.is_empty() {
            reject(
                "a decorator cannot be applied to a `fn gen` yet",
                "a decorator wraps one call, and a generator runs across many",
                "decorate an ordinary function that returns the generator",
            );
        }
        if f.throws.is_some() {
            reject(
                "a `fn gen` cannot declare `throws`",
                "`next()` of `Iterator` declares no errors, so the loop could not see them",
                "yield a `Result`, or throw a `RuntimeError`",
            );
        }
        // The arguments wait in the generator until it is asked for a value.
        for param in params {
            self.reject_kept(param.ty, f.name.span);
        }
        if element.borrowed_scope().is_some()
            || self.reject_pointer_escape(element, written.span, "yielded from a generator")
        {
            return Type::UNKNOWN;
        }
        self.generator_type(element)
    }

    /// Refuses a value that is only good in the call that made it, where a
    /// generator would keep it from one call of its body to another.
    pub(super) fn reject_kept(&mut self, ty: Type, span: Span) -> bool {
        if ty.borrowed_scope().is_some() {
            self.borrowed_view_escape(span, "kept by a generator across a `yield`");
            return true;
        }
        if let Base::Tuple(id) = ty.base {
            let elements = self.tuple_types[id as usize].elements.clone();
            return elements.into_iter().any(|ty| self.reject_kept(ty, span));
        }
        self.reject_pointer_escape(ty, span, "kept by a generator across a `yield`")
    }

    /// The same for what a call gives the type parameters of a generator.
    pub(super) fn reject_kept_arguments(&mut self, returns: Type, given: &[Type], span: Span) {
        if self.generator_element(returns).is_some() {
            for &ty in given {
                self.reject_kept(ty, span);
            }
        }
    }

    pub(super) fn check_yield(&mut self, stmt: &YieldStmt) {
        let expected = self.generator;
        let blocked = if self.generator.is_none() {
            Some((
                "`yield` is outside a `fn gen`".to_owned(),
                "only the body of a generator gives values one at a time; a lambda inside it is a function of its own",
                "declare the function with `fn gen`",
            ))
        } else {
            let inside = if self.finally_depth > 0 {
                Some("`finally`")
            } else if self.unsafe_depth > 0 {
                Some("`unsafe`")
            } else if self.parallel_depth > 0 {
                Some("`parallel`")
            } else if self.concurrent_depth > 0 {
                Some("`concurrent`")
            } else {
                None
            };
            inside.map(|block| {
                (
                    format!("`yield` cannot appear inside {block}"),
                    "the body may never be resumed there, and the block has to finish",
                    "compute the value inside the block and yield it after",
                )
            })
        };
        if let Some((title, cause, help)) = blocked {
            self.error(
                codes::INVALID_YIELD,
                stmt.span,
                title,
                cause,
                Some(help.into()),
            );
        }
        if expected.is_some() {
            let kept: Vec<Type> = self.scopes.locals().map(|local| local.ty).collect();
            for ty in kept {
                if self.reject_kept(ty, stmt.span) {
                    break;
                }
            }
        }
        self.expected_type = expected;
        let actual = self.check_expr(&stmt.value);
        // Whoever asked for the value runs before the next statement, and may
        // change any object that both can reach.
        self.forget_projected_facts();
        let Some(expected) = expected else {
            return;
        };
        if actual.borrowed_scope().is_some() {
            self.borrowed_view_escape(stmt.value.span(), "yielded from a generator");
            return;
        }
        if actual.is_unknown()
            || self.reject_pointer_escape(actual, stmt.value.span(), "yielded from a generator")
            || self.adapt_to_iterable(expected, actual, stmt.value.span())
        {
            return;
        }
        self.expect_assignable(
            expected,
            actual,
            stmt.value.span(),
            "the value of this `yield`",
        );
    }
}
