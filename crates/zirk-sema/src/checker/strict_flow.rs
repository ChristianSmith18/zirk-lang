//! Keeps `inmut::strict` true beyond the body that declares it.
//!
//! Every binding that can hold a reference has a node, and two bindings that
//! may reach the same value share one. A node remembers that something writes
//! to the value and that an `inmut::strict` binding holds it; having both is an
//! error. Each node has one `inner` node for whatever is reached through the
//! value (elements, fields, payloads), which is its own inner node.
//!
//! A call does not merge the caller's values with the callee's parameters.
//! It applies what the callee's body established about them: which are written,
//! which are held strict, and which may reach the same value. The bodies are
//! walked until none of that changes.

use super::*;

/// Methods of built-in types that change their receiver.
const WRITING: &[&str] = &[
    "add",
    "insert",
    "remove",
    "remove_at",
    "splice",
    "clear",
    "copy_from",
    "fill",
    "set",
    "sort",
    "sort_unstable",
    "sort_by",
    "sort_with",
    "reverse",
    "pop",
    "push",
    "push_front",
    "push_back",
    "pop_front",
    "pop_back",
    "enqueue",
    "dequeue",
    "get_or_insert_with",
];

/// Writing methods whose argument is itself a collection of values to keep.
const KEEPS_ELEMENTS_OF: &[&str] = &["copy_from", "splice"];

/// Methods that keep an argument inside their receiver.
const KEEPS: &[&str] = &[
    "add",
    "insert",
    "set",
    "fill",
    "push",
    "push_front",
    "push_back",
    "enqueue",
    "get_or_insert_with",
    "send",
    "try_send",
    "store",
    "exchange",
    "compare_exchange",
];

/// Methods that answer a new collection sharing the receiver's elements.
const NEW_CONTAINER: &[&str] = &[
    "filter",
    "clone",
    "to_list",
    "to_array",
    "to_set",
    "to_map",
    "take",
    "skip",
    "zip",
    "enumerate",
    "chain",
    "flatten",
    "iterator",
    "keys",
    "values",
    "entries",
    "view",
    "windows_view",
    "collect",
    "drain",
    "split",
    "remainder",
];

/// Methods whose new collection holds what their callback answers.
const FROM_CALLBACK: &[&str] = &["map", "flat_map", "map_values"];

/// Synchronizers change through their own methods by design.
fn is_synchronizer(base: Base) -> bool {
    matches!(base, Base::Channel(_) | Base::Mutex(_))
}

/// Whether a value of this type has nothing that could be written through it.
fn is_plain(ty: Type) -> bool {
    matches!(
        ty.base,
        Base::Void
            | Base::Never
            | Base::Null
            | Base::Int(_)
            | Base::Float(_)
            | Base::Decimal
            | Base::Char
            | Base::Boolean
            | Base::Duration
            | Base::Instant
            | Base::Function(_)
            // Atomics exist to be changed through shared references.
            | Base::Atomic(_)
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Binding(Span),
    Value(Span),
    Spread(Span),
    This(Span),
    Result(Span),
    Thrown,
}

#[derive(Clone)]
struct Written {
    at: Span,
    how: String,
}

#[derive(Default)]
struct Node {
    parent: usize,
    inner: Option<usize>,
    written: Option<Written>,
    /// The `inmut::strict` holder of the value, by name.
    frozen: Option<Arc<str>>,
}

#[derive(Default)]
struct Graph {
    nodes: Vec<Node>,
    keys: HashMap<Key, usize>,
    changed: bool,
}

impl Graph {
    fn fresh(&mut self) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node {
            parent: id,
            ..Node::default()
        });
        id
    }

    fn node(&mut self, key: Key) -> usize {
        match self.keys.get(&key) {
            Some(&id) => id,
            None => {
                let id = self.fresh();
                self.keys.insert(key, id);
                id
            }
        }
    }

    fn find(&mut self, mut id: usize) -> usize {
        while self.nodes[id].parent != id {
            self.nodes[id].parent = self.nodes[self.nodes[id].parent].parent;
            id = self.nodes[id].parent;
        }
        id
    }

    fn inner(&mut self, id: usize) -> usize {
        let id = self.find(id);
        if let Some(inner) = self.nodes[id].inner {
            return self.find(inner);
        }
        let inner = self.fresh();
        self.nodes[inner].inner = Some(inner);
        self.nodes[inner].frozen = self.nodes[id].frozen.clone();
        self.nodes[id].inner = Some(inner);
        inner
    }

    fn unify(&mut self, left: usize, right: usize) {
        let mut pending = vec![(left, right)];
        while let Some((left, right)) = pending.pop() {
            let (left, right) = (self.find(left), self.find(right));
            if left == right {
                continue;
            }
            self.changed = true;
            let written = self.nodes[right].written.take();
            let frozen = self.nodes[right].frozen.take();
            let inner = self.nodes[right].inner.take();
            self.nodes[right].parent = left;
            if self.nodes[left].written.is_none() {
                self.nodes[left].written = written;
            }
            if self.nodes[left].frozen.is_none() {
                self.nodes[left].frozen = frozen;
            }
            match (self.nodes[left].inner, inner) {
                (Some(a), Some(b)) => pending.push((a, b)),
                (None, Some(b)) => self.nodes[left].inner = Some(b),
                _ => {}
            }
        }
    }

    fn write(&mut self, id: usize, at: Span, how: impl FnOnce() -> String) {
        let id = self.find(id);
        if self.nodes[id].written.is_none() {
            self.nodes[id].written = Some(Written { at, how: how() });
            self.changed = true;
        }
    }

    /// Freezing reaches everything inside the value.
    fn freeze(&mut self, id: usize, holder: &Arc<str>) {
        for id in [self.find(id), self.inner(id)] {
            if self.nodes[id].frozen.is_none() {
                self.nodes[id].frozen = Some(holder.clone());
                self.changed = true;
            }
        }
    }

    fn frozen(&mut self, id: usize) -> Option<Arc<str>> {
        let id = self.find(id);
        self.nodes[id].frozen.clone()
    }

    fn written(&mut self, id: usize) -> Option<Written> {
        let id = self.find(id);
        self.nodes[id].written.clone()
    }
}

