//! What a route reads and what the program changes, told apart by the class and
//! the field.
//!
//! The graph joins everything reached through a value, so an application and
//! each request it answers soon share one node. Two accesses still touch
//! different memory when they name different fields, or when no object of the
//! class that is written can be reached, by the declared types, from what the
//! route shares.

use super::*;
use std::collections::BTreeSet;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Place {
    /// Code that is not known may write anywhere.
    Any,
    /// The field of an object, by the type it is reached through.
    Field(Base, Arc<str>),
    /// The elements of a collection.
    Elements(Base),
    /// The same, written through what keeps the collection under a name.
    Through(Base, held::Holder),
    /// A static field, by the declaration of its class.
    Static(Span, Arc<str>),
    /// A value and everything reached from it: only for reads.
    Inside(Base),
}

/// A set of numbers: of places in [`Places::known`], or of routes.
#[derive(Clone, Default)]
pub(super) struct Bits(Rc<Vec<u64>>);

impl Bits {
    pub(super) fn one(place: u32) -> Self {
        let mut bits = Self::default();
        bits.insert(place);
        bits
    }

    pub(super) fn insert(&mut self, place: u32) {
        let (word, bit) = (place as usize / 64, place % 64);
        let words = Rc::make_mut(&mut self.0);
        if words.len() <= word {
            words.resize(word + 1, 0);
        }
        words[word] |= 1 << bit;
    }

    pub(super) fn contains(&self, number: u32) -> bool {
        (self.0.get(number as usize / 64)).is_some_and(|word| word & (1 << (number % 64)) != 0)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Adds every place of `other`. Answers whether any is new.
    pub(super) fn add(&mut self, other: &Bits) -> bool {
        let has_all = other.0.iter().enumerate().all(|(at, word)| {
            let own = self.0.get(at).copied().unwrap_or(0);
            word & !own == 0
        });
        if has_all {
            return false;
        }
        if self.0.is_empty() {
            self.0 = Rc::clone(&other.0);
            return true;
        }
        let words = Rc::make_mut(&mut self.0);
        if words.len() < other.0.len() {
            words.resize(other.0.len(), 0);
        }
        for (own, word) in words.iter_mut().zip(other.0.iter()) {
            *own |= word;
        }
        true
    }

    fn meets(&self, other: &Bits) -> bool {
        (self.0.iter().zip(other.0.iter())).any(|(own, word)| own & word != 0)
    }

    /// The places that both have.
    fn common(&self, other: &Bits) -> Bits {
        let words: Vec<u64> = (self.0.iter().zip(other.0.iter()))
            .map(|(own, word)| own & word)
            .collect();
        match words.iter().any(|&word| word != 0) {
            true => Bits(Rc::new(words)),
            false => Bits::default(),
        }
    }

    fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.iter().enumerate().flat_map(|(at, &word)| {
            (0..64u32)
                .filter(move |bit| word & (1 << bit) != 0)
                .map(move |bit| at as u32 * 64 + bit)
        })
    }
}

#[derive(Default)]
pub(super) struct Places {
    known: Vec<Place>,
    numbers: HashMap<Place, u32>,
}

impl Places {
    pub(super) fn number(&mut self, place: Place) -> u32 {
        if let Some(&number) = self.numbers.get(&place) {
            return number;
        }
        let number = self.known.len() as u32;
        self.known.push(place.clone());
        self.numbers.insert(place, number);
        number
    }
}

/// Where a value that a route shares starts from.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Start {
    Value(Base),
    /// The static fields of a class of the checker.
    Statics(u32, Span),
    /// A value whose type was not seen.
    Unknown,
}

/// Every type whose values can be reached from some others.
#[derive(Default)]
pub(super) struct Reached {
    all: bool,
    seen: HashSet<(Base, bool)>,
    classes: HashSet<u32>,
    statics: HashSet<Span>,
    collections: Vec<Base>,
    functions: Vec<Type>,
}

type KnownReached = HashMap<BTreeSet<Start>, Rc<Reached>>;

