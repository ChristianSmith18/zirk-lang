//! Rewrites the names a wrapper body uses.
//!
//! A wrapper is written once and copied into each target, so its decorator
//! parameters, its own variables and its calls to `next` are adapted to that
//! target. The walk covers every kind of statement and expression, except
//! the body of a local class.
//!
//! It also decides whether `next` needs to be a value. When every use is a direct call, a layer can be an ordinary function that
//! calls the following one, and no callable value has to be allocated. Any
//! other use needs a value: `next` stored, returned, passed, or called from a
//! closure or a task.

use std::collections::{HashMap, HashSet};

use zirk_ast::*;
use zirk_diagnostics::Span;

/// Replaces the callee of each direct `next(...)` call in `body`.
///
/// Returns `false`, leaving `body` partly rewritten, when `next` is used in
/// any other way, when a call does not pass one positional argument for each
/// parameter, or when the body declares another binding with that name.
pub(crate) fn rewrite_direct_calls(
    body: &mut Block,
    next: &str,
    params: &[Param],
    callee: &dyn Fn() -> (Expr, Vec<TypeRef>),
) -> bool {
    let mut rewriter = Rewriter::new(next, Action::Redirect { params, callee });
    rewriter.block(body);
    rewriter.direct && !rewriter.declared.contains(next)
}

/// Whether the body contains `next(...)`.
pub(crate) fn forwards_arguments(body: &Block, next: &str) -> bool {
    let mut body = body.clone();
    expand_forwarding(&mut body, next, &[])
}

/// Replaces the `...` of every `next(...)` with one argument for each of
/// `params`, and returns whether there was any.
pub(crate) fn expand_forwarding(body: &mut Block, next: &str, params: &[Param]) -> bool {
    let mut rewriter = Rewriter::new(next, Action::Expand { params });
    rewriter.block(body);
    rewriter.forwards
}

/// Renames the variables `body` declares under a name in `names`, with every
/// use of them. It returns `false` and changes nothing when the body has a
/// local class, whose members the walk does not follow.
pub(crate) fn rename_declared(body: &mut Block, names: &HashMap<String, String>) -> bool {
    // Without names to change, the walk only collects what is declared.
    let unchanged = HashMap::new();
    let mut seen = Rewriter::new("", Action::Rename { names: &unchanged });
    seen.block(&mut body.clone());
    let declared = names
        .iter()
        .filter(|(name, _)| seen.declared.contains(*name))
        .map(|(name, renamed)| (name.clone(), renamed.clone()))
        .collect::<HashMap<_, _>>();
    if declared.is_empty() {
        return true;
    }
    if seen.has_local_class {
        return false;
    }
    Rewriter::new("", Action::Rename { names: &declared }).block(body);
    true
}

/// Replaces reads of `target_binding.name` with the name of the target, and
/// every use of a variable in `names` with its new name.
pub(crate) fn substitute(
    body: &mut Block,
    target_binding: &str,
    target_name: &str,
    names: &HashMap<String, String>,
) {
    Rewriter::new(
        "",
        Action::Substitute {
            target_binding,
            target_name,
            names,
        },
    )
    .block(body);
}

#[derive(Clone, Copy)]
enum Action<'a> {
    Redirect {
        params: &'a [Param],
        callee: &'a dyn Fn() -> (Expr, Vec<TypeRef>),
    },
    Expand {
        params: &'a [Param],
    },
    Rename {
        names: &'a HashMap<String, String>,
    },
    Substitute {
        target_binding: &'a str,
        target_name: &'a str,
        names: &'a HashMap<String, String>,
    },
}

struct Rewriter<'a> {
    next: &'a str,
    action: Action<'a>,
    /// Inside code that runs outside the wrapper's own frame.
    deferred: bool,
    direct: bool,
    forwards: bool,
    has_local_class: bool,
    declared: HashSet<String>,
}

impl<'a> Rewriter<'a> {
    fn new(next: &'a str, action: Action<'a>) -> Self {
        Self {
            next,
            action,
            deferred: false,
            direct: true,
            forwards: false,
            has_local_class: false,
            declared: HashSet::new(),
        }
    }