/// A body a call can reach.
#[derive(Clone)]
struct Callee {
    span: Span,
    name: String,
    params: Vec<Param>,
    has_receiver: bool,
    has_body: bool,
}

#[derive(Default)]
struct Index<'p> {
    functions: HashMap<&'p str, &'p FnDecl>,
    classes: HashMap<&'p str, &'p ClassDecl>,
    contracts: HashMap<&'p str, &'p ContractDecl>,
    enums: HashSet<&'p str>,
}

#[derive(Clone, Copy)]
struct Local {
    node: Option<usize>,
    /// The lambda an immutable binding holds, so calling it uses its body.
    lambda: Option<Span>,
}

struct Walk<'a, 'p> {
    checker: &'a Checker<'a>,
    index: &'a Index<'p>,
    graph: Graph,
    scopes: Vec<HashMap<String, Local>>,
    lambdas: HashMap<Span, Vec<Param>>,
    /// Whether anything is `inmut::strict` at all.
    strict: bool,
    this: Option<usize>,
    result: Span,
    class: Option<&'p str>,
}

impl<'a, 'p> Walk<'a, 'p> {
    fn ty(&self, expr: &Expr) -> Option<Type> {
        self.checker.expr_types.get(&expr.span()).copied()
    }

    /// The node of an expression's value, unless its type is plain.
    fn value(&mut self, expr: &Expr) -> Option<usize> {
        let node = self.expr(expr);
        match self.ty(expr) {
            Some(ty) if is_plain(ty) => None,
            _ => node,
        }
    }

    fn temp(&mut self, at: Span) -> usize {
        self.graph.node(Key::Value(at))
    }

    fn link(&mut self, left: usize, right: Option<usize>) {
        if let Some(right) = right {
            self.graph.unify(left, right);
        }
    }

    /// `value` is kept inside `container`.
    fn keep(&mut self, container: usize, value: Option<usize>) {
        if value.is_some() {
            let inner = self.graph.inner(container);
            self.link(inner, value);
        }
    }