/// What was already answered once every place is known, for all the routes.
#[derive(Default)]
pub(super) struct Answered {
    reached: KnownReached,
    /// For each place written, the reads that can be of the same memory.
    reads: HashMap<u32, Bits>,
    /// The variables that a function inside their body also uses.
    captured: HashSet<usize>,
    /// Whether each place written has a collection of its own.
    own: HashMap<u32, bool>,
}

impl Answered {
    pub(super) fn new(captured: HashSet<usize>) -> Self {
        Self {
            captured,
            ..Self::default()
        }
    }
}

/// Whether a type says nothing about what its values are.
fn is_open(base: Base) -> bool {
    matches!(
        base,
        Base::Object
            | Base::Dynamic
            | Base::Param(_)
            | Base::Contract(_)
            | Base::ContractInstance(_)
            | Base::Union(_)
            | Base::Intersection(_)
            | Base::Shape(_)
            | Base::Unknown
            | Base::Never
            | Base::Null
    )
}

fn is_number(base: Base) -> bool {
    matches!(base, Base::Int(_) | Base::Float(_) | Base::Decimal)
}

impl Checker<'_> {
    /// For each class, itself and every one that derives from it.
    pub(super) fn kinds_of_classes(&self) -> Vec<Vec<u32>> {
        let mut kinds = vec![Vec::new(); self.classes.len()];
        for id in 0..self.classes.len() as u32 {
            let mut above = vec![id];
            let mut next = 0;
            while let Some(&class) = above.get(next) {
                kinds[class as usize].push(id);
                let info = &self.classes[class as usize];
                for &base in info.base.iter().chain(&info.abstract_bases) {
                    if !above.contains(&base) {
                        above.push(base);
                    }
                }
                next += 1;
            }
        }
        kinds
    }
}

impl Walk<'_, '_> {
    fn class_id(&self, base: Base) -> Option<u32> {
        self.class_of(Type::of(base))
    }

    /// Whether one class is the other, or derives from it, or adopts it.
    fn are_related(&self, left: u32, right: u32) -> bool {
        let has = |class: u32, target: u32| self.checker.implements_abstract_class(class, target);
        has(left, right) || has(right, left)
    }

    /// Whether a value can be of both types.
    pub(super) fn may_be(&self, left: Base, right: Base) -> bool {
        if left == right || is_open(left) || is_open(right) {
            return true;
        }
        if let (Some(left), Some(right)) = (self.class_id(left), self.class_id(right)) {
            return self.are_related(left, right);
        }
        let checker = self.checker;
        let elements = |list: &[Type], left: u32, right: u32| {
            self.may_be_same(list[left as usize].base, list[right as usize].base)
        };
        match (left, right) {
            (Base::Array(left), Base::Array(right)) => elements(&checker.array_types, left, right),
            (Base::List(left), Base::List(right)) => elements(&checker.list_types, left, right),
            (Base::Set(left), Base::Set(right)) => elements(&checker.set_types, left, right),
            (Base::Map(left), Base::Map(right)) => {
                let (left, right) = (
                    &checker.map_types[left as usize],
                    &checker.map_types[right as usize],
                );
                self.may_be_same(left.key.base, right.key.base)
                    && self.may_be_same(left.value.base, right.value.base)
            }
            // One number can stand for another.
            (left, right) if is_number(left) || is_number(right) => {
                is_number(left) && is_number(right)
            }
            _ => std::mem::discriminant(&left) == std::mem::discriminant(&right),
        }
    }

