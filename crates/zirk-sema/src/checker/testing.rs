//! The checker's side of `std.testing`: the calls it expands and the assertion
//! failure that needs no `throws` clause.
//!
//! An assertion cannot be written as a generic function: equality, rendering,
//! iteration and `catch` depend on the concrete types at the call. Each call is
//! therefore rewritten, here, into the ordinary statements that carry it out,
//! and those are checked like any others. That keeps one definition of `==`,
//! of interpolation and of `catch`, and lowering only places the result.

use std::rc::Rc;

use super::*;
use crate::synth::Synth;
use crate::testing::{
    BENCH_BATCH, EVENT, INIT, KEEP, NEXT, RETURNED, SNAPSHOT, is_testing_decorator,
};
use zirk_ast::DecoratorApplication;

impl Checker<'_> {
    /// The appended test registry names the assertion failure in the test
    /// file, whether or not that file imports it.
    fn name_assertion_error_for_registry(&mut self, file: FileId) {
        let Some(error) = self
            .classes
            .iter()
            .find(|class| {
                self.is_declared_by(&class.name, class.span, "std.testing", "AssertionError")
            })
            .map(|class| class.name.clone())
        else {
            return;
        };
        self.imported
            .entry(file)
            .or_default()
            .insert(error.clone(), error);
    }

    /// The spans of the applications the checker handles itself, which no
    /// decorator expansion has to remove.
    pub(super) fn testing_decorator_spans(&self, program: &Program) -> HashSet<Span> {
        fn class_spans<'a>(
            class: &'a zirk_ast::ClassDecl,
            out: &mut Vec<&'a DecoratorApplication>,
        ) {
            out.extend(&class.decorators);
            for method in &class.methods {
                out.extend(&method.decorators);
            }
            for nested in &class.nested {
                class_spans(nested, out);
            }
        }
        let mut applications: Vec<&DecoratorApplication> = program
            .functions
            .iter()
            .flat_map(|function| &function.decorators)
            .collect();
        for class in &program.classes {
            class_spans(class, &mut applications);
        }
        applications
            .into_iter()
            .filter(|application| is_testing_decorator(program, application))
            .map(|application| application.span)
            .collect()
    }

    /// Whether `ty` is the `std.testing` assertion failure, the one `throw`
    /// that is neither declared nor caught by obligation.
    pub(super) fn is_assertion_error(&self, ty: Type) -> bool {
        let Base::Class(id) = ty.base else {
            return false;
        };
        let class = &self.classes[id as usize];
        self.is_declared_by(&class.name, class.span, "std.testing", "AssertionError")
    }
}

/// Why a value of some type cannot take part in `==` inside an assertion,
/// beyond what `==` itself already rejects.
const NO_EQUALITY: &str = "`==` has nothing to compare in this type";

/// The statements one `std.testing` call expands to, with what they need to be
/// built: fresh spans and names inside the call.
pub(super) struct Rewrite {
    /// The whole call, which diagnostics about it point at.
    pub(super) call: Span,
    /// The assertion as the user wrote it, for failure messages.
    title: String,
    location: String,
    /// The declared name of `std.testing`'s `AssertionError`.
    error: String,
    synth: Synth,
    statements: Vec<Stmt>,
    /// What builds the text of the values the next failure shows. It runs
    /// only when the assertion fails.
    pub(super) pending: Vec<Stmt>,
    /// How many composite values this assertion has described.
    pub(super) described: usize,
}

/// An argument of an assertion after it has been evaluated once.
#[derive(Clone)]
pub(super) struct Operand {
    pub(super) expr: Expr,
    pub(super) ty: Type,
    /// The source text of a literal, which is used as written so that it keeps
    /// taking its type from what it is compared with.
    pub(super) literal: Option<String>,
}

impl std::ops::Deref for Rewrite {
    type Target = Synth;

    fn deref(&self) -> &Synth {
        &self.synth
    }
}

impl std::ops::DerefMut for Rewrite {
    fn deref_mut(&mut self) -> &mut Synth {
        &mut self.synth
    }
}

impl Rewrite {
    fn use_of(&mut self, ident: &Ident) -> Expr {
        self.path(&ident.name)
    }

    /// `throw AssertionError(...)` naming this assertion. `detail` follows the
    /// name in the message.
    fn fail(&mut self, detail: Vec<InterpolatedPart>, actual: Expr, expected: Expr) -> Stmt {
        let mut parts = vec![InterpolatedPart::Literal(format!("{} failed", self.title))];
        parts.extend(detail);
        parts.push(InterpolatedPart::Literal(format!(" ({})", self.location)));
        let message = self.interpolated(parts);
        let location = self.location.clone();
        let location = self.text(location);
        let error = self.error.clone();
        let callee = self.path(&error);
        let construction = self.call(callee, vec![message, location, actual, expected]);
        let throw = Stmt::Throw(ThrowStmt {
            value: Some(construction),
            span: self.span(),
        });
        if self.pending.is_empty() {
            return throw;
        }
        let mut statements = std::mem::take(&mut self.pending);
        statements.push(throw);
        let always = self.boolean(true);
        self.when(always, statements)
    }

    /// A failure that has no values to show.
    fn fail_because(&mut self, reason: &str) -> Stmt {
        let actual = self.text("");
        let expected = self.text("");
        self.fail(
            vec![InterpolatedPart::Literal(format!(": {reason}"))],
            actual,
            expected,
        )
    }
}

/// Whether a lambda body can be placed where its caller stands. A `return`
/// would then leave the test instead of the body.
fn returns_early(source: &str) -> bool {
    source
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| word == "return")
}

