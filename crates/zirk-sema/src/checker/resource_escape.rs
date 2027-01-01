//! A resource that `match ... with` closes must not leave the arm that holds
//! it: whoever received it would use it closed, and could close it again.
//!
//! Each body is walked once, in order. A local remembers which values it can
//! hold, and only two kinds of value matter: a resource that an open arm will
//! close, and what the body received. The second kind gives the body its
//! [`Summary`], which says what a caller gets back or finds stored.
//!
//! What cannot be followed, such as a call through a function value, lets
//! nothing out here: an error is only reported when the way out is known.

use super::declarations::Declarations;
use super::*;
use std::cell::RefCell;
use std::rc::Rc;

mod leaks;

/// Methods of built-in types that keep an argument inside their receiver.
const KEEPS: &[&str] = &[
    "add",
    "insert",
    "set",
    "fill",
    "push",
    "push_front",
    "push_back",
    "enqueue",
    "send",
    "try_send",
    "store",
    "exchange",
];

/// What a body received from its caller.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Slot {
    Receiver,
    Param(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Origin {
    /// A resource of an arm, by its place in `Walk::managed`.
    Managed(usize),
    Received(Slot),
}

type Held = BTreeSet<Origin>;

/// What a caller has to know about a body.
#[derive(Default)]
struct Summary {
    returned: BTreeSet<Slot>,
    /// The first of each pair is reachable from the second when it ends.
    stored: BTreeSet<(Slot, Slot)>,
}

struct Managed {
    name: String,
    /// The scope that the arm opens.
    depth: usize,
    transferable: bool,
}

struct Local {
    name: String,
    held: Held,
    /// The outermost scope whose values this one can share.
    reach: usize,
}

/// A body that a call can run.
struct Callee<'p> {
    params: &'p [Param],
    body: &'p Block,
    /// Whether the call creates the object that the body receives.
    builds: bool,
}

/// The results of every body, each found when first asked for.
struct Flows<'a, 'p> {
    checker: &'a Checker<'a>,
    declarations: &'a Declarations<'p>,
    /// `None` while the body is being walked.
    summaries: RefCell<HashMap<Span, Option<Rc<Summary>>>>,
    escapes: RefCell<BTreeMap<Span, Escape>>,
}

struct Escape {
    resource: String,
    how: String,
    transferable: bool,
}

struct Walk<'f, 'a, 'p> {
    flows: &'f Flows<'a, 'p>,
    scopes: Vec<Vec<Local>>,
    managed: Vec<Managed>,
    /// Where the function value being walked starts.
    base: usize,
    summary: Summary,
}

