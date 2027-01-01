//! Finds a resource that the program creates, gives to nobody and never
//! closes.
//!
//! Only what is certain counts: the value is new, and every use of its name
//! until the end of its block is a method that does nothing that `close` does.
//! Passing it, storing it or returning it makes it someone else's, and one that
//! can hold another resource may have borrowed it. So closing
//! it at the end of that block cannot take it from anyone, and the program
//! does that on its own.

use super::*;

/// The name and the class of each resource, by where the name is declared.
type Leaks = BTreeMap<Span, (String, String)>;

/// What `close` does to its receiver, or another method does.
#[derive(Default)]
struct Effects {
    /// The fields that it writes and the functions that it gives one to.
    done: BTreeSet<String>,
    /// The fields that it gives to another function, or asks for something.
    /// For `close`, these are what it releases.
    handles: BTreeSet<String>,
}

impl Flows<'_, '_> {
    pub(super) fn leaks(&self, statements: &[Stmt], found: &mut Leaks) {
        for (index, statement) in statements.iter().enumerate() {
            let rest = &statements[index + 1..];
            if let Stmt::Let(s) = statement
                && let Pattern::Binding(name) = &s.pattern
                && let Some(init) = &s.init
                && let Some(class) = self.fresh(init, &mut Vec::new())
                && self.resource_class_of_value(init) == Some(class)
            {
                self.leak(name, class, rest, found);
            }
            // A name written directly in `concurrent` is the result of a task.
            if !matches!(statement, Stmt::Concurrent(_) | Stmt::Parallel(_)) {
                for block in inner_blocks(statement) {
                    self.leaks(&block.statements, found);
                }
            }
            each_expression_of_statement(statement, &mut |expr| match expr {
                Expr::Match(matched) => self.leaks_of_match(matched, found),
                Expr::Lambda(lambda) => {
                    if let LambdaBody::Block(body) = &*lambda.body {
                        self.leaks(&body.statements, found);
                    }
                }
                _ => {}
            });
        }
    }

    fn leaks_of_match(&self, matched: &MatchExpr, found: &mut Leaks) {
        let opened = (matched.with_binding.is_none() && matched.acquisitions.is_empty())
            .then(|| self.fresh(&matched.scrutinee, &mut Vec::new()))
            .flatten();
        for arm in &matched.arms {
            let body = match &arm.body {
                ArmBody::Block(block) => {
                    self.leaks(&block.statements, found);
                    block.statements.clone()
                }
                // Its value leaves the arm.
                ArmBody::Expr(value) => vec![Stmt::Expr(ExprStmt {
                    expr: value.clone(),
                    span: value.span(),
                })],
            };
            if let Some(class) = opened
                && let Pattern::Variant(variant) = &arm.pattern
                && variant.variant.name == "Ok"
                && let [Pattern::Binding(name)] = variant.bindings.as_slice()
            {
                self.leak(name, class, &body, found);
            }
        }
        for body in [
            &matched.body,
            &matched.error.as_ref().map(|arm| Box::new(arm.body.clone())),
        ]
        .into_iter()
        .flatten()
        {
            if let ArmBody::Block(block) = &**body {
                self.leaks(&block.statements, found);
            }
        }
    }

    fn leak(&self, name: &Ident, class: u32, rest: &[Stmt], found: &mut Leaks) {
        if name.name != "_" && self.only_used(&name.name, class, rest, false) {
            let class = zirk_ast::declared_name(&self.checker.classes[class as usize].name);
            found.insert(name.span, (name.name.clone(), class.to_owned()));
        }
    }

    fn resource_class_of_value(&self, expr: &Expr) -> Option<u32> {
        self.resource_class(self.ty(expr)?)
    }