impl Checker<'_> {
    /// The calls the test registry makes into the runtime, which no source
    /// can name.
    fn check_test_intrinsic(&mut self, expr: &CallExpr, name: &str) -> Type {
        self.uses_test_runner = true;
        if name == INIT {
            self.name_assertion_error_for_registry(expr.span.file);
        }
        if name == RETURNED {
            self.rewrite_returned_error(expr);
            return Type::VOID;
        }
        for arg in &expr.args {
            self.check_expr(&arg.value);
        }
        match name {
            NEXT | SNAPSHOT => Type::INT32,
            BENCH_BATCH => Type::of(Base::Int(IntWidth::I64)),
            _ => Type::VOID,
        }
    }

    /// `$test_returned(kind, case, error)` reports the error's text, rendered as an
    /// assertion renders a value.
    fn rewrite_returned_error(&mut self, expr: &CallExpr) {
        let mut rewrite = Rewrite {
            call: expr.span,
            title: String::new(),
            location: String::new(),
            error: String::new(),
            synth: self.synth_at(expr.span.file),
            statements: Vec::new(),
            pending: Vec::new(),
            described: 0,
        };
        self.scopes.push();
        let error = self.evaluate(&mut rewrite, &expr.args[2].value, None);
        let shown = self.shown(&mut rewrite, &error);
        for statement in std::mem::take(&mut rewrite.pending) {
            self.check_rewritten(&mut rewrite, statement);
        }
        // Rendering may branch, so it is finished before the call.
        let text = rewrite.fresh();
        let declaration = rewrite.declare(Mutability::Immutable, &text, Some("String"), shown);
        self.check_rewritten(&mut rewrite, declaration);
        let shown = rewrite.use_of(&text);
        let mut args = vec![
            expr.args[0].value.clone(),
            expr.args[1].value.clone(),
            shown,
        ];
        for _ in 0..3 {
            args.push(rewrite.text(""));
        }
        let callee = rewrite.path(EVENT);
        let call = rewrite.call(callee, args);
        let report = rewrite.statement(call);
        self.check_rewritten(&mut rewrite, report);
        self.scopes.pop();
        let statements = std::mem::take(&mut rewrite.statements);
        let block = rewrite.block(statements);
        self.testing_calls.insert(expr.span, block);
    }

    /// Constructors of synthesized nodes past the end of the file, numbered by
    /// one counter so that nothing the checker records for them meets the
    /// record of another node.
    fn synth_at(&mut self, file: FileId) -> Synth {
        // Room for the test registry, which starts at the end of the file.
        let start = self.sources.file(file).text().len() as u32 + (1 << 24);
        Synth::new(file, start, Rc::clone(&self.synth_count))
    }

    fn check_rewritten(&mut self, rewrite: &mut Rewrite, statement: Stmt) {
        self.check_stmt(&statement);
        rewrite.statements.push(statement);
    }

    /// Evaluates `argument` once. A literal is left in place.
    fn evaluate(&mut self, rewrite: &mut Rewrite, argument: &Expr, ty: Option<&str>) -> Operand {
        let inner = match argument {
            Expr::Unary(unary) if unary.op == UnaryOp::Neg => &*unary.operand,
            other => other,
        };
        let is_literal = matches!(
            inner,
            Expr::Int(_)
                | Expr::Float(_)
                | Expr::Str(_)
                | Expr::Char(_)
                | Expr::Bool(_)
                | Expr::Null(_)
                | Expr::Duration(_)
        );
        if is_literal && ty.is_none() {
            let span = argument.span();
            let written = self.sources.file(span.file).slice(span).to_string();
            return Operand {
                expr: argument.clone(),
                ty: Type::UNKNOWN,
                literal: Some(written),
            };
        }
        let name = rewrite.fresh();
        let declaration = rewrite.declare(Mutability::Immutable, &name, ty, argument.clone());
        self.check_rewritten(rewrite, declaration);
        let ty = self
            .scopes
            .lookup(&name.name)
            .map_or(Type::UNKNOWN, |binding| binding.ty);
        Operand {
            expr: rewrite.use_of(&name),
            ty,
            literal: None,
        }
    }

    /// The text of a value in a failure. Secrets render redacted, as they do
    /// everywhere.
    fn shown(&mut self, rewrite: &mut Rewrite, operand: &Operand) -> Expr {
        if let Some(written) = &operand.literal {
            return rewrite.text(written.clone());
        }
        if self.is_composite(operand.ty.without_null()) {
            let mut statements = std::mem::take(&mut rewrite.pending);
            let text = self.describe(
                rewrite,
                operand.expr.clone(),
                operand.ty,
                0,
                &mut statements,
            );
            rewrite.pending = statements;
            return text;
        }
        let ty = operand.ty.without_null();
        if !self.has_scalar_text(ty) {
            return rewrite.text("<value>");
        }
        rewrite.interpolated(vec![InterpolatedPart::Expr(operand.expr.clone())])
    }

    pub(super) fn has_scalar_text(&self, ty: Type) -> bool {
        !ty.is_unknown()
            && !matches!(ty.base, Base::Union(_) | Base::Object)
            && self.is_printable(ty)
    }

    /// The rule `==` applies; a comparison over type parameters is left to
    /// the check of the `==` the assertion becomes.
    fn unsupported_equality(&mut self, ty: Type) -> Option<&'static str> {
        if self.mentions_type_param(ty, &mut HashSet::new()) {
            return None;
        }
        self.lacks_equality(ty, equality::Compared::Operand)
            .map(|_| NO_EQUALITY)
    }

    /// `left == right` as the assertion needs it, or `false` after reporting
    /// why those types cannot be compared.
    fn comparison(
        &mut self,
        rewrite: &mut Rewrite,
        left: &Operand,
        right: &Operand,
    ) -> Option<Expr> {
        for operand in [left, right] {
            if let Some(reason) = self.unsupported_equality(operand.ty) {
                let name = self.name(operand.ty);
                self.error(
                    codes::ASSERTION,
                    rewrite.call,
                    format!("`{name}` cannot be asserted equal"),
                    reason,
                    matches!(operand.ty.base, Base::Array(_) | Base::List(_))
                        .then(|| "use `assert.sequence_equal`".into()),
                );
                return None;
            }
        }
        let call = rewrite.call;
        Some(rewrite.binary_at(BinaryOp::Eq, left.expr.clone(), right.expr.clone(), call))
    }

    /// Fails unless `actual == expected` is `wanted`.
    fn compare(&mut self, rewrite: &mut Rewrite, actual: &Expr, expected: &Expr, wanted: bool) {
        let actual = self.evaluate(rewrite, actual, None);
        let expected = self.evaluate(rewrite, expected, None);
        let Some(mut equal) = self.comparison(rewrite, &actual, &expected) else {
            return;
        };
        if wanted {
            equal = rewrite.not(equal);
        }
        let difference = self.first_difference(rewrite, &actual, &expected);
        let actual = self.shown(rewrite, &actual);
        let expected = self.shown(rewrite, &expected);
        let joint = if wanted {
            ": expected "
        } else {
            ": expected a value other than "
        };
        let mut detail = vec![
            InterpolatedPart::Literal(joint.into()),
            InterpolatedPart::Expr(expected.clone()),
            InterpolatedPart::Literal(", actual ".into()),
            InterpolatedPart::Expr(actual.clone()),
        ];
        if wanted && let Some(difference) = difference {
            detail.push(InterpolatedPart::Expr(difference));
        }
        let failure = rewrite.fail(detail, actual, expected);
        let check = rewrite.when(equal, vec![failure]);
        self.check_rewritten(rewrite, check);
    }

    fn identity(&mut self, rewrite: &mut Rewrite, first: &Expr, second: &Expr, wanted: bool) {
        let first = self.evaluate(rewrite, first, None);
        let second = self.evaluate(rewrite, second, None);
        let call = rewrite.call;
        let mut same =
            rewrite.binary_at(BinaryOp::Is, first.expr.clone(), second.expr.clone(), call);
        if wanted {
            same = rewrite.not(same);
        }
        let failure = rewrite.fail_because(if wanted {
            "expected the same instance"
        } else {
            "expected two different instances"
        });
        let check = rewrite.when(same, vec![failure]);
        self.check_rewritten(rewrite, check);
    }

    fn truth(&mut self, rewrite: &mut Rewrite, condition: &Expr, wanted: bool) {
        let condition = self.evaluate(rewrite, condition, Some("Boolean"));
        let mut test = condition.expr.clone();
        if wanted {
            test = rewrite.not(test);
        }
        let actual = rewrite.text(if wanted { "false" } else { "true" });
        let expected = rewrite.text(if wanted { "true" } else { "false" });
        let failure = rewrite.fail(
            vec![InterpolatedPart::Literal(format!(
                ": the condition is {}",
                !wanted
            ))],
            actual,
            expected,
        );
        let check = rewrite.when(test, vec![failure]);
        self.check_rewritten(rewrite, check);
    }

    fn nullability(&mut self, rewrite: &mut Rewrite, value: &Expr, wanted: bool) {
        let value = self.evaluate(rewrite, value, None);
        let null = rewrite.null();
        let op = if wanted {
            BinaryOp::NotEq
        } else {
            BinaryOp::Eq
        };
        let call = rewrite.call;
        let test = rewrite.binary_at(op, value.expr.clone(), null, call);
        let failure = if wanted {
            let actual = self.shown(rewrite, &value);
            let expected = rewrite.text("null");
            rewrite.fail(
                vec![
                    InterpolatedPart::Literal(": expected null, actual ".into()),
                    InterpolatedPart::Expr(actual.clone()),
                ],
                actual,
                expected,
            )
        } else {
            rewrite.fail_because("expected a value, actual null")
        };
        let check = rewrite.when(test, vec![failure]);
        self.check_rewritten(rewrite, check);
    }

    /// Whether `collection` has `length` elements, `empty` being zero.
    fn length(&mut self, rewrite: &mut Rewrite, collection: &Expr, length: Option<&Expr>) {
        let collection = self.evaluate(rewrite, collection, None);
        let expected = match length {
            Some(length) => self.evaluate(rewrite, length, None),
            None => Operand {
                expr: rewrite.int(0),
                ty: Type::UNKNOWN,
                literal: Some("0".into()),
            },
        };
        let actual = rewrite.field(collection.expr.clone(), "length");
        let call = rewrite.call;
        let test = rewrite.binary_at(BinaryOp::NotEq, actual.clone(), expected.expr.clone(), call);
        let shown_actual = rewrite.interpolated(vec![InterpolatedPart::Expr(actual)]);
        let shown_expected = self.shown(rewrite, &expected);
        let failure = rewrite.fail(
            vec![
                InterpolatedPart::Literal(": expected length ".into()),
                InterpolatedPart::Expr(shown_expected.clone()),
                InterpolatedPart::Literal(", actual ".into()),
                InterpolatedPart::Expr(shown_actual.clone()),
            ],
            shown_actual,
            shown_expected,
        );
        let check = rewrite.when(test, vec![failure]);
        self.check_rewritten(rewrite, check);
    }

    fn contains(&mut self, rewrite: &mut Rewrite, collection: &Expr, value: &Expr) {
        let collection = self.evaluate(rewrite, collection, None);
        let value = self.evaluate(rewrite, value, None);
        let found = rewrite.fresh();
        let no = rewrite.boolean(false);
        let declare = rewrite.declare(Mutability::Mutable, &found, None, no);
        self.check_rewritten(rewrite, declare);
        if collection.ty.base == Base::String || matches!(collection.expr, Expr::Str(_)) {
            let callee = rewrite.field(collection.expr.clone(), "contains");
            let holds = rewrite.call(callee, vec![value.expr.clone()]);
            let assign = rewrite.assign(&found, holds);
            self.check_rewritten(rewrite, assign);
        } else if matches!(
            collection.ty.base,
            Base::Array(_) | Base::List(_) | Base::Set(_) | Base::Range(_) | Base::Unknown
        ) {
            let element = rewrite.fresh();
            let element_operand = Operand {
                expr: rewrite.use_of(&element),
                ty: Type::UNKNOWN,
                literal: None,
            };
            let Some(equal) = self.comparison(rewrite, &element_operand, &value) else {
                return;
            };
            let yes = rewrite.boolean(true);
            let mark = rewrite.assign(&found, yes);
            let test = rewrite.when(equal, vec![mark]);
            let body = rewrite.block(vec![test]);
            let each = Stmt::ForIn(ForInStmt {
                binding: element,
                iterable: collection.expr.clone(),
                body,
                span: rewrite.span(),
            });
            self.check_rewritten(rewrite, each);
        } else {
            let name = self.name(collection.ty);
            self.error(
                codes::ASSERTION,
                rewrite.call,
                format!("`{name}` cannot be searched"),
                "`contains` reads a `String`, `Array`, `List`, `Set` or range",
                None,
            );
            return;
        }
        let shown = self.shown(rewrite, &value);
        let actual = self.shown(rewrite, &collection);
        let failure = rewrite.fail(
            vec![
                InterpolatedPart::Literal(": ".into()),
                InterpolatedPart::Expr(actual.clone()),
                InterpolatedPart::Literal(" does not contain ".into()),
                InterpolatedPart::Expr(shown.clone()),
            ],
            actual,
            shown,
        );
        let missing = rewrite.use_of(&found);
        let missing = rewrite.not(missing);
        let check = rewrite.when(missing, vec![failure]);
        self.check_rewritten(rewrite, check);
    }

    fn sequence_equal(&mut self, rewrite: &mut Rewrite, actual: &Expr, expected: &Expr) {
        // `[]` has no type of its own. Only the length of the other one matters,
        // so it is not evaluated.
        let is_empty =
            |value: &Expr| matches!(value, Expr::Collection(list) if list.elements.is_empty());
        let mut operand = |value: &Expr| {
            if is_empty(value) {
                return Operand {
                    expr: value.clone(),
                    ty: Type::UNKNOWN,
                    literal: Some("[]".to_owned()),
                };
            }
            self.evaluate(rewrite, value, None)
        };
        let has_empty = is_empty(actual) || is_empty(expected);
        let actual = operand(actual);
        let expected = operand(expected);
        for operand in [&actual, &expected] {
            if !matches!(
                operand.ty.base,
                Base::Array(_) | Base::List(_) | Base::Unknown
            ) {
                self.error(
                    codes::ASSERTION,
                    rewrite.call,
                    "`sequence_equal` compares two `Array` or `List` values",
                    "it reads the elements in order",
                    None,
                );
                return;
            }
        }
        let mut length = |operand: &Operand| match operand.literal {
            Some(_) => rewrite.int(0),
            None => rewrite.field(operand.expr.clone(), "length"),
        };
        let actual_length = length(&actual);
        let expected_length = length(&expected);
        let differ = rewrite.binary(BinaryOp::NotEq, actual_length, expected_length);
        let failure = self.sequence_mismatch(rewrite, &actual, &expected);
        let check = rewrite.when(differ, vec![failure]);
        self.check_rewritten(rewrite, check);
        if has_empty {
            return;
        }

        let index = rewrite.fresh();
        let zero = rewrite.int(0);
        let declare = rewrite.declare(Mutability::Mutable, &index, Some("UInt64"), zero);
        self.check_rewritten(rewrite, declare);
        let element = rewrite.fresh();
        let element_operand = Operand {
            expr: rewrite.use_of(&element),
            ty: Type::UNKNOWN,
            literal: None,
        };
        let receiver = expected.expr.clone();
        let at = rewrite.use_of(&index);
        let other = Operand {
            expr: Expr::Index(IndexExpr {
                receiver: Box::new(receiver),
                index: Box::new(at),
                span: rewrite.span(),
            }),
            ty: Type::UNKNOWN,
            literal: None,
        };
        let element_type = match actual.ty.base {
            Base::Array(id) => Some(self.array_types[id as usize]),
            Base::List(id) => Some(self.list_types[id as usize]),
            _ => None,
        };
        if let Some(reason) = element_type.and_then(|ty| self.unsupported_equality(ty)) {
            self.error(
                codes::ASSERTION,
                rewrite.call,
                "these elements cannot be asserted equal",
                reason,
                None,
            );
            return;
        }
        let Some(equal) = self.comparison(rewrite, &element_operand, &other) else {
            return;
        };
        let unequal = rewrite.not(equal);
        let failure = self.sequence_mismatch(rewrite, &actual, &expected);
        let test = rewrite.when(unequal, vec![failure]);
        let current = rewrite.use_of(&index);
        let one = rewrite.int(1);
        let next = rewrite.binary(BinaryOp::Add, current, one);
        let advance = rewrite.assign(&index, next);
        let body = rewrite.block(vec![test, advance]);
        let each = Stmt::ForIn(ForInStmt {
            binding: element,
            iterable: actual.expr.clone(),
            body,
            span: rewrite.span(),
        });
        self.check_rewritten(rewrite, each);
    }

    fn sequence_mismatch(
        &mut self,
        rewrite: &mut Rewrite,
        actual: &Operand,
        expected: &Operand,
    ) -> Stmt {
        let difference = self.first_difference(rewrite, actual, expected);
        let actual = self.shown(rewrite, actual);
        let expected = self.shown(rewrite, expected);
        let mut detail = vec![
            InterpolatedPart::Literal(": expected ".into()),
            InterpolatedPart::Expr(expected.clone()),
            InterpolatedPart::Literal(", actual ".into()),
            InterpolatedPart::Expr(actual.clone()),
        ];
        if let Some(difference) = difference {
            detail.push(InterpolatedPart::Expr(difference));
        }
        rewrite.fail(detail, actual, expected)
    }

    fn approximately(
        &mut self,
        rewrite: &mut Rewrite,
        actual: &Expr,
        expected: &Expr,
        tolerance: &Expr,
    ) {
        if matches!(tolerance, Expr::Unary(unary) if unary.op == UnaryOp::Neg) {
            self.error(
                codes::ASSERTION,
                tolerance.span(),
                "the tolerance is negative",
                "it is the largest difference accepted",
                None,
            );
            return;
        }
        let actual = self.evaluate(rewrite, actual, Some("Float64"));
        let expected = self.evaluate(rewrite, expected, Some("Float64"));
        let tolerance = self.evaluate(rewrite, tolerance, Some("Float64"));

        let zero = rewrite.float("0.0");
        let largest = rewrite.float("1.7976931348623157e308");
        let low = rewrite.binary(BinaryOp::GtEq, tolerance.expr.clone(), zero);
        let high = rewrite.binary(BinaryOp::LtEq, tolerance.expr.clone(), largest);
        let finite = rewrite.binary(BinaryOp::And, low, high);
        let invalid = rewrite.not(finite);
        let failure = rewrite.fail_because("the tolerance must be finite and not negative");
        let check = rewrite.when(invalid, vec![failure]);
        self.check_rewritten(rewrite, check);

        // Equal values pass before subtracting, which also covers infinities.
        let difference = rewrite.fresh();
        let subtraction = rewrite.binary(BinaryOp::Sub, actual.expr.clone(), expected.expr.clone());
        let declare = rewrite.declare(Mutability::Mutable, &difference, None, subtraction);
        let zero = rewrite.float("0.0");
        let current = rewrite.use_of(&difference);
        let negative = rewrite.binary(BinaryOp::Lt, current, zero);
        let zero = rewrite.float("0.0");
        let current = rewrite.use_of(&difference);
        let negated = rewrite.binary(BinaryOp::Sub, zero, current);
        let flip = rewrite.assign(&difference, negated);
        let absolute = rewrite.when(negative, vec![flip]);
        let current = rewrite.use_of(&difference);
        let within = rewrite.binary(BinaryOp::LtEq, current, tolerance.expr.clone());
        let beyond = rewrite.not(within);
        let shown_actual = self.shown(rewrite, &actual);
        let shown_expected = self.shown(rewrite, &expected);
        let shown_tolerance = self.shown(rewrite, &tolerance);
        let failure = rewrite.fail(
            vec![
                InterpolatedPart::Literal(": expected ".into()),
                InterpolatedPart::Expr(shown_expected.clone()),
                InterpolatedPart::Literal(" within ".into()),
                InterpolatedPart::Expr(shown_tolerance),
                InterpolatedPart::Literal(", actual ".into()),
                InterpolatedPart::Expr(shown_actual.clone()),
            ],
            shown_actual,
            shown_expected,
        );
        let check = rewrite.when(beyond, vec![failure]);
        let unequal = rewrite.binary(BinaryOp::NotEq, actual.expr.clone(), expected.expr.clone());
        let guarded = rewrite.when(unequal, vec![declare, absolute, check]);
        self.check_rewritten(rewrite, guarded);
    }

    /// `is_ok`, `is_error` and `to_be_ok(value)`.
    fn outcome(
        &mut self,
        rewrite: &mut Rewrite,
        result: &Expr,
        want_ok: bool,
        value: Option<&Expr>,
    ) {
        // Without this a call that returns a `Result` yields only its value.
        self.preserve_result_exprs.insert(result.span());
        let result = self.evaluate(rewrite, result, None);
        let value = value.map(|value| self.evaluate(rewrite, value, None));
        let arguments = match result.ty.base {
            Base::EnumInstance(id)
                if Some(self.enum_instances[id as usize].enum_id) == self.native_result =>
            {
                self.enum_instances[id as usize].args.clone()
            }
            _ => {
                if !result.ty.is_unknown() {
                    let name = self.name(result.ty);
                    self.error(
                        codes::ASSERTION,
                        rewrite.call,
                        format!("`{name}` is not a `Result`"),
                        "this assertion reads `Ok` or `Error`",
                        None,
                    );
                }
                return;
            }
        };
        let carried = rewrite.fresh();
        let carried_operand = Operand {
            expr: rewrite.use_of(&carried),
            ty: arguments[usize::from(want_ok)],
            literal: None,
        };
        let shown = self.shown(rewrite, &carried_operand);
        let expected = rewrite.text(if want_ok { "Ok" } else { "Error" });
        let unexpected = rewrite.fail(
            vec![
                InterpolatedPart::Literal(if want_ok {
                    ": expected Ok, actual Error: ".into()
                } else {
                    ": expected Error, actual Ok: ".into()
                }),
                InterpolatedPart::Expr(shown.clone()),
            ],
            shown,
            expected,
        );
        let mut matched = Vec::new();
        let wanted_binding = match &value {
            Some(value) => {
                let bound = rewrite.fresh();
                let held = Operand {
                    expr: rewrite.use_of(&bound),
                    ty: arguments[0],
                    literal: None,
                };
                let Some(equal) = self.comparison(rewrite, &held, value) else {
                    return;
                };
                let unequal = rewrite.not(equal);
                let shown_actual = self.shown(rewrite, &held);
                let shown_expected = self.shown(rewrite, value);
                let failure = rewrite.fail(
                    vec![
                        InterpolatedPart::Literal(": expected Ok ".into()),
                        InterpolatedPart::Expr(shown_expected.clone()),
                        InterpolatedPart::Literal(", actual Ok ".into()),
                        InterpolatedPart::Expr(shown_actual.clone()),
                    ],
                    shown_actual,
                    shown_expected,
                );
                matched.push(rewrite.when(unequal, vec![failure]));
                Pattern::Binding(bound)
            }
            None => Pattern::Wildcard(rewrite.span()),
        };
        let unwanted_binding = Pattern::Binding(carried);
        let (ok_binding, error_binding, ok_body, error_body) = if want_ok {
            (wanted_binding, unwanted_binding, matched, vec![unexpected])
        } else {
            (unwanted_binding, wanted_binding, vec![unexpected], matched)
        };
        let arms = [
            ("Ok", ok_binding, ok_body),
            ("Error", error_binding, error_body),
        ]
        .into_iter()
        .map(|(variant, binding, body)| {
            let pattern = Pattern::Variant(VariantPattern {
                enum_name: rewrite.name("Result"),
                variant: rewrite.name(variant),
                bindings: vec![binding],
                span: rewrite.span(),
            });
            MatchArm {
                pattern,
                body: ArmBody::Block(rewrite.block(body)),
                span: rewrite.span(),
            }
        })
        .collect();
        let inspect = Expr::Match(MatchExpr {
            scrutinee: Box::new(result.expr.clone()),
            with_binding: None,
            arms,
            acquisitions: Vec::new(),
            body: None,
            error: None,
            span: rewrite.span(),
        });
        let statement = rewrite.statement(inspect);
        self.check_rewritten(rewrite, statement);
    }

    /// The statements a body passed to `throws` or `all` runs. A lambda
    /// written in place runs where it is written, so that what it throws is
    /// visible to the `catch` around it.
    fn body_statements(&mut self, rewrite: &mut Rewrite, body: &Expr) -> Vec<Stmt> {
        if let Expr::Lambda(lambda) = body
            && lambda.params.is_empty()
        {
            let source = self.sources.file(lambda.span.file).slice(lambda.span);
            if !returns_early(source) {
                return match &*lambda.body {
                    LambdaBody::Expr(expr) => vec![rewrite.statement(expr.clone())],
                    LambdaBody::Block(block) => vec![Stmt::Block(block.clone())],
                };
            }
        }
        let name = rewrite.fresh();
        let declare = rewrite.declare(Mutability::Immutable, &name, None, body.clone());
        self.check_rewritten(rewrite, declare);
        let callee = rewrite.use_of(&name);
        let call = rewrite.call(callee, Vec::new());
        vec![rewrite.statement(call)]
    }

    fn throwing(
        &mut self,
        rewrite: &mut Rewrite,
        thrown: &TypeRef,
        body: &Expr,
        code: Option<&Expr>,
        message: Option<&Expr>,
    ) {
        let code = code.map(|code| self.evaluate(rewrite, code, None));
        let message = message.map(|message| self.evaluate(rewrite, message, None));
        let caught = rewrite.fresh();
        let no = rewrite.boolean(false);
        let declare = rewrite.declare(Mutability::Mutable, &caught, None, no);
        self.check_rewritten(rewrite, declare);

        let error = rewrite.fresh();
        let yes = rewrite.boolean(true);
        let mut handler = vec![rewrite.assign(&caught, yes)];
        for (property, wanted) in [("code", code), ("message", message)] {
            let Some(wanted) = wanted else {
                continue;
            };
            let receiver = rewrite.use_of(&error);
            let actual = rewrite.method(receiver, property);
            let differs = rewrite.binary(BinaryOp::NotEq, actual.clone(), wanted.expr.clone());
            let shown_actual = rewrite.interpolated(vec![InterpolatedPart::Expr(actual)]);
            let shown_expected = self.shown(rewrite, &wanted);
            let failure = rewrite.fail(
                vec![
                    InterpolatedPart::Literal(format!(": expected {property} ")),
                    InterpolatedPart::Expr(shown_expected.clone()),
                    InterpolatedPart::Literal(", actual ".into()),
                    InterpolatedPart::Expr(shown_actual.clone()),
                ],
                shown_actual,
                shown_expected,
            );
            handler.push(rewrite.when(differs, vec![failure]));
        }
        let statements = self.body_statements(rewrite, body);
        let clause = rewrite.catch(thrown.clone(), error, handler);
        let attempt = rewrite.attempt(statements, vec![clause]);
        self.check_rewritten(rewrite, attempt);

        let failure = rewrite.fail_because(&format!("expected `{}` to be thrown", thrown.name));
        let was_caught = rewrite.use_of(&caught);
        let missing = rewrite.not(was_caught);
        let check = rewrite.when(missing, vec![failure]);
        self.check_rewritten(rewrite, check);
    }

    fn all(&mut self, rewrite: &mut Rewrite, checks: &Expr) {
        let messages = rewrite.fresh();
        let empty = rewrite.text("");
        let declare = rewrite.declare(Mutability::Mutable, &messages, None, empty);
        self.check_rewritten(rewrite, declare);
        let failures = rewrite.fresh();
        let zero = rewrite.int(0);
        let declare = rewrite.declare(Mutability::Mutable, &failures, None, zero);
        self.check_rewritten(rewrite, declare);

        let collect = |rewrite: &mut Rewrite, statements: Vec<Stmt>| {
            let caught = rewrite.fresh();
            let receiver = rewrite.use_of(&caught);
            let message = rewrite.method(receiver, "message");
            let so_far = rewrite.use_of(&messages);
            let joined = rewrite.interpolated(vec![
                InterpolatedPart::Expr(so_far),
                InterpolatedPart::Literal("\n  ".into()),
                InterpolatedPart::Expr(message),
            ]);
            let append = rewrite.assign(&messages, joined);
            let current = rewrite.use_of(&failures);
            let one = rewrite.int(1);
            let next = rewrite.binary(BinaryOp::Add, current, one);
            let count = rewrite.assign(&failures, next);
            let ty = TypeRef::new(rewrite.error.clone(), rewrite.span());
            let clause = rewrite.catch(ty, caught, vec![append, count]);
            rewrite.attempt(statements, vec![clause])
        };
        match checks {
            Expr::Collection(list)
                if list
                    .elements
                    .iter()
                    .all(|element| matches!(element, CollectionElement::Scalar(_))) =>
            {
                for element in &list.elements {
                    let CollectionElement::Scalar(check) = element else {
                        continue;
                    };
                    let statements = self.body_statements(rewrite, check);
                    let attempt = collect(rewrite, statements);
                    self.check_rewritten(rewrite, attempt);
                }
            }
            _ => {
                let collection = self.evaluate(rewrite, checks, None);
                let element = rewrite.fresh();
                let callee = rewrite.use_of(&element);
                let call = rewrite.call(callee, Vec::new());
                let call = rewrite.statement(call);
                let attempt = collect(rewrite, vec![call]);
                let body = rewrite.block(vec![attempt]);
                let each = Stmt::ForIn(ForInStmt {
                    binding: element,
                    iterable: collection.expr,
                    body,
                    span: rewrite.span(),
                });
                self.check_rewritten(rewrite, each);
            }
        }
        let total = rewrite.use_of(&failures);
        let zero = rewrite.int(0);
        let any = rewrite.binary(BinaryOp::NotEq, total, zero);
        let total = rewrite.use_of(&failures);
        let listed = rewrite.use_of(&messages);
        let actual = rewrite.text("");
        let expected = rewrite.text("");
        let failure = rewrite.fail(
            vec![
                InterpolatedPart::Literal(": ".into()),
                InterpolatedPart::Expr(total),
                InterpolatedPart::Literal(" of its checks failed".into()),
                InterpolatedPart::Expr(listed),
                InterpolatedPart::Literal("\n ".into()),
            ],
            actual,
            expected,
        );
        let check = rewrite.when(any, vec![failure]);
        self.check_rewritten(rewrite, check);
    }
}

