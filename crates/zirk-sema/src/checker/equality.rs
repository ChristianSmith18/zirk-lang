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

/// How deeply a type built from type arguments may nest before the program is
/// taken to be expanding it without end.
const TYPE_DEPTH_LIMIT: usize = 8;
/// How many types one equality question may visit.
const TYPE_VISIT_LIMIT: usize = 256;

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
            self.equality_obligations.push((span, ty));
            return;
        }
        if let Some(culprit) = self.lacks_equality(ty, &mut Vec::new(), Compared::Operand) {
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

    /// Re-checks the comparisons over type parameters with the type arguments
    /// of every generic call and construction, following calls that forward
    /// their own parameters.
    pub(super) fn check_generic_equality(&mut self) {
        let mut pending = std::mem::take(&mut self.equality_obligations);
        let mut seen: HashSet<(Span, Type)> = pending.iter().copied().collect();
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
        while let Some((origin, ty)) = pending.pop() {
            for (span, substitution) in &uses {
                let solved = self.substitute(ty, substitution);
                if solved == ty {
                    continue;
                }
                if self.mentions_type_param(solved, &mut HashSet::new()) {
                    // A generic that calls itself with a larger type would
                    // otherwise add obligations for ever.
                    if self.nesting(solved, TYPE_DEPTH_LIMIT + 1) <= TYPE_DEPTH_LIMIT
                        && seen.insert((*span, solved))
                    {
                        pending.push((*span, solved));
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
                    self.lacks_equality(solved, &mut Vec::new(), Compared::Operand)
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

    fn nesting(&self, ty: Type, limit: usize) -> usize {
        if limit == 0 {
            return 0;
        }
        1 + self
            .parts(ty)
            .into_iter()
            .map(|part| self.nesting(part, limit - 1))
            .max()
            .unwrap_or(0)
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

    /// The type inside `ty` that has no equality, if there is one.
    pub(super) fn lacks_equality(
        &mut self,
        ty: Type,
        seen: &mut Vec<(Type, bool)>,
        place: Compared,
    ) -> Option<Type> {
        let ty = ty.without_null();
        let visit = (ty, place == Compared::Element);
        if seen.contains(&visit) || seen.len() >= TYPE_VISIT_LIMIT {
            return None;
        }
        seen.push(visit);
        let (members, place): (Vec<Type>, Compared) = match ty.base {
            Base::Class(id) if self.is_secret(id) => return Some(ty),
            // As an operand these have their own rules.
            Base::Class(id) => {
                let class = &self.classes[id as usize];
                let lacks = place == Compared::Element
                    && class.kind == ClassKind::Class
                    && class.method("_equals").is_none();
                return lacks.then_some(ty);
            }
            Base::Instance(id) => {
                let class = self.generic_instances[id as usize].class;
                let lacks = place == Compared::Element
                    && self.classes[class as usize].method("_equals").is_none();
                return lacks.then_some(ty);
            }
            Base::Contract(_) | Base::ContractInstance(_) | Base::Dynamic => {
                return (place == Compared::Element).then_some(ty);
            }
            Base::Object => return (place != Compared::Member).then_some(ty),
            Base::Function(_)
            | Base::Job(_)
            | Base::Channel(_)
            | Base::Atomic(_)
            | Base::Mutex(_)
            | Base::PriorityQueue(_) => return Some(ty),
            Base::Union(id) => {
                let literal = self.unions[id as usize]
                    .iter()
                    .all(|member| matches!(member, Base::Singleton(_)));
                return (!literal).then_some(ty);
            }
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
            _ => return None,
        };
        members
            .into_iter()
            .find_map(|member| self.lacks_equality(member, seen, place))
    }
}