    /// Whether `statements` use `name` only for methods that do not close it,
    /// and reach their end. With `returned`, returning it counts too.
    fn only_used(&self, name: &str, class: u32, statements: &[Stmt], returned: bool) -> bool {
        let mut names = 0;
        let mut quiet = 0;
        let mut known = true;
        for statement in statements {
            each_statement(statement, &mut |statement| match statement {
                Stmt::LocalClass(_) => known = false,
                Stmt::Loop(s) if s.condition.is_none() => known = false,
                Stmt::Return(s) if returned => {
                    let value = s.value.as_ref().map(unwrapped);
                    quiet += usize::from(value.is_some_and(|value| is_name(value, name)));
                }
                _ => {}
            });
            each_expression_of_statement(statement, &mut |expr| match expr {
                // It can run after the block ends.
                Expr::Lambda(_) | Expr::Spawn(_) => {
                    each_expression(expr, &mut |expr| known &= !is_name(expr, name));
                }
                Expr::Path(_) if is_name(expr, name) => names += 1,
                Expr::Call(call) => {
                    if let Expr::Field(field) = &*call.callee
                        && is_name(&field.object, name)
                        && self.leaves_open(class, &field.name.name)
                    {
                        quiet += 1;
                    }
                }
                _ => {}
            });
        }
        known && names == quiet
    }

    /// Whether the method `name` does nothing that `close` does, and keeps the
    /// resource to itself.
    fn leaves_open(&self, class: u32, name: &str) -> bool {
        if matches!(name, "close" | "transfer") {
            return false;
        }
        let (Some(method), Some(close)) = (self.method(class, name), self.method(class, "close"))
        else {
            return false;
        };
        let Some(body) = &method.body else {
            return false;
        };
        let kept = self.summary(&method.params, body).is_none_or(|summary| {
            summary.returned.contains(&Slot::Receiver)
                || summary
                    .stored
                    .iter()
                    .any(|(from, _)| *from == Slot::Receiver)
        });
        let (mut does, mut closes) = (Effects::default(), Effects::default());
        !kept
            && self.effects(class, close, None, &mut Vec::new(), &mut closes)
            && !closes.done.is_empty()
            && self.effects(
                class,
                method,
                Some(&closes.handles),
                &mut Vec::new(),
                &mut does,
            )
            && does.done.is_disjoint(&closes.done)
    }

    /// Adds what `method` does to its receiver. `false` when it also gives the
    /// receiver, or what `close` releases, to code that is not followed.
    fn effects(
        &self,
        class: u32,
        method: &MethodDecl,
        released: Option<&BTreeSet<String>>,
        open: &mut Vec<Span>,
        found: &mut Effects,
    ) -> bool {
        if open.contains(&method.span) {
            return true;
        }
        let Some(body) = &method.body else {
            return false;
        };
        open.push(method.span);
        let mut followed = true;
        let (mut uses, mut expected) = (0, 0);
        // The uses of a released field, and those known to leave it there.
        let (mut handles, mut lent) = (0, 0);
        let is_released = |name: &str| released.is_some_and(|names| names.contains(name));
        each_expression_of_block(body, &mut |expr| match expr {
            Expr::This(_) => uses += 1,
            Expr::Field(field) if matches!(&*field.object, Expr::This(_)) => {
                expected += 1;
                handles += usize::from(is_released(&field.name.name));
            }
            Expr::Call(call) => {
                let name = match &*call.callee {
                    Expr::Path(path) => &path.name,
                    Expr::Field(field) => &field.name.name,
                    _ => return,
                };
                let receiver = match &*call.callee {
                    Expr::Field(field) => Some(&*field.object),
                    _ => None,
                };
                if let Some(Expr::This(_)) = receiver {
                    let called = self.method(class, name);
                    followed &= called.is_some_and(|called| {
                        called.name.name != "close"
                            && self.effects(class, called, released, open, found)
                    });
                    return;
                }
                if let Some(held) = receiver.and_then(field_of_this) {
                    found.done.insert(format!("{held}.{name}()"));
                    found.handles.insert(held.to_owned());
                }
                for argument in &call.args {
                    let Some(held) = field_of_this(&argument.value) else {
                        continue;
                    };
                    found.done.insert(format!("{name}()"));
                    let text = (self.ty(&argument.value))
                        .is_some_and(|ty| matches!(ty.base, Base::String | Base::Boolean));
                    if !text {
                        found.handles.insert(held.to_owned());
                    }
                    // The runtime's own functions keep nothing.
                    if is_released(held) && name.ends_with("_native") {
                        lent += 1;
                    }
                }
            }
            _ => {}
        });
        for statement in &body.statements {
            each_statement(statement, &mut |statement| {
                let targets = match statement {
                    Stmt::Assign(s) => std::slice::from_ref(&s.target),
                    Stmt::MultiAssign(s) => s.targets.as_slice(),
                    _ => return,
                };
                for target in targets {
                    if let AssignTarget::Field(field) = target
                        && matches!(&*field.object, Expr::This(_))
                    {
                        // Writing a field uses `this`, but does not read one.
                        expected += 1;
                        found.done.insert(field.name.name.clone());
                    }
                }
            });
        }
        open.pop();
        followed && uses == expected && handles == lent
    }

