//! Keeps `inmut::strict` true beyond the body that declares it.
//!
//! Every binding that can hold a reference has a node, and two bindings that
//! may reach the same value share one. A node remembers that something writes
//! to the value and that an `inmut::strict` binding holds it; having both is an
//! error. Each node has one `inner` node for whatever is reached through the
//! value (elements, fields, payloads), which is its own inner node.
//!
//! Code on other threads is checked the same way. A `parallel` region and a
//! `Thread.run` take what they capture as immutable inside, and while they run
//! only tasks can write: a value they read must not be one that a task both
//! reaches and writes. `task_sources` says what counts as a task.
//!
//! A call does not merge the caller's values with the callee's parameters.
//! It applies what the callee's body established about them: which are written,
//! which are held strict, and which may reach the same value. The bodies are
//! walked until none of that changes.

use super::*;
use crate::task_sources;
use foldhash::{HashMap, HashMapExt, HashSet, HashSetExt};
use std::cell::RefCell;
use std::rc::Rc;

mod held;
mod places;
mod routes;
mod runs;
use places::{Bits, Place, Places, Start};
pub use routes::{HttpRoute, RouteObstacle};
use runs::Runs;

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

/// The names the language provides that a class can also have.
const NAMESPACES: &[&str] = &[
    "App",
    "Concurrent",
    "Global",
    "Parallel",
    "Thread",
    "Timer",
    "application",
];

/// Synchronizers change through their own methods by design.
fn is_synchronizer(base: Base) -> bool {
    matches!(base, Base::Channel(_) | Base::Mutex(_))
}

/// Whether a method of a built-in type changes its receiver. A `String` is
/// written through an index, and a synchronizer changes by design.
pub(super) fn builtin_method_writes(receiver: Base, name: &str) -> bool {
    receiver != Base::String && !is_synchronizer(receiver) && WRITING.contains(&name)
}

/// A value whose class the walk does not know: any class may answer.
const ANY: Type = Type::of(Base::Object);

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
    /// What any function value may answer.
    Escaped,
    /// A value reached by a call the source does not spell out.
    Implicit(Span, u8),
}

/// What a lock's guarded view allows.
#[derive(Clone)]
enum View {
    /// `with` and `write`: the synchronized way to write.
    Write,
    /// `RwLock.read`, whose closure shares the value with other readers.
    Read(Arc<str>),
}

/// Code on other threads that reads a value.
#[derive(Clone)]
struct Reader {
    name: Arc<str>,
    region: &'static str,
    at: Span,
}

/// A body: the file's own statements, a function, a method, a lambda, a
/// `parallel` region or a task. `None` is any function value.
type Body = Option<Span>;

/// Code whose captured values are immutable.
#[derive(Clone, Copy)]
enum Root {
    /// `parallel`, `.parallel`, `Parallel.each` and `Thread.run`: immutable
    /// inside, and the caller waits.
    Region(&'static str),
    /// Code the scheduler interleaves with the rest. One that `outlives` may
    /// still run after the code that started it goes on.
    Task { outlives: bool },
}

/// Values and the names the source gives them.
type Captured = Vec<(usize, Arc<str>)>;

#[derive(Default)]
struct Flow {
    /// Names each body reads from outside itself.
    uses: HashMap<Body, Vec<(usize, Arc<str>)>>,
    /// The body that declares each variable.
    declared_by: HashMap<usize, Body>,
    /// The body each body is written inside: the one current when it was first
    /// entered. A body is entered again (by the next round, or by a lambda
    /// that shares its span with the thread that runs it) and keeps that one.
    /// Whatever is current is already recorded (the file body from the start),
    /// so a parent was always recorded before its child and no chain loops.
    parents: HashMap<Span, Body>,
    /// What each body receives.
    parameters: HashMap<Body, Vec<usize>>,
    writes: HashMap<Body, Vec<(usize, Written)>>,
    calls: HashMap<Body, Vec<Body>>,
    /// What each root runs, what it is given, and where it starts.
    roots: Vec<(Root, Body, Captured, Span)>,
    transferred: Vec<usize>,
    routes: Vec<routes::RouteSite>,
    /// What each body does that keeps it on its thread, for the routes.
    obstacles: HashMap<Body, Vec<(Span, String)>>,
    /// What each body reads and writes, and its writes by value.
    accesses: HashMap<Body, Bits>,
    /// What the code of each body writes by itself.
    written_here: HashMap<Body, Bits>,
    placed: HashMap<Body, Vec<Write>>,
    /// The bodies that answer requests until the server ends.
    serving: HashSet<Body>,
    /// The function values that each body calls, by their type.
    value_calls: HashMap<Body, Vec<ValueCall>>,
    /// The function values that the library may keep and run when it wants.
    given_to_library: Vec<(Type, Vec<held::Source>)>,
    /// The types seen in each variable.
    starts: HashMap<usize, std::collections::BTreeSet<Start>>,
}

/// What a body writes of a value.
#[derive(Clone)]
struct Write {
    node: usize,
    at: Span,
    places: Bits,
    /// Through a view that nobody else can change.
    guarded: bool,
}

/// The call of a function value.
struct ValueCall {
    ty: Type,
    sources: Vec<held::Source>,
    at: Span,
    name: String,
}

/// A function that becomes a value.
struct Escape {
    /// The body that makes the value.
    made_in: Body,
    body: Body,
    ty: Option<Type>,
}

impl Flow {
    /// Whether `body` is `outer` or is written inside it. The file body, as a
    /// task, stands for code nobody can name, so only its own variables are
    /// inside it.
    fn written_inside(&self, mut body: Body, outer: Body) -> bool {
        if outer.is_none() {
            return body.is_none();
        }
        while let Some(span) = body {
            if body == outer {
                return true;
            }
            body = self.parents.get(&span).copied().flatten();
        }
        false
    }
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
    /// Written through a lock's guarded view.
    guarded_write: Option<Written>,
    /// The `inmut::strict` holder of the value, by name.
    frozen: Option<Arc<str>>,
    /// The `inmut::strict` lock that protects the value, by name. Only the
    /// lock's guarded view may write it.
    sealed: Option<Arc<str>>,
    /// A thread or region reads it.
    read_on_thread: Option<Reader>,
    /// A task can reach it.
    in_task: bool,
    /// A task writes it.
    task_written: Option<Written>,
    /// The HTTP routes that share it.
    routes: Bits,
    /// What is written of it, and where the program does.
    places: Bits,
}

#[derive(Default)]
struct Graph {
    nodes: Vec<Node>,
    keys: HashMap<Key, usize>,
    changed: bool,
    /// The files of the bundled library.
    library: HashSet<FileId>,
}

impl Graph {
    /// Whether `new` says where the program causes what `old` only shows
    /// inside the library.
    fn closer(&self, new: &Written, old: &Written) -> bool {
        self.library.contains(&old.at.file) && !self.library.contains(&new.at.file)
    }

