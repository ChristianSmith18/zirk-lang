//! Method calls served by the bundled collection pipeline
//! (`stdlib/std/collections/pipeline.zrk`): lazy `Iterator<T>` adapters,
//! iterator terminals, eager sequence operations and family conversions.
//!
//! A call `receiver.name(args)` is checked as a call to the generic function
//! `__zirk_<family>_<name>(receiver, args)` declared there, and recorded so
//! lowering emits exactly that call.

use super::*;

/// The lazy adapters and terminals every `Iterator<T>` offers.
const ITERATOR_METHODS: &[&str] = &[
    "map",
    "filter",
    "enumerate",
    "zip",
    "chain",
    "flatten",
    "flat_map",
    "take",
    "skip",
    "take_while",
    "skip_while",
    "chunks",
    "chunks_exact",
    "windows",
    "inspect",
    "zip_exact",
    "reduce",
    "partition",
    "group_by",
    "find",
    "position",
    "contains",
    "any",
    "all",
    "for_each",
    "count",
    "min",
    "max",
    "sum",
    "first",
    "last",
    "nth",
    "collect",
    "to_list",
    "to_array",
    "to_set",
    "to_map",
];

/// Eager operations `Array`, `List` and `Range` take from the pipeline.
const EAGER_METHODS: &[&str] = &[
    "flat_map", "take", "skip", "any", "all", "find", "position", "zip",
];

const CONVERSIONS: &[&str] = &["to_list", "to_array", "to_set", "to_map"];

/// The in-place sorts of `Array` and `List`.
const SORTS: &[&str] = &["sort", "sort_unstable", "sort_by", "sort_with"];

/// The collection family of a type, as the pipeline function names spell it.
fn collection_family(base: Base) -> Option<&'static str> {
    Some(match base {
        Base::Array(_) => "array",
        Base::List(_) => "list",
        Base::Range(_) => "range",
        Base::Set(_) => "set",
        Base::Map(_) => "map",
        Base::Deque(_) => "deque",
        Base::Queue(_) => "queue",
        Base::Stack(_) => "stack",
        Base::PriorityQueue(_) => "priority_queue",
        _ => return None,
    })
}

