//! Which types `==` and `!=` can compare.
//!
//! Equality compares content: enum cases and their associated values, and
//! tuple and record members. A class reference compares through `_equals`; as
//! a member of one of those it compares through `_equals` when declared and
//! by identity otherwise. A secret has no equality at any depth.
//! A comparison over a type parameter is checked again with each set of type
//! arguments the program uses it with.

use std::collections::HashSet;

use super::*;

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
        if let Some(culprit) = self.lacks_equality(ty, &mut Vec::new(), true) {
            let name = self.name(culprit);
            self.error(
                codes::TYPE_MISMATCH,
                span,
                format!("`{name}` does not define equality"),
                "`==` compares content, and this type has none that it can compare",
                None,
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
                    if seen.insert((*span, solved)) {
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
                    self.lacks_equality(solved, &mut Vec::new(), true)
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

    fn mentions_type_param(&self, ty: Type, seen: &mut HashSet<Base>) -> bool {
        if !seen.insert(ty.base) {
            return false;
        }
        let parts: Vec<Type> = match ty.base {
            Base::Param(_) => return true,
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
            Base::List(id) => vec![self.list_types[id as usize]],
            Base::Set(id) => vec![self.set_types[id as usize]],
            Base::Map(id) => {
                let map = &self.map_types[id as usize];
                vec![map.key, map.value]
            }
            _ => return false,
        };
        parts
            .into_iter()
            .any(|part| self.mentions_type_param(part, seen))
    }

    /// The type inside `ty` that has no equality, if there is one. `top` is
    /// whether `ty` is itself an operand, not a member of one.
    fn lacks_equality(&mut self, ty: Type, seen: &mut Vec<Type>, top: bool) -> Option<Type> {
        let ty = ty.without_null();
        if seen.contains(&ty) {
            return None;
        }
        seen.push(ty);
        let members: Vec<Type> = match ty.base {
            Base::Class(id) if self.is_secret(id) => return Some(ty),
            // As an operand these have their own rules; as a member they are
            // references, compared through `_equals` or by identity.
            Base::Class(_)
            | Base::Instance(_)
            | Base::Contract(_)
            | Base::ContractInstance(_)
            | Base::Object
            | Base::Dynamic => return (top && ty.base == Base::Object).then_some(ty),
            Base::Function(_)
            | Base::Job(_)
            | Base::Channel(_)
            | Base::Atomic(_)
            | Base::Mutex(_)
            | Base::Array(_)
            | Base::List(_)
            | Base::Map(_)
            | Base::Set(_)
            | Base::Deque(_)
            | Base::Queue(_)
            | Base::Stack(_)
            | Base::PriorityQueue(_) => return Some(ty),
            Base::Union(id) => {
                let literal = self.unions[id as usize]
                    .iter()
                    .all(|member| matches!(member, Base::Singleton(_)));
                return (!literal).then_some(ty);
            }
            Base::Tuple(id) => self.tuple_types[id as usize].elements.clone(),
            Base::Shape(id) => self.structural_types[id as usize]
                .properties
                .iter()
                .map(|property| property.ty)
                .collect(),
            Base::Enum(id) => self.enums[id as usize]
                .variants
                .iter()
                .flat_map(|variant| variant.associated.iter().map(|field| field.ty))
                .collect(),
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
                fields
                    .into_iter()
                    .map(|field| self.substitute(field, &substitution))
                    .collect()
            }
            _ => return None,
        };
        members
            .into_iter()
            .find_map(|member| self.lacks_equality(member, seen, false))
    }
}