    /// Whether two types can be one once every parameter of a generic has its
    /// argument. A list of one type is never seen as a list of another, not
    /// even of a wider one.
    fn may_be_same(&self, left: Base, right: Base) -> bool {
        let open = |base: Base| {
            matches!(
                base,
                Base::Param(_)
                    | Base::Dynamic
                    | Base::Unknown
                    | Base::Never
                    | Base::Shape(_)
                    | Base::Intersection(_)
            )
        };
        if left == right || open(left) || open(right) {
            return true;
        }
        let checker = self.checker;
        match (left, right) {
            (Base::Instance(left), Base::Instance(right)) => {
                let (left, right) = (
                    &checker.generic_instances[left as usize],
                    &checker.generic_instances[right as usize],
                );
                left.class == right.class
                    && (left.args.iter().zip(&right.args))
                        .all(|(left, right)| self.may_be_same(left.base, right.base))
            }
            (Base::Class(_) | Base::Instance(_), _) | (_, Base::Class(_) | Base::Instance(_)) => {
                false
            }
            (Base::Object, _) | (_, Base::Object) => false,
            (left, right) if is_number(left) || is_number(right) => false,
            _ => {
                std::mem::discriminant(&left) == std::mem::discriminant(&right)
                    && self.may_be(left, right)
            }
        }
    }

    /// Whether a function of the type `candidate` can be the value of a
    /// variable of the type `variable`.
    pub(super) fn can_hold(&self, variable: Type, candidate: Option<Type>) -> bool {
        let (Base::Function(variable), Some(Base::Function(candidate))) =
            (variable.base, candidate.map(|ty| ty.base))
        else {
            return true;
        };
        let types = &self.checker.fn_types;
        let (variable, candidate) = (&types[variable as usize], &types[candidate as usize]);
        variable.variadic.is_some()
            || candidate.variadic.is_some()
            || (variable.params.len() == candidate.params.len()
                && (variable.params.iter().zip(&candidate.params))
                    .all(|(left, right)| self.may_be(left.base, right.base))
                // What a function answers can be ignored.
                && (variable.returns.base == Base::Void
                    || self.may_be(variable.returns.base, candidate.returns.base)))
    }

    /// The type an expression was given, or one that says nothing.
    pub(super) fn base_of(&self, expr: &Expr) -> Base {
        match expr {
            Expr::This(_) => self.class.map(Base::Class),
            _ => None,
        }
        .or_else(|| self.ty(expr).map(|ty| ty.base))
        .unwrap_or(Base::Unknown)
    }

    /// The place a field expression names.
    pub(super) fn field_place(&self, object: &Expr, name: &str) -> Place {
        if let Expr::Path(path) = object
            && self.ty(object).is_none()
            && let Some(class) = self.class_named(&path.name)
        {
            return Place::Static(class.name.span, Arc::from(name));
        }
        let base = self.base_of(object);
        if self.class_id(base).is_some() || is_open(base) {
            Place::Field(base, Arc::from(name))
        } else {
            Place::Elements(base)
        }
    }

    /// The running body reads `place`.
    pub(super) fn reads(&mut self, place: Place) {
        if self.follows_places {
            let place = self.places.number(place);
            let of_body = self.flow.accesses.entry(self.body).or_default();
            of_body.add(&Bits::one(place));
        }
    }

    /// The running body reads the value of `expr` and everything inside it.
    pub(super) fn reads_inside(&mut self, expr: &Expr) {
        if let Expr::Path(path) = expr
            && self.ty(expr).is_none()
            && self.lookup(&path.name).is_none()
        {
            // The name of a class or a module, which holds nothing.
            return;
        }
        let base = self.base_of(expr);
        if !is_plain(Type::of(base)) {
            self.reads(Place::Inside(base));
        }
    }

    /// The running body writes `places` of the value `id`.
    pub(super) fn write_places(&mut self, id: usize, at: Span, places: &Bits) {
        if !self.follows_places || places.is_empty() {
            return;
        }
        let guarded = self.guarded.contains_key(&id);
        if !guarded {
            let accesses = self.flow.accesses.entry(self.body).or_default();
            accesses.add(places);
        }
        self.flow.placed.entry(self.body).or_default().push(Write {
            node: id,
            at,
            places: places.clone(),
            guarded,
        });
        self.graph.place(id, places);
    }

    /// What `body` may write of `node`, which it receives. The node also has
    /// what other code writes of whatever it is joined with.
    pub(super) fn places_written_by(&mut self, body: Body, node: usize) -> Bits {
        let of_node = self.graph.places(node);
        match self.written_by.get(&body) {
            Some(written) => written.common(&of_node),
            None => Bits::default(),
        }
    }