    fn lookup(&self, name: &str) -> Option<Local> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    fn declare(&mut self, name: &Ident) -> usize {
        let node = self.graph.node(Key::Binding(name.span));
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                name.name.clone(),
                Local {
                    node: Some(node),
                    lambda: None,
                },
            );
        }
        node
    }

    fn hold_strict(&mut self, name: &str, node: usize) {
        self.strict = true;
        self.graph.freeze(node, &Arc::from(name));
    }

    fn bind(&mut self, mutability: Mutability, name: &Ident, init: Option<&Expr>) {
        let lambda = match init {
            Some(Expr::Lambda(lambda)) if mutability != Mutability::Mutable => Some(lambda.span),
            _ => None,
        };
        let value = init.and_then(|init| self.value(init));
        let plain = init.and_then(|init| self.ty(init)).is_some_and(is_plain);
        let node = self.declare(name);
        self.link(node, value);
        if let Some(scope) = self.scopes.last_mut()
            && let Some(local) = scope.get_mut(&name.name)
        {
            local.lambda = lambda;
        }
        if mutability == Mutability::Strict && !plain {
            self.hold_strict(&name.name, node);
        }
    }

    fn pattern(&mut self, pattern: &Pattern, value: Option<usize>) {
        match pattern {
            Pattern::Binding(name) => {
                let node = self.declare(name);
                self.link(node, value);
            }
            Pattern::Variant(variant) => {
                let inner = value.map(|v| self.graph.inner(v));
                for pattern in &variant.bindings {
                    self.pattern(pattern, inner);
                }
            }
            Pattern::Tuple(tuple) => {
                let inner = value.map(|v| self.graph.inner(v));
                for pattern in &tuple.elements {
                    self.pattern(pattern, inner);
                }
            }
            Pattern::Collection(collection) => {
                let inner = value.map(|v| self.graph.inner(v));
                for pattern in &collection.elements {
                    self.pattern(pattern, inner);
                }
                if let Some(rest) = &collection.rest {
                    let node = self.declare(rest);
                    self.keep(node, inner);
                }
            }
            Pattern::Object(object) => {
                let inner = value.map(|v| self.graph.inner(v));
                for field in &object.fields {
                    let node = self.declare(field.binding.as_ref().unwrap_or(&field.name));
                    self.link(node, inner);
                }
                if let Some(rest) = &object.rest {
                    let node = self.declare(rest);
                    self.keep(node, inner);
                }
            }
            Pattern::Regex(regex) => {
                if let Some(binding) = &regex.binding {
                    self.declare(binding);
                }
            }
            _ => {}
        }
    }

    /// The class that declares a field, and its declaration.
    fn field_mutability(&self, object: &Expr, name: &str) -> Option<Mutability> {
        let ty = self.ty(object).or_else(|| match object {
            Expr::This(_) => self.class.and_then(|class| {
                let id = self.checker.classes.iter().position(|c| c.name == class)?;
                Some(Type::of(Base::Class(id as u32)))
            }),
            _ => None,
        })?;
        let id = self.class_of(ty)?;
        self.checker.classes[id as usize]
            .field(name)
            .map(|field| field.mutability)
    }

    fn class_of(&self, ty: Type) -> Option<u32> {
        match ty.base {
            Base::Class(id) => Some(id),
            Base::Instance(id) => Some(self.checker.generic_instances[id as usize].class),
            _ => None,
        }
    }

    fn place(&mut self, target: &AssignTarget, value: Option<usize>) {
        match target {
            AssignTarget::Name(name) => {
                if let Some(node) = self.lookup(&name.name).and_then(|local| local.node) {
                    self.link(node, value);
                }
            }
            AssignTarget::Field(field) => {
                let object = self.expr(&field.object);
                if let Some(object) = object {
                    self.graph.write(object, field.span, || {
                        format!("field `{}` is written here", field.name.name)
                    });
                    self.keep(object, value);
                }
                if self.field_mutability(&field.object, &field.name.name)
                    == Some(Mutability::Strict)
                    && let Some(value) = value
                {
                    self.hold_strict(&field.name.name, value);
                }
            }
            AssignTarget::Index(index) => {
                let receiver = self.expr(&index.receiver);
                self.expr(&index.index);
                if let Some(receiver) = receiver {
                    self.graph.write(receiver, index.span, || {
                        "an element is written here".to_owned()
                    });
                    self.keep(receiver, value);
                }
            }
            AssignTarget::Slice(slice) => {
                let receiver = self.expr(&slice.receiver);
                for bound in [&slice.start, &slice.end, &slice.step]
                    .into_iter()
                    .flatten()
                {
                    self.expr(bound);
                }
                if let Some(receiver) = receiver {
                    self.graph.write(receiver, slice.span, || {
                        "a slice is replaced here".to_owned()
                    });
                    let elements = value.map(|v| self.graph.inner(v));
                    self.keep(receiver, elements);
                }
            }
        }
    }

    fn block(&mut self, block: &Block) {
        self.scopes.push(HashMap::new());
        self.statements(&block.statements);
        self.scopes.pop();
    }

    /// A block used as a value: its last expression is what it answers.
    fn block_value(&mut self, block: &Block, result: usize) {
        self.scopes.push(HashMap::new());
        if let Some((last, rest)) = block.statements.split_last() {
            self.statements(rest);
            match last {
                Stmt::Expr(last) => {
                    let value = self.value(&last.expr);
                    self.link(result, value);
                }
                other => self.statement(other),
            }
        }
        self.scopes.pop();
    }

    fn statements(&mut self, statements: &[Stmt]) {
        for statement in statements {
            self.statement(statement);
        }
    }

    fn statement(&mut self, statement: &Stmt) {
        match statement {
            Stmt::Let(s) => match &s.pattern {
                Pattern::Binding(name) => self.bind(s.mutability, name, s.init.as_ref()),
                pattern => {
                    let value = s.init.as_ref().and_then(|init| self.value(init));
                    self.pattern(pattern, value);
                    if s.mutability == Mutability::Strict
                        && let Some(value) = value
                    {
                        self.hold_strict("this destructuring", value);
                    }
                }
            },
            Stmt::MultiLet(s) => {
                for (index, name) in s.names.iter().enumerate() {
                    self.bind(s.mutability, name, s.inits.get(index));
                }
            }
            Stmt::Assign(s) => {
                let value = self.value(&s.value);
                self.place(&s.target, value);
            }
            Stmt::MultiAssign(s) => {
                let values: Vec<_> = s.values.iter().map(|v| self.value(v)).collect();
                for (target, value) in s.targets.iter().zip(values) {
                    self.place(target, value);
                }
            }
            Stmt::If(s) => self.if_statement(s, None),
            Stmt::Loop(s) => {
                self.scopes.push(HashMap::new());
                if let Some(init) = &s.init {
                    self.statement(init);
                }
                if let Some(condition) = &s.condition {
                    self.expr(condition);
                }
                self.block(&s.body);
                if let Some(step) = &s.step {
                    self.statement(step);
                }
                self.scopes.pop();
            }
            Stmt::ForIn(s) => {
                let iterable = self.value(&s.iterable);
                self.scopes.push(HashMap::new());
                let node = self.declare(&s.binding);
                let element = iterable.map(|v| self.graph.inner(v));
                self.link(node, element);
                self.block(&s.body);
                self.scopes.pop();
            }
            Stmt::Return(s) => {
                if let Some(value) = &s.value {
                    let value = self.value(value);
                    let result = self.graph.node(Key::Result(self.result));
                    self.link(result, value);
                }
            }
            Stmt::Throw(s) => {
                if let Some(value) = &s.value {
                    let value = self.value(value);
                    let thrown = self.graph.node(Key::Thrown);
                    self.link(thrown, value);
                }
            }
            Stmt::Expr(s) => {
                self.expr(&s.expr);
            }
            Stmt::Block(b) => self.block(b),
            // Its direct bindings stay visible after the closing brace.
            Stmt::Concurrent(s) => self.statements(&s.body.statements),
            Stmt::Parallel(s) => self.block(&s.body),
            Stmt::Unsafe(s) => self.block(&s.body),
            Stmt::Commit(s) => self.block(&s.body),
            Stmt::Try(s) => {
                self.block(&s.body);
                for catch in &s.catches {
                    self.scopes.push(HashMap::new());
                    let node = self.declare(&catch.binding);
                    let thrown = self.graph.node(Key::Thrown);
                    self.graph.unify(node, thrown);
                    self.block(&catch.body);
                    self.scopes.pop();
                }
                if let Some(finally) = &s.finally {
                    self.block(finally);
                }
            }
            Stmt::LocalClass(_) | Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }

    fn if_statement(&mut self, s: &IfStmt, result: Option<usize>) {
        self.expr(&s.condition);
        let branch = |walk: &mut Self, block: &Block| match result {
            Some(result) => walk.block_value(block, result),
            None => walk.block(block),
        };
        branch(self, &s.then_branch);
        match &s.else_branch {
            Some(ElseBranch::Block(block)) => branch(self, block),
            Some(ElseBranch::If(inner)) => self.if_statement(inner, result),
            None => {}
        }
    }

    fn lambda(&mut self, lambda: &LambdaExpr) {
        self.lambdas.insert(lambda.span, lambda.params.clone());
        let outer_result = std::mem::replace(&mut self.result, lambda.span);
        self.scopes.push(HashMap::new());
        for param in &lambda.params {
            self.declare(&param.name);
        }
        match &*lambda.body {
            LambdaBody::Expr(body) => {
                let value = self.value(body);
                let result = self.graph.node(Key::Result(lambda.span));
                self.link(result, value);
            }
            LambdaBody::Block(body) => self.block(body),
        }
        self.scopes.pop();
        self.result = outer_result;
    }

    fn match_arm(&mut self, arm: &MatchArm, scrutinee: Option<usize>, result: usize) {
        self.scopes.push(HashMap::new());
        self.pattern(&arm.pattern, scrutinee);
        self.arm_body(&arm.body, result);
        self.scopes.pop();
    }

    fn arm_body(&mut self, body: &ArmBody, result: usize) {
        match body {
            ArmBody::Expr(body) => {
                let value = self.value(body);
                self.link(result, value);
            }
            ArmBody::Block(body) => self.block_value(body, result),
        }
    }

    fn expr(&mut self, expr: &Expr) -> Option<usize> {
        match expr {
            Expr::Path(ident) => self.lookup(&ident.name).and_then(|local| local.node),
            Expr::This(_) => self.this,
            Expr::Str(s) => Some(self.temp(s.span)),
            Expr::Field(field) => {
                let object = self.expr(&field.object)?;
                if self.field_mutability(&field.object, &field.name.name)
                    == Some(Mutability::Strict)
                {
                    let node = self.temp(field.span);
                    self.hold_strict(&field.name.name, node);
                    return Some(node);
                }
                Some(self.graph.inner(object))
            }
            Expr::Index(index) => {
                let receiver = self.expr(&index.receiver);
                self.expr(&index.index);
                receiver.map(|r| self.graph.inner(r))
            }
            Expr::Slice(slice) => {
                let receiver = self.expr(&slice.receiver);
                for bound in [&slice.start, &slice.end, &slice.step]
                    .into_iter()
                    .flatten()
                {
                    self.expr(bound);
                }
                let node = self.temp(slice.span);
                let elements = receiver.map(|r| self.graph.inner(r));
                self.keep(node, elements);
                Some(node)
            }
            Expr::Call(call) => self.call(call),
            Expr::Cast(e) => self.value(&e.expr),
            Expr::Satisfies(e) => self.value(&e.expr),
            Expr::Transfer(e) => self.value(&e.expr),
            Expr::Increment(e) => {
                self.place(&e.target, None);
                None
            }
            Expr::Unary(e) => {
                self.expr(&e.operand);
                None
            }
            Expr::Binary(e) => {
                let left = self.value(&e.left);
                let right = self.value(&e.right);
                let node = self.temp(e.span);
                if e.op == BinaryOp::Coalesce {
                    self.link(node, left);
                    self.link(node, right);
                }
                Some(node)
            }
            Expr::Ternary(e) => {
                self.expr(&e.condition);
                let node = self.temp(e.span);
                let when_true = self.value(&e.when_true);
                self.link(node, when_true);
                let when_false = self.value(&e.when_false);
                self.link(node, when_false);
                Some(node)
            }
            Expr::If(s) => {
                let node = self.temp(s.span);
                self.if_statement(s, Some(node));
                Some(node)
            }
            Expr::Match(m) => {
                let node = self.temp(m.span);
                let scrutinee = self.value(&m.scrutinee);
                self.scopes.push(HashMap::new());
                if let Some(binding) = &m.with_binding {
                    let bound = self.declare(binding);
                    self.link(bound, scrutinee);
                }
                for acquisition in &m.acquisitions {
                    let value = self.value(&acquisition.expr);
                    let bound = self.declare(&acquisition.binding);
                    self.link(bound, value);
                }
                if let Some(body) = &m.body {
                    self.arm_body(body, node);
                }
                if let Some(error) = &m.error {
                    self.match_arm(error, None, node);
                }
                for arm in &m.arms {
                    self.match_arm(arm, scrutinee, node);
                }
                self.scopes.pop();
                Some(node)
            }
            Expr::Lambda(lambda) => {
                self.lambda(lambda);
                None
            }
            Expr::Tuple(t) => {
                let node = self.temp(t.span);
                for element in &t.elements {
                    let value = self.value(element);
                    self.keep(node, value);
                }
                Some(node)
            }
            Expr::Collection(c) => {
                let node = self.temp(c.span);
                for element in &c.elements {
                    match element {
                        CollectionElement::Scalar(element) => {
                            let value = self.value(element);
                            self.keep(node, value);
                        }
                        CollectionElement::Spread(spread) => {
                            let value = self.value(&spread.expr);
                            let elements = value.map(|v| self.graph.inner(v));
                            self.keep(node, elements);
                        }
                    }
                }
                Some(node)
            }
            Expr::Object(o) => {
                let node = self.temp(o.span);
                for element in &o.elements {
                    match element {
                        ObjectLiteralElement::Field(field) => {
                            if let Some(key) = &field.dynamic_key {
                                self.expr(key);
                            }
                            let value = self.value(&field.value);
                            self.keep(node, value);
                        }
                        ObjectLiteralElement::Spread(spread) => {
                            let value = self.value(&spread.expr);
                            let elements = value.map(|v| self.graph.inner(v));
                            self.keep(node, elements);
                        }
                    }
                }
                Some(node)
            }
            Expr::Interpolated(i) => {
                for part in &i.parts {
                    if let InterpolatedPart::Expr(part) = part {
                        self.expr(part);
                    }
                }
                Some(self.temp(i.span))
            }
            Expr::Println(p) => {
                for argument in &p.args {
                    self.expr(argument);
                }
                None
            }
            Expr::Range(r) => {
                self.expr(&r.start);
                self.expr(&r.end);
                if let Some(step) = &r.step {
                    self.expr(step);
                }
                None
            }
            Expr::Unsafe(u) => {
                let node = self.temp(u.span);
                self.block_value(&u.body, node);
                Some(node)
            }
            Expr::Commit(c) => {
                let node = self.temp(c.span);
                self.block_value(&c.body, node);
                Some(node)
            }
            Expr::Parallel(p) => {
                let node = self.temp(p.span);
                self.block_value(&p.body, node);
                Some(node)
            }
            Expr::Spawn(s) => {
                let node = self.temp(s.span);
                match &s.body {
                    SpawnBody::Expr(body) => {
                        let value = self.value(body);
                        self.keep(node, value);
                    }
                    SpawnBody::Block(body) => self.block(body),
                }
                Some(node)
            }
            _ => None,
        }
    }

    /// The body a class gives a method name, following its bases.
    fn method_of(&self, class: u32, name: &str) -> Option<Callee> {
        let info = &self.checker.classes[class as usize];
        let method = info.methods.iter().find(|m| m.name == name)?;
        if let Some(contract) = method.from_contract {
            let contract = &self.checker.contracts[contract as usize].name;
            let decl = self.index.contracts.get(contract.as_str())?;
            let method = decl.methods.iter().find(|m| m.name.name == name)?;
            return Some(Callee {
                span: method.span,
                name: format!("{contract}.{name}"),
                params: method.params.clone(),
                has_receiver: true,
                has_body: method.body.is_some(),
            });
        }
        let owner = &self.checker.classes[method.owner as usize].name;
        let decl = self.index.classes.get(owner.as_str())?;
        let method = decl.methods.iter().find(|m| m.name.name == name)?;
        Some(Callee {
            span: method.span,
            name: format!("{owner}.{name}"),
            params: method.params.clone(),
            has_receiver: !method.is_static,
            has_body: method.body.is_some(),
        })
    }

    /// Every body a call on a receiver of this type may run.
    fn methods(&self, ty: Type, name: &str) -> Vec<Callee> {
        let classes = &self.checker.classes;
        let mut found: Vec<Callee> = Vec::new();
        // An abstract class is implemented by classes that do not derive from
        // it, so it is matched by method name, as a contract is.
        let class = self
            .class_of(ty)
            .filter(|&id| classes[id as usize].kind != ClassKind::Abstract);
        let candidates: Vec<u32> = match class {
            Some(id) => (0..classes.len() as u32)
                .filter(|&other| {
                    let mut at = Some(other);
                    while let Some(class) = at {
                        if class == id {
                            return true;
                        }
                        at = classes[class as usize].base;
                    }
                    false
                })
                .collect(),
            None if self.class_of(ty).is_some()
                || matches!(
                    ty.base,
                    Base::Contract(_)
                        | Base::ContractInstance(_)
                        | Base::Object
                        | Base::Dynamic
                        | Base::Param(_)
                        | Base::Union(_)
                        | Base::Intersection(_)
                        | Base::Shape(_)
                ) =>
            {
                (0..classes.len() as u32).collect()
            }
            None => Vec::new(),
        };
        for class in candidates {
            if let Some(callee) = self.method_of(class, name)
                && !found.iter().any(|other| other.name == callee.name)
            {
                found.push(callee);
            }
        }
        // A method without a body never runs where one that has it exists.
        if found.iter().any(|callee| callee.has_body) {
            found.retain(|callee| callee.has_body);
        }
        found
    }

    /// Applies what `callee`'s body does with its parameters to the values this
    /// call gives them. Answers the call's result.
    fn apply(
        &mut self,
        call: &CallExpr,
        callee: &Callee,
        receiver: Option<usize>,
        arguments: &[Option<usize>],
        result: usize,
        constructing: bool,
    ) {
        if !callee.has_body {
            self.unknown(call, receiver, arguments, result, &callee.name);
            return;
        }
        // The callee's value for each slot, the caller's, and its name.
        let mut slots: Vec<(usize, usize, String)> = Vec::new();
        if callee.has_receiver
            && let Some(receiver) = receiver
        {
            let formal = self.graph.node(Key::This(callee.span));
            slots.push((formal, receiver, "its receiver".to_owned()));
        }
        let mut positional = 0;
        for (argument, value) in call.args.iter().zip(arguments) {
            let index = match &argument.name {
                Some(name) => callee.params.iter().position(|p| p.name.name == name.name),
                None => {
                    let index = positional.min(callee.params.len().saturating_sub(1));
                    positional += 1;
                    (index < callee.params.len()).then_some(index)
                }
            };
            let (Some(index), Some(value)) = (index, *value) else {
                continue;
            };
            let param = &callee.params[index];
            let formal = self.graph.node(Key::Binding(param.name.span));
            let actual = if param.variadic {
                let list = self.graph.node(Key::Spread(call.span));
                let element = if argument.is_spread {
                    self.graph.inner(value)
                } else {
                    value
                };
                self.keep(list, Some(element));
                list
            } else {
                value
            };
            slots.push((
                formal,
                actual,
                format!("its parameter `{}`", param.name.name),
            ));
        }
        let answer = slots.len();
        let formal = self.graph.node(Key::Result(callee.span));
        slots.push((formal, result, "what it answers".to_owned()));

        let sides: Vec<(usize, usize, usize)> = slots
            .iter()
            .enumerate()
            .flat_map(|(slot, &(formal, actual, _))| {
                let formal_inner = self.graph.inner(formal);
                let actual_inner = self.graph.inner(actual);
                [(formal, actual, slot), (formal_inner, actual_inner, slot)]
            })
            .collect();
        // Values kept in a file-level binding are reached through it.
        let outer: Vec<usize> = self.scopes[0].values().filter_map(|l| l.node).collect();
        for (position, &(formal, actual, slot)) in sides.iter().enumerate() {
            // Writing the object a constructor builds, or a value before it is
            // answered, is making it. One the caller already holds shares its
            // node with a parameter too, and is reported through it.
            let initializing = slot == answer || (constructing && slot == 0 && callee.has_receiver);
            if !initializing && self.graph.written(formal).is_some() {
                let what = slots[slot].2.clone();
                let name = callee.name.clone();
                self.graph.write(actual, call.span, || {
                    format!("`{name}` modifies {what} in this call")
                });
            }
            if let Some(holder) = self.graph.frozen(formal) {
                self.graph.freeze(actual, &holder);
            }
            for &(other_formal, other_actual, _) in &sides[position + 1..] {
                if self.graph.find(formal) == self.graph.find(other_formal) {
                    self.graph.unify(actual, other_actual);
                }
            }
            for &global in &outer {
                for global in [global, self.graph.inner(global)] {
                    if self.graph.find(formal) == self.graph.find(global) {
                        self.graph.unify(actual, global);
                    }
                }
            }
        }
    }

    /// A call whose body is not known may modify anything it is given.
    fn unknown(
        &mut self,
        call: &CallExpr,
        receiver: Option<usize>,
        arguments: &[Option<usize>],
        result: usize,
        name: &str,
    ) {
        for value in receiver
            .into_iter()
            .chain(arguments.iter().flatten().copied())
        {
            for value in [value, self.graph.inner(value)] {
                self.graph.write(value, call.span, || {
                    format!("{name} may modify what it receives in this call")
                });
            }
            self.keep(result, Some(value));
        }
    }

    /// A lambda given to a built-in receives values reached through `source`.
    fn feed(&mut self, argument: &Expr, source: usize, result: usize, collects: bool) {
        let Expr::Lambda(lambda) = argument else {
            return;
        };
        let element = self.graph.inner(source);
        for param in &lambda.params {
            let node = self.graph.node(Key::Binding(param.name.span));
            self.graph.unify(node, element);
        }
        let answered = self.graph.node(Key::Result(lambda.span));
        if collects {
            self.keep(result, Some(answered));
        }
    }

    fn call(&mut self, call: &CallExpr) -> Option<usize> {
        let result = self.temp(call.span);
        let mut receiver_expr = None;
        let mut receiver = None;
        let mut callees = Vec::new();
        let mut constructs = false;
        let mut stores = false;
        let mut function_value = None;
        let mut builtin_method = None;

        match &*call.callee {
            Expr::Path(ident) => {
                if let Some(local) = self.lookup(&ident.name) {
                    match local.lambda {
                        Some(lambda) if self.lambdas.contains_key(&lambda) => {
                            callees.push(Callee {
                                span: lambda,
                                name: format!("`{}`", ident.name),
                                params: self.lambdas[&lambda].clone(),
                                has_receiver: false,
                                has_body: true,
                            });
                        }
                        _ => function_value = Some(format!("`{}`", ident.name)),
                    }
                } else if let Some(class) = self.index.classes.get(ident.name.as_str()) {
                    constructs = true;
                    for constructor in &class.constructors {
                        callees.push(Callee {
                            span: constructor.span,
                            name: ident.name.clone(),
                            params: constructor.params.clone(),
                            has_receiver: true,
                            has_body: true,
                        });
                    }
                    stores = class.constructors.is_empty();
                } else if let Some(function) = self.index.functions.get(ident.name.as_str()) {
                    callees.push(callee_of(function));
                } else {
                    stores = true;
                }
            }
            Expr::Super(_) => {
                constructs = true;
                receiver = self.this;
                if let Some(base) = self
                    .class
                    .and_then(|class| self.index.classes.get(class))
                    .and_then(|class| class.extends.as_ref())
                    .and_then(|base| self.index.classes.get(base.name.as_str()))
                {
                    for constructor in &base.constructors {
                        callees.push(Callee {
                            span: constructor.span,
                            name: base.name.name.clone(),
                            params: constructor.params.clone(),
                            has_receiver: true,
                            has_body: true,
                        });
                    }
                }
            }
            Expr::Field(field) => {
                let name = field.name.name.as_str();
                let namespace = match &*field.object {
                    Expr::Path(path) if self.lookup(&path.name).is_none() => Some(&path.name),
                    _ => None,
                };
                if matches!(&*field.object, Expr::Super(_)) {
                    receiver = self.this;
                    if let Some(base) = self
                        .class
                        .and_then(|class| self.index.classes.get(class))
                        .and_then(|class| class.extends.as_ref())
                        && let Some(id) = self
                            .checker
                            .classes
                            .iter()
                            .position(|c| c.name == base.name)
                    {
                        callees.extend(self.method_of(id as u32, name));
                    }
                } else if let Some(namespace) = namespace {
                    if let Some(id) = self
                        .checker
                        .classes
                        .iter()
                        .position(|c| &c.name == namespace)
                    {
                        callees.extend(self.method_of(id as u32, name));
                    } else if self.index.enums.contains(namespace.as_str()) {
                        stores = true;
                    } else if let Some(function) = self.index.functions.get(name) {
                        callees.push(callee_of(function));
                    } else {
                        stores = true;
                    }
                } else {
                    receiver = self.value(&field.object);
                    receiver_expr = Some(&*field.object);
                    let ty = self.ty(&field.object).unwrap_or(Type::UNKNOWN);
                    callees = self.methods(ty, name);
                    if callees.is_empty() {
                        if matches!(ty.base, Base::Contract(_) | Base::ContractInstance(_))
                            || (self.class_of(ty).is_some() && name != "clone")
                        {
                            // A field holding a function, or an implementation
                            // that is not part of this program.
                            function_value = Some(format!("`{name}`"));
                        } else if self.class_of(ty).is_none() {
                            builtin_method = Some((ty, name));
                        }
                    }
                }
            }
            Expr::Variant(_) => stores = true,
            other => {
                self.expr(other);
                function_value = Some("a function value".to_owned());
            }
        }

        let arguments: Vec<Option<usize>> = call
            .args
            .iter()
            .map(|argument| self.value(&argument.value))
            .collect();

        if constructs && matches!(&*call.callee, Expr::Path(_)) {
            receiver = Some(result);
        }
        for callee in &callees {
            self.apply(call, callee, receiver, &arguments, result, constructs);
        }
        if let Some(name) = function_value {
            self.unknown(
                call,
                None,
                &arguments,
                result,
                &format!("the function value {name}"),
            );
        }
        if stores {
            for value in &arguments {
                self.keep(result, *value);
            }
            let source = arguments.first().copied().flatten().unwrap_or(result);
            for argument in &call.args {
                self.feed(&argument.value, source, result, true);
            }
        }
        if let Some((ty, name)) = builtin_method
            && let Some(receiver) = receiver
        {
            let string = ty.base == Base::String;
            if !string && !is_synchronizer(ty.base) && WRITING.contains(&name) {
                let shown = match receiver_expr {
                    Some(Expr::Path(path)) => format!("`{}`", path.name),
                    _ => "its receiver".to_owned(),
                };
                self.graph.write(receiver, call.span, || {
                    format!("`{name}` modifies {shown} here")
                });
            }
            for (argument, value) in call.args.iter().zip(&arguments) {
                if KEEPS_ELEMENTS_OF.contains(&name) {
                    let elements = value.map(|v| self.graph.inner(v));
                    self.keep(receiver, elements);
                } else if KEEPS.contains(&name) {
                    self.keep(receiver, *value);
                }
                self.feed(
                    &argument.value,
                    receiver,
                    result,
                    FROM_CALLBACK.contains(&name),
                );
            }
            if string {
                if name == "to_string" {
                    self.graph.unify(result, receiver);
                }
            } else if NEW_CONTAINER.contains(&name) {
                let elements = self.graph.inner(receiver);
                self.keep(result, Some(elements));
            } else if !FROM_CALLBACK.contains(&name) {
                let element = self.graph.inner(receiver);
                self.graph.unify(result, element);
            }
        }
        Some(result)
    }

    fn body(
        &mut self,
        span: Span,
        class: Option<&'p str>,
        receiver: bool,
        params: &'p [Param],
        body: &'p Block,
    ) {
        self.result = span;
        self.class = class;
        self.this = receiver.then(|| self.graph.node(Key::This(span)));
        self.scopes.push(HashMap::new());
        for param in params {
            let node = self.declare(&param.name);
            if let Some(promoted) = &param.promoted
                && let Some(this) = self.this
            {
                self.keep(this, Some(node));
                if promoted.mutability == Mutability::Strict {
                    self.hold_strict(&param.name.name, node);
                }
            }
        }
        self.block(body);
        self.scopes.pop();
    }
}