    fn binding(&mut self, name: &mut Ident) {
        self.declared.insert(name.name.clone());
        if let Action::Rename { names } = self.action
            && let Some(renamed) = names.get(&name.name)
        {
            name.name = renamed.clone();
        }
    }

    /// A variable that is read or assigned.
    fn variable(&mut self, name: &mut Ident) {
        self.direct &= name.name != self.next;
        if let Action::Rename { names } | Action::Substitute { names, .. } = self.action
            && let Some(renamed) = names.get(&name.name)
        {
            name.name = renamed.clone();
        }
    }

    fn deferred(&mut self, visit: impl FnOnce(&mut Self)) {
        let outer = std::mem::replace(&mut self.deferred, true);
        visit(self);
        self.deferred = outer;
    }

    fn call(&mut self, value: &mut CallExpr) {
        let calls_next =
            matches!(value.callee.as_ref(), Expr::Path(path) if path.name == self.next);
        if calls_next {
            let forwards = matches!(value.args.as_slice(), [argument] if argument.is_forwarded());
            self.forwards |= forwards;
            match self.action {
                Action::Redirect { params, callee } => {
                    let passes_every_parameter = value.type_args.is_empty()
                        && value.args.len() == params.len()
                        && value.args.iter().zip(params).all(|(argument, parameter)| {
                            argument.name.is_none() && argument.is_spread == parameter.variadic
                        });
                    if self.deferred || !(forwards || passes_every_parameter) {
                        self.direct = false;
                        return;
                    }
                    let (callee, type_args) = callee();
                    *value.callee = callee;
                    value.type_args = type_args;
                }
                Action::Expand { params } => {
                    if forwards {
                        value.args = forwarded_arguments(value.args[0].span, params);
                    }
                }
                Action::Rename { .. } | Action::Substitute { .. } => {}
            }
            if forwards {
                return;
            }
        } else {
            self.expr(&mut value.callee);
        }
        for argument in &mut value.args {
            self.expr(&mut argument.value);
        }
    }

    fn block(&mut self, value: &mut Block) {
        for statement in &mut value.statements {
            self.statement(statement);
        }
    }