/// The arguments of one assertion, split by how they were written.
struct Arguments<'a> {
    positional: Vec<&'a Expr>,
    named: Vec<(&'a str, &'a Expr)>,
}

impl<'a> Arguments<'a> {
    fn of(args: &'a [Arg]) -> Self {
        let mut positional = Vec::new();
        let mut named = Vec::new();
        for arg in args {
            match &arg.name {
                Some(name) => named.push((name.name.as_str(), &arg.value)),
                None => positional.push(&arg.value),
            }
        }
        Self { positional, named }
    }

    fn get(&self, name: &str) -> Option<&'a Expr> {
        self.named
            .iter()
            .find(|(given, _)| *given == name)
            .map(|(_, value)| *value)
    }
}

/// What one assertion accepts: how many positional arguments, whether it takes
/// a type argument, and which named ones.
struct Shape {
    positional: std::ops::RangeInclusive<usize>,
    type_argument: bool,
    named: &'static [&'static str],
}

fn shape(assertion: &str) -> Option<Shape> {
    let (positional, type_argument, named): (_, _, &[&str]) = match assertion {
        "equal" | "not_equal" | "identical" | "not_identical" | "contains" | "length"
        | "sequence_equal" => (2..=2, false, &[]),
        "approx" => (2..=2, false, &["tolerance"]),
        "is_true" | "is_false" | "is_null" | "is_not_null" | "empty" | "is_ok" | "is_error"
        | "all" => (1..=1, false, &[]),
        "throws" => (1..=1, true, &["code", "message"]),
        _ => return None,
    };
    Some(Shape {
        positional,
        type_argument,
        named,
    })
}

