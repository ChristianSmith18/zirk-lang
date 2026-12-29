//! Exhaustiveness and reachability for `match` expressions that destructure
//! tuples, where coverage is a property of the combination of element
//! patterns and cannot be tracked case by case.
//!
//! This is the usefulness relation over a pattern matrix: a pattern vector is
//! useful when some value matches it and none of the rows above it.

use super::*;

/// One pattern reduced to what coverage depends on.
#[derive(Clone)]
enum Pat {
    Wild,
    Ctor(Ctor, Vec<Pat>),
}

#[derive(Clone, PartialEq)]
enum Ctor {
    Tuple,
    Null,
    Bool(bool),
    /// An enum variant, by declaration order.
    Variant(usize),
    /// A value of an open domain, such as an integer or string literal.
    Literal(String),
    /// A value pattern whose value is not compared here; it covers nothing.
    Opaque(usize),
}

/// Whether `pattern` destructures a tuple, directly or inside an enum payload.
pub(super) fn contains_tuple(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Tuple(_) => true,
        Pattern::Variant(v) => v.bindings.iter().any(contains_tuple),
        _ => false,
    }
}

impl Checker<'_> {
    /// Reports unreachable arms and a missing combination of a tuple-shaped
    /// `match`, returning whether the arms cover every value.
    pub(super) fn check_tuple_match(&mut self, expr: &MatchExpr, scrutinee: Type) -> bool {
        // A pattern of the wrong arity was already reported; judging coverage
        // with it would only add noise.
        if let Base::Tuple(id) = scrutinee.without_null().base
            && let Some(tuple) = self.tuple_types.get(id as usize)
            && expr.arms.iter().any(|arm| {
                matches!(&arm.pattern, Pattern::Tuple(t) if t.elements.len() != tuple.elements.len())
            })
        {
            return true;
        }
        let types = [scrutinee];
        let mut rows: Vec<Vec<Pat>> = Vec::with_capacity(expr.arms.len());
        for (index, arm) in expr.arms.iter().enumerate() {
            let row = vec![self.simplify_pattern(&arm.pattern, index)];
            if self.useful(&rows, &row, &types).is_none() {
                self.error(
                    codes::UNREACHABLE_PATTERN,
                    arm.pattern.span(),
                    "this match arm is unreachable",
                    "earlier arms already cover every value it can match",
                    Some("remove the arm or change its pattern".into()),
                );
            }
            rows.push(row);
        }

        let Some(witness) = self.useful(&rows, &[Pat::Wild], &types) else {
            return true;
        };
        let name = self.name(scrutinee);
        self.error(
            codes::NON_EXHAUSTIVE_MATCH,
            expr.span,
            format!("the `match` does not cover every value of `{name}`"),
            format!("no arm matches: {}", witness[0]),
            Some("add an arm for it or end with `_ => ...` for the rest".into()),
        );
        false
    }

    fn simplify_pattern(&mut self, pattern: &Pattern, arm: usize) -> Pat {
        let leaf = |ctor| Pat::Ctor(ctor, Vec::new());
        match pattern {
            Pattern::Wildcard(_) | Pattern::Binding(_) => Pat::Wild,
            Pattern::Tuple(t) => Pat::Ctor(
                Ctor::Tuple,
                t.elements
                    .iter()
                    .map(|p| self.simplify_pattern(p, arm))
                    .collect(),
            ),
            Pattern::Variant(v) => {
                let resolved = self.resolved_name(&v.enum_name.name, v.enum_name.span);
                let index = self
                    .enums
                    .iter()
                    .find(|e| e.name == resolved)
                    .and_then(|e| e.variants.iter().position(|x| x.name == v.variant.name));
                match index {
                    Some(index) => Pat::Ctor(
                        Ctor::Variant(index),
                        v.bindings
                            .iter()
                            .map(|p| self.simplify_pattern(p, arm))
                            .collect(),
                    ),
                    None => leaf(Ctor::Opaque(arm)),
                }
            }
            Pattern::Null(_) => leaf(Ctor::Null),
            Pattern::Bool(lit) => leaf(Ctor::Bool(lit.value)),
            Pattern::Int(lit) => leaf(Ctor::Literal(lit.value.to_string())),
            Pattern::Float(lit) => leaf(Ctor::Literal(lit.text.clone())),
            Pattern::Duration(lit) => leaf(Ctor::Literal(lit.nanos.to_string())),
            Pattern::Str(lit) => leaf(Ctor::Literal(lit.value.clone())),
            Pattern::Char(lit) => leaf(Ctor::Literal(lit.value.clone())),
            _ => leaf(Ctor::Opaque(arm)),
        }
    }

    /// Every constructor of `ty` with the types of its fields, or `None` when
    /// the domain is open.
    fn constructors(&mut self, ty: Type) -> Option<Vec<(Ctor, Vec<Type>)>> {
        let mut all = match ty.base {
            Base::Boolean => vec![
                (Ctor::Bool(true), Vec::new()),
                (Ctor::Bool(false), Vec::new()),
            ],
            Base::Tuple(id) => vec![(Ctor::Tuple, self.tuple_types[id as usize].elements.clone())],
            Base::Enum(id) => self.variant_constructors(id, &[]),
            Base::EnumInstance(id) => {
                let instance = self.enum_instances[id as usize].clone();
                self.variant_constructors(instance.enum_id, &instance.args)
            }
            _ => return None,
        };
        if ty.nullable {
            all.push((Ctor::Null, Vec::new()));
        }
        Some(all)
    }

    fn variant_constructors(&mut self, enum_id: u32, args: &[Type]) -> Vec<(Ctor, Vec<Type>)> {
        let enum_type = self.enums[enum_id as usize].clone();
        let substitution: HashMap<u32, Type> = enum_type
            .type_params
            .iter()
            .copied()
            .zip(args.iter().copied())
            .collect();
        enum_type
            .variants
            .iter()
            .enumerate()
            .map(|(index, variant)| {
                let fields = variant
                    .associated
                    .iter()
                    .map(|f| self.substitute(f.ty, &substitution))
                    .collect();
                (Ctor::Variant(index), fields)
            })
            .collect()
    }

    fn constructor_label(&self, ty: Type, ctor: &Ctor, fields: &[String]) -> String {
        match ctor {
            Ctor::Tuple => format!("({})", fields.join(", ")),
            Ctor::Null => "null".into(),
            Ctor::Bool(value) => value.to_string(),
            Ctor::Variant(index) => {
                let id = match ty.base {
                    Base::EnumInstance(id) => self.enum_instances[id as usize].enum_id,
                    Base::Enum(id) => id,
                    _ => return "_".into(),
                };
                let enum_type = &self.enums[id as usize];
                let name = format!("{}.{}", enum_type.name, enum_type.variants[*index].name);
                if fields.is_empty() {
                    name
                } else {
                    format!("{name}({})", fields.join(", "))
                }
            }
            Ctor::Literal(_) | Ctor::Opaque(_) => "_".into(),
        }
    }

    /// Returns a value, one label per column, that `vector` matches and no row
    /// of `rows` does.
    fn useful(&mut self, rows: &[Vec<Pat>], vector: &[Pat], types: &[Type]) -> Option<Vec<String>> {
        let Some((head, rest)) = vector.split_first() else {
            return rows.is_empty().then(Vec::new);
        };
        let ty = types[0];
        let domain = self.constructors(ty);

        if let Pat::Ctor(ctor, args) = head {
            let fields = domain
                .iter()
                .flatten()
                .find(|(c, _)| c == ctor)
                .map(|(_, fields)| fields.clone())
                .unwrap_or_default();
            return self.useful_under(rows, ty, ctor, args, &fields, rest, &types[1..]);
        }

        let present = |ctor: &Ctor| {
            rows.iter()
                .any(|row| matches!(&row[0], Pat::Ctor(c, _) if c == ctor))
        };
        if let Some(domain) = &domain
            && domain.iter().all(|(ctor, _)| present(ctor))
        {
            return domain.iter().find_map(|(ctor, fields)| {
                let args = vec![Pat::Wild; fields.len()];
                self.useful_under(rows, ty, ctor, &args, fields, rest, &types[1..])
            });
        }

        let default: Vec<Vec<Pat>> = rows
            .iter()
            .filter(|row| matches!(row[0], Pat::Wild))
            .map(|row| row[1..].to_vec())
            .collect();
        let mut witness = self.useful(&default, rest, &types[1..])?;
        // Name a concrete missing case when the domain is finite and some of
        // it was already written; otherwise anything of this type is missing.
        let missing = domain
            .filter(|domain| domain.iter().any(|(ctor, _)| present(ctor)))
            .and_then(|domain| domain.into_iter().find(|(ctor, _)| !present(ctor)));
        let label = match missing {
            Some((ctor, fields)) => {
                let fields = vec!["_".to_string(); fields.len()];
                self.constructor_label(ty, &ctor, &fields)
            }
            None => "_".into(),
        };
        witness.insert(0, label);
        Some(witness)
    }

    /// [`Self::useful`] restricted to values built by `ctor`.
    #[allow(clippy::too_many_arguments)]
    fn useful_under(
        &mut self,
        rows: &[Vec<Pat>],
        ty: Type,
        ctor: &Ctor,
        args: &[Pat],
        fields: &[Type],
        rest: &[Pat],
        rest_types: &[Type],
    ) -> Option<Vec<String>> {
        let arity = args.len();
        let specialized: Vec<Vec<Pat>> = rows
            .iter()
            .filter_map(|row| {
                let mut out = match &row[0] {
                    Pat::Wild => vec![Pat::Wild; arity],
                    Pat::Ctor(c, a) if c == ctor && a.len() == arity => a.clone(),
                    Pat::Ctor(..) => return None,
                };
                out.extend_from_slice(&row[1..]);
                Some(out)
            })
            .collect();
        let mut vector = args.to_vec();
        vector.extend_from_slice(rest);
        // A pattern of the wrong arity was already reported; its missing
        // field types only need to keep the columns aligned.
        let mut types = fields.to_vec();
        types.resize(arity, Type::UNKNOWN);
        types.extend_from_slice(rest_types);

        let mut witness = self.useful(&specialized, &vector, &types)?;
        let fields: Vec<String> = witness.drain(..arity).collect();
        witness.insert(0, self.constructor_label(ty, ctor, &fields));
        Some(witness)
    }
}
