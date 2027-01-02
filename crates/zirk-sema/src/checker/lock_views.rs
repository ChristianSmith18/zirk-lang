//! What a lock's closure may do with the value that the lock protects.
//!
//! The closure receives a view: the value itself, good only until the closure
//! ends. Everything reached from the view has its region in its type, and an
//! operation that gives a new value, with nothing of the protected one in it,
//! ends that region. A call of a method runs code that was checked without the
//! region, so the body of the method is read again once every type is known.

use super::*;
use crate::types::ScopeId;
use std::collections::BTreeSet;

/// Methods of the collections that take an element out of them. What they give
/// is no longer part of the protected value.
const TAKES_OUT: [&str; 6] = [
    "dequeue",
    "pop",
    "pop_back",
    "pop_front",
    "remove",
    "remove_at",
];

/// A call of a method of a class on a value that a lock protects.
#[derive(Debug, Clone)]
pub(super) struct LockViewCall {
    span: Span,
    class: u32,
    method: String,
}

/// The bodies of every method of the program, by the span of its declaration.
type MethodBodies<'p> = HashMap<Span, &'p zirk_ast::MethodDecl>;

fn is_runtime_receiver(base: Base) -> bool {
    matches!(
        base,
        Base::Array(_)
            | Base::List(_)
            | Base::Deque(_)
            | Base::Queue(_)
            | Base::Stack(_)
            | Base::PriorityQueue(_)
            | Base::Set(_)
            | Base::Map(_)
            | Base::Range(_)
            | Base::String
            | Base::Char
    )
}

