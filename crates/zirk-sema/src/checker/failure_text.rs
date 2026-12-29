//! The text a failed assertion shows for a value made of other values.
//!
//! `==` compares content, so a failure shows it: members, variants with their
//! data and collection elements, up to a depth and a number of elements. The
//! text is built by statements of the assertion rewrite that run only when the
//! assertion fails. It is not a `to_string` of the type.

use std::collections::HashSet;

use super::testing::{Operand, Rewrite};
use super::*;

/// How many composite values deep a value is described.
const DEPTH: usize = 3;
/// How many elements of a collection are shown.
const ELEMENTS: i128 = 8;
/// How many composite values one assertion describes, which bounds the code
/// a type with many variants can expand into.
const DESCRIBED: usize = 64;

impl Checker<'_> {
    /// Whether the failure text of `ty` is built here.
    pub(super) fn is_composite(&self, ty: Type) -> bool {
        match ty.base {
            Base::Shape(_)
            | Base::Tuple(_)
            | Base::Array(_)
            | Base::List(_)
            | Base::Set(_)
            | Base::Map(_) => true,
            Base::Class(id) => self.classes[id as usize].kind != ClassKind::Class,
            Base::Enum(id) => self.carries_data(id),
            Base::EnumInstance(id) => self.carries_data(self.enum_instances[id as usize].enum_id),
            _ => false,
        }
    }

    fn carries_data(&self, id: u32) -> bool {
        self.enums[id as usize]
            .variants
            .iter()
            .any(|variant| !variant.associated.is_empty())
    }

    /// Whether the default text of a value would have to print a record, or a
    /// value reached through a contract without `to_string()`: neither has a
    /// text form.
    pub(super) fn holds_record(&self, ty: Type, seen: &mut HashSet<Base>) -> bool {
        if !seen.insert(ty.base) {
            return false;
        }
        let members: Vec<Type> = match ty.base {
            Base::Shape(_) => return true,
            Base::Contract(_) | Base::ContractInstance(_) => return !self.has_text_form(ty),
            Base::Class(id) => {
                let class = &self.classes[id as usize];
                if class.method("to_string").is_some() {
                    return false;
                }
                class.fields.iter().map(|field| field.ty).collect()
            }
            Base::Instance(id)
                if self.classes[self.generic_instances[id as usize].class as usize]
                    .method("to_string")
                    .is_some() =>
            {
                return false;
            }
            Base::Enum(id) => self.fields_of(id),
            Base::EnumInstance(id) => {
                let instance = &self.enum_instances[id as usize];
                let mut members = self.fields_of(instance.enum_id);
                members.extend(instance.args.iter().copied());
                members
            }
            _ => self.parts(ty),
        };
        members
            .into_iter()
            .any(|member| self.holds_record(member, seen))
    }

    fn fields_of(&self, id: u32) -> Vec<Type> {
        self.enums[id as usize]
            .variants
            .iter()
            .flat_map(|variant| variant.associated.iter().map(|field| field.ty))
            .collect()
    }

    /// A `String` expression with the content of `value`, after the
    /// statements it adds to `out`.
    pub(super) fn describe(
        &mut self,
        rewrite: &mut Rewrite,
        value: Expr,
        ty: Type,
        depth: usize,
        out: &mut Vec<Stmt>,
    ) -> Expr {
        if ty.is_unknown() {
            return rewrite.text("<value>");
        }
        if ty.admits_null() {
            let held = rewrite.fresh();
            out.push(rewrite.declare(Mutability::Immutable, &held, None, value));
            let text = rewrite.fresh();
            let absent = rewrite.text("<Null>");
            out.push(rewrite.declare(Mutability::Mutable, &text, Some("String"), absent));
            let mut present = Vec::new();
            let inner = rewrite.path(&held.name);
            let shown = self.describe(rewrite, inner, ty.without_null(), depth, &mut present);
            present.push(rewrite.assign(&text, shown));
            let held = rewrite.path(&held.name);
            let null = rewrite.null();
            let test = rewrite.binary(BinaryOp::NotEq, held, null);
            out.push(rewrite.when(test, present));
            return rewrite.path(&text.name);
        }
        if let Base::Class(id) = ty.base
            && self.is_declared_by(
                &self.classes[id as usize].name,
                self.classes[id as usize].span,
                "std.environment",
                "SecretString",
            )
        {
            return rewrite.text("<redacted>");
        }
        if !self.is_composite(ty) {
            if self.has_scalar_text(ty) {
                return rewrite.interpolated(vec![InterpolatedPart::Expr(value)]);
            }
            return rewrite.text("<value>");
        }
        if depth >= DEPTH || rewrite.described >= DESCRIBED {
            return rewrite.text("...");
        }
        rewrite.described += 1;
        let held = rewrite.fresh();
        out.push(rewrite.declare(Mutability::Immutable, &held, None, value));
        match ty.base {
            Base::Shape(id) => {
                let members: Vec<(String, Type)> = self.structural_types[id as usize]
                    .properties
                    .iter()
                    .map(|property| (property.name.clone(), property.ty))
                    .collect();
                self.describe_members(rewrite, &held, "", members, depth, out)
            }
            Base::Class(id) => {
                let class = &self.classes[id as usize];
                let name = class.name.clone();
                let members: Vec<(String, Type)> = class
                    .fields
                    .iter()
                    .filter(|field| !field.is_static && field.visibility == Visibility::Public)
                    .map(|field| (field.name.clone(), field.ty))
                    .collect();
                self.describe_members(rewrite, &held, &format!("{name} "), members, depth, out)
            }
            Base::Tuple(id) => {
                let elements = self.tuple_types[id as usize].elements.clone();
                let mut parts = vec![InterpolatedPart::Literal("(".into())];
                for (index, element) in elements.into_iter().enumerate() {
                    if index > 0 {
                        parts.push(InterpolatedPart::Literal(", ".into()));
                    }
                    let at = rewrite.int(index as i128);
                    let element_value = element_of(rewrite, &held, at);
                    let shown = self.describe(rewrite, element_value, element, depth + 1, out);
                    parts.push(InterpolatedPart::Expr(shown));
                }
                parts.push(InterpolatedPart::Literal(")".into()));
                rewrite.interpolated(parts)
            }
            Base::Array(id) => {
                let element = self.array_types[id as usize];
                self.describe_elements(rewrite, &held, ("[", "]"), None, element, depth, out)
            }
            Base::List(id) => {
                let element = self.list_types[id as usize];
                self.describe_elements(rewrite, &held, ("[", "]"), None, element, depth, out)
            }
            Base::Set(id) => {
                let element = self.set_types[id as usize];
                self.describe_elements(rewrite, &held, ("{", "}"), None, element, depth, out)
            }
            Base::Map(id) => {
                let (key, element) = {
                    let map = &self.map_types[id as usize];
                    (map.key, map.value)
                };
                self.describe_elements(rewrite, &held, ("{", "}"), Some(key), element, depth, out)
            }
            Base::Enum(id) => self.describe_variant(rewrite, &held, id, Vec::new(), depth, out),
            Base::EnumInstance(id) => {
                let instance = self.enum_instances[id as usize].clone();
                self.describe_variant(rewrite, &held, instance.enum_id, instance.args, depth, out)
            }
            _ => rewrite.text("<value>"),
        }
    }

    fn describe_members(
        &mut self,
        rewrite: &mut Rewrite,
        held: &Ident,
        name: &str,
        members: Vec<(String, Type)>,
        depth: usize,
        out: &mut Vec<Stmt>,
    ) -> Expr {
        let mut parts = vec![InterpolatedPart::Literal(format!("{name}{{ "))];
        for (index, (member, ty)) in members.into_iter().enumerate() {
            let comma = if index > 0 { ", " } else { "" };
            parts.push(InterpolatedPart::Literal(format!("{comma}{member}: ")));
            let object = rewrite.path(&held.name);
            let value = rewrite.field(object, &member);
            let shown = self.describe(rewrite, value, ty, depth + 1, out);
            parts.push(InterpolatedPart::Expr(shown));
        }
        parts.push(InterpolatedPart::Literal(" }".into()));
        rewrite.interpolated(parts)
    }

    /// The first elements of a collection, and `...` if there are more. A
    /// map has a `key` type, and its entries show both.
    #[allow(clippy::too_many_arguments)]
    fn describe_elements(
        &mut self,
        rewrite: &mut Rewrite,
        held: &Ident,
        (open, close): (&str, &str),
        key: Option<Type>,
        element: Type,
        depth: usize,
        out: &mut Vec<Stmt>,
    ) -> Expr {
        let text = rewrite.fresh();
        let start = rewrite.text(open);
        out.push(rewrite.declare(Mutability::Mutable, &text, Some("String"), start));
        let count = rewrite.fresh();
        let zero = rewrite.int(0);
        out.push(rewrite.declare(Mutability::Mutable, &count, Some("UInt64"), zero));

        let item = rewrite.fresh();
        let mut shown_item = Vec::new();
        let mut parts = Vec::new();
        match key {
            Some(key) => {
                let zero = rewrite.int(0);
                let entry_key = element_of(rewrite, &item, zero);
                let shown = self.describe(rewrite, entry_key, key, depth + 1, &mut shown_item);
                parts.push(InterpolatedPart::Expr(shown));
                parts.push(InterpolatedPart::Literal(": ".into()));
                let one = rewrite.int(1);
                let entry_value = element_of(rewrite, &item, one);
                let shown =
                    self.describe(rewrite, entry_value, element, depth + 1, &mut shown_item);
                parts.push(InterpolatedPart::Expr(shown));
            }
            None => {
                let value = rewrite.path(&item.name);
                let shown = self.describe(rewrite, value, element, depth + 1, &mut shown_item);
                parts.push(InterpolatedPart::Expr(shown));
            }
        }
        let so_far = rewrite.path(&text.name);
        let current = rewrite.path(&count.name);
        let zero = rewrite.int(0);
        let later = rewrite.binary(BinaryOp::Gt, current, zero);
        let comma = rewrite.text(", ");
        let separate = rewrite.binary(BinaryOp::Add, so_far, comma);
        let separate = rewrite.assign(&text, separate);
        shown_item.push(rewrite.when(later, vec![separate]));
        parts.insert(0, InterpolatedPart::Expr(rewrite.path(&text.name)));
        let extended = rewrite.interpolated(parts);
        shown_item.push(rewrite.assign(&text, extended));

        let current = rewrite.path(&count.name);
        let limit = rewrite.int(ELEMENTS);
        let within = rewrite.binary(BinaryOp::Lt, current, limit);
        let mut body = vec![rewrite.when(within, shown_item)];
        let current = rewrite.path(&count.name);
        let limit = rewrite.int(ELEMENTS);
        let past = rewrite.binary(BinaryOp::Eq, current, limit);
        let so_far = rewrite.path(&text.name);
        let more = rewrite.text(", ...");
        let extended = rewrite.binary(BinaryOp::Add, so_far, more);
        let extended = rewrite.assign(&text, extended);
        body.push(rewrite.when(past, vec![extended]));
        let current = rewrite.path(&count.name);
        let one = rewrite.int(1);
        let next = rewrite.binary(BinaryOp::Add, current, one);
        body.push(rewrite.assign(&count, next));

        let body = rewrite.block(body);
        let iterable = rewrite.path(&held.name);
        out.push(Stmt::ForIn(ForInStmt {
            binding: item,
            iterable,
            body,
            span: rewrite.span(),
        }));
        let so_far = rewrite.path(&text.name);
        let end = rewrite.text(close);
        rewrite.binary(BinaryOp::Add, so_far, end)
    }

    fn describe_variant(
        &mut self,
        rewrite: &mut Rewrite,
        held: &Ident,
        id: u32,
        args: Vec<Type>,
        depth: usize,
        out: &mut Vec<Stmt>,
    ) -> Expr {
        let item = &self.enums[id as usize];
        let declared = item.name.clone();
        let substitution: HashMap<u32, Type> = item.type_params.iter().copied().zip(args).collect();
        let variants = item.variants.clone();
        // A pattern names its enum, which the file may not import. The name it
        // is given here cannot be written in source.
        let name = format!("$failure_enum{id}");
        self.imported
            .entry(rewrite.call.file)
            .or_default()
            .insert(name.clone(), declared);

        let text = rewrite.fresh();
        let unknown = rewrite.text("<value>");
        out.push(rewrite.declare(Mutability::Mutable, &text, Some("String"), unknown));
        let mut arms = Vec::new();
        for variant in variants {
            let mut bindings = Vec::new();
            let mut body = Vec::new();
            let mut parts = vec![InterpolatedPart::Literal(variant.name.clone())];
            for (index, field) in variant.associated.iter().enumerate() {
                let bound = rewrite.fresh();
                let opening = if index == 0 { "(" } else { ", " };
                parts.push(InterpolatedPart::Literal(format!(
                    "{opening}{}: ",
                    field.name
                )));
                let ty = self.substitute(field.ty, &substitution);
                let value = rewrite.path(&bound.name);
                let shown = self.describe(rewrite, value, ty, depth + 1, &mut body);
                parts.push(InterpolatedPart::Expr(shown));
                bindings.push(Pattern::Binding(bound));
            }
            if !variant.associated.is_empty() {
                parts.push(InterpolatedPart::Literal(")".into()));
            }
            let shown = rewrite.interpolated(parts);
            body.push(rewrite.assign(&text, shown));
            let pattern = Pattern::Variant(VariantPattern {
                enum_name: rewrite.name(&name),
                variant: rewrite.name(&variant.name),
                bindings,
                span: rewrite.span(),
            });
            arms.push(MatchArm {
                pattern,
                body: ArmBody::Block(rewrite.block(body)),
                span: rewrite.span(),
            });
        }
        let scrutinee = rewrite.path(&held.name);
        let matched = Expr::Match(MatchExpr {
            scrutinee: Box::new(scrutinee),
            with_binding: None,
            arms,
            acquisitions: Vec::new(),
            body: None,
            error: None,
            span: rewrite.span(),
        });
        out.push(rewrite.statement(matched));
        rewrite.path(&text.name)
    }

    /// Where two lists or arrays first differ, as text for the failure. It
    /// adds what finds it to the statements of that failure.
    pub(super) fn first_difference(
        &mut self,
        rewrite: &mut Rewrite,
        actual: &Operand,
        expected: &Operand,
    ) -> Option<Expr> {
        let element = match actual.ty.without_null().base {
            Base::Array(id) => self.array_types[id as usize],
            Base::List(id) => self.list_types[id as usize],
            _ => return None,
        };
        if actual.ty.admits_null() || expected.ty.admits_null() || expected.literal.is_some() {
            return None;
        }
        let mut out = std::mem::take(&mut rewrite.pending);
        let found = rewrite.fresh();
        let nothing = rewrite.text("");
        out.push(rewrite.declare(Mutability::Mutable, &found, Some("String"), nothing));
        let position = rewrite.fresh();
        let zero = rewrite.int(0);
        out.push(rewrite.declare(Mutability::Mutable, &position, Some("UInt64"), zero));

        let item = rewrite.fresh();
        let at = rewrite.path(&position.name);
        let other = index_of(rewrite, expected.expr.clone(), at);
        let mut report = Vec::new();
        let shown_actual = {
            let value = rewrite.path(&item.name);
            self.describe(rewrite, value, element, 1, &mut report)
        };
        let shown_expected = {
            let at = rewrite.path(&position.name);
            let value = index_of(rewrite, expected.expr.clone(), at);
            self.describe(rewrite, value, element, 1, &mut report)
        };
        let at = rewrite.path(&position.name);
        let message = rewrite.interpolated(vec![
            InterpolatedPart::Literal("; first difference at position ".into()),
            InterpolatedPart::Expr(at),
            InterpolatedPart::Literal(": expected ".into()),
            InterpolatedPart::Expr(shown_expected),
            InterpolatedPart::Literal(", actual ".into()),
            InterpolatedPart::Expr(shown_actual),
        ]);
        report.push(rewrite.assign(&found, message));

        let value = rewrite.path(&item.name);
        let call = rewrite.call;
        let differs = rewrite.binary_at(BinaryOp::NotEq, value, other, call);
        let so_far = rewrite.path(&found.name);
        let nothing = rewrite.text("");
        let first = rewrite.binary(BinaryOp::Eq, so_far, nothing);
        let report = rewrite.when(first, report);
        let compare = rewrite.when(differs, vec![report]);
        let at = rewrite.path(&position.name);
        let length = rewrite.field(expected.expr.clone(), "length");
        let within = rewrite.binary(BinaryOp::Lt, at, length);
        let mut body = vec![rewrite.when(within, vec![compare])];
        let at = rewrite.path(&position.name);
        let one = rewrite.int(1);
        let next = rewrite.binary(BinaryOp::Add, at, one);
        body.push(rewrite.assign(&position, next));
        let body = rewrite.block(body);
        out.push(Stmt::ForIn(ForInStmt {
            binding: item,
            iterable: actual.expr.clone(),
            body,
            span: rewrite.span(),
        }));

        // One is a prefix of the other.
        let expected_length = rewrite.field(expected.expr.clone(), "length");
        let actual_length = rewrite.field(actual.expr.clone(), "length");
        let lengths = rewrite.interpolated(vec![
            InterpolatedPart::Literal("; expected length ".into()),
            InterpolatedPart::Expr(expected_length),
            InterpolatedPart::Literal(", actual length ".into()),
            InterpolatedPart::Expr(actual_length),
        ]);
        let lengths = rewrite.assign(&found, lengths);
        let so_far = rewrite.path(&found.name);
        let nothing = rewrite.text("");
        let none = rewrite.binary(BinaryOp::Eq, so_far, nothing);
        out.push(rewrite.when(none, vec![lengths]));
        rewrite.pending = out;
        Some(rewrite.path(&found.name))
    }
}

/// `held[at]`, an element of a tuple or of a map entry.
fn element_of(rewrite: &mut Rewrite, held: &Ident, at: Expr) -> Expr {
    let receiver = rewrite.path(&held.name);
    index_of(rewrite, receiver, at)
}

fn index_of(rewrite: &mut Rewrite, receiver: Expr, index: Expr) -> Expr {
    Expr::Index(IndexExpr {
        receiver: Box::new(receiver),
        index: Box::new(index),
        span: rewrite.span(),
    })
}