impl Checker<'_> {
    /// Reports the resources that leave the arm that closes them, and those
    /// that nothing closes, which their block closes instead.
    pub(super) fn report_resource_misuse(&mut self, program: &Program) {
        if self.sink.has_errors()
            || !(0..self.classes.len() as u32).any(|class| self.class_implements_resource(class))
        {
            return;
        }
        let declarations = Declarations::of(program);
        let flows = Flows {
            checker: self,
            declarations: &declarations,
            summaries: RefCell::default(),
            escapes: RefCell::default(),
        };
        let mut bodies: Vec<(&[Param], &Block)> = Vec::new();
        for function in &program.functions {
            bodies.push((&function.params, &function.body));
        }
        for class in declarations.classes.values() {
            for constructor in &class.constructors {
                bodies.push((&constructor.params, &constructor.body));
            }
        }
        for method in declarations.methods.values() {
            if let Some(body) = &method.body {
                bodies.push((&method.params, body));
            }
        }
        // The library is tested on its own.
        bodies.retain(|(_, body)| {
            let identity = self.sources.file(body.span.file).identity();
            !identity.is_some_and(|identity| identity.package.starts_with("std."))
        });
        bodies.sort_by_key(|(_, body)| body.span);
        bodies.dedup_by_key(|(_, body)| body.span);
        for (params, body) in &bodies {
            flows.summary(params, body);
        }
        flows.walk(&[], &program.body, program.span);

        let mut leaks = BTreeMap::new();
        for (_, body) in &bodies {
            flows.leaks(&body.statements, &mut leaks);
        }
        flows.leaks(&program.body, &mut leaks);

        let escapes = flows.escapes.take();
        for (at, escape) in escapes {
            let name = &escape.resource;
            self.error(
                codes::RESOURCE_ESCAPE,
                at,
                format!("`{name}` leaves the `match ... with` that closes it"),
                format!("it is {}, and it is already closed by then", escape.how),
                Some(if escape.transferable {
                    format!("write `transfer({name})` to hand it over open")
                } else {
                    format!("use `{name}` inside the block, and take out only what you read")
                }),
            );
        }
        for (at, (name, class)) in leaks {
            self.warning(
                codes::RESOURCE_NEVER_CLOSED,
                at,
                format!("`{name}` is never closed"),
                format!(
                    "`{class}` holds something that only `close()` releases, so the program closes it at the end of this block"
                ),
                Some(format!(
                    "open it with `match ... with {name}`, or call `{name}.close()`, to handle a failure to close it"
                )),
            );
            self.closed_by_block.insert(at, name.to_owned());
        }
    }

    fn class_of(&self, ty: Type) -> Option<u32> {
        match ty.base {
            Base::Class(id) => Some(id),
            Base::Instance(id) => Some(self.generic_instances[id as usize].class),
            _ => None,
        }
    }

    /// Whether a value of this type can be a resource or hold one.
    fn can_hold_resource(&self, ty: Type, seen: &mut HashSet<Base>) -> bool {
        if !seen.insert(ty.base) {
            return false;
        }
        let mut any = |types: &[Type]| types.iter().any(|&ty| self.can_hold_resource(ty, seen));
        let of_class = |id: u32| -> Vec<Type> {
            lineage(&self.classes, id)
                .flat_map(|id| &self.classes[id as usize].fields)
                .map(|field| field.ty)
                .collect()
        };
        let of_enum = |id: u32| -> Vec<Type> {
            let variants = self.enums[id as usize].variants.iter();
            variants
                .flat_map(|variant| variant.associated.iter().map(|field| field.ty))
                .collect()
        };
        match ty.base {
            Base::Void
            | Base::Never
            | Base::Null
            | Base::Int(_)
            | Base::Float(_)
            | Base::Decimal
            | Base::Char
            | Base::Boolean
            | Base::String
            | Base::Duration
            | Base::Instant
            | Base::TimeZone
            | Base::ZonedDateTime
            | Base::Period
            | Base::TimeShift
            | Base::Date
            | Base::Time
            | Base::DateTime
            | Base::Regex
            | Base::Singleton(_)
            | Base::ClassRef(_)
            | Base::Range(_) => false,
            Base::Class(id) => self.class_implements_resource(id) || any(&of_class(id)),
            Base::Instance(id) => {
                let instance = &self.generic_instances[id as usize];
                self.class_implements_resource(instance.class)
                    || any(&instance.args)
                    || any(&of_class(instance.class))
            }
            Base::Enum(id) => any(&of_enum(id)),
            Base::EnumInstance(id) => any(&self.enum_instances[id as usize].args),
            Base::Union(id) => {
                let members = self.unions[id as usize].iter();
                any(&members.map(|&base| Type::of(base)).collect::<Vec<_>>())
            }
            Base::Tuple(id) => any(&self.tuple_types[id as usize].elements),
            Base::Array(id) => any(&[self.array_types[id as usize]]),
            Base::Set(id) => any(&[self.set_types[id as usize]]),
            Base::List(id)
            | Base::Deque(id)
            | Base::Queue(id)
            | Base::Stack(id)
            | Base::PriorityQueue(id) => any(&[self.list_types[id as usize]]),
            Base::Map(id) => {
                let map = &self.map_types[id as usize];
                any(&[map.key, map.value])
            }
            _ => true,
        }
    }
}