impl Checker<'_> {
    /// Whether a call through `receiver` runs code that is known: a method
    /// that the runtime provides, or one of a class, whose every
    /// implementation is added to the calls of the function being checked. An
    /// argument that is a function may run anything.
    pub(super) fn known_dispatch(&self, receiver: Type, call: &CallExpr) -> bool {
        let runs_argument = call
            .args
            .iter()
            .any(|argument| matches!(argument.value, Expr::Lambda(_)));
        !runs_argument
            && (is_runtime_receiver(receiver.base)
                || matches!(receiver.base, Base::Class(_) | Base::Instance(_)))
    }

    fn region_of(&self, expr: &Expr) -> Option<ScopeId> {
        self.expr_types
            .get(&expr.span())
            .and_then(|ty| ty.borrowed_scope())
    }

    /// Whether a value of `ty` is made of scalars and texts only, so no code
    /// of the program runs when it is copied, compared or written as a text.
    fn is_plain(&self, ty: Type) -> bool {
        if is_borrowed_scalar_value(ty) {
            return true;
        }
        match ty.base {
            Base::String | Base::Null | Base::Range(_) => true,
            Base::Array(id) => self.is_plain(self.array_types[id as usize]),
            Base::List(id)
            | Base::Deque(id)
            | Base::Queue(id)
            | Base::Stack(id)
            | Base::PriorityQueue(id) => self.is_plain(self.list_types[id as usize]),
            Base::Set(id) => self.is_plain(self.set_types[id as usize]),
            Base::Map(id) => {
                let map = &self.map_types[id as usize];
                self.is_plain(map.key) && self.is_plain(map.value)
            }
            Base::Tuple(id) => self.tuple_types[id as usize]
                .elements
                .iter()
                .all(|element| self.is_plain(*element)),
            _ => false,
        }
    }

    /// The parts of `expr` whose values it uses, or nothing when its shape has
    /// no rule here.
    fn value_parts(expr: &Expr) -> Option<Vec<&Expr>> {
        Some(match expr {
            Expr::Field(field) => vec![&*field.object],
            Expr::Index(index) => vec![&*index.receiver, &*index.index],
            Expr::Slice(slice) => std::iter::once(&*slice.receiver)
                .chain(
                    [&slice.start, &slice.end, &slice.step]
                        .into_iter()
                        .flatten()
                        .map(|part| &**part),
                )
                .collect(),
            Expr::Unary(unary) => vec![&*unary.operand],
            Expr::Binary(binary) => vec![&*binary.left, &*binary.right],
            Expr::Ternary(ternary) => {
                vec![
                    &*ternary.condition,
                    &*ternary.when_true,
                    &*ternary.when_false,
                ]
            }
            Expr::Interpolated(text) => text
                .parts
                .iter()
                .filter_map(|part| match part {
                    InterpolatedPart::Expr(part) => Some(part),
                    InterpolatedPart::Literal(_) => None,
                })
                .collect(),
            Expr::Call(call) => {
                let receiver = match &*call.callee {
                    Expr::Field(field) => &*field.object,
                    Expr::Path(_) => &*call.callee,
                    _ => return None,
                };
                std::iter::once(receiver)
                    .chain(call.args.iter().map(|argument| &argument.value))
                    .collect()
            }
            _ => return None,
        })
    }

    /// The type of `expr` when it is an operation that a view allows: the type
    /// keeps the region when the result may still be part of what the lock
    /// protects. `None` when there is no rule for it.
    pub(super) fn view_operation(&mut self, expr: &Expr, ty: Type) -> Option<Type> {
        let parts = Self::value_parts(expr)?;
        let regions: Vec<Option<ScopeId>> = parts.iter().map(|part| self.region_of(part)).collect();
        let Some(region) = regions.iter().flatten().next().copied() else {
            // Every part was already taken out of the region.
            return Some(ty);
        };
        if regions.iter().flatten().any(|other| *other != region) {
            return None;
        }
        let new_value = without_borrowed_scope(ty);
        let copied = self.is_copied_from_borrowed_view(ty);
        let types: Vec<Type> = parts
            .iter()
            .map(|part| {
                let ty = self.expr_types.get(&part.span()).copied();
                ty.unwrap_or(Type::UNKNOWN)
            })
            .collect();
        match expr {
            Expr::Interpolated(_) => types
                .iter()
                .all(|part| self.is_plain(*part))
                .then_some(new_value),
            Expr::Binary(_) => {
                (copied && types.iter().all(|part| self.is_plain(*part))).then_some(new_value)
            }
            // The value is the first part. An index that is an object of the
            // view could be kept by code of its class.
            Expr::Field(_) | Expr::Index(_) | Expr::Slice(_) if regions[0].is_some() => {
                let indexes = regions.iter().zip(&types).skip(1);
                if indexes
                    .filter(|(region, _)| region.is_some())
                    .any(|(_, index)| !self.is_plain(*index))
                {
                    return None;
                }
                Some(if copied {
                    new_value
                } else {
                    ty.as_borrowed_in(region)
                })
            }
            Expr::Call(call) => {
                let Expr::Field(callee) = &*call.callee else {
                    return None;
                };
                if regions[0].is_none()
                    || regions[1..].iter().any(Option::is_some)
                    || types[1..]
                        .iter()
                        .any(|argument| matches!(argument.base, Base::Function(_)))
                {
                    return None;
                }
                self.view_method_call(call, callee, types[0], ty, region)
            }
            _ => None,
        }
    }

    fn view_method_call(
        &mut self,
        call: &CallExpr,
        callee: &FieldExpr,
        receiver: Type,
        ty: Type,
        region: ScopeId,
    ) -> Option<Type> {
        let method = callee.name.name.as_str();
        let new_value = without_borrowed_scope(ty);
        let copied = matches!(ty.base, Base::Void | Base::Never)
            || self.is_copied_from_borrowed_view(ty)
            || ty.is_unknown();
        let held = if copied {
            new_value
        } else {
            ty.as_borrowed_in(region)
        };
        if let Base::Class(class) = receiver.base {
            if self.classes[class as usize].method(method).is_none() {
                // The copy that the compiler writes is a deep one.
                return (method == "clone" && self.copies_whole(receiver, &mut Vec::new()))
                    .then_some(new_value);
            }
            self.lock_view_calls.push(LockViewCall {
                span: call.span,
                class,
                method: method.to_string(),
            });
            return Some(held);
        }
        if !is_runtime_receiver(receiver.base) {
            return None;
        }
        if method == "clone" && !self.copies_whole(receiver, &mut Vec::new()) {
            return None;
        }
        for (class, operator) in self.operators_run(receiver) {
            self.lock_view_calls.push(LockViewCall {
                span: call.span,
                class,
                method: operator.to_string(),
            });
        }
        let plain_result = self
            .result_type_arguments(ty)
            .is_some_and(|(value, _)| value == Type::VOID || is_borrowed_scalar_value(value));
        let detached = match method {
            "clone" => true,
            "to_string" => self.is_plain(receiver),
            _ => TAKES_OUT.contains(&method) || plain_result,
        };
        Some(if detached { new_value } else { held })
    }

    /// Whether `clone()` of a value of this type gives a copy that shares no
    /// object with it. A `clone` that a class declares may give anything, and
    /// what a map or a set matches by identity stays shared.
    fn copies_whole(&self, ty: Type, open: &mut Vec<Base>) -> bool {
        if self.is_plain(ty) || open.contains(&ty.base) {
            return true;
        }
        open.push(ty.base);
        match ty.base {
            Base::Date
            | Base::Time
            | Base::DateTime
            | Base::Instant
            | Base::Period
            | Base::TimeShift
            | Base::TimeZone
            | Base::ZonedDateTime => true,
            Base::Array(id) => self.copies_whole(self.array_types[id as usize], open),
            Base::List(id) => self.copies_whole(self.list_types[id as usize], open),
            Base::Map(id) => {
                let map = &self.map_types[id as usize];
                self.is_plain(map.key) && self.copies_whole(map.value, open)
            }
            Base::Tuple(id) => (self.tuple_types[id as usize].elements.iter())
                .all(|element| self.copies_whole(*element, open)),
            Base::Union(id) => (self.unions[id as usize].iter())
                .all(|member| self.copies_whole(Type::of(*member), open)),
            Base::Enum(id) => (self.enums[id as usize].variants.iter())
                .flat_map(|variant| &variant.associated)
                .all(|field| self.copies_whole(field.ty, open)),
            Base::Class(class) => (0..self.classes.len() as u32)
                .filter(|candidate| lineage(&self.classes, *candidate).any(|base| base == class))
                .all(|candidate| {
                    self.classes[candidate as usize].method("clone").is_none()
                        && lineage(&self.classes, candidate).all(|class| {
                            (self.classes[class as usize].fields.iter())
                                .all(|field| field.is_static || self.copies_whole(field.ty, open))
                        })
                }),
            _ => false,
        }
    }

    /// The operators that the runtime may run on the elements of a collection
    /// of type `ty`, with the class that declares each one.
    fn operators_run(&self, ty: Type) -> Vec<(u32, &'static str)> {
        let mut classes = BTreeSet::new();
        self.classes_held(ty, &mut classes, &mut Vec::new());
        let declared = classes.into_iter().flat_map(|class| {
            ["_equals", "_less", "_greater"]
                .into_iter()
                .filter(move |operator| self.runs_operator(class, operator))
                .map(move |operator| (class, operator))
        });
        declared.collect()
    }

    /// Whether `class`, or one that extends it, declares `operator`.
    fn runs_operator(&self, class: u32, operator: &str) -> bool {
        (0..self.classes.len() as u32).any(|candidate| {
            self.classes[candidate as usize].method(operator).is_some()
                && lineage(&self.classes, candidate).any(|base| base == class)
        })
    }

    /// The classes of what a collection of type `ty` holds. A type that does
    /// not say which ones stands for every class.
    fn classes_held(&self, ty: Type, found: &mut BTreeSet<u32>, open: &mut Vec<Base>) {
        if self.is_plain(ty) || open.contains(&ty.base) {
            return;
        }
        open.push(ty.base);
        let parts: Vec<Type> = match ty.base {
            Base::Class(class) => {
                found.insert(class);
                return;
            }
            Base::Instance(id) => {
                found.insert(self.generic_instances[id as usize].class);
                return;
            }
            Base::Date
            | Base::Time
            | Base::DateTime
            | Base::Instant
            | Base::Period
            | Base::TimeShift
            | Base::TimeZone
            | Base::ZonedDateTime => return,
            Base::Array(id) => vec![self.array_types[id as usize]],
            Base::List(id)
            | Base::Deque(id)
            | Base::Queue(id)
            | Base::Stack(id)
            | Base::PriorityQueue(id) => vec![self.list_types[id as usize]],
            Base::Set(id) => vec![self.set_types[id as usize]],
            Base::Map(id) => {
                let map = &self.map_types[id as usize];
                vec![map.key, map.value]
            }
            Base::Tuple(id) => self.tuple_types[id as usize].elements.clone(),
            Base::Union(id) => (self.unions[id as usize].iter())
                .map(|member| Type::of(*member))
                .collect(),
            Base::Enum(id) => (self.enums[id as usize].variants.iter())
                .flat_map(|variant| variant.associated.iter().map(|field| field.ty))
                .collect(),
            _ => {
                found.extend(0..self.classes.len() as u32);
                return;
            }
        };
        for part in parts {
            self.classes_held(part, found, open);
        }
    }

    /// Reads the body of every method called on a protected value: it may not
    /// keep that value, or a part of it, anywhere that outlives the call.
    pub(super) fn validate_lock_view_calls(&mut self, program: &Program) {
        fn collect<'p>(class: &'p zirk_ast::ClassDecl, bodies: &mut MethodBodies<'p>) {
            for method in &class.methods {
                bodies.insert(method.span, method);
                bodies.insert(method.name.span, method);
            }
            for nested in &class.nested {
                collect(nested, bodies);
            }
        }
        let calls = std::mem::take(&mut self.lock_view_calls);
        if calls.is_empty() {
            return;
        }
        let mut bodies = MethodBodies::new();
        for class in &program.classes {
            collect(class, &mut bodies);
        }
        for call in calls {
            let mut seen = HashSet::new();
            if self.method_keeps_nothing(call.class, &call.method, &bodies, &mut seen) {
                continue;
            }
            self.error(
                BORROWED_VIEW_ESCAPE_CODE,
                call.span,
                "borrowed view escapes its lexical scope",
                format!(
                    "`{}` may keep the value that the lock protects, or a part of it",
                    call.method
                ),
                Some(
                    "read and write the fields inside the closure, or have the method store a `clone()`"
                        .into(),
                ),
            );
        }
    }

    /// Whether no implementation of `method` below `class` keeps its receiver.
    fn method_keeps_nothing(
        &self,
        class: u32,
        method: &str,
        bodies: &MethodBodies<'_>,
        seen: &mut HashSet<Span>,
    ) -> bool {
        let declared: BTreeSet<(u32, u32, Span)> = (0..self.classes.len() as u32)
            .filter(|candidate| lineage(&self.classes, *candidate).any(|base| base == class))
            .filter_map(|candidate| self.classes[candidate as usize].method(method))
            .map(|found| found.span)
            .map(|span| (span.start, span.end, span))
            .collect();
        !declared.is_empty()
            && declared.into_iter().all(|(_, _, span)| {
                if !seen.insert(span) {
                    return true;
                }
                let Some(found) = bodies.get(&span) else {
                    return false;
                };
                let Some(body) = found.body.as_ref() else {
                    return false;
                };
                // An operator compares two parts of the protected value.
                let operands = found.params.iter().filter(|_| method.starts_with('_'));
                let mut reader = Keeps {
                    checker: self,
                    bodies,
                    seen,
                    // A method of an inner class reaches the object around its own.
                    views: (operands.map(|param| param.name.name.clone()))
                        .chain(["outer".to_string()])
                        .collect(),
                };
                reader.block(body)
            })
    }
}

