//! Which function values a variable or a field can hold.
//!
//! Two functions of one type are often kept apart: the steps of a route in one
//! field and the middleware of the application in a list. Every value given to
//! a variable, a parameter or a field is noted by the expression that makes
//! it, and a call through one of them runs only the functions that got there.
//! Whatever is not followed, such as an element of a list, stands for every
//! function of its type.

use super::*;

/// What keeps a function value under a name of its own.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Holder {
    /// A variable or a parameter, by its value in the graph.
    Variable(usize),
    /// A field, by the class that declares it.
    Field(u32, Arc<str>),
}

/// Where a function value comes from.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Source {
    Body(Span),
    /// A collection that the expression itself makes.
    Made,
    From(Holder),
    /// A value that is not followed.
    Any,
}

/// The bodies already found for a call, by its type and its sources.
pub(super) type Candidates = HashMap<(Type, Vec<Source>), Rc<[usize]>>;

fn is_collection(base: Base) -> bool {
    matches!(
        base,
        Base::List(_) | Base::Array(_) | Base::Map(_) | Base::Set(_)
    )
}

#[derive(Default)]
pub(super) struct Held {
    given: HashMap<Holder, HashSet<Source>>,
    /// The fields that are written through a type that does not say of which
    /// class they are.
    open_fields: HashSet<Arc<str>>,
    /// An object may be made without its constructor being seen.
    all_open: bool,
}

impl Walk<'_, '_> {
    /// The functions that `expr` can be.
    pub(super) fn sources(&mut self, expr: &Expr) -> Vec<Source> {
        match expr {
            Expr::Null(_) => Vec::new(),
            Expr::Lambda(lambda) => vec![Source::Body(lambda.span)],
            Expr::Path(path) => {
                let source = match self.lookup(&path.name) {
                    Some(Local {
                        lambda: Some(lambda),
                        ..
                    }) => Source::Body(lambda),
                    Some(Local {
                        node: Some(node), ..
                    }) => Source::From(Holder::Variable(node)),
                    Some(_) => Source::Any,
                    None => self
                        .function_named(&path.name, path.span)
                        .map_or(Source::Any, |function| Source::Body(function.span)),
                };
                vec![source]
            }
            Expr::Field(field) => {
                let class = self.class_of(Type::of(self.base_of(&field.object)));
                let holder = class.and_then(|class| self.field_holder(class, &field.name.name));
                vec![holder.map_or(Source::Any, Source::From)]
            }
            Expr::Ternary(ternary) => {
                let mut sources = self.sources(&ternary.when_true);
                sources.extend(self.sources(&ternary.when_false));
                sources
            }
            Expr::Binary(binary) if binary.op == BinaryOp::Coalesce => {
                let mut sources = self.sources(&binary.left);
                sources.extend(self.sources(&binary.right));
                sources
            }
            Expr::Cast(cast) => self.sources(&cast.expr),
            Expr::Satisfies(satisfies) => self.sources(&satisfies.expr),
            Expr::Transfer(transfer) => self.sources(&transfer.expr),
            made if self.makes_collection(made) => vec![Source::Made],
            _ => vec![Source::Any],
        }
    }

    /// The field `name` of `class`, which one of its bases may declare.
    fn field_holder(&self, class: u32, name: &str) -> Option<Holder> {
        self.lineage(class)
            .filter(|&class| self.checker.classes[class as usize].field(name).is_some())
            .last()
            .map(|class| Holder::Field(class, Arc::from(name)))
    }

    /// Whether a value of this expression may be a function or a collection.
    fn is_noted(&self, expr: &Expr) -> bool {
        matches!(expr, Expr::Lambda(_))
            || (self.ty(expr))
                .is_none_or(|ty| is_collection(ty.base) || self.may_be(ty.base, Base::Function(0)))
    }

