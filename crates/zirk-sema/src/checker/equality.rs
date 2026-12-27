//! Which types `==` and `!=` can compare.
//!
//! Equality compares content: enum cases and their associated values, tuple
//! and record members, collection elements and map values. A class reference
//! compares through `_equals`, which an element of a collection has to
//! declare; as a member of a record, tuple or enum without it, it compares by
//! identity. A secret has no equality at any depth.
//! A comparison over a type parameter is checked again with each set of type
//! arguments the program uses it with.

use std::collections::HashSet;

use super::*;

/// How deeply a type may nest, and how many types it may name once written
/// out, before the program is taken to be expanding it without end. A type
/// with many members side by side stays within both.
const TYPE_DEPTH_LIMIT: usize = 64;
const TYPE_SIZE_LIMIT: usize = 4096;
/// How many types one comparison may look into. Arguments permuted or rotated
/// stay shallow and still name more types than any program writes.
const TYPE_VISIT_LIMIT: usize = 16_384;
/// How many comparisons over type parameters one program may add up to, which
/// only a generic expanding its type arguments in several ways can exceed.
const OBLIGATION_LIMIT: usize = 10_000;

/// Why a type cannot be compared.
#[derive(Clone, Copy)]
pub(super) enum Lack {
    /// This type inside it has no equality.
    Equality(Type),
    /// It expands too far to be checked.
    Expansion,
}

/// What generic code needs of a type that mentions its type parameters.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Need {
    /// `==` compares two values of it.
    Equality,
    /// It is a `Set` element or a `Map` key.
    Hash,
    /// It is a `Map` value.
    MapValue,
    /// Its text is printed.
    Text,
}

/// Where a value being compared sits.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Compared {
    Operand,
    Element,
    Member,
}