    /// Gathers what each body writes, with everything it runs.
    pub(super) fn follow_writes(&mut self) {
        if !self.follows_places {
            return;
        }
        let mut written = std::mem::take(&mut self.flow.written_here);
        let mut runs: Vec<(Body, Vec<Body>)> = Vec::new();
        for (&body, callees) in &self.flow.calls {
            let values = (self.flow.value_calls.get(&body).into_iter().flatten())
                .flat_map(|call| self.run_by(call.ty, &call.sources));
            let mut callees: Vec<Body> = (callees.iter().copied().chain(values))
                .filter(Option::is_some)
                .collect();
            callees.sort_unstable();
            callees.dedup();
            runs.push((body, callees));
        }
        loop {
            let mut changed = false;
            for (body, callees) in &runs {
                let mut all = written.get(body).cloned().unwrap_or_default();
                let mut more = false;
                for callee in callees {
                    if let Some(of_callee) = written.get(callee) {
                        more |= all.add(of_callee);
                    }
                }
                if more {
                    written.insert(*body, all);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for (body, places) in written {
            if self.written_by.entry(body).or_default().add(&places) {
                self.graph.changed = true;
            }
        }
    }

    pub(super) fn write_place(&mut self, id: usize, at: Span, place: Place) {
        if self.follows_places {
            let place = Bits::one(self.places.number(place));
            let here = self.flow.written_here.entry(self.body).or_default();
            here.add(&place);
            self.write_places(id, at, &place);
        }
    }

    /// The elements of the collection that `expr` gives, for a write.
    pub(super) fn elements_of(&mut self, expr: &Expr) -> Place {
        let base = self.base_of(expr);
        if self.follows_places
            && let Some(holder) = self.holder_of(expr)
        {
            return Place::Through(base, holder);
        }
        Place::Elements(base)
    }

    /// What the functions that a value of this type can be write of what they
    /// receive.
    pub(super) fn places_of_value(&mut self, ty: Option<Type>, sources: &[held::Source]) -> Bits {
        let mut places = Bits::default();
        if !self.follows_places {
            return places;
        }
        let bodies: Option<Vec<Body>> =
            ty.filter(|ty| matches!(ty.base, Base::Function(_)))
                .map(|ty| {
                    let found = self.candidates(ty, sources);
                    found
                        .iter()
                        .map(|&number| self.escapes[number].body)
                        .collect()
                });
        let Some(bodies) = bodies else {
            let any = Bits::one(self.places.number(Place::Any));
            let here = self.flow.written_here.entry(self.body).or_default();
            here.add(&any);
            return any;
        };
        for body in bodies {
            for node in self.parameters.get(&body).cloned().unwrap_or_default() {
                for node in [node, self.graph.inner(node)] {
                    places.add(&self.places_written_by(body, node));
                }
            }
        }
        places
    }

    /// Notes the type that the program sees in a variable.
    pub(super) fn starts_from(&mut self, node: usize, start: Start) {
        if self.follows_places {
            self.flow.starts.entry(node).or_default().insert(start);
        }
    }

    /// A variable is called, or given to what calls it: a function value.
    pub(super) fn calls_variable(&mut self, node: usize, variable: &Expr) {
        let base = self.ty(variable).map_or(Base::Function(0), |ty| ty.base);
        self.starts_from(node, Start::Value(base));
    }

    fn reach(&self, ty: Type, in_instance: bool, reached: &mut Reached) {
        let checker = self.checker;
        if reached.all || !reached.seen.insert((ty.base, in_instance)) {
            return;
        }
        let mut next = |ty: Type| self.reach(ty, in_instance, reached);
        match ty.base {
            Base::Class(class) => self.reach_class(class, in_instance, reached),
            Base::Instance(id) => {
                let instance = &checker.generic_instances[id as usize];
                for &argument in &instance.args {
                    next(argument);
                }
                // The arguments stand for the parameters of its fields.
                self.reach_class(instance.class, true, reached);
            }
            Base::Contract(_) | Base::ContractInstance(_) => {
                let (contract, arguments) = match ty.base {
                    Base::ContractInstance(id) => {
                        let instance = &checker.contract_instances[id as usize];
                        (instance.contract, instance.args.as_slice())
                    }
                    Base::Contract(id) => (id, &[][..]),
                    _ => return,
                };
                for &argument in arguments {
                    next(argument);
                }
                // By the names of its methods, as the calls are resolved.
                let methods = &checker.contracts[contract as usize].methods;
                for (id, class) in checker.classes.iter().enumerate() {
                    let has = |name: &str| class.methods.iter().any(|m| m.name == name);
                    if class.contracts.contains(&contract)
                        || (!methods.is_empty() && methods.iter().all(|m| has(&m.name)))
                    {
                        self.reach_class(id as u32, in_instance, reached);
                    }
                }
            }
            Base::Param(_) => reached.all |= !in_instance,
            Base::Object
            | Base::Dynamic
            | Base::Intersection(_)
            | Base::Shape(_)
            | Base::Unknown => reached.all = true,
            Base::Union(id) => {
                for &member in &checker.unions[id as usize] {
                    next(Type::of(member));
                }
            }
            Base::Enum(_) | Base::EnumInstance(_) => {
                for part in self.alternatives(ty) {
                    self.reach(part, true, reached);
                }
            }
            Base::Tuple(id) => {
                reached.collections.push(ty.base);
                for &element in &checker.tuple_types[id as usize].elements {
                    self.reach(element, in_instance, reached);
                }
            }
            Base::Array(id) => {
                reached.collections.push(ty.base);
                self.reach(checker.array_types[id as usize], in_instance, reached);
            }
            Base::List(id) | Base::Deque(id) | Base::Queue(id) | Base::Stack(id) => {
                reached.collections.push(ty.base);
                self.reach(checker.list_types[id as usize], in_instance, reached);
            }
            Base::Set(id) => {
                reached.collections.push(ty.base);
                self.reach(checker.set_types[id as usize], in_instance, reached);
            }
            Base::Map(id) => {
                reached.collections.push(ty.base);
                let entry = &checker.map_types[id as usize];
                self.reach(entry.key, in_instance, reached);
                self.reach(entry.value, in_instance, reached);
            }
            // What a function value captures is shared by the function itself,
            // which the route reaches by calling it.
            Base::Function(_) => reached.functions.push(ty),
            Base::ClassRef(_) | Base::Regex | Base::TimeZone => {}
            // Its characters can be replaced.
            Base::String => reached.collections.push(ty.base),
            Base::ZonedDateTime
            | Base::Period
            | Base::TimeShift
            | Base::Date
            | Base::Time
            | Base::DateTime => {}
            _ if is_plain(ty) => {}
            _ => reached.all = true,
        }
    }

    /// An object of `class`, which can be of any class that derives from it or
    /// adopts it.
    fn reach_class(&self, class: u32, in_instance: bool, reached: &mut Reached) {
        for &id in &self.kinds[class as usize] {
            reached.classes.insert(id);
            for field in &self.checker.classes[id as usize].fields {
                if !field.is_static {
                    self.reach(field.ty, in_instance, reached);
                }
            }
        }
    }

    pub(super) fn reached_from(&self, starts: &BTreeSet<Start>) -> Reached {
        let mut reached = Reached::default();
        for &start in starts {
            match start {
                Start::Value(base) => self.reach(Type::of(base), false, &mut reached),
                Start::Statics(class, at) => {
                    reached.statics.insert(at);
                    for field in &self.checker.classes[class as usize].fields {
                        if field.is_static {
                            self.reach(field.ty, false, &mut reached);
                        }
                    }
                }
                Start::Unknown => reached.all = true,
            }
        }
        reached
    }

    fn reached_once(&self, starts: &BTreeSet<Start>, known: &mut KnownReached) -> Rc<Reached> {
        if let Some(reached) = known.get(starts) {
            return Rc::clone(reached);
        }
        let reached = Rc::new(self.reached_from(starts));
        known.insert(starts.clone(), Rc::clone(&reached));
        reached
    }

    /// Whether the function can be a value reached from there.
    pub(super) fn can_reach(&self, reached: &Reached, function: &Escape) -> bool {
        reached.all || (reached.functions.iter()).any(|&ty| self.can_hold(ty, function.ty))
    }

    /// Whether a value reached from there can have `place`.
    fn holds(&self, reached: &Reached, place: &Place) -> bool {
        reached.all
            || match place {
                Place::Any | Place::Inside(_) | Place::Through(..) => true,
                Place::Static(class, _) => reached.statics.contains(class),
                Place::Field(base, _) => match self.class_id(*base) {
                    Some(class) => (self.kinds[class as usize].iter())
                        .any(|kind| reached.classes.contains(kind)),
                    None => true,
                },
                Place::Elements(base) => {
                    is_open(*base)
                        || (reached.collections.iter()).any(|&other| self.may_be(other, *base))
                }
            }
    }

    /// Whether a value reached from there can be what keeps a collection of its
    /// own in `holder`.
    fn holds_owner(&self, reached: &Reached, holder: &held::Holder) -> bool {
        match holder {
            held::Holder::Variable(_) => false,
            held::Holder::Field(class, _) => {
                reached.all
                    || (self.kinds[*class as usize].iter())
                        .any(|kind| reached.classes.contains(kind))
            }
        }
    }

    /// Whether the read and the write can be of the same memory.
    fn meet(&self, read: &Place, write: &Place, known: &mut KnownReached) -> bool {
        if let Place::Through(base, _) = read {
            return self.meet(&Place::Elements(*base), write, known);
        }
        match (read, write) {
            (Place::Any, _) | (_, Place::Any) => true,
            (Place::Inside(base), _) => {
                let inside = self.reached_once(&[Start::Value(*base)].into(), known);
                self.holds(&inside, write)
            }
            (Place::Field(left, name), Place::Field(right, other)) => {
                name == other && self.may_be(*left, *right)
            }
            (Place::Elements(left), Place::Elements(right)) => self.may_be(*left, *right),
            (Place::Static(left, name), Place::Static(right, other)) => {
                left == right && name == other
            }
            // A collection seen as an object that could be anything.
            (Place::Elements(_), Place::Field(base, _))
            | (Place::Field(base, _), Place::Elements(_)) => is_open(*base),
            _ => false,
        }
    }

    /// Whether any of `writes` is to a place that the route uses in something
    /// it shares, which starts from `starts`. `in_request` tells that only
    /// requests run what writes.
    pub(super) fn touches(
        &self,
        writes: &Bits,
        accesses: &Bits,
        starts: &BTreeSet<Start>,
        in_request: bool,
        answered: &mut Answered,
    ) -> bool {
        let shared = self.reached_once(starts, &mut answered.reached);
        writes.iter().any(|number| {
            let mut elements = None;
            let mut write = &self.places.known[number as usize];
            if let Place::Through(base, holder) = write {
                let is_own = in_request
                    && *(answered.own.entry(number))
                        .or_insert_with(|| self.is_own(holder, &answered.captured));
                if is_own && !self.holds_owner(&shared, holder) {
                    return false;
                }
                write = elements.insert(Place::Elements(*base));
            }
            // All those with the same elements have the same answer.
            let number = self.places.numbers.get(write).copied().unwrap_or(number);
            if !self.holds(&shared, write) {
                return false;
            }
            let reads = answered.reads.entry(number).or_insert_with(|| {
                let mut reads = Bits::default();
                for (read, place) in self.places.known.iter().enumerate() {
                    if self.meet(place, write, &mut answered.reached) {
                        reads.insert(read as u32);
                    }
                }
                reads
            });
            reads.meets(accesses)
        })
    }
}

impl Graph {
    pub(super) fn place(&mut self, id: usize, places: &Bits) {
        let id = self.find(id);
        if self.nodes[id].places.add(places) {
            self.changed = true;
        }
    }
}