    fn improves(&self, new: &Written, old: Option<&Written>) -> bool {
        old.is_none_or(|old| self.closer(new, old))
    }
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
        self.nodes[inner].sealed = self.nodes[id].sealed.clone();
        self.nodes[inner].read_on_thread = self.nodes[id].read_on_thread.clone();
        self.nodes[inner].in_task = self.nodes[id].in_task;
        self.nodes[inner].routes = self.nodes[id].routes.clone();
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
            let guarded_write = self.nodes[right].guarded_write.take();
            let frozen = self.nodes[right].frozen.take();
            let sealed = self.nodes[right].sealed.take();
            let inner = self.nodes[right].inner.take();
            let reader = self.nodes[right].read_on_thread.take();
            let task_written = self.nodes[right].task_written.take();
            self.nodes[left].in_task |= self.nodes[right].in_task;
            let routes = std::mem::take(&mut self.nodes[right].routes);
            self.nodes[left].routes.add(&routes);
            let places = std::mem::take(&mut self.nodes[right].places);
            self.place(left, &places);
            self.nodes[right].parent = left;
            if self.nodes[left].read_on_thread.is_none() {
                self.nodes[left].read_on_thread = reader;
            }
            if let Some(new) = task_written
                && self.improves(&new, self.nodes[left].task_written.as_ref())
            {
                self.nodes[left].task_written = Some(new);
            }
            if let Some(new) = written
                && self.improves(&new, self.nodes[left].written.as_ref())
            {
                self.nodes[left].written = Some(new);
            }
            if let Some(new) = guarded_write
                && self.improves(&new, self.nodes[left].guarded_write.as_ref())
            {
                self.nodes[left].guarded_write = Some(new);
            }
            if self.nodes[left].frozen.is_none() {
                self.nodes[left].frozen = frozen;
            }
            if self.nodes[left].sealed.is_none() {
                self.nodes[left].sealed = sealed;
            }
            match (self.nodes[left].inner, inner) {
                (Some(a), Some(b)) => pending.push((a, b)),
                (None, Some(b)) => self.nodes[left].inner = Some(b),
                _ => {}
            }
        }
    }

    /// `guarded` says the write goes through a lock's view.
    fn write(&mut self, id: usize, at: Span, guarded: bool, how: impl FnOnce() -> String) {
        let id = self.find(id);
        let node = &mut self.nodes[id];
        let written = if guarded {
            &mut node.guarded_write
        } else {
            &mut node.written
        };
        let replaces = written.as_ref().is_none_or(|old| {
            self.library.contains(&old.at.file) && !self.library.contains(&at.file)
        });
        if replaces {
            *written = Some(Written { at, how: how() });
            self.changed = true;
        }
    }

    /// Marks what the lock `id` protects.
    fn seal(&mut self, id: usize, holder: &Arc<str>) {
        let payload = self.inner(id);
        self.seal_value(payload, holder);
    }

    fn seal_value(&mut self, id: usize, holder: &Arc<str>) {
        for id in [self.find(id), self.inner(id)] {
            if self.nodes[id].sealed.is_none() {
                self.nodes[id].sealed = Some(holder.clone());
                self.changed = true;
            }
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

    /// A thread reads the value and everything inside it.
    fn read_on_thread(&mut self, id: usize, reader: &Reader) {
        for id in [self.find(id), self.inner(id)] {
            if self.nodes[id].read_on_thread.is_none() {
                self.nodes[id].read_on_thread = Some(reader.clone());
                self.changed = true;
            }
        }
    }

    /// A task reaches the value and everything inside it.
    fn reach_from_task(&mut self, id: usize) {
        for id in [self.find(id), self.inner(id)] {
            if !self.nodes[id].in_task {
                self.nodes[id].in_task = true;
                self.changed = true;
            }
        }
    }

    /// Whether [`Graph::reach_from_task`] has nothing left to do.
    fn is_in_task(&mut self, id: usize) -> bool {
        let id = self.find(id);
        let Some(inner) = self.nodes[id].inner else {
            return false;
        };
        let inner = self.find(inner);
        self.nodes[id].in_task && self.nodes[inner].in_task
    }

    fn write_from_task(&mut self, id: usize, written: &Written) {
        let id = self.find(id);
        if self.improves(written, self.nodes[id].task_written.as_ref()) {
            self.nodes[id].task_written = Some(written.clone());
            self.changed = true;
        }
    }

    /// What `from` says about who else touches its value holds for `to`.
    fn share_marks(&mut self, from: usize, to: usize) {
        let from = self.find(from);
        if let Some(reader) = self.nodes[from].read_on_thread.clone() {
            self.read_on_thread(to, &reader);
        }
        if self.nodes[from].in_task {
            self.reach_from_task(to);
        }
        if let Some(written) = self.nodes[from].task_written.clone() {
            self.write_from_task(to, &written);
        }
        let routes = self.nodes[from].routes.clone();
        self.share_with_routes(to, &routes);
    }

    fn places(&mut self, id: usize) -> Bits {
        let id = self.find(id);
        self.nodes[id].places.clone()
    }

    fn written(&mut self, id: usize) -> Option<Written> {
        let id = self.find(id);
        self.nodes[id].written.clone()
    }

    fn guarded_write(&mut self, id: usize) -> Option<Written> {
        let id = self.find(id);
        self.nodes[id].guarded_write.clone()
    }

    fn sealed(&mut self, id: usize) -> Option<Arc<str>> {
        let id = self.find(id);
        self.nodes[id].sealed.clone()
    }
}

enum ClassRef<'p, 'l> {
    Global(&'p ClassDecl),
    Local(&'l Rc<ClassDecl>),
}

impl std::ops::Deref for ClassRef<'_, '_> {
    type Target = ClassDecl;

    fn deref(&self) -> &ClassDecl {
        match self {
            ClassRef::Global(class) => class,
            ClassRef::Local(class) => class,
        }
    }
}

/// The bodies a method name can stand for, by receiver type.
type Found = HashMap<Type, HashMap<String, Rc<[Rc<Callee>]>>>;

/// A body a call can reach.
struct Callee {
    span: Span,
    name: String,
    params: Rc<[Param]>,
    has_receiver: bool,
    has_body: bool,
}

#[derive(Default)]
struct Index<'p> {
    functions: HashMap<&'p str, &'p FnDecl>,
    classes: HashMap<&'p str, &'p ClassDecl>,
    /// Every class of the file tree, by declaration: two may share a name.
    declarations: HashMap<Span, &'p ClassDecl>,
    /// The checker's class for each declaration.
    ids: HashMap<Span, u32>,
    contracts: HashMap<&'p str, &'p ContractDecl>,
    enums: HashSet<&'p str>,
}

#[derive(Clone, Copy)]
struct Local {
    node: Option<usize>,
    /// The lambda an immutable binding holds, so calling it uses its body.
    lambda: Option<Span>,
    /// The declaration of a local class, which has no value of its own.
    class: Option<Span>,
}

struct Walk<'a, 'p> {
    checker: &'a Checker<'a>,
    index: &'a Index<'p>,
    graph: Graph,
    scopes: Vec<HashMap<String, Local>>,
    lambdas: HashMap<Span, Rc<[Param]>>,
    /// Whether anything is `inmut::strict` at all.
    strict: bool,
    this: Option<usize>,
    result: Span,
    /// The class whose body is being walked.
    class: Option<u32>,
    /// Classes declared inside a body.
    local_classes: HashMap<Span, Rc<ClassDecl>>,
    /// What `methods` answered: the same calls are seen in every round. It
    /// holds only while no other local class is declared.
    found: RefCell<Found>,
    /// The body being walked.
    body: Body,
    /// Where each enclosing body starts in `scopes`.
    boundaries: Vec<(usize, Span)>,
    /// Inside `unsafe`, the program proves its own sharing.
    unsafe_depth: usize,
    /// What this round of the walk saw, for the rule on captures.
    flow: Flow,
    /// Values that are a lock's guarded view, and what it allows.
    guarded: HashMap<usize, View>,
    /// Writes through a view that only reads, with the name of the view.
    read_only_writes: Vec<(Written, Arc<str>)>,
    /// A thread reads what a function value that a task may run receives, so
    /// what a call to an unknown function gives it may be read by a thread.
    thread_in_function_value: Option<Reader>,
    /// Where each `inmut::strict` name is declared.
    held_at: HashMap<String, Span>,
    /// The first call of the program whose body is not known.
    unknown_call: Option<(Span, String)>,
    /// The number each registered route is marked with.
    route_ids: HashMap<Span, u32>,
    /// The classes whose fields are getting their initial values, each with
    /// the object that is being made.
    starting: Vec<(Span, Option<usize>)>,
    /// Whether the program may have routes, so that `places` are followed.
    follows_places: bool,
    places: Places,
    /// Every function value seen so far, in any round.
    escapes: Vec<Escape>,
    escaped: HashSet<(Body, Span)>,
    /// What each body writes, with the bodies it runs, as the last round saw.
    written_by: HashMap<Body, Bits>,
    /// What each body receives, in any round.
    parameters: HashMap<Body, Vec<usize>>,
    /// The function values that each variable and field gets, in any round.
    held: held::Held,
    /// The variables that a declaration with a name of its own makes.
    bound: HashSet<usize>,
    known_candidates: RefCell<held::Candidates>,
    /// For each class, itself and every one that derives from it.
    kinds: Vec<Vec<u32>>,
    /// The last question about what a route shares, and the last one that
    /// looked at each value.
    looked_at: RefCell<(u32, Vec<u32>)>,
}

/// What a value is for the body a call runs.
#[derive(Clone, Copy)]
enum Slot<'n> {
    Receiver,
    Parameter(&'n str),
    Answer,
}

impl std::fmt::Display for Slot<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Slot::Receiver => f.write_str("its receiver"),
            Slot::Parameter(name) => write!(f, "its parameter `{name}`"),
            Slot::Answer => f.write_str("what it answers"),
        }
    }
}

/// What runs in a call whose body is not known.
#[derive(Clone, Copy)]
enum Called<'n> {
    /// A function value, by the expression that gives it.
    Value(&'n Expr),
    /// A method that a class only promises, or the constructor of a class of
    /// the language. Every body that may stand for the method is applied too.
    Bodiless,
}

/// One value a call gives to a body.
struct Arg<'n> {
    name: Option<&'n str>,
    spread: bool,
    value: Option<usize>,
    /// What the source writes, when it does.
    expr: Option<&'n Expr>,
}