    /// Whether nothing else has the collection that `expr` gives.
    fn makes_collection(&self, expr: &Expr) -> bool {
        if !(self.ty(expr)).is_some_and(|ty| is_collection(ty.base)) {
            return false;
        }
        match expr {
            Expr::Collection(_) => true,
            Expr::Call(call) => match &*call.callee {
                Expr::Path(name) => {
                    matches!(name.name.as_str(), "List" | "Array" | "Map" | "Set")
                        && self.class_named(&name.name).is_none()
                        && self.function_named(&name.name, name.span).is_none()
                }
                Expr::Field(field) => {
                    matches!(field.name.name.as_str(), "clone" | "split")
                        && (self.ty(&field.object))
                            .is_some_and(|ty| ty.base == Base::String || is_collection(ty.base))
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// What keeps the collection that `expr` names, if it has a name.
    pub(super) fn holder_of(&mut self, expr: &Expr) -> Option<Holder> {
        match expr {
            Expr::Path(path) => self.lookup(&path.name)?.node.map(Holder::Variable),
            Expr::Field(field) => {
                let class = self.class_of(Type::of(self.base_of(&field.object)))?;
                self.field_holder(class, &field.name.name)
            }
            _ => None,
        }
    }

    /// Whether `holder` only ever gets collections that were made for it. One
    /// of a variable is then as new as the run of its body, and one of a field
    /// belongs to its object. Giving the collection to something that requests
    /// share is a write of its own.
    pub(super) fn is_own(&self, holder: &Holder, captured: &HashSet<usize>) -> bool {
        if self.held.all_open {
            return false;
        }
        let mut seen: HashSet<&Holder> = std::iter::once(holder).collect();
        let mut next = vec![holder];
        while let Some(holder) = next.pop() {
            let is_closed = match holder {
                Holder::Variable(node) => self.bound.contains(node) && !captured.contains(node),
                Holder::Field(_, name) => !self.held.open_fields.contains(name),
            };
            let Some(given) = self.held.given.get(holder).filter(|_| is_closed) else {
                return false;
            };
            for source in given {
                match source {
                    Source::Made => {}
                    Source::From(from @ Holder::Variable(_)) => {
                        if seen.insert(from) {
                            next.push(from);
                        }
                    }
                    _ => return false,
                }
            }
        }
        true
    }

    /// `holder` starts out empty: everything it gets is noted.
    pub(super) fn follow(&mut self, holder: Holder) {
        if self.follows_places && !self.held.given.contains_key(&holder) {
            self.held.given.insert(holder, HashSet::new());
            self.held_changes();
        }
    }

    /// `holder` can get a value that is not noted.
    pub(super) fn hold_any(&mut self, holder: Holder) {
        if self.follows_places
            && self
                .held
                .given
                .entry(holder)
                .or_default()
                .insert(Source::Any)
        {
            self.held_changes();
        }
    }

    /// `holder` gets the value of `expr`.
    pub(super) fn hold(&mut self, holder: Holder, expr: &Expr) {
        if !self.follows_places || !self.is_noted(expr) {
            return;
        }
        let sources = self.sources(expr);
        self.hold_sources(holder, expr, sources);
    }

    /// `holder` gets the value of `expr`, which comes from `sources`.
    pub(super) fn hold_sources(&mut self, holder: Holder, expr: &Expr, sources: Vec<Source>) {
        if !self.follows_places || !self.is_noted(expr) {
            return;
        }
        for source in sources {
            let given = self.held.given.entry(holder.clone()).or_default();
            if given.insert(source) {
                self.held_changes();
            }
        }
    }

    /// The field `name` of a value of the type `object` gets `expr`.
    pub(super) fn hold_field(&mut self, object: Base, name: &str, expr: &Expr) {
        if !self.follows_places || !self.is_noted(expr) {
            return;
        }
        let holder =
            (self.class_of(Type::of(object))).and_then(|class| self.field_holder(class, name));
        match holder {
            Some(holder) => self.hold(holder, expr),
            None => {
                if self.held.open_fields.insert(Arc::from(name)) {
                    self.held_changes();
                }
            }
        }
    }

    /// What `target` is assigned.
    pub(super) fn hold_target(&mut self, target: &AssignTarget, expr: &Expr) {
        match target {
            AssignTarget::Name(name) => {
                if let Some(node) = self.lookup(&name.name).and_then(|local| local.node) {
                    self.hold(Holder::Variable(node), expr);
                }
            }
            AssignTarget::Field(field) => {
                let object = self.base_of(&field.object);
                self.hold_field(object, &field.name.name, expr);
            }
            AssignTarget::Index(_) | AssignTarget::Slice(_) => {}
        }
    }

    /// The fields that `class` declares start with what the source gives them.
    pub(super) fn follow_fields(&mut self, class: &ClassDecl, id: Option<u32>) {
        let Some(id) = id else { return };
        for field in &class.fields {
            let name = &field.name.name;
            let Some(holder) = self.field_holder(id, name) else {
                continue;
            };
            self.follow(holder.clone());
            match &field.default {
                // Its names mean something else where an object is made.
                Some(default @ (Expr::Lambda(_) | Expr::Null(_))) => self.hold(holder, default),
                Some(default) if self.makes_collection(default) => self.hold(holder, default),
                Some(_) => self.hold_any(holder),
                None => {}
            }
        }
        for param in (class.constructors.iter())
            .flat_map(|constructor| &constructor.params)
            .filter(|param| param.promoted.is_some())
        {
            if let Some(holder) = self.field_holder(id, &param.name.name) {
                self.hold_any(holder);
            }
        }
    }

    /// The parameters of `callee` get what this call gives.
    pub(super) fn hold_parameters(&mut self, callee: &Callee, arguments: &[Arg<'_>]) {
        if !self.follows_places {
            return;
        }
        let mut given: HashSet<usize> = HashSet::new();
        let mut position = 0;
        for argument in arguments {
            let index = match argument.name {
                Some(name) => callee.params.iter().position(|p| p.name.name == name),
                None => {
                    position += 1;
                    Some((position - 1).min(callee.params.len().saturating_sub(1)))
                }
            };
            let Some(param) = index.and_then(|index| callee.params.get(index)) else {
                continue;
            };
            given.extend(index);
            let node = self.graph.node(Key::Binding(param.name.span));
            let holder = Holder::Variable(node);
            match argument.expr {
                Some(expr) if !param.variadic && !argument.spread => self.hold(holder, expr),
                _ => self.hold_any(holder),
            }
        }
        for (index, param) in callee.params.iter().enumerate() {
            if param.default.is_some() && !given.contains(&index) {
                let node = self.graph.node(Key::Binding(param.name.span));
                self.hold_any(Holder::Variable(node));
            }
        }
    }

    /// Code that is not known calls `body`, so its parameters can be anything.
    pub(super) fn open_parameters(&mut self, body: Span) {
        for node in self
            .parameters
            .get(&Some(body))
            .cloned()
            .unwrap_or_default()
        {
            self.hold_any(Holder::Variable(node));
        }
    }

    /// An object is made in a way that does not show its constructor.
    pub(super) fn open_everything(&mut self) {
        if self.follows_places && !self.held.all_open {
            self.held.all_open = true;
            self.held_changes();
        }
    }

    fn held_changes(&mut self) {
        self.graph.changed = true;
        self.known_candidates.borrow_mut().clear();
    }

    /// The functions these sources stand for, or `None` for any.
    pub(super) fn bodies_of(&self, sources: &[Source]) -> Option<HashSet<Span>> {
        if self.held.all_open {
            return None;
        }
        let mut bodies = HashSet::new();
        let mut seen: HashSet<&Holder> = HashSet::new();
        let mut next: Vec<&Source> = sources.iter().collect();
        while let Some(source) = next.pop() {
            match source {
                Source::Any => return None,
                Source::Made => {}
                Source::Body(body) => {
                    bodies.insert(*body);
                }
                Source::From(holder) => {
                    if let Holder::Field(_, name) = holder
                        && self.held.open_fields.contains(name)
                    {
                        return None;
                    }
                    if seen.insert(holder) {
                        next.extend(self.held.given.get(holder)?);
                    }
                }
            }
        }
        Some(bodies)
    }

    /// Whether every value that these sources can be is known.
    pub(super) fn is_followed(&self, sources: &[Source]) -> bool {
        self.bodies_of(sources).is_some()
    }

    /// The function values of the program, by their number in `escapes`, that
    /// a call of a value of this type and from these sources can run.
    pub(super) fn candidates(&self, ty: Type, sources: &[Source]) -> Rc<[usize]> {
        let key = (ty, sources.to_vec());
        if let Some(known) = self.known_candidates.borrow().get(&key) {
            return Rc::clone(known);
        }
        let bodies = self.bodies_of(sources);
        let found: Rc<[usize]> = (self.escapes.iter().enumerate())
            .filter(|(_, escape)| {
                (bodies.as_ref())
                    .is_none_or(|bodies| escape.body.is_none_or(|body| bodies.contains(&body)))
                    && self.can_hold(ty, escape.ty)
            })
            .map(|(number, _)| number)
            .collect();
        (self.known_candidates.borrow_mut()).insert(key, Rc::clone(&found));
        found
    }
}