/// Reads one method body. Each answer is whether what was read keeps nothing
/// of the receiver; what has no rule answers no as soon as it names a view.
struct Keeps<'a, 'c, 's, 'p> {
    checker: &'a Checker<'c>,
    bodies: &'a MethodBodies<'p>,
    seen: &'s mut HashSet<Span>,
    /// Locals that hold the receiver or a part of it.
    views: HashSet<String>,
}

impl Keeps<'_, '_, '_, '_> {
    fn is_copied(&self, expr: &Expr) -> bool {
        self.checker.expr_types.get(&expr.span()).is_some_and(|ty| {
            matches!(ty.base, Base::Void | Base::Never)
                || self.checker.is_copied_from_borrowed_view(*ty)
        })
    }

    /// Whether the value of `expr` may be the receiver or a part of it, or
    /// `None` when reading it may keep one.
    fn value(&mut self, expr: &Expr) -> Option<bool> {
        let held = match expr {
            Expr::This(_) => true,
            Expr::Path(name) => self.views.contains(&name.name),
            Expr::Field(field) => self.value(&field.object)?,
            Expr::Index(index) => {
                let held = self.value(&index.receiver)?;
                self.nothing(&index.index).then_some(held)?
            }
            Expr::Unary(unary) => {
                self.value(&unary.operand)?;
                false
            }
            Expr::Binary(binary) => {
                let held = self.value(&binary.left)? | self.value(&binary.right)?;
                // `a ?? b` gives one of them, and `==` may run a method.
                if held && !self.is_copied(expr) {
                    return None;
                }
                if held && !self.is_plain(&binary.left) | !self.is_plain(&binary.right) {
                    return None;
                }
                false
            }
            Expr::Interpolated(text) => {
                for part in &text.parts {
                    if let InterpolatedPart::Expr(part) = part
                        && self.value(part)?
                        && !self.is_plain(part)
                    {
                        return None;
                    }
                }
                false
            }
            Expr::Call(call) => self.call(call)?,
            Expr::Ternary(ternary) => {
                self.value(&ternary.condition)?;
                self.value(&ternary.when_true)? | self.value(&ternary.when_false)?
            }
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Duration(_)
            | Expr::Regex(_)
            | Expr::Char(_)
            | Expr::Str(_)
            | Expr::Bool(_)
            | Expr::Null(_)
            | Expr::Variant(_) => false,
            Expr::Collection(collection) => {
                let holds = collection.elements.iter().all(|element| match element {
                    CollectionElement::Scalar(element) => self.nothing(element),
                    CollectionElement::Spread(_) => false,
                });
                holds.then_some(false)?
            }
            _ => return None,
        };
        Some(held && !self.is_copied(expr))
    }