impl Arg<'_> {
    fn positional(value: Option<usize>) -> Self {
        Arg {
            name: None,
            spread: false,
            value,
            expr: None,
        }
    }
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

    /// A function value leaves the code that declares it: whatever it answers
    /// can be what an unknown call answers.
    fn escape(&mut self, body: Span, ty: Option<Type>) {
        if self.follows_places && self.escaped.insert((self.body, body)) {
            self.escapes.push(Escape {
                made_in: self.body,
                body: Some(body),
                ty,
            });
            self.graph.changed = true;
            self.known_candidates.borrow_mut().clear();
        }
        self.open_parameters(body);
        let answered = self.graph.node(Key::Result(body));
        let escaped = self.graph.node(Key::Escaped);
        self.graph.unify(answered, escaped);
        self.flow.calls.entry(None).or_default().push(Some(body));
    }

    /// The function `name` stands for where it is written, through an import
    /// alias too.
    fn function_named(&self, name: &str, at: Span) -> Option<&'p FnDecl> {
        let declared = self.checker.aliases.get(&at).map_or(name, String::as_str);
        self.index.functions.get(declared).copied()
    }

    /// The class declared under `name` where the walk stands.
    fn class_named(&self, name: &str) -> Option<ClassRef<'p, '_>> {
        match self.scopes.iter().rev().find_map(|scope| scope.get(name)) {
            Some(local) => self.declaration(local.class?),
            None => self.index.classes.get(name).copied().map(ClassRef::Global),
        }
    }

    fn declaration(&self, at: Span) -> Option<ClassRef<'p, '_>> {
        match self.local_classes.get(&at) {
            Some(class) => Some(ClassRef::Local(class)),
            None => self
                .index
                .declarations
                .get(&at)
                .copied()
                .map(ClassRef::Global),
        }
    }

    /// The declaration of one of the checker's classes.
    fn declaration_of(&self, id: u32) -> Option<ClassRef<'p, '_>> {
        self.declaration(self.checker.classes[id as usize].span)
    }

    /// The class `id` and every class it derives from.
    fn lineage(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        std::iter::successors(Some(id), |&id| self.checker.classes[id as usize].base)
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

    fn lookup(&mut self, name: &str) -> Option<Local> {
        let (depth, local) = self
            .scopes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(depth, scope)| scope.get(name).map(|local| (depth, *local)))?;
        if let Some(node) = local.node {
            let mut shared: Option<Arc<str>> = None;
            for &(start, body) in &self.boundaries {
                if depth < start {
                    let name = shared.get_or_insert_with(|| Arc::from(name));
                    self.flow
                        .uses
                        .entry(Some(body))
                        .or_default()
                        .push((node, name.clone()));
                }
            }
        }
        Some(local)
    }

    /// Every body being walked reads `node` from outside itself. `skip` leaves
    /// out the enclosing method, whose own receiver is not a capture.
    fn used(&mut self, node: usize, name: &str, skip: usize) {
        let name: Arc<str> = Arc::from(name);
        for &(_, body) in self.boundaries.iter().skip(skip) {
            let uses = self.flow.uses.entry(Some(body)).or_default();
            uses.push((node, name.clone()));
        }
    }

    /// The node that stands for the static fields of the class named `name`.
    fn statics(&mut self, name: &str) -> Option<usize> {
        let at = self.class_named(name)?.name.span;
        let node = self.graph.node(Key::Binding(at));
        let start = match self.index.ids.get(&at) {
            Some(&id) => Start::Statics(id, at),
            None => Start::Unknown,
        };
        self.starts_from(node, start);
        self.used(node, name, 0);
        let uses = self.flow.uses.entry(self.body).or_default();
        uses.push((node, Arc::from(name)));
        Some(node)
    }

    /// Records a write, both on the value and in the body that makes it.
    fn write(&mut self, id: usize, at: Span, how: impl FnOnce() -> String) {
        let how = how();
        let view = self.guarded.get(&id).cloned();
        let guarded = view.is_some();
        if let Some(View::Read(name)) = view {
            let how = how.clone();
            self.read_only_writes.push((Written { at, how }, name));
        }
        if !guarded {
            let written = Written {
                at,
                how: how.clone(),
            };
            self.flow
                .writes
                .entry(self.body)
                .or_default()
                .push((id, written));
        }
        self.graph.write(id, at, guarded, || how);
    }

    /// What is reached through a guarded value is guarded too.
    fn through(&mut self, from: Option<usize>, to: usize) {
        if let Some(view) = from.and_then(|from| self.guarded.get(&from)).cloned() {
            self.guarded.insert(to, view);
        }
    }

    /// The node of what is reached through `object`, at `at`.
    fn part(&mut self, object: usize, at: Span) -> usize {
        let inner = self.graph.inner(object);
        let Some(view) = self.guarded.get(&object).cloned() else {
            return inner;
        };
        let part = self.temp(at);
        self.graph.unify(part, inner);
        self.guarded.insert(part, view);
        part
    }

    /// The running body may run `callee`.
    fn runs(&mut self, callee: Body) {
        self.flow.calls.entry(self.body).or_default().push(callee);
    }

    /// Walks `inside` as a body of its own: what it reads from outside is
    /// what it captures.
    fn enter<T>(&mut self, body: Span, inside: impl FnOnce(&mut Self) -> T) -> T {
        let outer = self.body.replace(body);
        self.flow.parents.entry(body).or_insert(outer);
        self.boundaries.push((self.scopes.len(), body));
        let answer = inside(self);
        self.boundaries.pop();
        self.body = outer;
        answer
    }

    /// A variable whose values are not followed.
    fn declare(&mut self, name: &Ident) -> usize {
        let node = self.declare_followed(name);
        self.hold_any(held::Holder::Variable(node));
        node
    }

    /// A variable that gets only the values noted for it.
    fn declare_followed(&mut self, name: &Ident) -> usize {
        let node = self.graph.node(Key::Binding(name.span));
        self.flow.declared_by.insert(node, self.body);
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                name.name.clone(),
                Local {
                    node: Some(node),
                    lambda: None,
                    class: None,
                },
            );
        }
        node
    }

    /// The body that is being walked has `node` as a parameter.
    fn receives(&mut self, node: usize) {
        if self.follows_places {
            let known = self.parameters.entry(self.body).or_default();
            if !known.contains(&node) {
                known.push(node);
            }
        }
        self.flow
            .parameters
            .entry(self.body)
            .or_default()
            .push(node);
    }

    fn hold_strict(&mut self, name: &str, at: Span, node: usize, ty: Option<Type>) {
        self.strict = true;
        self.held_at.entry(name.to_owned()).or_insert(at);
        let holder = Arc::from(name);
        // What a lock protects changes through its guarded view.
        if ty.is_some_and(|ty| matches!(ty.base, Base::Mutex(_))) {
            self.graph.seal(node, &holder);
        } else {
            self.graph.freeze(node, &holder);
        }
    }

    fn bind(&mut self, mutability: Mutability, name: &Ident, init: Option<&Expr>) {
        let lambda = match init {
            Some(Expr::Lambda(lambda)) if mutability != Mutability::Mutable => Some(lambda.span),
            _ => None,
        };
        let value = match init {
            Some(Expr::Lambda(literal)) if lambda.is_some() => {
                self.lambda(literal);
                None
            }
            _ => init.and_then(|init| self.value(init)),
        };
        let plain = init.and_then(|init| self.ty(init)).is_some_and(is_plain);
        // Its first value does not see it.
        let first = init.map(|init| (init, self.sources(init)));
        let node = self.declare_followed(name);
        self.follow(held::Holder::Variable(node));
        self.bound.insert(node);
        if let Some((init, sources)) = first {
            self.hold_sources(held::Holder::Variable(node), init, sources);
        }
        self.through(value, node);
        self.link(node, value);
        if let Some(scope) = self.scopes.last_mut()
            && let Some(local) = scope.get_mut(&name.name)
        {
            local.lambda = lambda;
        }
        if mutability == Mutability::Strict && !plain {
            let ty = init.and_then(|init| self.ty(init));
            self.hold_strict(&name.name, name.span, node, ty);
        }
    }

    fn pattern(&mut self, pattern: &Pattern, value: Option<usize>) {
        match pattern {
            Pattern::Binding(name) => {
                let node = self.declare(name);
                self.through(value, node);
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
        self.field_info(object, name).map(|field| field.0)
    }

    fn field_info(&self, object: &Expr, name: &str) -> Option<(Mutability, Type)> {
        let ty = self.ty(object).or_else(|| match object {
            Expr::This(_) => self.class.map(|id| Type::of(Base::Class(id))),
            _ => None,
        })?;
        let id = self.class_of(ty)?;
        self.checker.classes[id as usize]
            .field(name)
            .map(|field| (field.mutability, field.ty))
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
                    // Nothing is reached through a variable by replacing it.
                    self.starts_from(node, Start::Value(Base::Void));
                    self.link(node, value);
                }
            }
            AssignTarget::Field(field) => {
                let object = self.expr(&field.object);
                if let Some(object) = object {
                    self.write(object, field.span, || {
                        format!("field `{}` is written here", field.name.name)
                    });
                    let place = self.field_place(&field.object, &field.name.name);
                    self.write_place(object, field.span, place);
                    self.keep(object, value);
                }
                if let Some((Mutability::Strict, ty)) =
                    self.field_info(&field.object, &field.name.name)
                    && let Some(value) = value
                {
                    self.hold_strict(&field.name.name, field.name.span, value, Some(ty));
                }
            }
            AssignTarget::Index(index) => {
                let receiver = self.expr(&index.receiver);
                self.expr(&index.index);
                if let Some(receiver) = receiver {
                    self.write(receiver, index.span, || {
                        "an element is written here".to_owned()
                    });
                    let place = self.elements_of(&index.receiver);
                    self.write_place(receiver, index.span, place);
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
                    self.write(receiver, slice.span, || {
                        "a slice is replaced here".to_owned()
                    });
                    let place = self.elements_of(&slice.receiver);
                    self.write_place(receiver, slice.span, place);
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
                    if let Some(init) = &s.init {
                        self.reads_inside(init);
                    }
                    self.pattern(pattern, value);
                    if s.mutability == Mutability::Strict
                        && let Some(value) = value
                    {
                        self.hold_strict("this destructuring", s.span, value, None);
                    }
                }
            },
            Stmt::MultiLet(s) => {
                for (index, name) in s.names.iter().enumerate() {
                    self.bind(s.mutability, name, s.inits.get(index));
                }
            }
            Stmt::Assign(s) => {
                if let Some(&outlives) = self.checker.task_starts.get(&s.value.span()) {
                    let body = self.body_of(&s.value);
                    self.task_source(body, s.value.span(), outlives);
                }
                let value = self.value(&s.value);
                self.hold_target(&s.target, &s.value);
                self.place(&s.target, value);
            }
            Stmt::MultiAssign(s) => {
                let values: Vec<_> = s.values.iter().map(|v| self.value(v)).collect();
                for (target, value) in s.targets.iter().zip(&s.values) {
                    self.hold_target(target, value);
                }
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
                let place = Place::Elements(self.base_of(&s.iterable));
                self.reads(place);
                self.scopes.push(HashMap::new());
                let node = self.declare(&s.binding);
                let element = iterable.map(|v| self.graph.inner(v));
                self.through(iterable, node);
                self.link(node, element);
                if let (Some(iterable), Some(ty)) = (iterable, self.ty(&s.iterable)) {
                    self.iterate(&s.iterable, ty, iterable, node);
                }
                self.block(&s.body);
                self.scopes.pop();
            }
            Stmt::Yield(s) => {
                let value = self.value(&s.value);
                let result = self.graph.node(Key::Result(self.result));
                self.link(result, value);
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
            Stmt::Concurrent(s) => {
                for statement in &s.body.statements {
                    self.task(statement.span(), |walk| walk.statement(statement));
                }
            }
            Stmt::Parallel(s) => self.region(s.span, |walk| walk.block(&s.body)),
            Stmt::Unsafe(s) => {
                self.hinder(s.span, "it uses `unsafe`");
                self.unsafe_depth += 1;
                self.block(&s.body);
                self.unsafe_depth -= 1;
            }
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
            Stmt::LocalClass(decl) => {
                let class = Rc::new(decl.clone());
                if let Some(scope) = self.scopes.last_mut() {
                    let local = Local {
                        node: None,
                        lambda: None,
                        class: Some(decl.name.span),
                    };
                    scope.insert(decl.name.name.clone(), local);
                }
                self.local_classes.insert(decl.name.span, class.clone());
                self.found.borrow_mut().clear();
                let result = self.result;
                let outer = self.class.take();
                let this = self.this.take();
                self.class_bodies(&class);
                self.result = result;
                self.class = outer;
                self.this = this;
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }

    fn region(&mut self, at: Span, inside: impl FnOnce(&mut Self)) {
        self.hinder(at, "it already uses several threads");
        if self.unsafe_depth == 0 {
            self.strict = true;
            let root = Root::Region("`parallel`");
            self.flow.roots.push((root, Some(at), Vec::new(), at));
        }
        self.runs(Some(at));
        self.enter(at, inside);
    }

    fn written_inside(&self, body: Body, outer: Body) -> bool {
        self.flow.written_inside(body, outer)
    }

    fn task_source(&mut self, body: Body, at: Span, outlives: bool) {
        let root = Root::Task { outlives };
        self.flow.roots.push((root, body, Vec::new(), at));
    }

    fn task(&mut self, at: Span, inside: impl FnOnce(&mut Self)) {
        self.hinder(at, "it starts a task");
        self.task_source(Some(at), at, false);
        self.runs(Some(at));
        self.enter(at, inside);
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
        self.lambdas
            .insert(lambda.span, lambda.params.as_slice().into());
        let outer_result = std::mem::replace(&mut self.result, lambda.span);
        self.enter(lambda.span, |walk| {
            walk.scopes.push(HashMap::new());
            for param in &lambda.params {
                let node = walk.declare(&param.name);
                walk.receives(node);
            }
            match &*lambda.body {
                LambdaBody::Expr(body) => {
                    let value = walk.value(body);
                    let result = walk.graph.node(Key::Result(lambda.span));
                    walk.link(result, value);
                }
                LambdaBody::Block(body) => walk.block(body),
            }
            walk.scopes.pop();
        });
        self.result = outer_result;
    }

    fn match_arm(&mut self, arm: &MatchArm, scrutinee: Option<usize>, result: usize) {
        self.scopes.push(HashMap::new());
        self.pattern(&arm.pattern, scrutinee);
        if let Some(view) = scrutinee
            .and_then(|value| self.guarded.get(&value))
            .cloned()
            && let Some(scope) = self.scopes.last()
        {
            let bound = scope.values().filter_map(|local| local.node);
            self.guarded.extend(bound.map(|node| (node, view.clone())));
        }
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
            Expr::Path(ident) => match self.lookup(&ident.name) {
                Some(local) if local.class.is_none() => {
                    if let Some(node) = local.node {
                        let base = self.ty(expr).map_or(Base::Unknown, |ty| ty.base);
                        self.starts_from(node, Start::Value(base));
                    }
                    if let Some(lambda) = local.lambda {
                        self.escape(lambda, self.ty(expr));
                    }
                    local.node
                }
                _ => {
                    if let Some(function) = self.function_named(&ident.name, ident.span) {
                        self.escape(function.span, self.ty(expr));
                        return None;
                    }
                    // A class name stands for its static fields.
                    self.statics(&ident.name)
                }
            },
            Expr::This(_) => {
                if let Some(this) = self.this {
                    self.used(this, "this", 1);
                    let base = self.base_of(expr);
                    self.starts_from(this, Start::Value(base));
                }
                self.this
            }
            Expr::Str(s) => Some(self.temp(s.span)),
            Expr::Field(field) => {
                let object = self.expr(&field.object)?;
                if field.name.name == "parallel" && self.checker.sequence_receiver_is_parallel(expr)
                {
                    return Some(object);
                }
                let place = self.field_place(&field.object, &field.name.name);
                self.reads(place);
                // A method read as a value can be called from anywhere.
                if self
                    .ty(expr)
                    .is_some_and(|ty| matches!(ty.base, Base::Function(_)))
                    && let Some(ty) = self.ty(&field.object)
                {
                    for callee in self.methods(ty, &field.name.name).iter() {
                        let formal = self.graph.node(Key::This(callee.span));
                        self.graph.unify(formal, object);
                        self.escape(callee.span, self.ty(expr));
                    }
                }
                if self.field_mutability(&field.object, &field.name.name)
                    == Some(Mutability::Strict)
                {
                    let node = self.temp(field.span);
                    let ty = self.ty(expr);
                    self.hold_strict(&field.name.name, field.name.span, node, ty);
                    return Some(node);
                }
                Some(self.part(object, field.span))
            }
            Expr::Index(index) => {
                let receiver = self.expr(&index.receiver);
                self.expr(&index.index);
                let place = Place::Elements(self.base_of(&index.receiver));
                self.reads(place);
                receiver.map(|r| self.part(r, index.span))
            }
            Expr::Slice(slice) => {
                let receiver = self.expr(&slice.receiver);
                for bound in [&slice.start, &slice.end, &slice.step]
                    .into_iter()
                    .flatten()
                {
                    self.expr(bound);
                }
                let place = Place::Elements(self.base_of(&slice.receiver));
                self.reads(place);
                let node = self.temp(slice.span);
                let elements = receiver.map(|r| self.graph.inner(r));
                self.keep(node, elements);
                Some(node)
            }
            Expr::Call(call) => self.call(call),
            Expr::Cast(e) => self.value(&e.expr),
            Expr::Satisfies(e) => self.value(&e.expr),
            Expr::Transfer(e) => {
                let value = self.value(&e.expr);
                self.flow.transferred.extend(value);
                value
            }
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
                if e.op != BinaryOp::Coalesce {
                    self.reads_inside(&e.left);
                    self.reads_inside(&e.right);
                }
                let node = self.temp(e.span);
                if e.op == BinaryOp::Coalesce {
                    self.link(node, left);
                    self.link(node, right);
                } else {
                    self.operator(e, left, right, node);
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
                if m.arms.iter().any(|arm| takes_apart(&arm.pattern)) {
                    self.reads_inside(&m.scrutinee);
                }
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
                self.escape(lambda.span, self.ty(expr));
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
                            self.reads_inside(&spread.expr);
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
                            let object = self.base_of(expr);
                            self.hold_field(object, &field.name.name, &field.value);
                            self.keep(node, value);
                        }
                        ObjectLiteralElement::Spread(spread) => {
                            let value = self.value(&spread.expr);
                            self.reads_inside(&spread.expr);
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
                        self.shown(part);
                    }
                }
                Some(self.temp(i.span))
            }
            Expr::Println(p) => {
                self.hinder(p.span, "it writes to the console");
                for argument in &p.args {
                    self.shown(argument);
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
                self.hinder(u.span, "it uses `unsafe`");
                let node = self.temp(u.span);
                self.unsafe_depth += 1;
                self.block_value(&u.body, node);
                self.unsafe_depth -= 1;
                Some(node)
            }
            Expr::Commit(c) => {
                let node = self.temp(c.span);
                self.block_value(&c.body, node);
                Some(node)
            }
            Expr::Parallel(p) => {
                let node = self.temp(p.span);
                self.region(p.span, |walk| walk.block_value(&p.body, node));
                Some(node)
            }
            Expr::Spawn(s) => {
                let node = self.temp(s.span);
                match &s.body {
                    SpawnBody::Expr(body) => self.task(s.span, |walk| {
                        let value = walk.value(body);
                        walk.keep(node, value);
                    }),
                    SpawnBody::Block(body) => self.task(s.span, |walk| walk.block(body)),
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
                params: method.params.as_slice().into(),
                has_receiver: true,
                has_body: method.body.is_some(),
            });
        }
        let decl = self.declaration_of(method.owner)?;
        let owner = &decl.name.name;
        let method = decl.methods.iter().find(|m| m.name.name == name)?;
        Some(Callee {
            span: method.span,
            name: format!("{owner}.{name}"),
            params: method.params.as_slice().into(),
            has_receiver: !method.is_static,
            has_body: method.body.is_some(),
        })
    }

    /// Every body a call on a receiver of this type may run.
    fn methods(&self, ty: Type, name: &str) -> Rc<[Rc<Callee>]> {
        if let Some(found) = self
            .found
            .borrow()
            .get(&ty)
            .and_then(|names| names.get(name))
        {
            return Rc::clone(found);
        }
        let found: Rc<[Rc<Callee>]> = self.find_methods(ty, name).into();
        self.found
            .borrow_mut()
            .entry(ty)
            .or_default()
            .insert(name.to_owned(), Rc::clone(&found));
        found
    }

    fn find_methods(&self, ty: Type, name: &str) -> Vec<Rc<Callee>> {
        let classes = &self.checker.classes;
        let mut found: Vec<Rc<Callee>> = Vec::new();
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
                && !found.iter().any(|other| other.span == callee.span)
            {
                found.push(Rc::new(callee));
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
        at: Span,
        callee: &Callee,
        receiver: Option<usize>,
        arguments: &[Arg<'_>],
        result: usize,
        constructing: bool,
    ) {
        self.runs(Some(callee.span));
        self.hold_parameters(callee, arguments);
        if !callee.has_body {
            let values: Vec<_> = arguments.iter().map(|a| a.value).collect();
            self.unknown(
                at,
                receiver,
                &values,
                result,
                &format!("`{}`", callee.name),
                Called::Bodiless,
            );
            return;
        }
        // The callee's value for each slot, the caller's, and its name.
        let mut slots: Vec<(usize, usize, Slot<'_>)> = Vec::new();
        if callee.has_receiver
            && let Some(receiver) = receiver
        {
            let formal = self.graph.node(Key::This(callee.span));
            slots.push((formal, receiver, Slot::Receiver));
        }
        let mut positional = 0;
        for argument in arguments {
            let index = match argument.name {
                Some(name) => callee.params.iter().position(|p| p.name.name == name),
                None => {
                    let index = positional.min(callee.params.len().saturating_sub(1));
                    positional += 1;
                    (index < callee.params.len()).then_some(index)
                }
            };
            let (Some(index), Some(value)) = (index, argument.value) else {
                continue;
            };
            let param = &callee.params[index];
            let formal = self.graph.node(Key::Binding(param.name.span));
            let actual = if param.variadic {
                let list = self.graph.node(Key::Spread(at));
                let element = if argument.spread {
                    self.graph.inner(value)
                } else {
                    value
                };
                self.keep(list, Some(element));
                list
            } else {
                value
            };
            slots.push((formal, actual, Slot::Parameter(&param.name.name)));
        }
        let answer = slots.len();
        let formal = self.graph.node(Key::Result(callee.span));
        slots.push((formal, result, Slot::Answer));
        // Writing the object a constructor builds, or a value before it is
        // answered, is making it. One the caller already holds shares its
        // node with a parameter too, and is reported through it.
        let initializing = [
            Some(answer),
            (constructing && callee.has_receiver).then_some(0),
        ];
        self.transfer_effects(at, (callee.span, &callee.name), &slots, &initializing);
    }

    /// Gives each caller value what the body does with its own, per slot.
    fn transfer_effects(
        &mut self,
        at: Span,
        (body, name): (Span, &str),
        slots: &[(usize, usize, Slot<'_>)],
        initializing: &[Option<usize>],
    ) {
        let sides: Vec<(usize, usize, usize)> = slots
            .iter()
            .enumerate()
            .flat_map(|(slot, &(formal, actual, _))| {
                let formal_inner = self.graph.inner(formal);
                let actual_inner = self.part(actual, at);
                [(formal, actual, slot), (formal_inner, actual_inner, slot)]
            })
            .collect();
        // Values kept in a file-level binding are reached through it.
        let outer: Vec<usize> = self.scopes[0].values().filter_map(|l| l.node).collect();
        for (position, &(formal, actual, slot)) in sides.iter().enumerate() {
            let written =
                self.graph.written(formal).is_some() || self.graph.guarded_write(formal).is_some();
            if !initializing.contains(&Some(slot)) && written {
                let what = slots[slot].2;
                self.write(actual, at, || {
                    format!("`{name}` modifies {what} in this call")
                });
                let places = self.places_written_by(Some(body), formal);
                self.write_places(actual, at, &places);
            }
            if let Some(holder) = self.graph.frozen(formal) {
                self.graph.freeze(actual, &holder);
            }
            if let Some(holder) = self.graph.sealed(formal) {
                self.graph.seal_value(actual, &holder);
            }
            self.graph.share_marks(formal, actual);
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

    /// Whether the clone of a collection of type `ty` still holds objects of
    /// the original: map keys and set elements that are matched by identity.
    /// Elements and map values are copies.
    fn clone_shares(&self, ty: Type) -> bool {
        self.clone_shares_in(ty, &mut Vec::new())
    }

    fn clone_shares_in(&self, ty: Type, open: &mut Vec<Base>) -> bool {
        let checker = self.checker;
        match ty.base {
            Base::Array(id) => self.clone_shares_in(checker.array_types[id as usize], open),
            Base::List(id) => self.clone_shares_in(checker.list_types[id as usize], open),
            Base::Set(id) => !self.copied_as_key(checker.set_types[id as usize]),
            Base::Map(id) => {
                let entry = &checker.map_types[id as usize];
                !self.copied_as_key(entry.key) || self.clone_shares_in(entry.value, open)
            }
            Base::Tuple(id) => checker.tuple_types[id as usize]
                .elements
                .iter()
                .any(|&element| self.clone_shares_in(element, open)),
            Base::Enum(_) | Base::EnumInstance(_) | Base::Union(_) => {
                if open.contains(&ty.base) {
                    return false;
                }
                open.push(ty.base);
                let shares = self
                    .alternatives(ty)
                    .into_iter()
                    .any(|part| self.clone_shares_in(part, open));
                open.pop();
                shares
            }
            // Other collections are copied by no `clone()`.
            Base::Deque(_) | Base::Queue(_) | Base::Stack(_) | Base::PriorityQueue(_) => true,
            _ => false,
        }
    }

    /// Whether a map or set holds its own copy of a key of this type.
    fn copied_as_key(&self, ty: Type) -> bool {
        match ty.base {
            Base::String => true,
            Base::Tuple(id) => self.checker.tuple_types[id as usize]
                .elements
                .iter()
                .all(|&element| self.copied_as_key(element)),
            _ => is_plain(ty),
        }
    }

    /// The types an enum's payload or a union's value may have. A generic
    /// payload keeps its parameter, so its arguments stand for it as well.
    fn alternatives(&self, ty: Type) -> Vec<Type> {
        let checker = self.checker;
        let fields = |id: u32| {
            checker.enums[id as usize]
                .variants
                .iter()
                .flat_map(|variant| variant.associated.iter().map(|field| field.ty))
                .collect::<Vec<_>>()
        };
        match ty.base {
            Base::Enum(id) => fields(id),
            Base::EnumInstance(id) => {
                let instance = &checker.enum_instances[id as usize];
                let mut parts = fields(instance.enum_id);
                parts.extend(instance.args.iter().copied());
                parts
            }
            Base::Union(id) => checker.unions[id as usize]
                .iter()
                .map(|&alternative| Type::of(alternative))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The `clone()` methods that cloning a collection calls on what it holds.
    fn clone_held(&mut self, at: Span, ty: Type, source: usize, result: usize) {
        self.clone_held_in(at, ty, source, result, &mut Vec::new());
    }

    fn clone_held_in(
        &mut self,
        at: Span,
        ty: Type,
        source: usize,
        result: usize,
        open: &mut Vec<Base>,
    ) {
        let checker = self.checker;
        let held = match ty.base {
            // An aggregate's parts are the elements of its value.
            Base::Tuple(id) => {
                let source = self.graph.inner(source);
                let result = self.graph.inner(result);
                for &element in &checker.tuple_types[id as usize].elements {
                    self.clone_held_in(at, element, source, result, open);
                }
                return;
            }
            Base::Enum(_) | Base::EnumInstance(_) => {
                if !open.contains(&ty.base) {
                    open.push(ty.base);
                    let source = self.graph.inner(source);
                    let result = self.graph.inner(result);
                    for part in self.alternatives(ty) {
                        self.clone_held_in(at, part, source, result, open);
                    }
                    open.pop();
                }
                return;
            }
            Base::Union(_) => {
                for part in self.alternatives(ty) {
                    self.clone_held_in(at, part, source, result, open);
                }
                return;
            }
            Base::Array(id) => checker.array_types[id as usize],
            Base::List(id) => checker.list_types[id as usize],
            Base::Map(id) => checker.map_types[id as usize].value,
            Base::Class(_) | Base::Instance(_) | Base::Param(_) => {
                self.implicit(at, ty, "clone", source, &[], result);
                return;
            }
            _ => return,
        };
        let source = self.graph.inner(source);
        let result = self.graph.inner(result);
        self.clone_held_in(at, held, source, result, open);
    }

    /// Calls the method `name` that the language calls without it being
    /// written, on every class the value's type admits.
    fn implicit(
        &mut self,
        at: Span,
        ty: Type,
        name: &str,
        receiver: usize,
        arguments: &[Arg<'_>],
        result: usize,
    ) {
        for callee in self.methods(ty, name).iter() {
            self.apply(at, callee, Some(receiver), arguments, result, false);
        }
    }

    /// An operator a class supplies through its reserved method.
    fn operator(
        &mut self,
        e: &BinaryExpr,
        left: Option<usize>,
        right: Option<usize>,
        result: usize,
    ) {
        let name = operator_method(e.op);
        for (receiver, operand, other) in [(left, &e.left, right), (right, &e.right, left)] {
            if let (Some(receiver), Some(ty)) = (receiver, self.ty(operand))
                && !self.methods(ty, name).is_empty()
            {
                self.implicit(
                    e.span,
                    ty,
                    name,
                    receiver,
                    &[Arg::positional(other)],
                    result,
                );
                return;
            }
        }
        // Comparing an aggregate compares what it holds.
        if matches!(e.op, BinaryOp::Eq | BinaryOp::NotEq)
            && let (Some(left), Some(right)) = (left, right)
        {
            let (left, right) = (self.graph.inner(left), self.graph.inner(right));
            self.implicit(
                e.span,
                ANY,
                name,
                left,
                &[Arg::positional(Some(right))],
                result,
            );
        }
    }

    /// A value turned into text runs its `to_string`, or its elements'.
    fn shown(&mut self, expr: &Expr) {
        let Some(node) = self.value(expr) else {
            return;
        };
        self.reads_inside(expr);
        let Some(ty) = self.ty(expr) else {
            return;
        };
        let answered = self.graph.node(Key::Implicit(expr.span(), 0));
        if !self.methods(ty, "to_string").is_empty() {
            self.implicit(expr.span(), ty, "to_string", node, &[], answered);
        } else if ty.base != Base::String {
            let element = self.graph.inner(node);
            self.implicit(expr.span(), ANY, "to_string", element, &[], answered);
        }
    }

    /// `for` over a class drives `iterator()` and `next()`.
    fn iterate(&mut self, iterable: &Expr, ty: Type, source: usize, binding: usize) {
        let at = iterable.span();
        let iterator = self.graph.node(Key::Implicit(at, 1));
        let step = self.graph.node(Key::Implicit(at, 2));
        let (driven, driven_ty) = if self.methods(ty, "iterator").is_empty() {
            (source, ty)
        } else {
            self.implicit(at, ty, "iterator", source, &[], iterator);
            (iterator, ANY)
        };
        if !self.methods(driven_ty, "next").is_empty() {
            self.implicit(at, driven_ty, "next", driven, &[], step);
            let element = self.graph.inner(step);
            self.graph.unify(binding, element);
        }
    }

    /// The walk of every body and field initializer a class declares.
    fn class_bodies(&mut self, class: &ClassDecl) {
        let id = self.index.ids.get(&class.name.span).copied();
        self.follow_fields(class, id);
        for field in &class.fields {
            let Some(default) = &field.default else {
                continue;
            };
            let value = self.value(default);
            if let Some(value) = value
                && field.mutability == Mutability::Strict
            {
                let ty = self.ty(default);
                self.hold_strict(&field.name.name, field.name.span, value, ty);
            }
            if field.is_static {
                let statics = self.graph.node(Key::Binding(class.name.span));
                self.keep(statics, value);
            }
        }
        for constructor in &class.constructors {
            self.body(
                constructor.span,
                id,
                true,
                &constructor.params,
                &constructor.body,
            );
        }
        for method in &class.methods {
            if let Some(body) = &method.body {
                self.body(method.span, id, !method.is_static, &method.params, body);
            }
        }
    }

    /// The types of the values that a method of a collection may compare. A
    /// value that holds others compares those too, so it stands for any class.
    fn compared_by(&self, ty: Type) -> Vec<Type> {
        let checker = self.checker;
        let held = match ty.base {
            Base::List(id) => vec![checker.list_types[id as usize]],
            Base::Array(id) => vec![checker.array_types[id as usize]],
            Base::Set(id) => vec![checker.set_types[id as usize]],
            Base::Map(id) => {
                let entry = &checker.map_types[id as usize];
                vec![entry.key, entry.value]
            }
            _ => return vec![ANY],
        };
        (held.into_iter())
            .filter(|&held| !is_plain(held) && held.base != Base::String)
            .map(|held| match held.base {
                Base::Class(_)
                | Base::Instance(_)
                | Base::Contract(_)
                | Base::ContractInstance(_)
                    if !self.methods(held, "_equals").is_empty() =>
                {
                    held
                }
                _ => ANY,
            })
            .collect()
    }

    /// Whether no class adopts this contract, so nothing answers its methods.
    fn nothing_implements(&self, ty: Type) -> bool {
        let contract = match ty.base {
            Base::Contract(id) => id,
            Base::ContractInstance(id) => self.checker.contract_instances[id as usize].contract,
            _ => return false,
        };
        let methods = &self.checker.contracts[contract as usize].methods;
        !self.checker.classes.iter().any(|class| {
            class.contracts.contains(&contract)
                || methods.iter().all(|m| class.method(&m.name).is_some())
        })
    }

    /// A call whose body is not known may modify anything it is given.
    fn unknown(
        &mut self,
        at: Span,
        receiver: Option<usize>,
        arguments: &[Option<usize>],
        result: usize,
        name: &str,
        called: Called<'_>,
    ) {
        let (ty, sources) = match called {
            Called::Value(called) => (self.ty(called), self.sources(called)),
            Called::Bodiless => (None, Vec::new()),
        };
        self.runs(None);
        match ty.filter(|ty| matches!(ty.base, Base::Function(_))) {
            Some(ty) if self.follows_places => {
                let called = self.flow.value_calls.entry(self.body).or_default();
                called.push(ValueCall {
                    ty,
                    sources: sources.clone(),
                    at,
                    name: name.to_owned(),
                });
            }
            _ if matches!(called, Called::Bodiless) => {}
            _ => self.hinder(at, unknown_code(name)),
        }
        let places = match called {
            Called::Value(_) => self.places_of_value(ty, &sources),
            Called::Bodiless => Bits::default(),
        };
        if self.unknown_call.is_none() && !self.graph.library.contains(&at.file) {
            self.unknown_call = Some((at, name.to_owned()));
        }
        if let Some(reader) = self.thread_in_function_value.clone() {
            for &value in arguments.iter().flatten() {
                self.graph.read_on_thread(value, &reader);
            }
        }
        for value in receiver
            .into_iter()
            .chain(arguments.iter().flatten().copied())
        {
            for value in [value, self.graph.inner(value)] {
                self.write(value, at, || {
                    format!("{name} may modify what it receives in this call")
                });
                self.write_places(value, at, &places);
            }
            self.keep(result, Some(value));
        }
        let escaped = self.graph.node(Key::Escaped);
        self.graph.unify(result, escaped);
    }

    /// The code a callable argument runs.
    fn body_of(&mut self, argument: &Expr) -> Body {
        match argument {
            Expr::Lambda(lambda) => Some(lambda.span),
            Expr::Path(path) => match self.lookup(&path.name) {
                Some(local) => {
                    if let Some(node) = local.node {
                        self.calls_variable(node, argument);
                    }
                    local.lambda
                }
                None => self
                    .function_named(&path.name, path.span)
                    .map(|function| function.span),
            },
            _ => None,
        }
    }

    /// Records the callbacks of this call that run beside other code.
    fn roots_of(&mut self, call: &CallExpr, receiver: Option<usize>, first: Option<usize>) {
        let hinders = self.runs_code(call.span);
        if hinders {
            self.hinder(call.span, "it starts a task or a thread");
        }
        let (root, inputs) = if self.checker.thread_run_calls.contains(&call.span) {
            (Root::Region("`Thread.run`"), Vec::new())
        } else if self.checker.parallel_each_calls.contains(&call.span) {
            let collection = call.args.first().map(|argument| &argument.value);
            let inputs = first
                .zip(collection)
                .map(|(node, collection)| (node, Arc::<str>::from(source_name(collection))))
                .into_iter()
                .collect();
            (Root::Region("`Parallel.each`"), inputs)
        } else if let Some(&outlives) = self.checker.task_starts.get(&call.span) {
            (Root::Task { outlives }, Vec::new())
        } else if let Expr::Field(field) = &*call.callee {
            if self.checker.sequence_receiver_is_parallel(&field.object) {
                self.hinder(call.span, "it already uses several threads");
                let name: Arc<str> = Arc::from(source_name(&field.object));
                let inputs = receiver.map(|r| (r, name)).into_iter().collect();
                (Root::Region("`.parallel`"), inputs)
            } else {
                return;
            }
        } else {
            return;
        };
        if matches!(root, Root::Region(_)) {
            if self.unsafe_depth > 0 {
                return;
            }
            self.strict = true;
        }
        let callables = call.args.iter().filter(|argument| {
            matches!(argument.value, Expr::Lambda(_))
                || self
                    .ty(&argument.value)
                    .is_some_and(|ty| matches!(ty.base, Base::Function(_)))
        });
        for argument in callables.collect::<Vec<_>>() {
            let body = self.body_of(&argument.value);
            self.flow
                .roots
                .push((root, body, inputs.clone(), call.span));
            self.runs(body);
        }
    }

    /// The view that the closure of a lock receives.
    fn view_given(&self, receiver: Type, method: &str, closure: &Expr) -> Option<View> {
        if !matches!(receiver.base, Base::Mutex(_)) {
            return None;
        }
        Some(match method {
            "read" => View::Read(match closure {
                Expr::Lambda(lambda) if !lambda.params.is_empty() => {
                    Arc::from(lambda.params[0].name.name.as_str())
                }
                _ => Arc::from("read"),
            }),
            _ => View::Write,
        })
    }

    /// A function given to a built-in receives values reached through `source`.
    /// `view` is the lock's guarded view that the function receives, if any.
    fn feed(
        &mut self,
        argument: &Expr,
        source: usize,
        result: usize,
        collects: bool,
        view: Option<View>,
    ) {
        if !self
            .ty(argument)
            .is_some_and(|ty| matches!(ty.base, Base::Function(_)))
            && !matches!(argument, Expr::Lambda(_))
        {
            return;
        }
        let mut element = self.graph.inner(source);
        if let Some(view) = &view {
            let part = self.temp(argument.span());
            self.graph.unify(part, element);
            self.guarded.insert(part, view.clone());
            element = part;
        }
        let body = match argument {
            Expr::Lambda(lambda) => {
                self.runs(Some(lambda.span));
                for param in &lambda.params {
                    let node = self.graph.node(Key::Binding(param.name.span));
                    self.graph.unify(node, element);
                }
                let answered = self.graph.node(Key::Result(lambda.span));
                if collects {
                    self.keep(result, Some(answered));
                }
                return;
            }
            Expr::Path(path) => match self.lookup(&path.name) {
                Some(local) => {
                    if let Some(node) = local.node {
                        self.calls_variable(node, argument);
                    }
                    (local.lambda).and_then(|at| Some((at, self.lambdas.get(&at)?.clone())))
                }
                None => self
                    .function_named(&path.name, path.span)
                    .map(|function| (function.span, function.params.as_slice().into())),
            },
            _ => None,
        };
        let at = argument.span();
        match body {
            // A named function: what it does with its parameters, it does with
            // the elements.
            Some((body, params)) => {
                self.runs(Some(body));
                let slots: Vec<(usize, usize, Slot<'_>)> = params
                    .iter()
                    .map(|param| {
                        (
                            self.graph.node(Key::Binding(param.name.span)),
                            element,
                            Slot::Parameter(&param.name.name),
                        )
                    })
                    .collect();
                self.transfer_effects(at, (body, "the function given here"), &slots, &[]);
                let answered = self.graph.node(Key::Result(body));
                if collects {
                    self.keep(result, Some(answered));
                }
            }
            None => {
                let answered = self.graph.node(Key::Implicit(at, 3));
                self.unknown(
                    at,
                    None,
                    &[Some(element)],
                    answered,
                    "this function value",
                    Called::Value(argument),
                );
                if collects {
                    self.keep(result, Some(answered));
                }
            }
        }
    }

    /// The class a call by name constructs: the one the checker gave the
    /// call, or else the one the name stands for here.
    fn constructed(&self, callee: &Ident, call: Span) -> Option<ClassRef<'p, '_>> {
        if self.function_named(&callee.name, callee.span).is_some() {
            return None;
        }
        let name = self
            .checker
            .aliases
            .get(&callee.span)
            .map_or(callee.name.as_str(), String::as_str);
        self.checker
            .expr_types
            .get(&call)
            .and_then(|&ty| self.class_of(ty))
            .and_then(|id| self.declaration_of(id))
            .filter(|class| class.name.name == name)
            .or_else(|| self.class_named(name))
    }

    /// Whether the checker resolved this call to the compiler's own way of
    /// running a function, whatever the program declares under that name.
    fn runs_code(&self, call: Span) -> bool {
        self.checker.task_starts.contains_key(&call)
            || self.checker.thread_run_calls.contains(&call)
            || self.checker.parallel_each_calls.contains(&call)
    }

    fn call(&mut self, call: &CallExpr) -> Option<usize> {
        let result = self.temp(call.span);
        if self
            .checker
            .standard_http_calls
            .get(&call.span)
            .is_some_and(|binding| task_sources::NATIVE_SOURCES.contains(&binding.as_str()))
        {
            self.task_source(None, call.span, true);
        }
        let mut receiver_expr = None;
        let mut receiver = None;
        let mut callees = Vec::new();
        let mut constructs = false;
        let mut stores = false;
        let mut function_value = None;
        let mut builtin_method = None;
        let mut builtin_namespace = false;
        let mut defaults = Vec::new();
        let mut made = None;
        let mut opens = false;
        let mut unimplemented = false;

        match &*call.callee {
            Expr::Path(ident) => {
                if let Some(local) = self.lookup(&ident.name)
                    && local.class.is_none()
                {
                    if let Some(node) = local.node {
                        self.calls_variable(node, &call.callee);
                    }
                    match local.lambda {
                        Some(lambda) if self.lambdas.contains_key(&lambda) => {
                            callees.push(Rc::new(Callee {
                                span: lambda,
                                name: ident.name.clone(),
                                params: self.lambdas[&lambda].clone(),
                                has_receiver: false,
                                has_body: true,
                            }));
                        }
                        _ => function_value = Some(format!("`{}`", ident.name)),
                    }
                } else if let Some(class) = self.constructed(ident, call.span) {
                    constructs = true;
                    for constructor in &class.constructors {
                        callees.push(Rc::new(Callee {
                            span: constructor.span,
                            name: ident.name.clone(),
                            params: constructor.params.as_slice().into(),
                            has_receiver: true,
                            has_body: true,
                        }));
                    }
                    stores = class.constructors.is_empty();
                    opens = stores && !call.args.is_empty();
                    // Base classes initialize their fields too.
                    made = Some(class.name.span);
                    if let Some(&id) = self.index.ids.get(&class.name.span) {
                        for class in self.lineage(id) {
                            let Some(class) = self.declaration_of(class) else {
                                continue;
                            };
                            defaults.extend(
                                class
                                    .fields
                                    .iter()
                                    .filter(|field| !field.is_static)
                                    .filter_map(|field| field.default.clone()),
                            );
                        }
                    }
                } else if let Some(function) = self.function_named(&ident.name, ident.span) {
                    callees.push(Rc::new(callee_of(function)));
                } else {
                    stores = true;
                }
            }
            Expr::Super(_) => {
                constructs = true;
                receiver = self.this;
                let base = self
                    .class
                    .and_then(|class| self.checker.classes[class as usize].base)
                    .and_then(|base| self.declaration_of(base));
                match base {
                    Some(base) => {
                        for constructor in &base.constructors {
                            callees.push(Rc::new(Callee {
                                span: constructor.span,
                                name: base.name.name.clone(),
                                params: constructor.params.as_slice().into(),
                                has_receiver: true,
                                has_body: true,
                            }));
                        }
                    }
                    None => function_value = Some("of the base constructor".to_owned()),
                }
            }
            Expr::Field(field) => {
                let name = field.name.name.as_str();
                let namespace = match &*field.object {
                    Expr::Path(path)
                        if self.lookup(&path.name).is_none_or(|l| l.class.is_some()) =>
                    {
                        Some(path)
                    }
                    _ => None,
                };
                if matches!(&*field.object, Expr::Super(_)) {
                    receiver = self.this;
                    if let Some(base) = self
                        .class
                        .and_then(|class| self.checker.classes[class as usize].base)
                    {
                        callees.extend(self.method_of(base, name).map(Rc::new));
                    }
                    if callees.is_empty() {
                        function_value = Some(format!("`super.{name}`"));
                    }
                } else if let Some(namespace) = namespace {
                    // A class that this file does not import hides nothing here.
                    let provided = NAMESPACES.contains(&namespace.name.as_str())
                        && !self.checker.names_a_class(&namespace.name, namespace.span);
                    let namespace = &namespace.name;
                    let class = self
                        .class_named(namespace)
                        .filter(|_| !provided)
                        .and_then(|class| self.index.ids.get(&class.name.span).copied());
                    if let Some(id) = class {
                        callees.extend(self.method_of(id, name).map(Rc::new));
                        if callees.is_empty() {
                            function_value = Some(format!("`{namespace}.{name}`"));
                        }
                    } else if self.index.enums.contains(namespace.as_str()) {
                        stores = true;
                    } else if let Some(function) = self.index.functions.get(name)
                        && !self.runs_code(call.span)
                    {
                        callees.push(Rc::new(callee_of(function)));
                    } else {
                        stores = true;
                        builtin_namespace = true;
                    }
                } else {
                    receiver = self.value(&field.object);
                    receiver_expr = Some(&*field.object);
                    let ty = self.ty(&field.object).unwrap_or(Type::UNKNOWN);
                    callees = self.methods(ty, name).to_vec();
                    if callees.is_empty() {
                        if matches!(ty.base, Base::Contract(_) | Base::ContractInstance(_))
                            || (self.class_of(ty).is_some() && name != "clone")
                        {
                            // A field holding a function, or an implementation
                            // that is not part of this program.
                            function_value = Some(format!("`{name}`"));
                            unimplemented = self.nothing_implements(ty);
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

        // The library reads what it is given, and what it is called on.
        let is_native = match &*call.callee {
            Expr::Path(name) => routes::stands_for_native(&name.name),
            Expr::Field(field) => routes::stands_for_native(&field.name.name),
            _ => false,
        };
        if is_native || (!constructs && function_value.is_none() && callees.is_empty()) {
            let only_keeps = builtin_method.is_some_and(|(ty, name)| {
                KEEPS.contains(&name) && matches!(ty.base, Base::List(_) | Base::Array(_))
            });
            if let Some(receiver) = receiver_expr {
                match only_keeps {
                    true => self.reads(Place::Elements(self.base_of(receiver))),
                    false => self.reads_inside(receiver),
                }
            }
            for argument in call.args.iter().filter(|_| !only_keeps) {
                self.reads_inside(&argument.value);
            }
        }
        if opens {
            self.open_everything();
        }
        if self.follows_places
            && (is_native || builtin_namespace || self.leaf_of(call.span).is_some())
        {
            for argument in &call.args {
                let ty = self.ty(&argument.value).unwrap_or(Type::UNKNOWN);
                if matches!(argument.value, Expr::Lambda(_)) || matches!(ty.base, Base::Function(_))
                {
                    let sources = self.sources(&argument.value);
                    self.flow.given_to_library.push((ty, sources));
                }
            }
        }
        self.note_route(call, &callees);
        self.note_call(
            call,
            constructs || function_value.is_some() || !callees.is_empty(),
            builtin_namespace,
            builtin_method.map(|(ty, _)| ty),
        );

        // A literal lambda a built-in only runs does not escape.
        let runs_callbacks =
            builtin_namespace || builtin_method.is_some_and(|(_, name)| !KEEPS.contains(&name));
        let arguments: Vec<Option<usize>> = call
            .args
            .iter()
            .map(|argument| match &argument.value {
                Expr::Lambda(lambda) if runs_callbacks => {
                    if let Some((ty, name)) = builtin_method
                        && let Some(view) = self.view_given(ty, name, &argument.value)
                    {
                        // What a read view reaches is held strict.
                        self.strict |= matches!(view, View::Read(_));
                        for param in &lambda.params {
                            let node = self.graph.node(Key::Binding(param.name.span));
                            self.guarded.insert(node, view.clone());
                        }
                    }
                    self.lambda(lambda);
                    None
                }
                value => self.value(value),
            })
            .collect();
        if let Some(class) = made {
            // A field may start with another object of the same class, which
            // holds what this one does.
            let outer = (self.starting.iter()).find(|(starting, _)| *starting == class);
            if let Some(&(_, outer)) = outer {
                self.keep(result, outer);
            } else {
                self.starting.push((class, Some(result)));
                for default in &defaults {
                    let value = self.value(default);
                    self.keep(result, value);
                }
                self.starting.pop();
            }
        }

        let first = arguments.first().copied().flatten();
        self.roots_of(call, receiver, first);
        if constructs && matches!(&*call.callee, Expr::Path(_)) {
            receiver = Some(result);
        }
        let given: Vec<Arg<'_>> = call
            .args
            .iter()
            .zip(&arguments)
            .map(|(argument, &value)| Arg {
                name: argument.name.as_ref().map(|name| name.name.as_str()),
                spread: argument.is_spread,
                value,
                expr: Some(&argument.value),
            })
            .collect();
        for callee in &callees {
            self.apply(call.span, callee, receiver, &given, result, constructs);
        }
        if let Some(name) = function_value {
            self.unknown(
                call.span,
                None,
                &arguments,
                result,
                &format!("the function value {name}"),
                if matches!(&*call.callee, Expr::Super(_)) || unimplemented {
                    Called::Bodiless
                } else {
                    Called::Value(&call.callee)
                },
            );
        }
        if stores {
            for value in &arguments {
                self.keep(result, *value);
            }
            let source = arguments.first().copied().flatten().unwrap_or(result);
            for argument in &call.args {
                self.feed(&argument.value, source, result, true, None);
            }
        }
        if let Some((ty, name)) = builtin_method
            && let Some(receiver) = receiver
        {
            let string = ty.base == Base::String;
            if builtin_method_writes(ty.base, name) {
                let shown = match receiver_expr {
                    Some(Expr::Path(path)) => format!("`{}`", path.name),
                    _ => "its receiver".to_owned(),
                };
                self.write(receiver, call.span, || {
                    format!("`{name}` modifies {shown} here")
                });
                let place = match receiver_expr {
                    Some(expr) => self.elements_of(expr),
                    None => Place::Elements(ty.base),
                };
                self.write_place(receiver, call.span, place);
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
                    self.view_given(ty, name, &argument.value),
                );
            }
            if !string {
                let element = self.graph.inner(receiver);
                let answered = self.graph.node(Key::Implicit(call.span, 4));
                let compared = self.compared_by(ty);
                for &value in &arguments {
                    let other = [Arg::positional(value)];
                    for &ty in &compared {
                        self.implicit(call.span, ty, "_equals", element, &other, answered);
                    }
                }
            }
            if string {
                if name == "to_string" {
                    self.graph.unify(result, receiver);
                }
            } else if name == "clone" {
                if self.clone_shares(ty) {
                    let elements = self.graph.inner(receiver);
                    self.keep(result, Some(elements));
                }
                self.clone_held(call.span, ty, receiver, result);
            } else if NEW_CONTAINER.contains(&name) {
                let elements = self.graph.inner(receiver);
                self.keep(result, Some(elements));
            } else if matches!(ty.base, Base::Mutex(_)) {
                // It is what the closure answers, and a view never is.
                for argument in &call.args {
                    if let Expr::Lambda(lambda) = &argument.value {
                        let answered = self.graph.node(Key::Result(lambda.span));
                        self.graph.unify(result, answered);
                    }
                }
            } else if !FROM_CALLBACK.contains(&name) {
                let element = self.graph.inner(receiver);
                self.graph.unify(result, element);
            }
            if name != "clone" {
                self.through(Some(receiver), result);
            }
        }
        Some(result)
    }

    fn body(
        &mut self,
        span: Span,
        class: Option<u32>,
        receiver: bool,
        params: &[Param],
        body: &Block,
    ) {
        self.result = span;
        self.class = class;
        self.this = receiver.then(|| self.graph.node(Key::This(span)));
        if let Some(this) = self.this {
            self.flow.declared_by.insert(this, Some(span));
        }
        let outer_body = self.body.replace(span);
        self.flow.parents.entry(span).or_insert(outer_body);
        // Everything below the parameters' scope is outside this body.
        let boundaries = std::mem::replace(&mut self.boundaries, vec![(self.scopes.len(), span)]);
        self.scopes.push(HashMap::new());
        for param in params {
            let node = self.declare_followed(&param.name);
            self.follow(held::Holder::Variable(node));
            self.receives(node);
            if let Some(promoted) = &param.promoted
                && let Some(this) = self.this
            {
                self.keep(this, Some(node));
                if promoted.mutability == Mutability::Strict {
                    let ty = self.class.and_then(|id| {
                        let class = &self.checker.classes[id as usize];
                        class.field(&param.name.name).map(|field| field.ty)
                    });
                    self.hold_strict(&param.name.name, param.name.span, node, ty);
                }
            }
        }
        self.block(body);
        self.scopes.pop();
        self.boundaries = boundaries;
        self.body = outer_body;
    }

    /// `body` and every body it may run.
    fn reachable(&self, body: Body) -> Vec<Body> {
        let mut found = vec![body];
        let mut seen: HashSet<Body> = found.iter().copied().collect();
        let mut next = 0;
        while next < found.len() {
            for &callee in self.flow.calls.get(&found[next]).into_iter().flatten() {
                if seen.insert(callee) {
                    found.push(callee);
                }
            }
            next += 1;
        }
        found
    }

    /// The values `body` reads from outside, its callees' included.
    fn captures(&self, body: &[Body]) -> Vec<(usize, Arc<str>)> {
        body.iter()
            .filter_map(|body| self.flow.uses.get(body))
            .flatten()
            .cloned()
            .collect()
    }

    /// Marks what tasks reach and write, and what threads read. Calls carry
    /// the marks to the caller's values in the next round.
    fn mark_sharing(&mut self) {
        let mut tasks = Vec::new();
        let mut outliving = Vec::new();
        for root in &self.flow.roots {
            if let Root::Task { outlives } = root.0 {
                tasks.push(root.1);
                if outlives {
                    outliving.push(root.1);
                }
            }
        }
        // With a task around, any function value may be one it runs.
        if !tasks.is_empty() {
            let escaped = self.flow.calls.get(&None).cloned().unwrap_or_default();
            tasks.extend(escaped);
            tasks.push(None);
        }
        if !outliving.is_empty() {
            outliving.push(None);
        }
        let flow = std::mem::take(&mut self.flow);
        let mut runs = Runs::of(&flow);
        // What no task has reached yet.
        let mut waiting = runs.uses.clone();
        let mut in_tasks = Vec::new();
        let mut seen = HashSet::new();
        for task in tasks {
            let bodies = runs.from(task);
            // A task reaches every variable it reads that is not its own.
            for &body in &bodies {
                let number = body as usize;
                waiting[number].retain(|&(node, declared)| {
                    if self.graph.is_in_task(node) {
                        return false;
                    }
                    let own = match runs.bodies[number] == task {
                        true => declared.is_some_and(|(body, _)| flow.written_inside(body, task)),
                        false => runs.is_own(declared, task),
                    };
                    if !own {
                        self.graph.reach_from_task(node);
                    }
                    own
                });
            }
            for body in runs.named(&bodies) {
                if seen.insert(body) {
                    in_tasks.push(body);
                }
            }
        }
        // A thread inside a task that outlives its launcher runs beside the
        // launcher and everything after it: every write counts.
        let beside: HashSet<Body> = outliving
            .into_iter()
            .flat_map(|task| {
                let bodies = runs.from(task);
                runs.named(&bodies)
            })
            .collect();
        let beside_launcher = !beside.is_empty()
            && flow.roots.iter().any(|root| {
                matches!(root.0, Root::Region(_)) && (root.1.is_none() || beside.contains(&root.1))
            });
        let mut writing = in_tasks;
        if beside_launcher {
            let mut rest: Vec<Body> = flow
                .writes
                .keys()
                .copied()
                .filter(|body| !seen.contains(body))
                .collect();
            rest.sort_by_key(|body| body.map(|span| self.checker.places.order(span)));
            writing.extend(rest);
        }
        for body in &writing {
            for (node, written) in flow.writes.get(body).into_iter().flatten() {
                self.graph.write_from_task(*node, written);
            }
        }
        let skipped: HashSet<usize> = {
            let nodes = flow.transferred.iter();
            nodes.map(|&n| self.graph.find(n)).collect()
        };
        for (root, body, inputs, at) in flow.roots.iter().cloned() {
            let Root::Region(region) = root else {
                continue;
            };
            let bodies = runs.from(body);
            for (node, name) in runs.captures(&bodies).into_iter().chain(inputs) {
                if !skipped.contains(&self.graph.find(node)) {
                    self.graph
                        .read_on_thread(node, &Reader { name, region, at });
                }
            }
        }
        self.flow = flow;
        if seen.contains(&None) && self.thread_in_function_value.is_none() {
            self.thread_in_function_value = self.thread_on_received();
            // The calls already walked in this round did not know it.
            self.graph.changed |= self.thread_in_function_value.is_some();
        }
    }

    /// The thread that reads what a function value receives. One that reads
    /// only what the function makes is no reason to protect what a call to an
    /// unknown function gives it.
    fn thread_on_received(&mut self) -> Option<Reader> {
        let escaped = self.flow.calls.get(&None).cloned().unwrap_or_default();
        for body in escaped {
            for node in self.flow.parameters.get(&body).cloned().unwrap_or_default() {
                for node in [self.graph.find(node), self.graph.inner(node)] {
                    if let Some(reader) = self.graph.nodes[node].read_on_thread.clone() {
                        let name = Arc::from("this value");
                        return Some(Reader { name, ..reader });
                    }
                }
            }
        }
        None
    }

    /// Writes made inside a region to what it captures.
    fn writes_in_regions(&mut self) -> Vec<(Written, Reader)> {
        let mut found = Vec::new();
        for (root, body, inputs, at) in self.flow.roots.clone() {
            let Root::Region(region) = root else {
                continue;
            };
            let bodies = self.reachable(body);
            let mut reach = HashMap::new();
            for (node, name) in self.captures(&bodies).into_iter().chain(inputs) {
                let inner = self.graph.inner(node);
                for class in [self.graph.find(node), self.graph.find(inner)] {
                    reach.entry(class).or_insert_with(|| name.clone());
                }
            }
            for body in bodies {
                for (node, written) in self.flow.writes.get(&body).cloned().unwrap_or_default() {
                    let class = self.graph.find(node);
                    if let Some(name) = reach.get(&class) {
                        let name = name.clone();
                        found.push((written, Reader { name, region, at }));
                    }
                }
            }
        }
        found
    }
}

/// Whether matching the pattern reads the elements or the fields of a value.
fn takes_apart(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Variant(variant) => variant.bindings.iter().any(takes_apart),
        Pattern::Tuple(_) | Pattern::Collection(_) | Pattern::Object(_) | Pattern::Regex(_) => true,
        _ => false,
    }
}

fn unknown_code(name: &str) -> String {
    format!("it calls {name}, whose code is not known here")
}

/// The name a diagnostic gives the collection a pipeline starts from.
fn source_name(expr: &Expr) -> String {
    match expr {
        Expr::Path(path) => path.name.clone(),
        Expr::Field(field) if field.name.name == "parallel" => source_name(&field.object),
        Expr::Field(field) => field.name.name.clone(),
        Expr::Call(call) => source_name(&call.callee),
        _ => "this collection".to_owned(),
    }
}

fn callee_of(function: &FnDecl) -> Callee {
    Callee {
        span: function.span,
        name: function.name.name.clone(),
        params: function.params.as_slice().into(),
        has_receiver: false,
        has_body: true,
    }
}

fn index_class<'p>(index: &mut Index<'p>, decl: &'p ClassDecl) {
    index.classes.insert(decl.name.name.as_str(), decl);
    index.declarations.insert(decl.name.span, decl);
    for nested in &decl.nested {
        index_class(index, nested);
    }
}

impl Checker<'_> {
    /// Rejects a program in which a value held by an `inmut::strict` binding
    /// can be modified.
    pub(super) fn validate_strict_flow(
        &mut self,
        program: &Program,
    ) -> (Vec<HttpRoute>, Vec<HttpRoute>) {
        // Every other diagnostic comes first: a direct write is already
        // reported where it happens.
        if self.sink.has_errors() {
            return Default::default();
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
        for (id, class) in self.classes.iter().enumerate() {
            index.ids.entry(class.span).or_insert(id as u32);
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
            graph: Graph {
                library: self
                    .sources
                    .files()
                    .filter(|(_, file)| {
                        file.identity()
                            .is_some_and(|identity| identity.package.starts_with("std."))
                    })
                    .map(|(id, _)| id)
                    .collect(),
                ..Graph::default()
            },
            scopes: Vec::new(),
            lambdas: HashMap::new(),
            strict: false,
            this: None,
            result: program.span,
            class: None,
            local_classes: HashMap::new(),
            found: RefCell::default(),
            body: None,
            boundaries: Vec::new(),
            unsafe_depth: 0,
            flow: Flow::default(),
            guarded: HashMap::new(),
            read_only_writes: Vec::new(),
            thread_in_function_value: None,
            held_at: HashMap::new(),
            unknown_call: None,
            route_ids: HashMap::new(),
            starting: Vec::new(),
            follows_places: self.sources.files().any(|(_, file)| {
                file.identity()
                    .is_some_and(|identity| identity.package == "std.http")
            }),
            places: Places::default(),
            escapes: Vec::new(),
            escaped: HashSet::new(),
            written_by: HashMap::new(),
            parameters: HashMap::new(),
            held: held::Held::default(),
            bound: HashSet::new(),
            known_candidates: RefCell::default(),
            kinds: self.kinds_of_classes(),
            looked_at: RefCell::default(),
        };
        loop {
            walk.graph.changed = false;
            walk.scopes = vec![HashMap::new()];
            walk.this = None;
            walk.class = None;
            walk.result = program.span;
            walk.body = Some(program.span);
            walk.boundaries.clear();
            walk.flow = Flow::default();
            // The file body is written inside nothing, even when one of its own
            // declarations covers the same span.
            walk.flow.parents.insert(program.span, None);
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
            let mut classes: Vec<&ClassDecl> = index.declarations.values().copied().collect();
            classes.sort_by_key(|class| self.places.order(class.span));
            for class in classes {
                walk.class_bodies(class);
            }
            walk.mark_sharing();
            walk.follow_writes();
            walk.mark_routes(Some(program.span));
            // Without a strict holder or a thread there is nothing to protect.
            if !walk.graph.changed || !walk.strict {
                break;
            }
        }

        let routes = walk.route_answers(Some(program.span));
        let inside = walk.writes_in_regions();
        let mut graph = std::mem::take(&mut walk.graph);
        let mut beside = Vec::new();
        let mut held = std::mem::take(&mut walk.read_only_writes);
        for node in 0..graph.nodes.len() {
            if graph.find(node) == node
                && graph.nodes[node].in_task
                && let Some(reader) = graph.nodes[node].read_on_thread.clone()
                && let Some(written) = graph.nodes[node].task_written.clone()
            {
                beside.push((written, reader));
            }
            let inner = graph.inner(node);
            let written = graph.written(node).or_else(|| graph.written(inner));
            if let Some(name) = graph.frozen(node) {
                let written = written
                    .or_else(|| graph.guarded_write(node))
                    .or_else(|| graph.guarded_write(inner));
                held.extend(written.map(|written| (written, name)));
            } else if let Some(name) = graph.sealed(node) {
                held.extend(written.map(|written| (written, name)));
            }
        }
        // What shows only inside the library has its cause in the program: it
        // is told there, and not at all once the program's own site is.
        let library = graph.library.clone();
        let mut writes: Vec<(Written, Reader)> = inside.into_iter().chain(beside).collect();
        writes.sort_by_key(|(written, _)| library.contains(&written.at.file));
        let own = writes
            .first()
            .is_some_and(|(written, _)| !library.contains(&written.at.file));
        writes.retain_mut(|(written, reader)| {
            if !library.contains(&written.at.file) {
                return true;
            }
            written.at = reader.at;
            !own
        });
        held.sort_by_key(|(written, _)| library.contains(&written.at.file));
        let mut told: HashSet<Arc<str>> = HashSet::new();
        held.retain_mut(|(written, name)| {
            if !library.contains(&written.at.file) {
                told.insert(name.clone());
                return true;
            }
            if !told.insert(name.clone()) {
                return false;
            }
            if let Some((at, callee)) = &walk.unknown_call {
                written.at = *at;
                written.how = format!("what it protects reaches {callee}, which may modify it");
            } else if let Some(&at) = walk.held_at.get(&**name) {
                written.at = at;
                written.how = "what it protects reaches code that may modify it".into();
            }
            true
        });
        let mut reported = HashSet::new();
        for (written, reader) in writes {
            if !reported.insert(written.at) {
                continue;
            }
            let Reader { name, region, at } = reader;
            let how = &written.how;
            let diagnostic = Diagnostic::error(
                codes::STRICT_ALIAS_VIOLATION,
                format!("this would modify `{name}`, which {region} reads on another thread: {how}"),
            )
            .at(self.sources.location(written.at))
            .with_snippet(self.sources.snippet(written.at))
            .with_cause(format!(
                "what {region} captures is immutable inside it, and no task may write it while the thread runs"
            ))
            .with_help(format!(
                "give the thread its own copy, made with `clone()` before the {region}, return the new value instead, or keep a shared counter or flag in an `inmut::strict` `Atomic`"
            ))
            .with_related(
                format!("`{name}` is read by this {region}"),
                self.sources.location(at),
                Some(self.sources.snippet(at)),
            );
            self.sink.emit(diagnostic);
        }
        for (written, name) in held {
            if !reported.insert(written.at) {
                continue;
            }
            let how = &written.how;
            self.error(
                codes::STRICT_ALIAS_VIOLATION,
                written.at,
                format!("this would modify what `inmut::strict` `{name}` protects: {how}"),
                format!(
                    "everything reached from `{name}` is immutable, through parameters, elements, fields and aliases too"
                ),
                Some(
                    "give the modifying code its own `clone()`, or declare the value without `::strict`"
                        .into(),
                ),
            );
        }
        routes
    }
}