/// The assertion an `expect` matcher stands for, and the number of arguments
/// the matcher takes besides the subject.
fn matcher(name: &str) -> Option<(&'static str, std::ops::RangeInclusive<usize>)> {
    Some(match name {
        "to_equal" => ("equal", 1..=1),
        "to_not_equal" => ("not_equal", 1..=1),
        "to_be_true" => ("is_true", 0..=0),
        "to_be_false" => ("is_false", 0..=0),
        "to_be_null" => ("is_null", 0..=0),
        "to_not_be_null" => ("is_not_null", 0..=0),
        "to_contain" => ("contains", 1..=1),
        "to_be_empty" => ("empty", 0..=0),
        "to_have_length" => ("length", 1..=1),
        "to_be_ok" => ("is_ok", 0..=1),
        "to_be_error" => ("is_error", 0..=0),
        "to_throw" => ("throws", 0..=0),
        _ => return None,
    })
}

impl Checker<'_> {
    fn is_testing_assert(&mut self, base: &Ident) -> bool {
        if self.scopes.lookup(&base.name).is_some() {
            return false;
        }
        let Some(id) = self.static_class_id(&base.name, base.span) else {
            return false;
        };
        let class = &self.classes[id as usize];
        self.is_declared_by(&class.name, class.span, "std.testing", "assert")
    }

    /// Hands the value's text to the runner, which compares it with the stored
    /// one and fails the case there.
    fn snapshot(&mut self, rewrite: &mut Rewrite, subject: &Expr) {
        let value = self.evaluate(rewrite, subject, None);
        let ty = value.ty.without_null();
        if value.literal.is_none() && !ty.is_unknown() && !self.has_scalar_text(ty) {
            let name = self.name(value.ty);
            self.error(
                codes::ASSERTION,
                rewrite.call,
                format!("`{name}` has no text to store in a snapshot"),
                "a snapshot holds the text a value prints as",
                None,
            );
            return;
        }
        self.uses_test_runner = true;
        let text = rewrite.fresh();
        let rendered = rewrite.interpolated(vec![InterpolatedPart::Expr(value.expr)]);
        let declare = rewrite.declare(Mutability::Immutable, &text, Some("String"), rendered);
        self.check_rewritten(rewrite, declare);
        let value = rewrite.use_of(&text);
        let location = rewrite.location.clone();
        let location = rewrite.text(location);
        let compare = rewrite.call_named(SNAPSHOT, vec![value, location]);
        let zero = rewrite.int(0);
        let unheard = rewrite.binary(BinaryOp::Eq, compare, zero);
        let failure = rewrite.fail_because("snapshots are compared by `zirk test`");
        let check = rewrite.when(unheard, vec![failure]);
        self.check_rewritten(rewrite, check);
    }

    fn is_bench(&mut self, base: &Ident) -> bool {
        let Some(binding) = self.scopes.lookup(&base.name) else {
            return false;
        };
        let Base::Class(id) = binding.ty.base else {
            return false;
        };
        let class = &self.classes[id as usize];
        self.is_declared_by(&class.name, class.span, "std.testing", "Bench")
    }

    /// `bench.measure(body)` calls `body` in batches the runtime sizes and
    /// times. The closure is read from a variable after a runtime call, so
    /// every call is made and computes what `body` returns.
    fn rewrite_measure(&mut self, expr: &CallExpr, body: &Expr) {
        let mut rewrite = Rewrite {
            call: expr.span,
            title: String::new(),
            location: String::new(),
            error: String::new(),
            synth: self.synth_at(expr.span.file),
            statements: Vec::new(),
            pending: Vec::new(),
            described: 0,
        };
        self.uses_test_runner = true;
        self.scopes.push();
        let measured = rewrite.fresh();
        let declare = rewrite.declare(Mutability::Mutable, &measured, None, body.clone());
        self.check_rewritten(&mut rewrite, declare);
        let size = rewrite.fresh();
        let first = rewrite.call_named(BENCH_BATCH, Vec::new());
        let declare = rewrite.declare(Mutability::Mutable, &size, None, first);
        self.check_rewritten(&mut rewrite, declare);

        let index = rewrite.fresh();
        let zero = rewrite.int(0);
        let declare_index = rewrite.declare(Mutability::Mutable, &index, Some("Int64"), zero);
        let current = rewrite.use_of(&index);
        let limit = rewrite.use_of(&size);
        let done = rewrite.binary(BinaryOp::GtEq, current, limit);
        let stop = rewrite.break_when(done);
        let callee = rewrite.use_of(&measured);
        let call = rewrite.call(callee, Vec::new());
        let call = rewrite.call_named(KEEP, vec![call]);
        let call = rewrite.statement(call);
        let current = rewrite.use_of(&index);
        let one = rewrite.int(1);
        let next = rewrite.binary(BinaryOp::Add, current, one);
        let step = rewrite.assign(&index, next);
        let batch = rewrite.forever(vec![stop, call, step]);

        let current = rewrite.use_of(&size);
        let zero = rewrite.int(0);
        let finished = rewrite.binary(BinaryOp::Eq, current, zero);
        let stop = rewrite.break_when(finished);
        let again = rewrite.call_named(BENCH_BATCH, Vec::new());
        let again = rewrite.assign(&size, again);
        let measure = rewrite.forever(vec![stop, declare_index, batch, again]);
        self.check_rewritten(&mut rewrite, measure);
        self.scopes.pop();
        let statements = std::mem::take(&mut rewrite.statements);
        let block = rewrite.block(statements);
        self.testing_calls.insert(expr.span, block);
    }

    fn is_testing_expect(&mut self, callee: &Expr) -> bool {
        let Expr::Path(name) = callee else {
            return false;
        };
        if self.scopes.lookup(&name.name).is_some() {
            return false;
        }
        let resolved = self.resolved_name(&name.name, name.span);
        self.functions.get(&resolved).is_some_and(|signature| {
            self.is_declared_by(&signature.name, signature.span, "std.testing", "expect")
        })
    }

    /// Checks `assert.x(...)` and `expect(subject).to_x(...)`; `None` for any
    /// other call.
    pub(super) fn check_testing_call(&mut self, expr: &CallExpr) -> Option<Type> {
        if let Expr::Path(callee) = &*expr.callee
            && [INIT, NEXT, EVENT, RETURNED, SNAPSHOT, BENCH_BATCH, KEEP]
                .contains(&callee.name.as_str())
        {
            return Some(self.check_test_intrinsic(expr, &callee.name));
        }
        if self.is_testing_expect(&expr.callee) {
            self.error(
                codes::ASSERTION,
                expr.span,
                "`expect` does nothing by itself",
                "a matcher such as `.to_equal(value)` says what is expected",
                None,
            );
            for arg in &expr.args {
                self.check_expr(&arg.value);
            }
            return Some(Type::VOID);
        }
        let Expr::Field(field) = &*expr.callee else {
            return None;
        };
        let name = field.name.name.as_str();
        match &*field.object {
            Expr::Path(base) if name == "measure" && self.is_bench(base) => {
                let args = Arguments::of(&expr.args);
                if args.positional.len() == 1 && args.named.is_empty() {
                    self.rewrite_measure(expr, args.positional[0]);
                } else {
                    self.error(
                        codes::ASSERTION,
                        expr.span,
                        "`measure` takes the one closure it times",
                        "write `bench.measure((): Int32 => work(input))`",
                        None,
                    );
                }
                Some(Type::VOID)
            }
            Expr::Path(base) if self.is_testing_assert(base) => {
                let Some(expected) = shape(name) else {
                    self.error(
                        codes::ASSERTION,
                        field.name.span,
                        format!("`assert` has no assertion `{name}`"),
                        "see `std.testing` for the assertions",
                        None,
                    );
                    for arg in &expr.args {
                        self.check_expr(&arg.value);
                    }
                    return Some(Type::VOID);
                };
                let args = Arguments::of(&expr.args);
                let title = format!("assert.{name}");
                if self.accepts_arguments(expr, &title, &expected, &args) {
                    self.rewrite_assertion(expr, title, name, args);
                }
                Some(Type::VOID)
            }
            Expr::Call(subject) if self.is_testing_expect(&subject.callee) => {
                let title = format!("expect(...).{name}");
                if name == "to_match_snapshot" {
                    let subject_args = Arguments::of(&subject.args);
                    if subject_args.positional.len() == 1 && expr.args.is_empty() {
                        let title = format!("expect(...).{name}");
                        let args = Arguments {
                            positional: subject_args.positional,
                            named: Vec::new(),
                        };
                        self.rewrite_assertion(expr, title, "snapshot", args);
                    } else {
                        self.error(
                            codes::ASSERTION,
                            expr.span,
                            "`to_match_snapshot` compares the one value of `expect`",
                            "write `expect(value).to_match_snapshot()`",
                            None,
                        );
                    }
                    return Some(Type::VOID);
                }
                let Some((assertion, count)) = matcher(name) else {
                    self.error(
                        codes::ASSERTION,
                        field.name.span,
                        format!("`expect` has no matcher `{name}`"),
                        "see `std.testing` for the matchers",
                        None,
                    );
                    return Some(Type::VOID);
                };
                let mut args = Arguments::of(&expr.args);
                let mut expected = shape(assertion).expect("every matcher names an assertion");
                expected.positional = count;
                let accepted = self.accepts_arguments(expr, &title, &expected, &args);
                let subject_args = Arguments::of(&subject.args);
                if subject_args.positional.len() != 1 || !subject_args.named.is_empty() {
                    self.error(
                        codes::ASSERTION,
                        subject.span,
                        "`expect` takes the one value it is about",
                        "write `expect(value).to_equal(expected)`",
                        None,
                    );
                } else if accepted {
                    args.positional.insert(0, subject_args.positional[0]);
                    self.rewrite_assertion(expr, title, assertion, args);
                }
                Some(Type::VOID)
            }
            _ => None,
        }
    }

    fn accepts_arguments(
        &mut self,
        expr: &CallExpr,
        title: &str,
        expected: &Shape,
        args: &Arguments<'_>,
    ) -> bool {
        let problem = if expr.args.iter().any(|arg| arg.is_spread) {
            Some("its arguments cannot be spread".to_string())
        } else if !expected.positional.contains(&args.positional.len()) {
            Some(format!(
                "it takes {} positional argument(s)",
                expected.positional.end()
            ))
        } else if let Some((unknown, _)) = args
            .named
            .iter()
            .find(|(name, _)| !expected.named.contains(name))
        {
            Some(format!("it has no argument `{unknown}`"))
        } else if title.ends_with("approx") && args.get("tolerance").is_none() {
            Some("`tolerance:` must be given; there is no default".to_string())
        } else if expected.type_argument != (expr.type_args.len() == 1) || expr.type_args.len() > 1
        {
            Some(if expected.type_argument {
                "name what is thrown, as in `<ParseError>`".to_string()
            } else {
                "it takes no type argument".to_string()
            })
        } else {
            None
        };
        let Some(problem) = problem else {
            return true;
        };
        self.error(
            codes::ASSERTION,
            expr.span,
            format!("`{title}` is not called this way"),
            problem,
            None,
        );
        for arg in &expr.args {
            self.check_expr(&arg.value);
        }
        false
    }

    fn rewrite_assertion(
        &mut self,
        expr: &CallExpr,
        title: String,
        assertion: &str,
        args: Arguments<'_>,
    ) {
        let Some(error) = self
            .classes
            .iter()
            .find(|class| {
                self.is_declared_by(&class.name, class.span, "std.testing", "AssertionError")
            })
            .map(|class| class.name.clone())
        else {
            return;
        };
        // The rewrite names the failure in the user's file, which may not
        // import it.
        let file = expr.span.file;
        let imports = self.imported.entry(file).or_default();
        let added = !imports.contains_key(&error);
        if added {
            imports.insert(error.clone(), error.clone());
        }
        let location = self.sources.location(expr.span);
        let mut rewrite = Rewrite {
            call: expr.span,
            title,
            location: format!("{}:{}:{}", location.file, location.line, location.column),
            error: error.clone(),
            synth: self.synth_at(expr.span.file),
            statements: Vec::new(),
            pending: Vec::new(),
            described: 0,
        };
        self.scopes.push();
        let values = &args.positional;
        match assertion {
            "equal" => self.compare(&mut rewrite, values[0], values[1], true),
            "not_equal" => self.compare(&mut rewrite, values[0], values[1], false),
            "identical" => self.identity(&mut rewrite, values[0], values[1], true),
            "not_identical" => self.identity(&mut rewrite, values[0], values[1], false),
            "is_true" => self.truth(&mut rewrite, values[0], true),
            "is_false" => self.truth(&mut rewrite, values[0], false),
            "is_null" => self.nullability(&mut rewrite, values[0], true),
            "is_not_null" => self.nullability(&mut rewrite, values[0], false),
            "empty" => self.length(&mut rewrite, values[0], None),
            "length" => self.length(&mut rewrite, values[0], Some(values[1])),
            "contains" => self.contains(&mut rewrite, values[0], values[1]),
            "sequence_equal" => self.sequence_equal(&mut rewrite, values[0], values[1]),
            "approx" => {
                let tolerance = args.get("tolerance").expect("checked above");
                self.approximately(&mut rewrite, values[0], values[1], tolerance);
            }
            "is_ok" => self.outcome(&mut rewrite, values[0], true, values.get(1).copied()),
            "is_error" => self.outcome(&mut rewrite, values[0], false, None),
            "throws" => self.throwing(
                &mut rewrite,
                &expr.type_args[0],
                values[0],
                args.get("code"),
                args.get("message"),
            ),
            "all" => self.all(&mut rewrite, values[0]),
            "snapshot" => self.snapshot(&mut rewrite, values[0]),
            other => unreachable!("`{other}` has a shape and no rewrite"),
        }
        self.scopes.pop();
        if added {
            self.imported.entry(file).or_default().remove(&error);
        }
        let span = expr.span;
        let block = Block {
            statements: rewrite.statements,
            span,
        };
        self.testing_calls.insert(span, block);
    }
}