    /// Whether a resource of `class` can hold one that belongs to someone else,
    /// which its `close` could close too.
    fn wraps_another(&self, class: u32) -> bool {
        let classes = &self.checker.classes;
        lineage(classes, class)
            .flat_map(|class| &classes[class as usize].fields)
            .any(|field| {
                self.checker
                    .can_hold_resource(field.ty, &mut HashSet::new())
            })
    }

    /// The class of the resource that `expr` creates, alone or inside `Ok`.
    fn fresh(&self, expr: &Expr, open: &mut Vec<Span>) -> Option<u32> {
        let Expr::Call(call) = unwrapped(expr) else {
            return None;
        };
        let (params, body) = match &*call.callee {
            Expr::Path(path) => match self.function(path) {
                Some(function) => (&function.params, &function.body),
                None => {
                    let class = self.built(path, call.span)?;
                    self.resource_class(Type::of(Base::Class(class)))?;
                    if self.wraps_another(class) {
                        return None;
                    }
                    let declared = self.checker.class_decl(self.declarations, class)?;
                    if declared.constructors.is_empty() {
                        // Without one in a base either, nothing runs.
                        let base = base_with_constructor(&self.checker.classes, class);
                        return base.is_none().then_some(class);
                    }
                    let constructor =
                        self.checker
                            .constructor_at(self.declarations, class, call.span)?;
                    // One that registers itself somewhere has another owner.
                    let summary = self.summary(&constructor.params, &constructor.body)?;
                    let mut given = summary.stored.iter().map(|(from, _)| *from);
                    return (!given.any(|from| from == Slot::Receiver)).then_some(class);
                }
            },
            Expr::Field(field) => {
                let Expr::Path(path) = &*field.object else {
                    return None;
                };
                let class = self.built(path, path.span)?;
                let method = self.method(class, &field.name.name)?;
                if !method.is_static {
                    return None;
                }
                (&method.params, method.body.as_ref()?)
            }
            _ => return None,
        };
        if open.contains(&body.span) {
            return None;
        }
        // What only wraps its argument, as a helper that gives `Ok(file)`.
        let summary = self.summary(params, body)?;
        if let Some(Slot::Param(index)) = summary.returned.first() {
            return self.fresh(&call.args.get(*index)?.value, open);
        }
        open.push(body.span);
        let class = self.returns_fresh(body, open);
        open.pop();
        class
    }