    fn is_plain(&self, expr: &Expr) -> bool {
        self.checker
            .expr_types
            .get(&expr.span())
            .is_some_and(|ty| self.checker.is_plain(*ty))
    }

    /// Whether `expr` can be read, and gives nothing of the receiver.
    fn nothing(&mut self, expr: &Expr) -> bool {
        self.value(expr) == Some(false)
    }

    fn call(&mut self, call: &CallExpr) -> Option<bool> {
        for argument in &call.args {
            if !self.nothing(&argument.value) {
                return None;
            }
        }
        match &*call.callee {
            // An object of an inner class keeps the one that makes it.
            Expr::Path(_) if self.checker.inner_constructions.contains_key(&call.span) => None,
            Expr::Path(name) => (!self.views.contains(&name.name)).then_some(false),
            Expr::Field(field) => {
                if !self.value(&field.object)? {
                    return Some(false);
                }
                let receiver = *self.checker.expr_types.get(&field.object.span())?;
                let method = field.name.name.as_str();
                match receiver.base {
                    Base::Class(class) => {
                        if self.checker.classes[class as usize]
                            .method(method)
                            .is_none()
                        {
                            return (method == "clone"
                                && self.checker.copies_whole(receiver, &mut Vec::new()))
                            .then_some(false);
                        }
                        self.checker
                            .method_keeps_nothing(class, method, self.bodies, self.seen)
                            .then_some(true)
                    }
                    base if is_runtime_receiver(base) => {
                        if method == "clone" {
                            let whole = self.checker.copies_whole(receiver, &mut Vec::new());
                            return whole.then_some(false);
                        }
                        let operators = self.checker.operators_run(receiver);
                        operators
                            .into_iter()
                            .all(|(class, operator)| {
                                self.checker.method_keeps_nothing(
                                    class,
                                    operator,
                                    self.bodies,
                                    self.seen,
                                )
                            })
                            .then_some(!TAKES_OUT.contains(&method))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn block(&mut self, block: &Block) -> bool {
        block
            .statements
            .iter()
            .all(|statement| self.statement(statement))
    }

    fn bind(&mut self, name: &str, init: &Expr) -> bool {
        match self.value(init) {
            Some(true) => {
                self.views.insert(name.to_string());
                true
            }
            Some(false) => true,
            None => false,
        }
    }

    fn statement(&mut self, statement: &Stmt) -> bool {
        match statement {
            Stmt::Let(binding) => match (&binding.pattern, &binding.init) {
                (_, None) => true,
                (Pattern::Binding(name), Some(init)) => self.bind(&name.name, init),
                (_, Some(init)) => self.nothing(init),
            },
            Stmt::Assign(assign) => {
                let place = match &assign.target {
                    AssignTarget::Name(name) if name.name == "_" => {
                        return self.value(&assign.value).is_some();
                    }
                    // A name of this method, or one that outlives the call.
                    AssignTarget::Name(_) => true,
                    AssignTarget::Field(field) => self.value(&field.object).is_some(),
                    AssignTarget::Index(index) => {
                        self.value(&index.receiver).is_some() && self.nothing(&index.index)
                    }
                    AssignTarget::Slice(_) => false,
                };
                place && self.nothing(&assign.value)
            }
            Stmt::Expr(statement) => match &statement.expr {
                Expr::If(choice) => self.choice(choice),
                Expr::Increment(_) => true,
                expr => self.value(expr).is_some(),
            },
            // The caller keeps the region in the type of what it receives.
            Stmt::Return(returned) => returned
                .value
                .as_ref()
                .is_none_or(|value| self.value(value).is_some()),
            Stmt::Throw(thrown) => thrown
                .value
                .as_ref()
                .is_none_or(|value| self.nothing(value)),
            Stmt::If(choice) => self.choice(choice),
            Stmt::Loop(turns) => {
                // A name bound late in a turn is read early in the next one.
                (0..2).all(|_| {
                    turns.init.as_ref().is_none_or(|init| self.statement(init))
                        && turns
                            .condition
                            .as_ref()
                            .is_none_or(|condition| self.value(condition).is_some())
                        && self.block(&turns.body)
                        && turns.step.as_ref().is_none_or(|step| self.statement(step))
                })
            }
            Stmt::ForIn(turns) => {
                let iterable = match &turns.iterable {
                    Expr::Range(range) => {
                        let parts = [Some(&range.start), Some(&range.end), range.step.as_ref()];
                        parts.into_iter().flatten().all(|part| self.nothing(part))
                    }
                    iterable => self.bind(&turns.binding.name, iterable),
                };
                iterable && (0..2).all(|_| self.block(&turns.body))
            }
            Stmt::Block(block) => self.block(block),
            Stmt::Break(_) | Stmt::Continue(_) => true,
            _ => false,
        }
    }

    fn choice(&mut self, choice: &IfStmt) -> bool {
        self.value(&choice.condition).is_some()
            && self.block(&choice.then_branch)
            && match &choice.else_branch {
                Some(ElseBranch::Block(block)) => self.block(block),
                Some(ElseBranch::If(nested)) => self.choice(nested),
                None => true,
            }
    }
}