impl Checker<'_> {
    pub(super) fn is_pipeline_source(&self, span: Span) -> bool {
        // The loader's identity, not the path: a project may own a file that
        // happens to be spelled like the bundled one.
        self.sources
            .file(span.file)
            .identity()
            .is_some_and(|identity| {
                identity.package == "std.collections"
                    && identity.canonical_module_path == "pipeline"
            })
    }

    /// While the bundled pipeline is part of a program, its `__zirk_` prefix
    /// is taken: one diagnostic at the program's declaration.
    pub(super) fn collides_with_pipeline_names(&mut self, name: &Ident) -> bool {
        let collides = name.name.starts_with("__zirk_")
            && !self.is_pipeline_source(name.span)
            && self
                .sources
                .files()
                .any(|(file, _)| self.is_pipeline_source(Span::in_file(file, 0, 0)));
        if collides {
            self.error(
                codes::DUPLICATE_FUNCTION,
                name.span,
                format!("`{}` uses a reserved name", name.name),
                "the collection library this program uses reserves names that start with `__zirk_`",
                Some("pick a different name".into()),
            );
        }
        collides
    }

    fn pipeline_declares(&self, function: &str) -> bool {
        self.functions
            .get(function)
            .is_some_and(|signature| self.is_pipeline_source(signature.span))
    }

    /// Records a call the pipeline makes to one of its own placeholders, so
    /// lowering replaces only those and never a program's function.
    pub(super) fn record_pipeline_intrinsic(&mut self, call: &CallExpr) {
        if let Expr::Path(callee) = &*call.callee
            && callee.name.starts_with("__zirk_")
            && self.is_pipeline_source(call.span)
            && self.pipeline_declares(&callee.name)
        {
            self.pipeline_intrinsics.insert(call.span);
        }
    }

    /// The element type of a value that is, or implements, `Iterator<T>`.
    pub(super) fn iterator_element(&mut self, ty: Type) -> Option<Type> {
        if ty.nullable {
            return None;
        }
        let iterator = self.native_iteration?.iterator;
        let from_instance = |instance: u32| {
            let instance = &self.contract_instances[instance as usize];
            (instance.contract == iterator).then(|| instance.args[0])
        };
        match ty.base {
            Base::ContractInstance(instance) => from_instance(instance),
            Base::Class(id) => self.classes[id as usize]
                .contract_instances
                .iter()
                .find_map(|&instance| from_instance(instance)),
            Base::Instance(instance) => {
                let instance = self.generic_instances[instance as usize].clone();
                let class = &self.classes[instance.class as usize];
                let element = class
                    .contract_instances
                    .iter()
                    .find_map(|&instance| from_instance(instance))?;
                let substitution: HashMap<u32, Type> = class
                    .type_params
                    .iter()
                    .copied()
                    .zip(instance.args.iter().copied())
                    .collect();
                Some(self.substitute(element, &substitution))
            }
            _ => None,
        }
    }

    /// Whether the receiver's own class declares `name`, which then wins over
    /// an adapter of the same name.
    fn declares_method(&self, ty: Type, name: &str) -> bool {
        let class = match ty.base {
            Base::Class(id) => id,
            Base::Instance(instance) => self.generic_instances[instance as usize].class,
            _ => return false,
        };
        let class = &self.classes[class as usize];
        class.method(name).is_some() || class.field(name).is_some()
    }

    /// The pipeline family and element of a value that is not itself an
    /// `Iterable<T>` but is accepted as one.
    fn iterable_source(&mut self, ty: Type) -> Option<(&'static str, Type)> {
        if ty.nullable {
            return None;
        }
        match ty.base {
            Base::Array(_) | Base::List(_) | Base::Range(_) => {
                Some((collection_family(ty.base)?, self.element_of_collection(ty)?))
            }
            Base::ContractInstance(instance) => {
                let iterator = self.native_iteration?.iterator;
                let instance = &self.contract_instances[instance as usize];
                (instance.contract == iterator).then(|| ("iterator", instance.args[0]))
            }
            _ => None,
        }
    }

    /// The element `T` of `Iterable<T>`, when `ty` is that contract.
    fn iterable_element(&self, ty: Type) -> Option<Type> {
        let Base::ContractInstance(instance) = ty.base else {
            return None;
        };
        let instance = &self.contract_instances[instance as usize];
        (instance.contract == self.native_iteration?.iterable).then(|| instance.args[0])
    }

    /// Solves the element of a parameter `Iterable<T>` from a source that is
    /// accepted there without implementing it.
    pub(super) fn iterable_argument(
        &mut self,
        declared: Type,
        actual: Type,
    ) -> Option<(Type, Type)> {
        let element = self.iterable_element(declared)?;
        let (_, actual) = self.iterable_source(actual)?;
        Some((element, actual))
    }

    /// Accepts an `Array`, `List`, `Range` or `Iterator` where `Iterable<T>`
    /// is expected: the value is held, not copied, by a small object of the
    /// pipeline whose `iterator()` reads it as `for` does.
    pub(super) fn adapt_to_iterable(&mut self, expected: Type, actual: Type, span: Span) -> bool {
        let Some(element) = self.iterable_element(expected) else {
            return false;
        };
        let Some((family, found)) = self.iterable_source(actual) else {
            return false;
        };
        found == element
            && self.record_adapter(&format!("__zirk_iterable_of_{family}"), element, span)
    }

    /// Makes the source of a spread one that lowering can copy from. An
    /// `Iterable<T>` has no length, so it is first read into a `List<T>`
    /// through its iterator, when the spread is evaluated.
    pub(super) fn prepare_spread(&mut self, source: Type, element: Type, span: Span) {
        let unsupported = match source.base {
            Base::Class(_) | Base::ContractInstance(_) => {
                !self.record_adapter("__zirk_list_of_iterable", element, span)
            }
            Base::String | Base::Set(_) | Base::Map(_) => true,
            _ => false,
        };
        if unsupported {
            let found = self.name(source);
            self.error(
                codes::NOT_LOWERED,
                span,
                format!("spreading a `{found}` is not compilable yet"),
                "its values cannot be copied into another collection",
                Some("add them one by one in a `for` loop".into()),
            );
        }
    }

    /// Records that the value of the expression at `span` goes through the
    /// pipeline function `function`, as a generic call so it is specialized
    /// like any other. `false` when the program does not carry that function.
    fn record_adapter(&mut self, function: &str, element: Type, span: Span) -> bool {
        if !self.pipeline_declares(function) {
            return false;
        }
        let signature = self.functions[function].clone();
        let substitution: HashMap<u32, Type> = signature
            .type_params
            .iter()
            .map(|&parameter| (parameter, element))
            .collect();
        let parameters = signature
            .params
            .iter()
            .map(|parameter| self.substitute(parameter.ty, &substitution))
            .collect();
        // Offsets the other way round: no node of the source has such a span,
        // and two expressions never share one.
        let call = Span::in_file(span.file, span.end, span.start);
        self.generic_call_substitutions.insert(
            call,
            GenericCallInfo {
                callable: signature.name.clone(),
                owner_class: None,
                owner_contract: None,
                is_static_method: false,
                substitutions: substitution,
                argument_types: parameters,
            },
        );
        self.record_generic_owner(call);
        self.iterable_adapters.insert(span, call);
        true
    }

    /// Drops the adapter of the expression at `span`, which is about to be
    /// checked again: only what the last check needs stays.
    pub(super) fn forget_adapter(&mut self, span: Span) {
        if let Some(call) = self.iterable_adapters.remove(&span) {
            self.generic_call_substitutions.remove(&call);
            self.generic_call_owners.remove(&call);
        }
    }

    /// Notes the generic function whose body holds the call at `span`.
    fn record_generic_owner(&mut self, span: Span) {
        if let Some(current_span) = self.current_function
            && let Some((owner, owner_signature)) = self
                .functions
                .iter()
                .find(|(_, candidate)| candidate.span == current_span)
            && !owner_signature.type_params.is_empty()
        {
            self.generic_call_owners.insert(span, owner.clone());
        }
    }

    fn element_of_collection(&self, ty: Type) -> Option<Type> {
        match ty.base {
            Base::Array(id) => self.array_types.get(id as usize).copied(),
            Base::List(id)
            | Base::Deque(id)
            | Base::Queue(id)
            | Base::Stack(id)
            | Base::PriorityQueue(id) => self.list_types.get(id as usize).copied(),
            Base::Set(id) => self.set_types.get(id as usize).copied(),
            Base::Range(id) => self.range_types.get(id as usize).copied(),
            _ => None,
        }
    }

    /// Checks `receiver.name(args)` against the pipeline, or returns `None`
    /// when this call is not one of its operations.
    pub(super) fn check_pipeline_call(
        &mut self,
        expr: &CallExpr,
        field: &FieldExpr,
        object: Type,
    ) -> Option<Type> {
        if field.safe || object.nullable {
            return None;
        }
        let name = field.name.name.as_str();
        let iterator_element = self.iterator_element(object);
        let family = collection_family(object.base);
        let known = match (iterator_element, family) {
            (Some(_), _) => {
                (ITERATOR_METHODS.contains(&name) || name == "remainder")
                    && !self.declares_method(object, name)
            }
            (None, Some(family)) => {
                let sequence = matches!(family, "array" | "list" | "range");
                name == "iterator"
                    || (CONVERSIONS.contains(&name)
                        && (family != "map" || matches!(name, "to_list" | "to_array")))
                    || (family == "set" && matches!(name, "filter" | "map" | "clone"))
                    || (family == "map"
                        && matches!(name, "filter" | "map_values" | "get_or_insert_with"))
                    || (sequence && EAGER_METHODS.contains(&name))
                    || (matches!(family, "array" | "list")
                        && (SORTS.contains(&name) || name == "fill"))
                    || (family == "list" && matches!(name, "remove_at" | "splice" | "clear"))
                    || (matches!(family, "array" | "list") && name == "view")
                    || (matches!(family, "array" | "list" | "deque") && name == "windows_view")
            }
            (None, None) => false,
        };
        // Without the bundled source in the program there is nothing to call.
        if !known || !self.pipeline_declares("__zirk_iter_map") || name == "remainder" {
            return None;
        }
        // A natural order runs no code of the program's.
        if !matches!(name, "sort" | "sort_unstable") {
            self.mark_suspend_unknown();
        }

        if expr.args.iter().any(|argument| argument.name.is_some()) {
            self.error(
                codes::WRONG_ARGUMENT_COUNT,
                expr.span,
                format!("`{name}` takes positional arguments"),
                "these collection operations do not name their parameters",
                None,
            );
        }
        let mutates = matches!(
            name,
            "fill" | "remove_at" | "splice" | "clear" | "sort_unstable"
        );
        if mutates
            && let Some((root_name, Mutability::Strict)) =
                self.root_binding_mutability(&field.object)
        {
            self.error(
                codes::MUTATING_METHOD_ON_STRICT,
                field.name.span,
                format!("cannot call mutating collection method `{name}` on an `inmut::strict` reference"),
                format!("`{root_name}` is `inmut::strict`; `{name}` mutates the referent it protects"),
                Some(format!("declare `{root_name}` with `mut` if it must change")),
            );
        }
        // A literal argument takes its type from the receiver.
        let receiver = match iterator_element {
            Some(_) => "iter",
            None => family.expect("a known call has a family"),
        };
        // The declaration whose parameters type the lambdas of the call.
        let declared = self
            .functions
            .get(&format!("__zirk_{receiver}_{name}"))
            .or_else(|| {
                self.functions
                    .get(&format!("__zirk_{receiver}_{name}_list"))
            })
            .cloned();
        let mut solved = HashMap::new();
        let types_a_lambda = expr
            .args
            .iter()
            .any(|argument| lambda_context::needs_context(&argument.value));
        if types_a_lambda && let Some(parameter) = declared.as_ref().and_then(|s| s.params.first())
        {
            let actual = match iterator_element {
                Some(element) => self.iterator_type(element),
                None => object,
            };
            self.unify_declared_with_actual(
                parameter.ty,
                actual,
                &mut solved,
                field.object.span(),
                name,
            );
        }
        let mut arguments: Vec<Type> = expr
            .args
            .iter()
            .enumerate()
            .map(|(index, argument)| {
                let parameter = declared
                    .as_ref()
                    .and_then(|signature| Some((signature, signature.params.get(index + 1)?)));
                if lambda_context::needs_context(&argument.value)
                    && let Some((signature, parameter)) = parameter
                    && let Some(context) =
                        self.expected_callable(parameter.ty, &solved, &signature.type_params)
                {
                    self.lambda_contexts.insert(argument.value.span(), context);
                }
                if matches!(argument.value, Expr::Collection(_)) {
                    match (name, index) {
                        ("splice", 2) => self.expected_type = Some(object),
                        ("fill", 0) => self.expected_type = self.element_of_collection(object),
                        _ => {}
                    }
                }
                let actual = self.check_expr(&argument.value);
                // Only to solve what a later lambda is typed by: a parameter
                // already solved is left to the check of the whole call.
                if types_a_lambda
                    && let Some((signature, parameter)) = parameter
                    && !matches!(argument.value, Expr::Lambda(_))
                    && signature.type_params.iter().any(|type_param| {
                        !solved.contains_key(type_param)
                            && self.type_references_any_param(parameter.ty, &[*type_param])
                    })
                {
                    self.unify_declared_with_actual(
                        parameter.ty,
                        actual,
                        &mut solved,
                        argument.value.span(),
                        name,
                    );
                }
                actual
            })
            .collect();
        if arguments.iter().any(|ty| ty.is_unknown()) {
            return Some(Type::UNKNOWN);
        }
        // `fill` takes the receiver's element type, so a value that converts
        // to it (a union member, a non-null value) is not a second `T`.
        if name == "fill"
            && let Some(element) = self.element_of_collection(object)
            && let Some(&value) = arguments.first()
            && (element.accepts(value)
                || matches!(self.assignable_relation(element, value), Ok(true)))
        {
            arguments[0] = element;
        }

        let element = iterator_element
            .or_else(|| self.element_of_collection(object))
            .unwrap_or(Type::UNKNOWN);
        let prefix = match iterator_element {
            Some(_) => "iter",
            None => family.expect("a known call has a family"),
        };
        let mut function = format!("__zirk_{prefix}_{name}");
        if name == "iterator" {
            function = format!("__zirk_{prefix}_iterator");
        }

        match name {
            "splice" => {
                if let Some(&replacement) = arguments.get(2) {
                    self.check_replacement_source(object, replacement, expr.args[2].value.span());
                    match replacement.base {
                        Base::Array(_) => function.push_str("_array"),
                        _ => function.push_str("_list"),
                    }
                    if !matches!(replacement.base, Base::Array(_) | Base::List(_)) {
                        return Some(Type::UNKNOWN);
                    }
                } else {
                    function.push_str("_list");
                }
            }
            // A collection argument where a sequence of values is expected.
            "zip" | "zip_exact" | "chain" => {
                if let Some(&other) = arguments.first() {
                    match collection_family(other.base) {
                        Some(kind @ ("array" | "list" | "range")) => {
                            function = format!("{function}_{kind}");
                        }
                        _ if prefix != "iter" || self.iterator_element(other).is_none() => {
                            self.error(
                                codes::TYPE_MISMATCH,
                                expr.args[0].value.span(),
                                format!("`{name}` cannot combine with `{}`", self.name(other)),
                                if prefix == "iter" {
                                    "it takes an `Iterator`, an `Array`, a `List` or a `Range`"
                                } else {
                                    "it takes an `Array`, a `List` or a `Range`"
                                },
                                None,
                            );
                            return Some(Type::UNKNOWN);
                        }
                        _ => {}
                    }
                }
            }
            "flat_map" => {
                if let Some(Base::Function(id)) = arguments.first().map(|ty| ty.base) {
                    let returns = self.fn_types[id as usize].returns;
                    match returns.base {
                        Base::List(_) => function.push_str("_list"),
                        Base::Array(_) => function.push_str("_array"),
                        _ if prefix != "iter" => {
                            self.error(
                                codes::TYPE_MISMATCH,
                                expr.args[0].value.span(),
                                "the `flat_map` callback must return an `Array` or a `List`",
                                format!("found `{}`", self.name(returns)),
                                None,
                            );
                            return Some(Type::UNKNOWN);
                        }
                        _ => {}
                    }
                }
            }
            "flatten" => match element.base {
                Base::List(_) => function.push_str("_list"),
                Base::Array(_) => function.push_str("_array"),
                _ if self.iterator_element(element).is_some() => {}
                _ => {
                    self.error(
                        codes::TYPE_MISMATCH,
                        field.name.span,
                        "`flatten` needs elements that are themselves sequences",
                        format!("the elements are `{}`", self.name(element)),
                        Some("use `flat_map` to produce a sequence from each element".into()),
                    );
                    return Some(Type::UNKNOWN);
                }
            },
            "reduce" if arguments.len() == 2 => function = "__zirk_iter_fold".into(),
            "collect" => {
                let target = expr
                    .type_args
                    .first()
                    .map(|reference| self.resolve_type(reference));
                function = match target.map(|ty| ty.base) {
                    None | Some(Base::List(_)) => "__zirk_iter_to_list".into(),
                    Some(Base::Array(_)) => "__zirk_iter_to_array".into(),
                    Some(Base::Set(_)) => "__zirk_iter_to_set".into(),
                    Some(Base::Map(_)) => "__zirk_iter_to_map".into(),
                    Some(_) => {
                        self.error(
                            codes::TYPE_MISMATCH,
                            expr.span,
                            "`collect` builds a `List`, `Array`, `Set` or `Map`",
                            format!("found `{}`", self.name(target.unwrap_or(Type::UNKNOWN))),
                            None,
                        );
                        return Some(Type::UNKNOWN);
                    }
                };
            }
            _ => {}
        }

        if !self.check_pipeline_element(name, &function, element, field.name.span) {
            return Some(Type::UNKNOWN);
        }
        let result = self.record_pipeline_call(expr, field, &function, object, &arguments);
        if matches!(name, "to_set" | "to_map" | "group_by" | "collect") {
            self.check_pipeline_keys(result, field.name.span);
        }
        Some(result)
    }

    /// The element requirements a generic body cannot state.
    fn check_pipeline_element(
        &mut self,
        name: &str,
        function: &str,
        element: Type,
        span: Span,
    ) -> bool {
        if element.is_unknown() || matches!(element.base, Base::Param(_)) {
            return true;
        }
        if name == "contains" && self.reject_element_equals(element, span) {
            return false;
        }
        let (holds, needs) = match name {
            "sum" => (
                !element.nullable && is_numeric_element(element),
                "a numeric element type",
            ),
            "min" | "max" => (
                has_natural_order(element),
                "an element type with a natural ordering",
            ),
            "contains" => (
                has_natural_order(element) || self.collection_hash_eq(element).is_some(),
                "an element type with equality",
            ),
            "sort" | "sort_unstable" if !has_natural_order(element) => {
                self.error(
                    codes::TYPE_MISMATCH,
                    span,
                    format!("`{name}` requires an element type with a natural ordering"),
                    "use `sort_by` with an explicit comparator",
                    None,
                );
                return false;
            }
            _ if function.ends_with("to_map") => {
                let pair = matches!(element.base, Base::Tuple(id)
                    if self.tuple_types[id as usize].elements.len() == 2);
                (pair && !element.nullable, "two-element tuples")
            }
            _ => (true, ""),
        };
        if !holds {
            self.error(
                codes::TYPE_MISMATCH,
                span,
                format!("`{name}` requires {needs}"),
                format!("found `{}`", self.name(element)),
                None,
            );
        }
        holds
    }

    /// Rejects a keyed result whose key type the collection does not admit.
    fn check_pipeline_keys(&mut self, result: Type, span: Span) {
        let (family, key) = match result.base {
            Base::Set(id) => ("Set", self.set_types[id as usize]),
            Base::Map(id) => ("Map", self.map_types[id as usize].key),
            _ => return,
        };
        if key.is_unknown()
            || matches!(key.base, Base::Param(_))
            || self.collection_hash_eq(key).is_some()
        {
            return;
        }
        let role = if family == "Set" { "element" } else { "key" };
        self.reject_inferred_key(family, role, key, span);
    }

    /// Infers the type arguments of a pipeline function from the receiver and
    /// the already checked arguments, and records the call for lowering.
    fn record_pipeline_call(
        &mut self,
        expr: &CallExpr,
        field: &FieldExpr,
        function: &str,
        receiver: Type,
        arguments: &[Type],
    ) -> Type {
        let written = field.name.name.as_str();
        let signature = self
            .functions
            .get(function)
            .cloned()
            .unwrap_or_else(|| panic!("the bundled pipeline declares `{function}`"));
        if signature.params.len() != arguments.len() + 1 {
            self.error(
                codes::WRONG_ARGUMENT_COUNT,
                expr.span,
                format!(
                    "`{written}` expects {} argument(s)",
                    signature.params.len() - 1
                ),
                format!("received {}", arguments.len()),
                None,
            );
            return Type::UNKNOWN;
        }
        let actuals: Vec<Type> = std::iter::once(receiver)
            .chain(arguments.iter().copied())
            .collect();
        let mut substitution = HashMap::new();
        for (index, (parameter, &actual)) in signature.params.iter().zip(&actuals).enumerate() {
            // An iterator receiver or argument may be a class that implements
            // the contract, so unify through the contract view.
            let actual = match (parameter.ty.base, self.iterator_element(actual)) {
                (Base::ContractInstance(_), Some(element)) => self.iterator_type(element),
                _ => actual,
            };
            let span = if index == 0 {
                field.object.span()
            } else {
                expr.args[index - 1].value.span()
            };
            self.unify_declared_with_actual(parameter.ty, actual, &mut substitution, span, written);
        }
        if signature
            .type_params
            .iter()
            .any(|parameter| !substitution.contains_key(parameter))
        {
            self.error(
                codes::TYPE_MISMATCH,
                expr.span,
                format!("`{written}` does not accept these arguments"),
                format!("the receiver is `{}`", self.name(receiver)),
                None,
            );
            return Type::UNKNOWN;
        }
        let parameters: Vec<Type> = signature
            .params
            .iter()
            .map(|parameter| self.substitute(parameter.ty, &substitution))
            .collect();
        for (index, argument) in expr.args.iter().enumerate() {
            let expected = parameters[index + 1];
            let actual = arguments[index];
            self.throw_from_callback(actual, &argument.value, written);
            let callback = matches!(
                (expected.base, actual.base),
                (Base::Function(_), Base::Function(_))
                    if self.pipeline_callback_assignable(expected, actual)
            );
            let implements = self
                .iterator_element(actual)
                .is_some_and(|element| expected.base == self.iterator_type(element).base);
            if !callback && !implements {
                self.expect_assignable(
                    expected,
                    actual,
                    argument.value.span(),
                    &format!("the argument of `{written}`"),
                );
            }
        }
        let returns = self.substitute(signature.returns, &substitution);
        self.generic_call_substitutions.insert(
            expr.span,
            GenericCallInfo {
                callable: signature.name.clone(),
                owner_class: None,
                owner_contract: None,
                is_static_method: false,
                substitutions: substitution,
                argument_types: parameters,
            },
        );
        self.record_generic_owner(expr.span);
        self.pipeline_calls
            .insert(expr.span, signature.name.clone());
        returns
    }

    /// Whether a pipeline operation takes this callback. What it throws does
    /// not matter: the pipeline checks after every call, and the exception
    /// reaches the caller as it does from the other collection callbacks.
    fn pipeline_callback_assignable(&mut self, expected: Type, actual: Type) -> bool {
        let (Base::Function(expected_id), Base::Function(actual_id)) = (expected.base, actual.base)
        else {
            return false;
        };
        let mut shape = self.fn_types[expected_id as usize].clone();
        shape.throws = self.fn_types[actual_id as usize].throws.clone();
        let expected = Type {
            base: Base::Function(self.intern_fn_type(shape)),
            ..expected
        };
        self.callable_assignable(expected, actual)
    }

    fn iterator_type(&mut self, element: Type) -> Type {
        let iterator = self
            .native_iteration
            .expect("the iteration contracts are registered")
            .iterator;
        let instance = self.intern_contract_instance(GenericContractInstance {
            contract: iterator,
            args: vec![element],
        });
        Type::of(Base::ContractInstance(instance))
    }
}