impl Checker<'_> {
    /// Checks the operands of one `==`/`!=` whose own top-level rules (class,
    /// contract, closure and absence) were already applied.
    pub(super) fn check_equality(&mut self, ty: Type, span: Span) {
        if matches!(
            ty.base,
            Base::Class(_) | Base::Contract(_) | Base::Function(_)
        ) {
            return;
        }
        if self.mentions_type_param(ty, &mut HashSet::new()) {
            self.obligations.push((span, ty, Need::Equality));
            return;
        }
        if let Some(lack) = self.lacks_equality(ty, Compared::Operand) {
            let culprit = match lack {
                Lack::Equality(culprit) => culprit,
                Lack::Expansion => return self.equality_too_large(span),
            };
            let name = self.name(culprit);
            let help = (culprit != ty.without_null())
                .then(|| "compare identity with `is`, or give the type `_equals`".into());
            self.error(
                codes::TYPE_MISMATCH,
                span,
                format!("`{name}` does not define equality"),
                "`==` compares content, and this type has none that it can compare",
                help,
            );
        }
    }

    /// Whether `ty` can be hashed, deciding it where the program uses the
    /// generic code when `ty` mentions a type parameter.
    pub(super) fn require_hashable(&mut self, ty: Type, span: Span) -> bool {
        if self.collection_hash_eq(ty).is_some() {
            return true;
        }
        let generic = self.mentions_type_param(ty, &mut HashSet::new());
        if generic {
            self.obligations.push((span, ty, Need::Hash));
        }
        generic
    }

    /// Whether `ty` can be a `Map` value, deciding it where the program uses
    /// the generic code when `ty` mentions a type parameter.
    pub(super) fn require_map_value(&mut self, ty: Type, span: Span) -> bool {
        if self.is_map_storage_value(ty) {
            return true;
        }
        let generic = self.mentions_type_param(ty, &mut HashSet::new());
        if generic {
            self.obligations.push((span, ty, Need::MapValue));
        }
        generic
    }

    /// Re-checks what generic code needs of its type parameters with the type
    /// arguments of every generic call and construction, following calls that
    /// forward their own parameters.
    pub(super) fn check_generic_obligations(&mut self) {
        let mut pending = std::mem::take(&mut self.obligations);
        let mut seen: HashSet<(Span, Type, Need)> = pending.iter().copied().collect();
        let mut uses: Vec<(Span, HashMap<u32, Type>)> = self
            .generic_call_substitutions
            .iter()
            .map(|(span, call)| (*span, call.substitutions.clone()))
            .collect();
        for (span, instance) in &self.generic_constructions {
            let instance = &self.generic_instances[*instance as usize];
            let params = self.classes[instance.class as usize].type_params.clone();
            uses.push((
                *span,
                params.into_iter().zip(instance.args.clone()).collect(),
            ));
        }
        uses.sort_by_key(|(span, _)| (span.file.0, span.start, span.end));

        let mut reported = HashSet::new();
        while let Some((origin, ty, need)) = pending.pop() {
            for (span, substitution) in &uses {
                let solved = self.substitute(ty, substitution);
                if solved == ty {
                    continue;
                }
                if self.mentions_type_param(solved, &mut HashSet::new()) {
                    if seen.insert((*span, solved, need)) {
                        // A generic that calls itself with a larger type
                        // would otherwise add obligations for ever.
                        if self.expands_too_far(solved) || seen.len() > OBLIGATION_LIMIT {
                            self.equality_too_large(*span);
                            return;
                        }
                        pending.push((*span, solved, need));
                    }
                    continue;
                }
                if need == Need::Hash {
                    if self.collection_hash_eq(solved).is_none() && reported.insert((*span, solved))
                    {
                        let name = self.name(solved);
                        self.error(
                            codes::TYPE_MISMATCH,
                            *span,
                            format!("`{name}` cannot be hashed"),
                            format!(
                                "the generic code used here builds a `Set` or `Map` keyed by `{name}`"
                            ),
                            None,
                        );
                    }
                    continue;
                }
                if need == Need::Text {
                    if !self.is_printable(solved) && reported.insert((*span, solved)) {
                        let name = self.name(solved);
                        self.error(
                            codes::TYPE_MISMATCH,
                            *span,
                            format!("`{name}` cannot be printed"),
                            format!("the generic code used here prints a `{name}`"),
                            None,
                        );
                    }
                    continue;
                }
                if need == Need::MapValue {
                    if !self.is_map_storage_value(solved) && reported.insert((*span, solved)) {
                        let name = self.name(solved);
                        self.error(
                            codes::TYPE_MISMATCH,
                            *span,
                            format!("`{name}` cannot be a `Map` value"),
                            format!("the generic code used here stores `{name}` in a `Map`"),
                            None,
                        );
                    }
                    continue;
                }
                // What the direct check rejects elsewhere for these operands.
                let rejected = match solved.base {
                    Base::Contract(_) => true,
                    Base::Class(id) => self.classes[id as usize].method("_equals").is_none(),
                    Base::Instance(id) => {
                        let class = self.generic_instances[id as usize].class;
                        self.classes[class as usize].method("_equals").is_none()
                    }
                    _ => false,
                };
                let culprit = if rejected || solved.admits_null() {
                    Some(solved)
                } else {
                    match self.lacks_equality(solved, Compared::Operand) {
                        Some(Lack::Equality(culprit)) => Some(culprit),
                        Some(Lack::Expansion) => {
                            self.equality_too_large(*span);
                            return;
                        }
                        None => None,
                    }
                };
                if let Some(culprit) = culprit
                    && reported.insert((*span, culprit))
                {
                    let name = self.name(culprit);
                    let line = if origin == *span {
                        "this use"
                    } else {
                        "the generic code used here"
                    };
                    self.error(
                        codes::TYPE_MISMATCH,
                        *span,
                        format!("`{name}` does not define equality"),
                        format!("{line} compares two `{name}` values with `==`"),
                        None,
                    );
                }
            }
        }
    }

    fn is_secret(&self, class: u32) -> bool {
        let class = &self.classes[class as usize];
        self.is_declared_by(&class.name, class.span, "std.environment", "SecretString")
    }

    /// The types `ty` is built from.
    pub(super) fn parts(&self, ty: Type) -> Vec<Type> {
        match ty.base {
            Base::Instance(id) => self.generic_instances[id as usize].args.clone(),
            Base::EnumInstance(id) => self.enum_instances[id as usize].args.clone(),
            Base::ContractInstance(id) => self.contract_instances[id as usize].args.clone(),
            Base::Tuple(id) => self.tuple_types[id as usize].elements.clone(),
            Base::Shape(id) => self.structural_types[id as usize]
                .properties
                .iter()
                .map(|property| property.ty)
                .collect(),
            Base::Array(id) => vec![self.array_types[id as usize]],
            Base::List(id) | Base::Deque(id) | Base::Queue(id) | Base::Stack(id) => {
                vec![self.list_types[id as usize]]
            }
            Base::Set(id) => vec![self.set_types[id as usize]],
            Base::Map(id) => {
                let map = &self.map_types[id as usize];
                vec![map.key, map.value]
            }
            _ => Vec::new(),
        }
    }

    fn expands_too_far(&self, ty: Type) -> bool {
        let (depth, size) = self.extent(ty, &mut HashMap::new());
        depth > TYPE_DEPTH_LIMIT || size > TYPE_SIZE_LIMIT
    }

    /// The nesting of `ty` and the number of types it names once written out.
    /// A type that contains itself counts once.
    fn extent(&self, ty: Type, known: &mut HashMap<Base, (usize, usize)>) -> (usize, usize) {
        if let Some(extent) = known.get(&ty.base) {
            return *extent;
        }
        known.insert(ty.base, (0, 0));
        let (mut depth, mut size) = (0, 1usize);
        for part in self.parts(ty) {
            let (nested, count) = self.extent(part, known);
            depth = depth.max(nested);
            size = size.saturating_add(count);
        }
        known.insert(ty.base, (depth + 1, size));
        (depth + 1, size)
    }

    fn equality_too_large(&mut self, span: Span) {
        self.error(
            codes::TYPE_COMPUTATION_LIMIT,
            span,
            "cannot tell whether this type defines equality",
            "comparing it expands its type arguments without end",
            Some("compare the values of a type that does not expand itself".into()),
        );
    }

    pub(super) fn mentions_type_param(&self, ty: Type, seen: &mut HashSet<Base>) -> bool {
        if !seen.insert(ty.base) {
            return false;
        }
        matches!(ty.base, Base::Param(_))
            || self
                .parts(ty)
                .into_iter()
                .any(|part| self.mentions_type_param(part, seen))
    }

    /// Why `ty` cannot be compared, if it cannot.
    pub(super) fn lacks_equality(&mut self, root: Type, place: Compared) -> Option<Lack> {
        // A list of what is left to look into, not recursion: the program
        // decides how long the chain of types is.
        let mut pending = vec![(root, place)];
        let mut seen = HashSet::new();
        while let Some((ty, place)) = pending.pop() {
            let ty = ty.without_null();
            if !seen.insert((ty, place == Compared::Element)) {
                continue;
            }
            if seen.len() > TYPE_VISIT_LIMIT || self.expands_too_far(ty) {
                return Some(Lack::Expansion);
            }
            let (members, place): (Vec<Type>, Compared) = match ty.base {
                Base::Class(id) if self.is_secret(id) => return Some(Lack::Equality(ty)),
                // As an operand these have their own rules.
                Base::Class(id) => {
                    let class = &self.classes[id as usize];
                    let lacks = place == Compared::Element
                        && class.kind == ClassKind::Class
                        && class.method("_equals").is_none();
                    if lacks {
                        return Some(Lack::Equality(ty));
                    }
                    continue;
                }
                Base::Instance(id) => {
                    let class = self.generic_instances[id as usize].class;
                    let lacks = place == Compared::Element
                        && self.classes[class as usize].method("_equals").is_none();
                    if lacks {
                        return Some(Lack::Equality(ty));
                    }
                    continue;
                }
                Base::Contract(_) | Base::ContractInstance(_) | Base::Dynamic => {
                    if place == Compared::Element {
                        return Some(Lack::Equality(ty));
                    }
                    continue;
                }
                Base::Object if place != Compared::Member => return Some(Lack::Equality(ty)),
                Base::Object => continue,
                Base::Function(_)
                | Base::Job(_)
                | Base::Channel(_)
                | Base::Atomic(_)
                | Base::Mutex(_)
                | Base::PriorityQueue(_) => return Some(Lack::Equality(ty)),
                Base::Union(id) => (
                    self.unions[id as usize]
                        .iter()
                        .map(|&base| Type::of(base))
                        .collect(),
                    Compared::Element,
                ),
                Base::Array(id) => (vec![self.array_types[id as usize]], Compared::Element),
                Base::List(id) | Base::Deque(id) | Base::Queue(id) | Base::Stack(id) => {
                    (vec![self.list_types[id as usize]], Compared::Element)
                }
                Base::Set(id) => (vec![self.set_types[id as usize]], Compared::Element),
                Base::Map(id) => (vec![self.map_types[id as usize].value], Compared::Element),
                Base::Tuple(id) => (
                    self.tuple_types[id as usize].elements.clone(),
                    Compared::Member,
                ),
                Base::Shape(id) => (
                    self.structural_types[id as usize]
                        .properties
                        .iter()
                        .map(|property| property.ty)
                        .collect(),
                    Compared::Member,
                ),
                Base::Enum(id) => (
                    self.enums[id as usize]
                        .variants
                        .iter()
                        .flat_map(|variant| variant.associated.iter().map(|field| field.ty))
                        .collect(),
                    Compared::Member,
                ),
                Base::EnumInstance(id) => {
                    let instance = self.enum_instances[id as usize].clone();
                    let item = &self.enums[instance.enum_id as usize];
                    let substitution: HashMap<u32, Type> = item
                        .type_params
                        .iter()
                        .copied()
                        .zip(instance.args)
                        .collect();
                    let fields: Vec<Type> = item
                        .variants
                        .iter()
                        .flat_map(|variant| variant.associated.iter().map(|field| field.ty))
                        .collect();
                    let fields = fields
                        .into_iter()
                        .map(|field| self.substitute(field, &substitution))
                        .collect();
                    (fields, Compared::Member)
                }
                _ => continue,
            };
            pending.extend(members.into_iter().rev().map(|member| (member, place)));
        }
        None
    }
}