    fn statement(&mut self, value: &mut Stmt) {
        match value {
            Stmt::Let(value) => {
                self.pattern(&mut value.pattern);
                self.optional(&mut value.init);
            }
            Stmt::MultiLet(value) => {
                for name in &mut value.names {
                    self.binding(name);
                }
                self.all(&mut value.inits);
            }
            Stmt::Assign(value) => {
                self.target(&mut value.target);
                self.expr(&mut value.value);
            }
            Stmt::MultiAssign(value) => {
                for target in &mut value.targets {
                    self.target(target);
                }
                self.all(&mut value.values);
            }
            Stmt::If(value) => self.conditional(value),
            Stmt::Loop(value) => {
                if let Some(init) = &mut value.init {
                    self.statement(init);
                }
                self.optional(&mut value.condition);
                if let Some(step) = &mut value.step {
                    self.statement(step);
                }
                self.block(&mut value.body);
            }
            Stmt::ForIn(value) => {
                self.binding(&mut value.binding);
                self.expr(&mut value.iterable);
                self.block(&mut value.body);
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::Return(value) => self.optional(&mut value.value),
            Stmt::Expr(value) => self.expr(&mut value.expr),
            Stmt::Yield(value) => self.expr(&mut value.value),
            Stmt::Block(value) => self.block(value),
            Stmt::Concurrent(value) => {
                for binding in &mut value.bindings {
                    self.binding(&mut binding.name);
                }
                self.deferred(|this| this.block(&mut value.body));
            }
            Stmt::Parallel(value) => self.parallel(value),
            Stmt::Throw(value) => self.optional(&mut value.value),
            Stmt::Try(value) => {
                self.block(&mut value.body);
                for catch in &mut value.catches {
                    self.binding(&mut catch.binding);
                    self.block(&mut catch.body);
                }
                if let Some(finally) = &mut value.finally {
                    self.block(finally);
                }
            }
            Stmt::Unsafe(value) => self.block(&mut value.body),
            Stmt::Commit(value) => self.block(&mut value.body),
            // A class body has its own frames, and capturing `next` in one is
            // rare enough to keep the general form.
            Stmt::LocalClass(_) => {
                self.direct = false;
                self.has_local_class = true;
            }
        }
    }

    fn conditional(&mut self, value: &mut IfStmt) {
        self.expr(&mut value.condition);
        self.block(&mut value.then_branch);
        match &mut value.else_branch {
            Some(ElseBranch::Block(block)) => self.block(block),
            Some(ElseBranch::If(conditional)) => self.conditional(conditional),
            None => {}
        }
    }

    fn parallel(&mut self, value: &mut ParallelBlock) {
        for (_, option) in &mut value.options {
            self.expr(option);
        }
        self.deferred(|this| this.block(&mut value.body));
    }

    fn target(&mut self, value: &mut AssignTarget) {
        match value {
            AssignTarget::Name(name) => self.variable(name),
            AssignTarget::Field(field) => self.expr(&mut field.object),
            AssignTarget::Slice(slice) => {
                self.expr(&mut slice.receiver);
                for part in [&mut slice.start, &mut slice.end, &mut slice.step]
                    .into_iter()
                    .flatten()
                {
                    self.expr(part);
                }
            }
            AssignTarget::Index(index) => {
                self.expr(&mut index.receiver);
                self.expr(&mut index.index);
            }
        }
    }

    fn arm_body(&mut self, value: &mut ArmBody) {
        match value {
            ArmBody::Expr(value) => self.expr(value),
            ArmBody::Block(value) => self.block(value),
        }
    }

    fn pattern(&mut self, value: &mut Pattern) {
        match value {
            Pattern::Binding(name) => self.binding(name),
            Pattern::Variant(value) => {
                for binding in &mut value.bindings {
                    self.pattern(binding);
                }
            }
            Pattern::Tuple(value) => {
                for element in &mut value.elements {
                    self.pattern(element);
                }
            }
            Pattern::Collection(value) => {
                for element in &mut value.elements {
                    self.pattern(element);
                }
                if let Some(rest) = &mut value.rest {
                    self.binding(rest);
                }
            }
            Pattern::Object(value) => {
                for field in &mut value.fields {
                    self.binding(field.binding.get_or_insert_with(|| field.name.clone()));
                }
                if let Some(rest) = &mut value.rest {
                    self.binding(rest);
                }
            }
            Pattern::Regex(value) => {
                if let Some(binding) = &mut value.binding {
                    self.binding(binding);
                }
            }
            Pattern::Constant(value) => self.expr(value),
            Pattern::Wildcard(_)
            | Pattern::Int(_)
            | Pattern::Float(_)
            | Pattern::Duration(_)
            | Pattern::Str(_)
            | Pattern::Char(_)
            | Pattern::Bool(_)
            | Pattern::Null(_) => {}
        }
    }

    fn optional(&mut self, value: &mut Option<Expr>) {
        if let Some(value) = value {
            self.expr(value);
        }
    }

    fn all(&mut self, values: &mut [Expr]) {
        for value in values {
            self.expr(value);
        }
    }

    fn expr(&mut self, value: &mut Expr) {
        if let Action::Substitute {
            target_binding,
            target_name,
            ..
        } = self.action
            && let Expr::Field(field) = value
            && field.name.name == "name"
            && matches!(field.object.as_ref(), Expr::Path(name) if name.name == target_binding)
        {
            *value = Expr::Str(StrLit {
                value: target_name.to_owned(),
                span: field.span,
            });
            return;
        }
        match value {
            Expr::Path(name) => self.variable(name),
            Expr::Call(value) => self.call(value),
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Duration(_)
            | Expr::Regex(_)
            | Expr::Char(_)
            | Expr::Str(_)
            | Expr::Bool(_)
            | Expr::Null(_)
            | Expr::This(_)
            | Expr::Super(_)
            | Expr::Variant(_) => {}
            Expr::Unary(value) => self.expr(&mut value.operand),
            Expr::Binary(value) => {
                self.expr(&mut value.left);
                self.expr(&mut value.right);
            }
            Expr::Range(value) => {
                self.expr(&mut value.start);
                self.expr(&mut value.end);
                if let Some(step) = &mut value.step {
                    self.expr(step);
                }
            }
            Expr::Collection(value) => {
                for element in &mut value.elements {
                    match element {
                        CollectionElement::Scalar(value) => self.expr(value),
                        CollectionElement::Spread(value) => self.expr(&mut value.expr),
                    }
                }
            }
            Expr::Object(value) => {
                for element in &mut value.elements {
                    match element {
                        ObjectLiteralElement::Field(field) => {
                            if let Some(key) = &mut field.dynamic_key {
                                self.expr(key);
                            }
                            self.expr(&mut field.value);
                        }
                        ObjectLiteralElement::Spread(value) => self.expr(&mut value.expr),
                    }
                }
            }
            Expr::If(value) => self.conditional(value),
            Expr::Ternary(value) => {
                self.expr(&mut value.condition);
                self.expr(&mut value.when_true);
                self.expr(&mut value.when_false);
            }
            Expr::Increment(value) => self.target(&mut value.target),
            Expr::Field(value) => self.expr(&mut value.object),
            Expr::Index(value) => {
                self.expr(&mut value.receiver);
                self.expr(&mut value.index);
            }
            Expr::Slice(value) => {
                self.expr(&mut value.receiver);
                for part in [&mut value.start, &mut value.end, &mut value.step]
                    .into_iter()
                    .flatten()
                {
                    self.expr(part);
                }
            }
            Expr::Match(value) => {
                self.expr(&mut value.scrutinee);
                if let Some(binding) = &mut value.with_binding {
                    self.binding(binding);
                }
                for acquisition in &mut value.acquisitions {
                    self.binding(&mut acquisition.binding);
                    self.expr(&mut acquisition.expr);
                }
                for arm in &mut value.arms {
                    self.pattern(&mut arm.pattern);
                    self.arm_body(&mut arm.body);
                }
                if let Some(body) = &mut value.body {
                    self.arm_body(body);
                }
                if let Some(error) = &mut value.error {
                    self.pattern(&mut error.pattern);
                    self.arm_body(&mut error.body);
                }
            }
            Expr::Lambda(value) => {
                for parameter in &mut value.params {
                    self.binding(&mut parameter.name);
                    self.optional(&mut parameter.default);
                }
                self.deferred(|this| match &mut *value.body {
                    LambdaBody::Expr(body) => this.expr(body),
                    LambdaBody::Block(body) => this.block(body),
                });
            }
            Expr::Println(value) => self.all(&mut value.args),
            Expr::Cast(value) => self.expr(&mut value.expr),
            Expr::Satisfies(value) => self.expr(&mut value.expr),
            Expr::Interpolated(value) => {
                for part in &mut value.parts {
                    if let InterpolatedPart::Expr(value) = part {
                        self.expr(value);
                    }
                }
            }
            Expr::Unsafe(value) => self.block(&mut value.body),
            Expr::Commit(value) => self.block(&mut value.body),
            Expr::Parallel(value) => self.parallel(value),
            Expr::Transfer(value) => self.expr(&mut value.expr),
            Expr::Tuple(value) => self.all(&mut value.elements),
            Expr::Spawn(value) => self.deferred(|this| match &mut value.body {
                SpawnBody::Expr(body) => this.expr(body),
                SpawnBody::Block(body) => this.block(body),
            }),
        }
    }
}

/// Expression types are recorded by span, so each argument gets one that
/// starts at the written `...`, where no other expression starts.
fn forwarded_arguments(written: Span, params: &[Param]) -> Vec<Arg> {
    params
        .iter()
        .enumerate()
        .map(|(index, parameter)| {
            let span = Span::in_file(written.file, written.start, written.end + index as u32);
            Arg {
                name: None,
                value: Expr::Path(Ident::new(&parameter.name.name, span)),
                is_spread: parameter.variadic,
                span,
            }
        })
        .collect()
}