fn callee_of(function: &FnDecl) -> Callee {
    Callee {
        span: function.span,
        name: format!("`{}`", function.name.name),
        params: function.params.clone(),
        has_receiver: false,
        has_body: true,
    }
}

fn index_class<'p>(index: &mut Index<'p>, decl: &'p ClassDecl) {
    index.classes.insert(decl.name.name.as_str(), decl);
    for nested in &decl.nested {
        index_class(index, nested);
    }
}

impl Checker<'_> {
    /// Rejects a program in which a value held by an `inmut::strict` binding
    /// can be modified.
    pub(super) fn validate_strict_flow(&mut self, program: &Program) {
        // Every other diagnostic comes first: a direct write is already
        // reported where it happens.
        if self.sink.has_errors() {
            return;
        }
        let mut index = Index::default();
        for function in &program.functions {
            index
                .functions
                .insert(function.name.name.as_str(), function);
        }
        for class in &program.classes {
            index_class(&mut index, class);
        }
        index.contracts.extend(
            program
                .contracts
                .iter()
                .map(|contract| (contract.name.name.as_str(), contract)),
        );
        index
            .enums
            .extend(program.enums.iter().map(|e| e.name.name.as_str()));

        let mut walk = Walk {
            checker: self,
            index: &index,
            graph: Graph::default(),
            scopes: Vec::new(),
            lambdas: HashMap::new(),
            strict: false,
            this: None,
            result: program.span,
            class: None,
        };
        loop {
            walk.graph.changed = false;
            walk.scopes = vec![HashMap::new()];
            walk.this = None;
            walk.class = None;
            walk.result = program.span;
            walk.statements(&program.body);
            for function in &program.functions {
                walk.body(function.span, None, false, &function.params, &function.body);
            }
            for contract in &program.contracts {
                for method in &contract.methods {
                    if let Some(body) = &method.body {
                        walk.body(method.span, None, true, &method.params, body);
                    }
                }
            }
            // Declaration order, so a run reports the same site every time.
            let mut classes: Vec<&ClassDecl> = index.classes.values().copied().collect();
            classes.sort_by_key(|class| (class.span.file.0, class.span.start));
            for class in classes {
                let name = class.name.name.as_str();
                for constructor in &class.constructors {
                    walk.body(
                        constructor.span,
                        Some(name),
                        true,
                        &constructor.params,
                        &constructor.body,
                    );
                }
                for method in &class.methods {
                    if let Some(body) = &method.body {
                        walk.body(
                            method.span,
                            Some(name),
                            !method.is_static,
                            &method.params,
                            body,
                        );
                    }
                }
            }
            // Without a strict holder there is nothing to protect.
            if !walk.graph.changed || !walk.strict {
                break;
            }
        }

        let mut graph = std::mem::take(&mut walk.graph);
        let mut found: Vec<(Written, Arc<str>)> = Vec::new();
        for node in 0..graph.nodes.len() {
            let Some(name) = graph.frozen(node) else {
                continue;
            };
            let inner = graph.inner(node);
            let Some(written) = graph.written(node).or_else(|| graph.written(inner)) else {
                continue;
            };
            if !found.iter().any(|(other, _)| other.at == written.at) {
                found.push((written, name));
            }
        }
        for (written, name) in found {
            self.error(
                codes::STRICT_ALIAS_VIOLATION,
                written.at,
                format!(
                    "this would modify what `inmut::strict` `{name}` protects: {}",
                    written.how
                ),
                format!(
                    "everything reached from `{name}` is immutable, through parameters, elements, fields and aliases too"
                ),
                Some("give the modifying code its own `clone()`, or declare the value without `::strict`".into()),
            );
        }
    }
}