impl<'a, 'p> Flows<'a, 'p> {
    fn summary(&self, params: &[Param], body: &Block) -> Option<Rc<Summary>> {
        if let Some(known) = self.summaries.borrow().get(&body.span) {
            return known.clone();
        }
        Some(self.walk(params, &body.statements, body.span))
    }

    fn walk(&self, params: &[Param], statements: &[Stmt], at: Span) -> Rc<Summary> {
        self.summaries.borrow_mut().insert(at, None);
        let params = params.iter().enumerate().map(|(index, param)| Local {
            name: param.name.name.clone(),
            held: Held::from([Origin::Received(Slot::Param(index))]),
            reach: 0,
        });
        let mut walk = Walk {
            flows: self,
            scopes: vec![params.collect()],
            managed: Vec::new(),
            base: 0,
            summary: Summary::default(),
        };
        walk.statements(statements);
        let summary = Rc::new(walk.summary);
        self.summaries
            .borrow_mut()
            .insert(at, Some(Rc::clone(&summary)));
        summary
    }

    fn ty(&self, expr: &Expr) -> Option<Type> {
        self.checker.expr_types.get(&expr.span()).copied()
    }

    fn resource_class(&self, ty: Type) -> Option<u32> {
        (self.checker.class_of(ty)).filter(|&class| self.checker.class_implements_resource(class))
    }

    fn function(&self, name: &Ident) -> Option<&'p FnDecl> {
        let name = (self.checker.aliases.get(&name.span)).unwrap_or(&name.name);
        self.declarations.functions.get(name.as_str()).copied()
    }

    /// The class that a call to `name` builds.
    fn built(&self, name: &Ident, at: Span) -> Option<u32> {
        let checker = self.checker;
        let name = checker.aliases.get(&name.span).unwrap_or(&name.name);
        (checker.resolved_constructions.get(&at).copied())
            .or_else(|| {
                let instance = checker.generic_constructions.get(&at)?;
                Some(checker.generic_instances[*instance as usize].class)
            })
            .or_else(|| checker.class_id(name))
    }

    /// The method `name` that a receiver of this class runs. One that a
    /// subclass replaces can be any of several.
    fn method(&self, class: u32, name: &str) -> Option<&'p MethodDecl> {
        let method = self.checker.classes[class as usize].method(name)?;
        if method.overridden {
            return None;
        }
        self.declarations.methods.get(&method.span).copied()
    }
}

/// The body that runs when `method` is called.
fn callee_of(method: &MethodDecl) -> Option<Callee<'_>> {
    Some(Callee {
        params: &method.params,
        body: method.body.as_ref()?,
        builds: false,
    })
}