    /// The class of the resource that every `return` of `body` creates, when
    /// it does not return a failure.
    fn returns_fresh(&self, body: &Block, open: &mut Vec<Span>) -> Option<u32> {
        let mut values = Vec::new();
        let mut made = Vec::new();
        for statement in &body.statements {
            each_statement(statement, &mut |statement| match statement {
                Stmt::Return(s) => values.extend(s.value.clone()),
                Stmt::Let(s) => {
                    if let (Pattern::Binding(name), Some(init)) = (&s.pattern, &s.init) {
                        made.push((name.name.clone(), init.clone()));
                    }
                }
                _ => {}
            });
        }
        let mut class = None;
        while let Some(value) = values.pop() {
            match &value {
                Expr::Match(matched) => {
                    for arm in &matched.arms {
                        match &arm.body {
                            ArmBody::Expr(value) => values.push(value.clone()),
                            ArmBody::Block(_) => return None,
                        }
                    }
                    continue;
                }
                Expr::Null(_) => continue,
                Expr::Call(call) if matches!(&*call.callee, Expr::Path(path) if path.name == "Error") =>
                {
                    continue;
                }
                _ => {}
            }
            let created = match unwrapped(&value) {
                Expr::Path(path) => {
                    let (_, init) = made.iter().find(|(name, _)| *name == path.name)?;
                    self.fresh(init, open)
                        .filter(|&class| self.only_used(&path.name, class, &body.statements, true))
                }
                other => self.fresh(other, open),
            }?;
            if class.is_some_and(|class| class != created) {
                return None;
            }
            class = Some(created);
        }
        class
    }
}

/// The value inside `Ok(...)`, or the same one.
fn unwrapped(expr: &Expr) -> &Expr {
    match expr {
        Expr::Call(call) if matches!(&*call.callee, Expr::Path(path) if path.name == "Ok") => {
            call.args.first().map_or(expr, |argument| &argument.value)
        }
        _ => expr,
    }
}

fn is_name(expr: &Expr, name: &str) -> bool {
    matches!(expr, Expr::Path(path) if path.name == name)
}

/// The name of the field of `this` that `expr` is.
fn field_of_this(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Field(field) if matches!(&*field.object, Expr::This(_)) => Some(&field.name.name),
        _ => None,
    }
}

/// The blocks that `statement` runs itself, without those of its expressions.
fn inner_blocks(statement: &Stmt) -> Vec<&Block> {
    fn of_if<'s>(s: &'s IfStmt, blocks: &mut Vec<&'s Block>) {
        blocks.push(&s.then_branch);
        match &s.else_branch {
            Some(ElseBranch::Block(block)) => blocks.push(block),
            Some(ElseBranch::If(nested)) => of_if(nested, blocks),
            None => {}
        }
    }
    let mut blocks = Vec::new();
    match statement {
        Stmt::If(s) => of_if(s, &mut blocks),
        Stmt::Loop(s) => blocks.push(&s.body),
        Stmt::ForIn(s) => blocks.push(&s.body),
        Stmt::Block(b) => blocks.push(b),
        Stmt::Concurrent(s) => blocks.push(&s.body),
        Stmt::Parallel(s) => blocks.push(&s.body),
        Stmt::Unsafe(s) => blocks.push(&s.body),
        Stmt::Commit(s) => blocks.push(&s.body),
        Stmt::Try(s) => {
            blocks.push(&s.body);
            blocks.extend(s.catches.iter().map(|catch| &catch.body));
            blocks.extend(&s.finally);
        }
        _ => {}
    }
    blocks
}

/// Calls `visit` with `statement` and with every one inside it, also in the
/// arms of a `match`. A function value returns for itself, so it is left out.
fn each_statement(statement: &Stmt, visit: &mut dyn FnMut(&Stmt)) {
    visit(statement);
    for block in inner_blocks(statement) {
        for statement in &block.statements {
            each_statement(statement, visit);
        }
    }
    let value = match statement {
        Stmt::Expr(s) => Some(&s.expr),
        Stmt::Let(s) => s.init.as_ref(),
        Stmt::Assign(s) => Some(&s.value),
        Stmt::Return(s) => s.value.as_ref(),
        _ => None,
    };
    if let Some(Expr::Match(matched)) = value {
        let arms = matched.arms.iter().chain(matched.error.as_deref());
        let bodies = arms.map(|arm| &arm.body).chain(matched.body.as_deref());
        for body in bodies {
            match body {
                ArmBody::Block(block) => {
                    for statement in &block.statements {
                        each_statement(statement, visit);
                    }
                }
                ArmBody::Expr(expr) => each_statement(
                    &Stmt::Expr(ExprStmt {
                        expr: expr.clone(),
                        span: expr.span(),
                    }),
                    visit,
                ),
            }
        }
    }
}