impl Walk<'_, '_, '_> {
    fn scope<T>(&mut self, inside: impl FnOnce(&mut Self) -> T) -> T {
        self.scopes.push(Vec::new());
        let result = inside(self);
        self.scopes.pop();
        result
    }

    fn declare(&mut self, name: &Ident, held: Held, reach: usize) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(Local {
                name: name.name.clone(),
                held,
                reach,
            });
        }
    }

    fn local(&self, name: &str) -> Option<(usize, &Local)> {
        (self.scopes.iter().enumerate().rev()).find_map(|(depth, scope)| {
            let local = scope.iter().rev().find(|local| local.name == name)?;
            Some((depth, local))
        })
    }

    fn local_mut(&mut self, name: &str) -> Option<&mut Local> {
        (self.scopes.iter_mut().rev())
            .find_map(|scope| scope.iter_mut().rev().find(|local| local.name == name))
    }

    /// Reports the resources of `held` whose arm ends before the scope `depth`
    /// does, or before the whole body when there is none.
    fn leaves(&mut self, held: &Held, depth: usize, at: Span, how: impl Fn() -> String) {
        for origin in held {
            let Origin::Managed(id) = origin else {
                continue;
            };
            let managed = &self.managed[*id];
            if managed.depth <= depth {
                continue;
            }
            let mut escapes = self.flows.escapes.borrow_mut();
            escapes.entry(at).or_insert_with(|| Escape {
                resource: managed.name.clone(),
                how: how(),
                transferable: managed.transferable,
            });
        }
    }

    /// The outermost scope whose values `expr` can be.
    fn reach(&self, expr: &Expr) -> usize {
        match expr {
            Expr::This(_) | Expr::Super(_) => 0,
            Expr::Path(path) => self
                .local(&path.name)
                .map_or(self.scopes.len() - 1, |(_, local)| local.reach),
            Expr::Field(e) => self.reach(&e.object),
            Expr::Index(e) => self.reach(&e.receiver),
            Expr::Cast(e) => self.reach(&e.expr),
            Expr::Ternary(e) => self.reach(&e.when_true).min(self.reach(&e.when_false)),
            Expr::Binary(e) if e.op == BinaryOp::Coalesce => {
                self.reach(&e.left).min(self.reach(&e.right))
            }
            _ => self.scopes.len() - 1,
        }
    }

    /// Puts what `held` has inside the object that `target` names.
    fn store(&mut self, held: &Held, target: &Expr, at: Span) {
        if held.is_empty() {
            return;
        }
        let reach = self.reach(target);
        let shown = match target {
            Expr::Path(path) => format!("`{}`", path.name),
            Expr::This(_) => "`this`".to_owned(),
            _ => "an object".to_owned(),
        };
        self.leaves(held, reach, at, || {
            format!("stored in {shown}, which lasts longer")
        });
        let root = self.value(target);
        if reach == 0 {
            for from in received(held) {
                for to in received(&root) {
                    if from != to {
                        self.summary.stored.insert((from, to));
                    }
                }
            }
        }
        let mut object = target;
        loop {
            object = match object {
                Expr::Field(field) => &field.object,
                Expr::Index(index) => &index.receiver,
                _ => break,
            };
        }
        if let Expr::Path(path) = object
            && let Some(local) = self.local_mut(&path.name)
        {
            local.held.extend(held);
        }
    }

    fn assign(&mut self, target: &AssignTarget, held: Held, at: Span) {
        match target {
            AssignTarget::Name(name) => {
                let Some((depth, _)) = self.local(&name.name) else {
                    return;
                };
                self.leaves(&held, depth, at, || {
                    format!("kept in `{}`, which lasts longer", name.name)
                });
                if let Some(local) = self.local_mut(&name.name) {
                    local.held.extend(held);
                }
            }
            AssignTarget::Field(field) => self.store(&held, &field.object, at),
            AssignTarget::Index(index) => {
                self.value(&index.index);
                self.store(&held, &index.receiver, at);
            }
            AssignTarget::Slice(slice) => self.store(&held, &slice.receiver, at),
        }
    }

    fn give_back(&mut self, held: &Held, at: Span, how: &str) {
        self.leaves(held, self.base, at, || how.to_owned());
        if self.base == 0 {
            self.summary.returned.extend(received(held));
        }
    }

    fn block(&mut self, block: &Block) {
        self.scope(|walk| walk.statements(&block.statements));
    }

    /// Walks a block whose last expression is its value.
    fn block_value(&mut self, block: &Block) -> Held {
        self.scope(|walk| match block.statements.split_last() {
            Some((Stmt::Expr(last), before)) => {
                walk.statements(before);
                walk.value(&last.expr)
            }
            _ => {
                walk.statements(&block.statements);
                Held::new()
            }
        })
    }

    fn arm_body(&mut self, body: &ArmBody, used: bool) -> Held {
        match body {
            ArmBody::Expr(Expr::Match(nested)) if !used => self.matched(nested, false),
            ArmBody::Expr(value) => self.value(value),
            ArmBody::Block(block) if used => self.block_value(block),
            ArmBody::Block(block) => {
                self.block(block);
                Held::new()
            }
        }
    }

    fn statements(&mut self, statements: &[Stmt]) {
        for statement in statements {
            self.statement(statement);
        }
    }

    fn statement(&mut self, statement: &Stmt) {
        match statement {
            Stmt::Let(s) => {
                let (held, reach) = match &s.init {
                    Some(init) => (self.value(init), self.reach(init)),
                    None => (Held::new(), self.scopes.len() - 1),
                };
                self.pattern(&s.pattern, &held, reach);
            }
            Stmt::MultiLet(s) => {
                for (index, name) in s.names.iter().enumerate() {
                    let init = s.inits.get(index);
                    let held = init.map(|init| self.value(init)).unwrap_or_default();
                    let reach = init.map_or(self.scopes.len() - 1, |init| self.reach(init));
                    self.declare(name, held, reach);
                }
            }
            Stmt::Assign(s) => {
                let held = self.value(&s.value);
                self.assign(&s.target, held, s.value.span());
            }
            Stmt::MultiAssign(s) => {
                let held: Vec<Held> = s.values.iter().map(|value| self.value(value)).collect();
                for ((target, held), value) in s.targets.iter().zip(held).zip(&s.values) {
                    self.assign(target, held, value.span());
                }
            }
            Stmt::If(s) => {
                self.conditional(s, false);
            }
            Stmt::Loop(s) => self.scope(|walk| {
                if let Some(init) = &s.init {
                    walk.statement(init);
                }
                if let Some(condition) = &s.condition {
                    walk.value(condition);
                }
                walk.block(&s.body);
                if let Some(step) = &s.step {
                    walk.statement(step);
                }
            }),
            Stmt::ForIn(s) => {
                let held = self.value(&s.iterable);
                let reach = self.reach(&s.iterable);
                self.scope(|walk| {
                    walk.declare(&s.binding, held, reach);
                    walk.block(&s.body);
                });
            }
            Stmt::Return(s) => {
                if let Some(value) = &s.value {
                    let held = self.value(value);
                    self.give_back(&held, value.span(), "returned");
                }
            }
            Stmt::Yield(s) => {
                let held = self.value(&s.value);
                self.give_back(&held, s.value.span(), "given by `yield`");
            }
            Stmt::Throw(s) => {
                if let Some(value) = &s.value {
                    let held = self.value(value);
                    self.leaves(&held, self.base, value.span(), || "thrown".to_owned());
                }
            }
            Stmt::Expr(s) => match &s.expr {
                Expr::Match(matched) => {
                    self.matched(matched, false);
                }
                Expr::If(conditional) => {
                    self.conditional(conditional, false);
                }
                expr => {
                    self.value(expr);
                }
            },
            Stmt::Block(b) => self.block(b),
            // Its direct bindings stay visible after the closing brace.
            Stmt::Concurrent(s) => self.statements(&s.body.statements),
            Stmt::Parallel(s) => self.block(&s.body),
            Stmt::Unsafe(s) => self.block(&s.body),
            Stmt::Commit(s) => self.block(&s.body),
            Stmt::Try(s) => {
                self.block(&s.body);
                for catch in &s.catches {
                    self.scope(|walk| {
                        walk.declare(&catch.binding, Held::new(), walk.scopes.len() - 1);
                        walk.block(&catch.body);
                    });
                }
                if let Some(finally) = &s.finally {
                    self.block(finally);
                }
            }
            Stmt::LocalClass(_) | Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }

    /// Declares the names of a pattern, each with what the whole value holds.
    fn pattern(&mut self, pattern: &Pattern, held: &Held, reach: usize) {
        let mut names: Vec<&Ident> = Vec::new();
        match pattern {
            Pattern::Binding(name) => names.push(name),
            Pattern::Variant(variant) => {
                for part in &variant.bindings {
                    self.pattern(part, held, reach);
                }
            }
            Pattern::Tuple(tuple) => {
                for part in &tuple.elements {
                    self.pattern(part, held, reach);
                }
            }
            Pattern::Collection(collection) => {
                for part in &collection.elements {
                    self.pattern(part, held, reach);
                }
                names.extend(&collection.rest);
            }
            Pattern::Object(object) => {
                let fields = object.fields.iter();
                names.extend(fields.map(|field| field.binding.as_ref().unwrap_or(&field.name)));
                names.extend(&object.rest);
            }
            Pattern::Regex(regex) => {
                if let Some(name) = &regex.binding {
                    self.declare(name, Held::new(), reach);
                }
            }
            _ => {}
        }
        for name in names {
            self.declare(name, held.clone(), reach);
        }
    }

    fn conditional(&mut self, s: &IfStmt, used: bool) -> Held {
        self.value(&s.condition);
        let mut branch = |block: &Block| {
            if used {
                self.block_value(block)
            } else {
                self.block(block);
                Held::new()
            }
        };
        let mut held = branch(&s.then_branch);
        match &s.else_branch {
            Some(ElseBranch::Block(block)) => held.extend(branch(block)),
            Some(ElseBranch::If(nested)) => held.extend(self.conditional(nested, used)),
            None => {}
        }
        held
    }

    fn manage(&mut self, name: &Ident, resource: Option<Type>) {
        let transferable = resource
            .and_then(|ty| self.flows.checker.class_of(ty))
            .is_some_and(|class| self.flows.checker.class_implements_transferable(class));
        let depth = self.scopes.len() - 1;
        let id = self.managed.len();
        self.managed.push(Managed {
            name: name.name.clone(),
            depth,
            transferable,
        });
        self.declare(name, Held::from([Origin::Managed(id)]), depth);
    }

    /// The resource inside what `expr` gives, when it is a `Result`.
    fn acquired(&self, expr: &Expr) -> Option<Type> {
        let ty = self.flows.ty(expr)?;
        let result = self.flows.checker.result_type_arguments(ty);
        Some(result.map_or(ty, |(resource, _)| resource))
    }

    fn matched(&mut self, e: &MatchExpr, used: bool) -> Held {
        let mut result = Held::new();
        let mut give = |walk: &mut Self, held: Held, at: Span| {
            let outside = walk.scopes.len() - 1;
            walk.leaves(&held, outside, at, || "the value of the `match`".to_owned());
            result.extend(held.into_iter().filter(|origin| match origin {
                Origin::Managed(id) => walk.managed[*id].depth <= outside,
                Origin::Received(_) => true,
            }));
        };
        if let Some(body) = &e.body {
            for acquisition in &e.acquisitions {
                self.value(&acquisition.expr);
            }
            let held = self.scope(|walk| {
                for acquisition in &e.acquisitions {
                    let resource = walk.acquired(&acquisition.expr);
                    walk.manage(&acquisition.binding, resource);
                }
                walk.arm_body(body, used)
            });
            give(self, held, body.span());
            if let Some(error) = &e.error {
                let held = self.scope(|walk| {
                    walk.pattern(&error.pattern, &Held::new(), walk.scopes.len() - 1);
                    walk.arm_body(&error.body, used)
                });
                give(self, held, error.body.span());
            }
            return result;
        }
        let scrutinee = self.value(&e.scrutinee);
        let reach = self.reach(&e.scrutinee);
        let resource = self.acquired(&e.scrutinee);
        for arm in &e.arms {
            let held = self.scope(|walk| {
                walk.pattern(&arm.pattern, &scrutinee, reach);
                if let Some(name) = &e.with_binding
                    && walk.scopes[walk.scopes.len() - 1]
                        .iter()
                        .any(|local| local.name == name.name)
                {
                    walk.manage(name, resource);
                }
                walk.arm_body(&arm.body, used)
            });
            give(self, held, arm.body.span());
        }
        result
    }

    /// What the value of `expr` can hold. Every expression is walked once, for
    /// what it stores.
    fn value(&mut self, expr: &Expr) -> Held {
        let held = self.parts(expr);
        let holds = held.is_empty()
            || (self.flows.ty(expr)).is_none_or(|ty| {
                let seen = &mut HashSet::new();
                self.flows.checker.can_hold_resource(ty, seen)
            });
        if holds { held } else { Held::new() }
    }

    fn all<'e>(&mut self, parts: impl IntoIterator<Item = &'e Expr>) -> Held {
        let mut held = Held::new();
        for part in parts {
            held.extend(self.value(part));
        }
        held
    }

    fn parts(&mut self, expr: &Expr) -> Held {
        match expr {
            Expr::This(_) => Held::from([Origin::Received(Slot::Receiver)]),
            Expr::Path(path) => self
                .local(&path.name)
                .map(|(_, local)| local.held.clone())
                .unwrap_or_default(),
            Expr::Field(field) => {
                let held = self.value(&field.object);
                // A part of a resource is not the resource.
                let object = self.flows.ty(&field.object);
                match object.and_then(|ty| self.flows.resource_class(ty)) {
                    Some(_) => Held::new(),
                    None => held,
                }
            }
            Expr::Index(e) => {
                self.value(&e.index);
                self.value(&e.receiver)
            }
            Expr::Slice(e) => self.value(&e.receiver),
            Expr::Cast(e) => self.value(&e.expr),
            Expr::Satisfies(e) => self.value(&e.expr),
            Expr::Transfer(e) => {
                self.value(&e.expr);
                Held::new()
            }
            Expr::Ternary(e) => {
                self.value(&e.condition);
                self.all([&*e.when_true, &*e.when_false])
            }
            Expr::Binary(e) => {
                let held = self.all([&*e.left, &*e.right]);
                match e.op {
                    BinaryOp::Coalesce => held,
                    _ => Held::new(),
                }
            }
            Expr::Unary(e) => {
                self.value(&e.operand);
                Held::new()
            }
            Expr::Tuple(e) => self.all(&e.elements),
            Expr::Collection(e) => self.all(e.elements.iter().map(|element| match element {
                CollectionElement::Scalar(value) => value,
                CollectionElement::Spread(spread) => &spread.expr,
            })),
            Expr::Object(e) => self.all(e.elements.iter().map(|element| match element {
                ObjectLiteralElement::Field(field) => &field.value,
                ObjectLiteralElement::Spread(spread) => &spread.expr,
            })),
            Expr::If(e) => self.conditional(e, true),
            Expr::Match(e) => self.matched(e, true),
            Expr::Lambda(e) => {
                let outer = self.base;
                self.scope(|walk| {
                    walk.base = walk.scopes.len() - 1;
                    for param in &e.params {
                        walk.declare(&param.name, Held::new(), walk.base);
                    }
                    match &*e.body {
                        LambdaBody::Expr(body) => {
                            walk.value(body);
                        }
                        LambdaBody::Block(body) => walk.block(body),
                    }
                });
                self.base = outer;
                self.captured(expr)
            }
            Expr::Spawn(e) => {
                let outer = std::mem::replace(&mut self.base, self.scopes.len() - 1);
                match &e.body {
                    SpawnBody::Expr(body) => {
                        self.value(body);
                    }
                    SpawnBody::Block(body) => self.block(body),
                }
                self.base = outer;
                self.captured(expr)
            }
            Expr::Unsafe(e) => self.block_value(&e.body),
            Expr::Commit(e) => self.block_value(&e.body),
            Expr::Parallel(e) => self.block_value(&e.body),
            Expr::Interpolated(e) => {
                for part in &e.parts {
                    if let InterpolatedPart::Expr(value) = part {
                        self.value(value);
                    }
                }
                Held::new()
            }
            Expr::Println(e) => {
                self.all(&e.args);
                Held::new()
            }
            Expr::Call(call) => self.call(call),
            _ => Held::new(),
        }
    }

    /// What a function value keeps of the names that it uses.
    fn captured(&mut self, function: &Expr) -> Held {
        let mut held = Held::new();
        each_expression(function, &mut |expr| match expr {
            Expr::Path(path) => {
                if let Some((_, local)) = self.local(&path.name) {
                    held.extend(&local.held);
                }
            }
            Expr::This(_) => {
                held.insert(Origin::Received(Slot::Receiver));
            }
            _ => {}
        });
        held
    }

    fn call(&mut self, call: &CallExpr) -> Held {
        let flows = self.flows;
        let mut receiver: Option<&Expr> = None;
        let mut received = Held::new();
        let mut callee = None;
        // Whether the result has the arguments in it, as `Ok(value)` does.
        let mut wraps = false;
        let mut builtin = None;
        match &*call.callee {
            Expr::Path(path) => {
                if let Some((_, local)) = self.local(&path.name) {
                    received = local.held.clone();
                    self.all(call.args.iter().map(|argument| &argument.value));
                    return received;
                }
                if let Some(function) = flows.function(path) {
                    callee = Some(Callee {
                        params: &function.params,
                        body: &function.body,
                        builds: false,
                    });
                } else if let Some(class) = flows.built(path, call.span) {
                    let constructor =
                        flows
                            .checker
                            .constructor_at(flows.declarations, class, call.span);
                    callee = constructor.map(|constructor| Callee {
                        params: &constructor.params,
                        body: &constructor.body,
                        builds: true,
                    });
                    wraps = callee.is_none();
                } else {
                    wraps = matches!(path.name.as_str(), "Ok" | "Error");
                }
            }
            Expr::Variant(_) => wraps = true,
            Expr::Field(field) if flows.checker.variant_accesses.contains(&field.span) => {
                wraps = true;
            }
            Expr::Field(field) => {
                let name = field.name.name.as_str();
                let class = match &*field.object {
                    Expr::Path(path) if self.local(&path.name).is_none() => {
                        flows.built(path, field.object.span())
                    }
                    object => {
                        received = self.value(object);
                        receiver = Some(object);
                        let ty = flows.ty(object);
                        if let Some(ty) = ty
                            && !matches!(ty.base, Base::Contract(_) | Base::ContractInstance(_))
                            && flows.checker.class_of(ty).is_none()
                        {
                            builtin = Some(name);
                        }
                        ty.and_then(|ty| flows.checker.class_of(ty))
                    }
                };
                callee = (class.and_then(|class| flows.method(class, name))).and_then(callee_of);
            }
            other => {
                received = self.value(other);
            }
        }

        let arguments: Vec<Held> = (call.args.iter())
            .map(|argument| self.value(&argument.value))
            .collect();
        if let Some(name) = builtin {
            if KEEPS.contains(&name)
                && let Some(receiver) = receiver
            {
                for (held, argument) in arguments.iter().zip(&call.args) {
                    self.store(held, receiver, argument.value.span());
                }
            }
            return received;
        }
        let mut result = Held::new();
        if wraps {
            result.extend(arguments.iter().flatten());
        }
        let Some(callee) = callee else {
            return result;
        };
        let given = |index: usize| {
            let name = callee.params.get(index).map(|param| &param.name.name);
            (call.args.iter().position(|argument| {
                argument.name.as_ref().map(|name| &name.name) == name && name.is_some()
            }))
            .or_else(|| {
                let argument = call.args.get(index)?;
                argument.name.is_none().then_some(index)
            })
        };
        let none = Held::new();
        let held_by = |slot: Slot| match slot {
            Slot::Receiver => &received,
            Slot::Param(index) => given(index).map_or(&none, |index| &arguments[index]),
        };
        if callee.builds {
            for (index, param) in callee.params.iter().enumerate() {
                if param.promoted.is_some() {
                    result.extend(held_by(Slot::Param(index)));
                }
            }
        }
        let Some(summary) = flows.summary(callee.params, callee.body) else {
            return result;
        };
        for &slot in &summary.returned {
            result.extend(held_by(slot));
        }
        for &(from, to) in &summary.stored {
            let held = held_by(from).clone();
            match to {
                Slot::Receiver if callee.builds => result.extend(held),
                Slot::Receiver => {
                    if let Some(receiver) = receiver {
                        self.store(&held, receiver, call.span);
                    }
                }
                Slot::Param(index) => {
                    if let Some(index) = given(index) {
                        self.store(&held, &call.args[index].value, call.span);
                    }
                }
            }
        }
        result
    }
}

fn received(held: &Held) -> impl Iterator<Item = Slot> + '_ {
    held.iter().filter_map(|origin| match origin {
        Origin::Received(slot) => Some(*slot),
        Origin::Managed(_) => None,
    })
}
