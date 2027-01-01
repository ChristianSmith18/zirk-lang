//! Grammar tests.
//!
//! `ZIRK_SPEC_FINAL.md` section 8 requires one valid and one invalid case per
//! rule. Tests are grouped by rule so that correspondence stays verifiable.

use zirk_ast::*;
use zirk_diagnostics::{DiagnosticSink, RenderStyle, SourceFile, SourceMap};
use zirk_lexer::tokenize;
use zirk_parser::{codes, parse};

#[test]
fn file_scope_statements_keep_their_source_order() {
    let parsed = program("mut count = 1;\ncount = count + 1;\nreport(count);");
    assert_eq!(parsed.body.len(), 3);
    assert!(matches!(parsed.body[0], Stmt::Let(_)));
    assert!(matches!(parsed.body[1], Stmt::Assign(_)));
    assert!(matches!(parsed.body[2], Stmt::Expr(_)));
}

#[test]
fn static_imports_must_precede_file_scope_statements() {
    let output = errors("mut count = 1;\nimport { increment } from \"./counter\";");
    assert!(output.contains("static imports must precede file-scope statements"));
}

#[test]
fn return_is_rejected_at_file_scope() {
    let output = errors("return;");
    assert!(output.contains("not allowed at file scope"));
}

#[test]
fn const_fn_modifier_is_parsed_only_in_function_declaration_position() {
    let parsed = program(
        "const fn increment(value: Int32): Int32 { return value + 1; } fn ordinary(): Int32 { return 1; } fn main(): Void { }",
    );
    assert!(parsed.functions[0].is_const);
    assert!(!parsed.functions[1].is_const);
    assert!(!parsed.functions[2].is_const);
}

#[test]
fn full_type_expressions_are_preserved_in_casts_catches_and_type_defaults() {
    let parsed = program(
        "fn cast(value: Dynamic): Void { mut narrowed = <A | B>value; }\n\
         fn catch_error(): Void { try { } catch A | B(error) { } }\n\
         fn generic<T = A | B>(value: T): Void { }\n\
         fn main(): Void { }",
    );
    let Stmt::Let(let_stmt) = &parsed.functions[0].body.statements[0] else {
        panic!("local declaration expected");
    };
    let Expr::Cast(cast) = let_stmt.init.as_ref().expect("cast initializer") else {
        panic!("prefix cast expected");
    };
    assert!(matches!(
        cast.target.expression.as_deref(),
        Some(TypeExpr::Union { members, .. }) if members.len() == 2
    ));

    let Stmt::Try(try_stmt) = &parsed.functions[1].body.statements[0] else {
        panic!("try statement expected");
    };
    assert!(matches!(
        try_stmt.catches[0].ty.expression.as_deref(),
        Some(TypeExpr::Union { members, .. }) if members.len() == 2
    ));
    assert_eq!(
        parsed.functions[2].type_params[0]
            .default
            .as_ref()
            .unwrap()
            .union_with
            .len(),
        1
    );
}

#[test]
fn nested_types_parse_in_generic_callable_field_alias_constraint_and_throws_positions() {
    let parsed = program(
        "type Alias = A | B;\n\
         class Holder { value: Box<A | B>; }\n\
         fn apply<T from (A | B) = C | D>(callback: Fn(A | B) => C | D): A | B throws C | D { }\n\
         fn main(): Void { }",
    );
    assert!(matches!(
        parsed.type_aliases[0].target.expression.as_deref(),
        Some(TypeExpr::Union { members, .. }) if members.len() == 2
    ));
    assert!(matches!(
        parsed.classes[0].fields[0].ty.arguments[0].expression.as_deref(),
        Some(TypeExpr::Union { members, .. }) if members.len() == 2
    ));
    let function = &parsed.functions[0];
    assert_eq!(function.type_params[0].constraints.len(), 1);
    assert!(function.type_params[0].constraints[0].grouped);
    assert!(
        function.type_params[0]
            .default
            .as_ref()
            .unwrap()
            .expression
            .is_some()
    );
    let callable = function.params[0].ty.function.as_ref().unwrap();
    assert!(callable.params[0].ty.expression.is_some());
    assert!(callable.returns.expression.is_some());
    assert!(function.return_type.as_ref().unwrap().expression.is_some());
    assert!(function.throws.as_ref().unwrap().expression.is_some());
}

#[test]
fn generic_type_alias_preserves_parameters_constraints_defaults_and_nested_target() {
    let parsed = program(
        "type Maybe<T from (A | B), U = String> = T | Box<U>;\n\
         fn main(): Void { }",
    );
    let alias = &parsed.type_aliases[0];
    assert_eq!(alias.type_params.len(), 2);
    assert_eq!(alias.type_params[0].name.name, "T");
    assert_eq!(alias.type_params[0].constraints.len(), 1);
    assert!(alias.type_params[0].constraints[0].grouped);
    assert_eq!(alias.type_params[1].name.name, "U");
    assert_eq!(
        alias.type_params[1].default.as_ref().unwrap().name,
        "String"
    );
    assert!(matches!(
        alias.target.expression.as_deref(),
        Some(TypeExpr::Union { members, .. }) if members.len() == 2
    ));
}

#[test]
fn open_template_type_keeps_fixed_segments_interpolation_identity_and_spans() {
    let source = "fn subscribe(event: \"before-{K}Changed\"): Void { }\nfn main(): Void { }";
    let parsed = program(source);
    let template = parsed.functions[0].params[0]
        .ty
        .template
        .as_deref()
        .expect("interpolated type syntax should retain structured template segments");
    assert_eq!(template.parts.len(), 3);
    assert!(matches!(
        &template.parts[0],
        TemplateTypePart::Literal { text, span }
            if text == "before-" && *span == parsed.functions[0].params[0].ty.span
    ));
    let TemplateTypePart::Interpolation { ty, span } = &template.parts[1] else {
        panic!("the middle template part should retain the type interpolation");
    };
    assert_eq!(ty.name, "K");
    assert_eq!(*span, ty.span);
    assert_eq!(&source[span.start as usize..span.end as usize], "K");
    assert!(matches!(
        &template.parts[2],
        TemplateTypePart::Literal { text, .. } if text == "Changed"
    ));
}

/// Parses expecting no errors.
fn program(source_text: &str) -> Program {
    let source = SourceFile::new("test.zrk", source_text);
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    let parsed = parse(&source, &tokens, &mut sink);

    assert!(
        !sink.has_errors(),
        "no errors were expected:\n{}",
        sink.render(RenderStyle::Human)
    );
    parsed
}

/// Parses expecting an error, returning the rendered diagnostics.
fn errors(source_text: &str) -> String {
    let source = SourceFile::new("test.zrk", source_text);
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    parse(&source, &tokens, &mut sink);

    assert!(sink.has_errors(), "an error was expected and none occurred");
    sink.render(RenderStyle::Human)
}

/// Parses and returns every rendered diagnostic, asserting none is an error
/// (so a warning-only case still passes).
fn warnings(source_text: &str) -> String {
    let source = SourceFile::new("test.zrk", source_text);
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    parse(&source, &tokens, &mut sink);

    assert!(
        !sink.has_errors(),
        "no error was expected:\n{}",
        sink.render(RenderStyle::Human)
    );
    sink.render(RenderStyle::Human)
}

/// Parses the body of `main`, for statement-focused tests.
fn statements(body: &str) -> Vec<Stmt> {
    let p = program(&format!("fn main(): Void {{ {body} }}"));
    p.functions.into_iter().next().unwrap().body.statements
}

/// Parses an expression and returns it.
fn expression(expr: &str) -> Expr {
    match statements(&format!("mut x = {expr};")).remove(0) {
        Stmt::Let(l) => l.init.expect("the declaration must have an initializer"),
        other => panic!("expected a declaration, got {other:?}"),
    }
}

/// Debug rendering of statements with every `Span { ... }` removed.
///
/// Lets two trees built from sources of different length be compared for
/// shape, which is what "the same tree" means when the only difference in the
/// source is punctuation that carries no meaning.
fn without_spans(statements: &[Stmt]) -> String {
    let rendered = format!("{statements:?}");
    let mut out = String::with_capacity(rendered.len());
    let mut rest = rendered.as_str();

    while let Some(at) = rest.find("Span {") {
        out.push_str(&rest[..at]);
        // Skip to the matching brace. Spans contain no nested braces of their
        // own, so the first `}` closes it.
        let after = &rest[at..];
        let close = after.find('}').expect("a span is closed");
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Textual rendering of an expression with explicit parentheses.
///
/// Makes the shape of the tree verifiable without depending on its internal
/// structure: a precedence test reads `(1 + (2 * 3))` at a glance.
fn shape(e: &Expr) -> String {
    match e {
        Expr::Int(i) => i.value.to_string(),
        Expr::Duration(d) => format!("{}ns", d.nanos),
        Expr::Float(f) => match &f.width {
            Some(width) => format!("{}{width}", f.text),
            None => f.text.clone(),
        },
        Expr::Str(s) => format!("{:?}", s.value),
        Expr::Char(c) => format!("'{}'", c.value),
        Expr::Bool(b) => b.value.to_string(),
        Expr::Path(i) => i.name.clone(),
        Expr::Unary(u) => format!("({}{})", u.op.as_str(), shape(&u.operand)),
        Expr::Binary(b) => format!("({} {} {})", shape(&b.left), b.op.as_str(), shape(&b.right)),
        Expr::Null(_) => "null".to_string(),
        Expr::Call(c) => {
            let args: Vec<_> = c
                .args
                .iter()
                .map(|a| {
                    let prefix = if a.is_spread { "..." } else { "" };
                    match &a.name {
                        Some(name) => format!("{}{}: {}", prefix, name.name, shape(&a.value)),
                        None => format!("{}{}", prefix, shape(&a.value)),
                    }
                })
                .collect();
            format!("{}({})", shape(&c.callee), args.join(", "))
        }
        Expr::Range(r) => {
            let operand = |e: &Expr, braced: bool| {
                if braced {
                    format!("{{{}}}", shape(e))
                } else {
                    shape(e)
                }
            };
            let mut out = format!(
                "({}{}{}",
                operand(&r.start, r.start_braced),
                if r.inclusive { "..=" } else { ".." },
                operand(&r.end, r.end_braced),
            );
            if let Some(step) = &r.step {
                out.push_str(&format!(":{}", operand(step, r.step_braced)));
            }
            out.push(')');
            out
        }
        Expr::If(i) => format!("if({})", shape(&i.condition)),
        Expr::Ternary(t) => format!(
            "({} ? {} : {})",
            shape(&t.condition),
            shape(&t.when_true),
            shape(&t.when_false)
        ),
        Expr::Increment(i) => match i.fix {
            IncrementFix::Prefix => format!("({}{})", i.op.as_str(), i.target.name()),
            IncrementFix::Postfix => format!("({}{})", i.target.name(), i.op.as_str()),
        },
        Expr::This(_) => "this".to_string(),
        Expr::Super(_) => "super".to_string(),
        Expr::Field(f) => format!(
            "{}{}{}",
            shape(&f.object),
            if f.safe { "?." } else { "." },
            f.name.name
        ),
        Expr::Index(i) => format!("{}[{}]", shape(&i.receiver), shape(&i.index)),
        Expr::Match(m) => format!("match({}, {} arms)", shape(&m.scrutinee), m.arms.len()),
        Expr::Lambda(l) => format!("lambda/{}", l.params.len()),
        Expr::Variant(v) => format!("{}.{}", v.enum_name.name, v.variant.name),
        Expr::Println(p) => format!(
            "{}({})",
            if p.newline { "println" } else { "print" },
            p.args.iter().map(shape).collect::<Vec<_>>().join(", ")
        ),
        Expr::Cast(c) => format!("({} as {})", shape(&c.expr), c.target.name),
        Expr::Satisfies(s) => format!("({} satisfies {})", shape(&s.expr), s.target.name),
        Expr::Interpolated(s) => {
            let parts: Vec<_> = s
                .parts
                .iter()
                .map(|p| match p {
                    InterpolatedPart::Literal(text) => format!("{text:?}"),
                    InterpolatedPart::Expr(e) => shape(e),
                })
                .collect();
            format!("interp({})", parts.join(", "))
        }
        Expr::Unsafe(u) => format!("unsafe({} stmts)", u.body.statements.len()),
        Expr::Commit(c) => format!("commit({} stmts)", c.body.statements.len()),
        Expr::Parallel(p) => format!("parallel({} stmts)", p.body.statements.len()),
        Expr::Transfer(t) => format!("transfer({})", shape(&t.expr)),
        Expr::Tuple(t) => format!(
            "({})",
            t.elements.iter().map(shape).collect::<Vec<_>>().join(", ")
        ),
        Expr::Collection(c) => {
            let parts: Vec<_> = c
                .elements
                .iter()
                .map(|e| match e {
                    CollectionElement::Scalar(expr) => shape(expr),
                    CollectionElement::Spread(s) => format!("...{}", shape(&s.expr)),
                })
                .collect();
            format!("[{}]", parts.join(", "))
        }
        Expr::Object(r) => {
            let parts: Vec<_> = r
                .elements
                .iter()
                .map(|e| match e {
                    ObjectLiteralElement::Field(f) => format!(
                        "{}: {}",
                        f.dynamic_key
                            .as_ref()
                            .map(|key| format!("\"{{{}}}\"", shape(key)))
                            .unwrap_or_else(|| f.name.name.clone()),
                        shape(&f.value)
                    ),
                    ObjectLiteralElement::Spread(s) => format!("...{}", shape(&s.expr)),
                })
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        Expr::Slice(s) => {
            let part = |p: &Option<Box<Expr>>| {
                p.as_ref()
                    .map(|e| shape(e))
                    .unwrap_or_else(|| "_".to_string())
            };
            format!(
                "{}[{}:{}:{}]",
                shape(&s.receiver),
                part(&s.start),
                part(&s.end),
                part(&s.step)
            )
        }
        Expr::Regex(r) => format!("re'{:?}'", r.pattern),
        Expr::Spawn(s) => match &s.body {
            SpawnBody::Expr(expr) => format!("spawn {}", shape(expr)),
            SpawnBody::Block(block) => format!("spawn({} stmts)", block.statements.len()),
        },
    }
}

// --- Function declarations -----------------------------------------------

#[test]
fn valid_function_without_parameters() {
    let p = program("fn main(): Void { }");
    let f = &p.functions[0];

    assert_eq!(f.name.name, "main");
    assert!(f.params.is_empty());
    assert_eq!(f.return_type.as_ref().unwrap().name, "Void");
}

#[test]
fn valid_function_with_parameters() {
    let p = program("fn add(a: Int32, b: Int32): Int32 { return a + b; }");
    let f = &p.functions[0];

    assert_eq!(f.params.len(), 2);
    assert_eq!(f.params[0].name.name, "a");
    assert_eq!(f.params[0].ty.name, "Int32");
    assert_eq!(f.return_type.as_ref().unwrap().name, "Int32");
}

#[test]
fn valid_several_functions_in_one_file() {
    let p = program("fn a(): Void { } fn b(): Void { }");
    assert_eq!(p.functions.len(), 2);
}

#[test]
fn valid_function_without_return_type() {
    // `return-type-inference`: a body gives the checker something to infer
    // from, so the annotation may be omitted.
    let p = program("fn main() { }");
    assert!(p.functions[0].return_type.is_none());
}

#[test]
fn invalid_signature_without_return_type() {
    let output = errors("contract Runner { run(); }\nfn main(): Void { }");
    assert!(output.contains(codes::MISSING_RETURN_TYPE.as_str()));
    assert!(output.contains("= help:"));
}

#[test]
fn invalid_function_without_name() {
    let output = errors("fn (): Void { }");
    assert!(output.contains(codes::UNEXPECTED_TOKEN.as_str()));
}

// --- Variable declarations -----------------------------------------------

#[test]
fn valid_variable_with_explicit_type() {
    let Stmt::Let(l) = statements("mut count: Int32 = 0;").remove(0) else {
        panic!("expected a declaration");
    };

    assert_eq!(l.mutability, Mutability::Mutable);
    assert_eq!(l.pattern.binding_name().unwrap(), "count");
    assert_eq!(l.ty.unwrap().name, "Int32");
    assert!(l.init.is_some());
}

#[test]
fn valid_variable_with_inferred_type() {
    let Stmt::Let(l) = statements("mut count = 0;").remove(0) else {
        panic!("expected a declaration");
    };

    assert!(l.ty.is_none());
    assert!(l.init.is_some());
}

#[test]
fn valid_immutable_variable() {
    let Stmt::Let(l) = statements("inmut NAME: String = \"Zirk\";").remove(0) else {
        panic!("expected a declaration");
    };

    assert_eq!(l.mutability, Mutability::Immutable);
}

#[test]
fn valid_strict_variable() {
    let Stmt::Let(l) = statements("inmut::strict s = 0;").remove(0) else {
        panic!("expected a declaration");
    };

    assert_eq!(l.mutability, Mutability::Strict);
    assert_eq!(l.pattern.binding_name().unwrap(), "s");
}

#[test]
fn invalid_inmut_double_colon_without_strict() {
    let output = errors("fn main(): Void { inmut::frozen s = 0; }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

#[test]
fn invalid_declaration_without_type_or_initializer() {
    let output = errors("fn main(): Void { mut count; }");
    assert!(output.contains(codes::UNTYPED_DECLARATION.as_str()));
    assert!(output.contains("= help:"));
}

#[test]
fn valid_inmut_strict_is_implemented() {
    let Stmt::Let(l) = statements("inmut::strict X: Int32 = 1;").remove(0) else {
        panic!("expected a declaration");
    };
    assert_eq!(l.mutability, Mutability::Strict);
}

// --- Comma-grouped declarations (roadmap Phase 4d) --------------------------

#[test]
fn valid_multi_let_shared_type_no_initializer() {
    let Stmt::MultiLet(m) = statements("mut first, second: String;").remove(0) else {
        panic!("expected a comma-grouped declaration");
    };

    assert_eq!(m.mutability, Mutability::Mutable);
    assert_eq!(m.names.len(), 2);
    assert_eq!(m.names[0].name, "first");
    assert_eq!(m.names[1].name, "second");
    assert_eq!(m.ty.unwrap().name, "String");
    assert!(m.inits.is_empty());
}

#[test]
fn valid_multi_let_matching_initializer_list() {
    let Stmt::MultiLet(m) = statements("mut a, b: Int32 = 1, 2;").remove(0) else {
        panic!("expected a comma-grouped declaration");
    };

    assert_eq!(m.names.len(), 2);
    assert_eq!(m.inits.len(), 2);
}

#[test]
fn valid_multi_let_mismatched_initializer_arity_still_parses() {
    // The parser preserves both arities; the checker reports the mismatch
    // (design D1/D5) — this is not a parse error.
    let Stmt::MultiLet(m) = statements("mut a, b: Int32 = 1, 2, 3;").remove(0) else {
        panic!("expected a comma-grouped declaration");
    };

    assert_eq!(m.names.len(), 2);
    assert_eq!(m.inits.len(), 3);
}

#[test]
fn valid_multi_let_inmut_strict() {
    let Stmt::MultiLet(m) = statements("inmut::strict a, b: Int32 = 1, 2;").remove(0) else {
        panic!("expected a comma-grouped declaration");
    };

    assert_eq!(m.mutability, Mutability::Strict);
}

#[test]
fn valid_single_name_declaration_is_unaffected() {
    // Design D2: no comma at all still builds `Stmt::Let`, not `MultiLet`.
    let stmt = statements("mut x: Int32 = 1;").remove(0);
    assert!(matches!(stmt, Stmt::Let(_)));
}

#[test]
fn invalid_multi_let_non_identifier_in_name_list() {
    let output = errors("fn main(): Void { mut a, this.b: Int32; }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

// --- Precedence and associativity --------------------------------------------

#[test]
fn valid_multiplicative_binds_tighter_than_additive() {
    assert_eq!(shape(&expression("1 + 2 * 3")), "(1 + (2 * 3))");
    assert_eq!(shape(&expression("1 * 2 + 3")), "((1 * 2) + 3)");
}

#[test]
fn valid_operators_are_left_associative() {
    assert_eq!(shape(&expression("10 - 4 - 3")), "((10 - 4) - 3)");
    assert_eq!(shape(&expression("8 / 4 / 2")), "((8 / 4) / 2)");
}

#[test]
fn valid_parentheses_override_precedence() {
    assert_eq!(shape(&expression("(1 + 2) * 3")), "((1 + 2) * 3)");
}

#[test]
fn valid_conjunction_binds_tighter_than_disjunction() {
    assert_eq!(shape(&expression("a || b && c")), "(a || (b && c))");
    assert_eq!(shape(&expression("a && b || c")), "((a && b) || c)");
}

#[test]
fn valid_comparison_binds_tighter_than_equality() {
    assert_eq!(shape(&expression("a < b == c")), "((a < b) == c)");
}

#[test]
fn valid_arithmetic_binds_tighter_than_relational() {
    assert_eq!(shape(&expression("1 + 2 < 4")), "((1 + 2) < 4)");
}

#[test]
fn valid_unary_operators() {
    assert_eq!(shape(&expression("-x")), "(-x)");
    assert_eq!(shape(&expression("!flag")), "(!flag)");
}

#[test]
fn valid_unary_binds_tighter_than_binary() {
    assert_eq!(shape(&expression("-a + b")), "((-a) + b)");
}

#[test]
fn invalid_incomplete_expression() {
    let output = errors("fn main(): Void { mut x = 1 + ; }");
    assert!(output.contains(codes::UNEXPECTED_TOKEN.as_str()));
}

// --- Exponentiation operator (`exponentiation-operator`) -------------------

#[test]
fn valid_power_desugars_to_pow_call() {
    // `a ** b` is `a.pow(b)`; downstream stages never see the operator.
    assert_eq!(shape(&expression("2 ** 3")), "2.pow(3)");
}

#[test]
fn valid_power_is_right_associative() {
    assert_eq!(shape(&expression("2 ** 3 ** 2")), "2.pow(3.pow(2))");
}

#[test]
fn valid_power_binds_tighter_than_multiplication() {
    assert_eq!(shape(&expression("3 * 2 ** 2")), "(3 * 2.pow(2))");
}

#[test]
fn valid_unary_minus_wraps_the_power() {
    // `-2 ** 2` is `-(2 ** 2)`: the sign is not folded into the base when the
    // literal is a power's base.
    assert_eq!(shape(&expression("-2 ** 2")), "(-2.pow(2))");
}

#[test]
fn valid_power_exponent_may_be_negative() {
    // `-1` folds to a single negative literal, as it does everywhere else.
    assert_eq!(shape(&expression("2 ** -1")), "2.pow(-1)");
}

#[test]
fn valid_compound_power_assignment_desugars() {
    let Stmt::Assign(a) = statements("mut n = 2; n **= 10;").remove(1) else {
        panic!("expected an assignment");
    };
    assert_eq!(a.target.name(), "n");
    assert_eq!(shape(&a.value), "n.pow(10)");
}

#[test]
fn invalid_compound_power_on_a_non_place() {
    let output = errors("fn main(): Void { 1 **= 2; }");
    assert!(output.contains(codes::UNEXPECTED_TOKEN.as_str()));
}

// --- Conditional ------------------------------------------------------------

#[test]
fn valid_simple_conditional() {
    let Stmt::If(i) = statements("if x > 0 { }").remove(0) else {
        panic!("expected a conditional");
    };
    assert!(i.else_branch.is_none());
}

#[test]
fn valid_conditional_with_alternative() {
    let Stmt::If(i) = statements("if x > 0 { } else { }").remove(0) else {
        panic!("expected a conditional");
    };
    assert!(matches!(i.else_branch, Some(ElseBranch::Block(_))));
}

#[test]
fn valid_chained_conditional() {
    let Stmt::If(i) = statements("if a { } else if b { } else { }").remove(0) else {
        panic!("expected a conditional");
    };
    assert!(matches!(i.else_branch, Some(ElseBranch::If(_))));
}

#[test]
fn valid_conditional_body_without_braces() {
    // `LANGUAGE_SPEC` section 5: an effect-only `if` may govern one immediate
    // statement. It is wrapped in a block, so it has the shape of the braced
    // form it stands for.
    let Stmt::If(conditional) = statements("if closed return;").remove(0) else {
        panic!("expected a conditional");
    };

    assert_eq!(conditional.then_branch.statements.len(), 1);
    assert!(matches!(
        conditional.then_branch.statements[0],
        Stmt::Return(_)
    ));
    assert!(conditional.else_branch.is_none());
}

#[test]
fn invalid_else_over_a_conditional_without_braces() {
    // Allowing it would bring back the dangling-else ambiguity.
    let output = errors("fn main(): Void { if x return; else return; }");
    assert!(output.contains("without braces"), "{output}");
    assert!(output.contains("= help:"));
}

// --- Calls and return -----------------------------------------------------

#[test]
fn valid_call_with_arguments() {
    assert_eq!(shape(&expression("add(1, 2)")), "add(1, 2)");
    assert_eq!(shape(&expression("sum(...values)")), "sum(...values)");
    assert_eq!(
        shape(&expression("sum(first, ...middle, last)")),
        "sum(first, ...middle, last)"
    );
}

#[test]
fn valid_call_without_arguments() {
    assert_eq!(shape(&expression("ahora()")), "ahora()");
}

#[test]
fn valid_return_with_value() {
    let Stmt::Return(r) = statements("return a + b;").remove(0) else {
        panic!("expected a return");
    };
    assert!(r.value.is_some());
}

#[test]
fn valid_return_without_value() {
    let Stmt::Return(r) = statements("return;").remove(0) else {
        panic!("expected a return");
    };
    assert!(r.value.is_none());
}

#[test]
fn invalid_unclosed_call() {
    let output = errors("fn main(): Void { add(1, 2; }");
    assert!(output.contains(codes::UNEXPECTED_TOKEN.as_str()));
}

// --- Assignment -------------------------------------------------------------

#[test]
fn valid_assignment_to_variable() {
    let Stmt::Assign(a) = statements("x = 5;").remove(0) else {
        panic!("expected an assignment");
    };
    assert_eq!(a.target.name(), "x");
}

#[test]
fn invalid_assignment_to_a_non_variable() {
    let output = errors("fn main(): Void { 1 = 5; }");
    assert!(output.contains(codes::UNEXPECTED_TOKEN.as_str()));
}

// --- Index expressions (roadmap Phase 4e, `fase-4e-native-slice`, design D5) -

#[test]
fn valid_index_expression_parses() {
    let e = expression("view[0]");
    assert!(matches!(e, Expr::Index(_)));
    assert_eq!(shape(&e), "view[0]");
}

#[test]
fn computed_string_property_access_uses_index_expression_syntax() {
    let expr = expression("object[key]");
    let Expr::Index(index) = expr else {
        panic!("computed object access must use the normal index expression");
    };
    assert!(matches!(*index.receiver, Expr::Path(_)));
    assert!(matches!(*index.index, Expr::Path(_)));
}

#[test]
fn valid_index_expression_is_an_assignment_target() {
    let Stmt::Assign(a) = statements("view[0] = 0x7f;").remove(0) else {
        panic!("expected an assignment");
    };
    assert!(matches!(a.target, AssignTarget::Index(_)));
}

#[test]
fn valid_chained_field_and_index_is_left_associative() {
    let e = expression("a.field[i][j]");
    assert_eq!(shape(&e), "a.field[i][j]");
    let Expr::Index(outer) = &e else {
        panic!("expected an index expression");
    };
    let Expr::Index(inner) = &*outer.receiver else {
        panic!("expected a nested index expression");
    };
    assert!(matches!(&*inner.receiver, Expr::Field(_)));
}

#[test]
fn invalid_index_receiver_type_still_parses() {
    // The grammar accepts `expr[expr]` for any receiver — the checker is
    // what restricts which receiver types actually support it (spec
    // scenario "Indexing an unsupported receiver type is a checker error,
    // not a parse error").
    let e = expression("42[0]");
    assert!(matches!(e, Expr::Index(_)));
}

// --- Simultaneous assignment (roadmap Phase 4d) -----------------------------

#[test]
fn valid_simultaneous_assignment_swap() {
    let Stmt::MultiAssign(m) = statements("left, right = right, left;").remove(0) else {
        panic!("expected a simultaneous assignment");
    };

    assert_eq!(m.targets.len(), 2);
    assert_eq!(m.values.len(), 2);
    assert_eq!(m.targets[0].name(), "left");
    assert_eq!(m.targets[1].name(), "right");
}

#[test]
fn valid_simultaneous_assignment_mismatched_arity_still_parses() {
    // `openspec/specs/zirk-grammar/spec.md`'s own "Assignment arity
    // mismatch" scenario: both arities are preserved for the checker.
    let Stmt::MultiAssign(m) = statements("left, right = right, left, extra;").remove(0) else {
        panic!("expected a simultaneous assignment");
    };

    assert_eq!(m.targets.len(), 2);
    assert_eq!(m.values.len(), 3);
}

#[test]
fn valid_single_target_assignment_is_unaffected() {
    // Design D2: no comma at all still builds `Stmt::Assign`, not
    // `MultiAssign`.
    let stmt = statements("x = 5;").remove(0);
    assert!(matches!(stmt, Stmt::Assign(_)));
}

#[test]
fn invalid_simultaneous_assignment_non_place_target() {
    let output = errors("fn main(): Void { 1, x = 2, 3; }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

// No parenthesized-tuple destructuring surface exists in the grammar today
// (`grep -rn "Tuple" crates/zirk-ast crates/zirk-parser` finds nothing), so
// there is no `(a, b) = ...` production to disambiguate this bare
// comma-grouped form from (design Risk #2, `design.md`). When tuple
// destructuring is introduced, its own change must keep the parenthesized
// form as the disambiguator and add the collision test this file cannot
// write yet.

// --- Optional semicolon --------------------------------------------------

#[test]
fn valid_statements_without_semicolons() {
    let con = statements("mut a = 1; mut b = 2;");
    let sin = statements("mut a = 1\n mut b = 2\n");

    assert_eq!(con.len(), sin.len());
    assert_eq!(con.len(), 2);
}

// --- println ----------------------------------------------------------------

#[test]
fn valid_println_with_string() {
    assert_eq!(
        shape(&expression("stdout.println(\"Hola\")")),
        "stdout.println(\"Hola\")"
    );
}

#[test]
fn valid_println_with_expression() {
    assert_eq!(
        shape(&expression("stdout.println(a + b)")),
        "stdout.println((a + b))"
    );
}

#[test]
fn valid_print_and_println_accept_multiple_or_zero_arguments() {
    assert_eq!(
        shape(&expression("stdout.print(\"sum\", 1 + 2, true)")),
        "stdout.print(\"sum\", (1 + 2), true)"
    );
    assert_eq!(shape(&expression("stdout.print()")), "stdout.print()");
    assert_eq!(shape(&expression("stdout.println()")), "stdout.println()");
}

// --- Constructs from later phases ------------------------------------

#[test]
fn invalid_constructs_from_other_phases_say_which() {
    for (source_text, text, phase) in [
        // `try`/`catch`/`finally` (roadmap Phase 4b) and `match ... with`
        // (roadmap Phase 4c) are both implemented now.
        // Bare `task` / `await` are implemented as of `fase-5-task-await`;
        // `parallel` is implemented as of `parallel-cpu-regions`; `thread`
        // stays deferred to its own Phase 5 sub-step.
        ("fn main(): Void { thread { } }", "thread", "Phase 5"),
        // `default` labels the catch-all arm of a `try`.
        ("fn main(): Void { default { } }", "default", "Phase 4"),
    ] {
        let output = errors(source_text);
        assert!(
            output.contains(codes::NOT_IMPLEMENTED.as_str()),
            "for `{text}` the not-implemented code is missing:\n{output}"
        );
        assert!(
            output.contains(text),
            "the diagnostic must name `{text}`:\n{output}"
        );
        assert!(
            output.contains(phase),
            "the diagnostic must say `{phase}` for `{text}`:\n{output}"
        );
    }
}

#[test]
fn a_generator_is_a_function_whose_body_yields() {
    let program =
        program("fn gen numbers(): Int32 { yield 1 + 2; }\nfn plain(): Int32 { return 1; }");
    assert!(program.functions[0].is_generator);
    assert!(matches!(
        program.functions[0].body.statements[..],
        [Stmt::Yield(_)]
    ));
    assert!(!program.functions[1].is_generator);
}

#[test]
fn a_yield_needs_a_value() {
    assert!(errors("fn gen numbers(): Int32 { yield; }").contains("yield"));
}

#[test]
fn invalid_constructs_from_other_phases_are_not_unexpected_tokens() {
    let output = errors("fn main(): Void { try { } }");
    assert!(
        !output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "a known construct must not be reported as an unexpected token:\n{output}"
    );
}

#[test]
fn invalid_declaration_inside_a_function_says_where_it_belongs() {
    for source_text in [
        "fn main(): Void { import { a } from \"./b\"; }",
        "fn main(): Void { use stdout; }",
        "fn main(): Void { enum E { A } }",
    ] {
        let output = errors(source_text);
        assert!(
            output.contains(codes::MODULES_UNAVAILABLE.as_str()),
            "for `{source_text}`:\n{output}"
        );
        assert!(
            output.contains("top level"),
            "for `{source_text}`:\n{output}"
        );
    }
}

#[test]
fn valid_member_access_parses_uniformly() {
    // `Direction.North` and `user.name` have the same shape. Telling them
    // apart means knowing whether the base names a type or a value, which is
    // resolution and not parsing, so both produce a field access.
    assert_eq!(shape(&expression("user.name")), "user.name");
    assert_eq!(shape(&expression("Direction.North")), "Direction.North");
    assert_eq!(shape(&expression("a.b.c")), "a.b.c");
    assert_eq!(shape(&expression("user?.name")), "user?.name");
}

#[test]
fn valid_increment_as_expression_keeps_its_fix() {
    // `LANGUAGE_SPEC` section 4 fixes the conventional postfix/prefix
    // semantics, which is the order that used to be missing.
    assert_eq!(shape(&expression("i++")), "(i++)");
    assert_eq!(shape(&expression("++i")), "(++i)");
    assert_eq!(shape(&expression("i--")), "(i--)");
    assert_eq!(shape(&expression("--i")), "(--i)");
}

#[test]
fn valid_increment_as_statement_is_still_an_assignment() {
    // A statement discards the value, so both forms mean `i = i + 1` and
    // nothing downstream needs to know the distinction exists.
    let Stmt::Assign(assignment) = statements("i++;").remove(0) else {
        panic!("expected an assignment");
    };
    assert_eq!(assignment.target.name(), "i");
    assert_eq!(shape(&assignment.value), "(i + 1)");

    let Stmt::Assign(assignment) = statements("++i;").remove(0) else {
        panic!("expected an assignment");
    };
    assert_eq!(shape(&assignment.value), "(i + 1)");
}

#[test]
fn invalid_increment_of_something_that_is_not_a_name() {
    let output = errors("fn main(): Void { mut x = 1++; }");
    assert!(
        output.contains("only a variable can be incremented"),
        "{output}"
    );
}

#[test]
fn invalid_variadic_must_be_last() {
    let output = errors("fn f(...xs: Int32, y: Int32): Void { }");
    assert!(
        output.contains(codes::VARIADIC_NOT_LAST.as_str()),
        "{output}"
    );
}

#[test]
fn invalid_match_needs_at_least_one_arm() {
    let output = errors("fn main(): Void { match 1 { } }");
    assert!(output.contains(codes::EMPTY_MATCH.as_str()), "{output}");
}

#[test]
fn valid_enum_variant_with_associated_data() {
    let p = program(
        "enum Shape { Circle(radius: Int32), Rectangle(w: Int32, h: Int32), Point }
         fn main(): Void { }",
    );
    let variants = &p.enums[0].variants;

    assert_eq!(variants[0].name.name, "Circle");
    assert_eq!(variants[0].associated.len(), 1);
    assert_eq!(variants[0].associated[0].name.name, "radius");
    assert_eq!(variants[0].associated[0].ty.name, "Int32");

    assert_eq!(variants[1].name.name, "Rectangle");
    assert_eq!(variants[1].associated.len(), 2);
    assert_eq!(variants[1].associated[0].name.name, "w");
    assert_eq!(variants[1].associated[1].name.name, "h");

    assert_eq!(variants[2].name.name, "Point");
    assert!(variants[2].associated.is_empty());
}

#[test]
fn valid_enum_variant_with_an_explicit_mapping() {
    let p = program("enum Status { Ok -> 200, NotFound -> 404 }\nfn main(): Void { }");
    let variants = &p.enums[0].variants;

    assert_eq!(variants[0].name.name, "Ok");
    assert!(variants[0].associated.is_empty());
    assert!(variants[0].mapping.is_some());
}

#[test]
fn invalid_unclosed_enum_variant_associated_data() {
    let output = errors("enum Shape { Circle(radius: Int32 }\nfn main(): Void { }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

#[test]
fn invalid_import_source_must_be_a_path_or_a_module() {
    let output = errors("import { a } from 42;\nfn main(): Void { }");
    assert!(
        output.contains(codes::INVALID_IMPORT_SOURCE.as_str()),
        "{output}"
    );
}

// --- Loops -----------------------------------------------------------------

#[test]
fn valid_while_loop() {
    let stmts = statements("while x > 0 { }");
    let Stmt::Loop(l) = &stmts[0] else {
        panic!("expected a loop, got {:?}", stmts[0]);
    };
    assert_eq!(l.kind, LoopKind::While);
    assert!(l.condition.is_some());
    assert!(l.init.is_none() && l.step.is_none());
}

#[test]
fn valid_loop_is_unconditional() {
    let stmts = statements("loop { break; }");
    let Stmt::Loop(l) = &stmts[0] else {
        panic!("expected a loop");
    };
    assert_eq!(l.kind, LoopKind::Loop);
    assert!(l.condition.is_none());
    assert!(matches!(l.body.statements[0], Stmt::Break(_)));
}

#[test]
fn valid_for_with_three_clauses() {
    // The canonical form of `LANGUAGE_SPEC` section 5, without parentheses.
    let stmts = statements("for mut i = 0; i < 10; i++ { }");
    let Stmt::Loop(l) = &stmts[0] else {
        panic!("expected a loop");
    };
    assert_eq!(l.kind, LoopKind::For);
    assert!(l.init.is_some());
    assert!(l.condition.is_some());
    assert!(l.step.is_some());
}

#[test]
fn valid_control_headers_accept_optional_parentheses() {
    // The parentheses are optional in every control structure and produce the
    // same tree. The canonical style omits them.
    for (bare, parenthesized) in [
        (
            "for mut i = 0; i < 10; i++ { }",
            "for (mut i = 0; i < 10; i++) { }",
        ),
        ("for x in 0..10 { }", "for (x in 0..10) { }"),
        ("while ready { }", "while (ready) { }"),
        ("if ready { }", "if (ready) { }"),
        ("do { } while ready;", "do { } while (ready);"),
    ] {
        // Spans are compared away: the parenthesized source is two characters
        // longer, so every offset in it differs. What must match is the shape.
        assert_eq!(
            without_spans(&statements(bare)),
            without_spans(&statements(parenthesized)),
            "`{bare}` and `{parenthesized}` must produce the same tree"
        );
    }
}

#[test]
fn valid_do_while_runs_its_body_before_its_condition() {
    let stmts = statements("do { poll(); } while pending;");
    let Stmt::Loop(l) = &stmts[0] else {
        panic!("expected a loop");
    };
    assert_eq!(l.kind, LoopKind::DoWhile);
    assert!(l.kind.body_runs_first());
    assert!(l.condition.is_some());
    assert_eq!(l.body.statements.len(), 1);
}

#[test]
fn invalid_do_without_its_while() {
    let output = errors("fn main(): Void { do { } }");
    assert!(output.contains("expected `while`"), "{output}");
}

#[test]
fn valid_ternary_groups_to_the_right() {
    assert_eq!(shape(&expression("a ? b : c")), "(a ? b : c)");
    // Level 16 of the operator table is right-associative.
    assert_eq!(
        shape(&expression("a ? b : c ? d : e")),
        "(a ? b : (c ? d : e))"
    );
    // It binds looser than every binary operator.
    assert_eq!(
        shape(&expression("x > 0 ? x + 1 : x - 1")),
        "((x > 0) ? (x + 1) : (x - 1))"
    );
}

#[test]
fn invalid_ternary_without_its_alternative() {
    let output = errors("fn main(): Void { mut x = a ? b; }");
    assert!(output.contains("expected `:`"), "{output}");
}

#[test]
fn valid_for_in_over_a_range() {
    let stmts = statements("for i in 0..10 { }");
    let Stmt::ForIn(f) = &stmts[0] else {
        panic!("expected a for-in, got {:?}", stmts[0]);
    };
    assert_eq!(f.binding.name, "i");
    assert_eq!(shape(&f.iterable), "(0..10)");
}

#[test]
fn valid_inclusive_range() {
    assert_eq!(shape(&expression("0..=10")), "(0..=10)");
}

// --- Range syntax and collection expansion --------------------------------

#[test]
fn valid_colon_step_range() {
    assert_eq!(shape(&expression("0..10:2")), "(0..10:2)");
    assert_eq!(shape(&expression("10..=0:-2")), "(10..=0:-2)");
}

#[test]
fn valid_descending_range_without_a_step() {
    assert_eq!(shape(&expression("3..0")), "(3..0)");
}

#[test]
fn valid_braced_range_operands() {
    assert_eq!(shape(&expression("0..{limit}")), "(0..{limit})");
    assert_eq!(
        shape(&expression("{offset}..{limit + offset}:2")),
        "({offset}..{(limit + offset)}:2)"
    );
}

#[test]
fn valid_braced_range_end_before_a_block() {
    let stmts = statements("for i in 0..{limit} { }");
    let Stmt::ForIn(f) = &stmts[0] else {
        panic!("expected a for-in, got {:?}", stmts[0]);
    };
    assert_eq!(shape(&f.iterable), "(0..{limit})");
}

#[test]
fn invalid_braced_operand_outside_a_range() {
    let output = errors("fn main(): Void { mut x = {value} + 1; }");
    assert!(
        output.contains(codes::BRACED_OPERAND_OUTSIDE_RANGE.as_str()),
        "{output}"
    );
}

#[test]
fn valid_legacy_range_step_still_parses_with_a_warning() {
    let output = warnings("fn main(): Void { for i in 0..10..2 { } }");
    assert!(
        output.contains(codes::LEGACY_RANGE_STEP.as_str()),
        "{output}"
    );
    let stmts = statements("for i in 0..10..2 { }");
    let Stmt::ForIn(f) = &stmts[0] else {
        panic!("expected a for-in");
    };
    assert_eq!(shape(&f.iterable), "(0..10:2)");
}

#[test]
fn valid_stepped_range_in_a_ternary_true_branch_is_not_swallowed() {
    // The `:` after `2..4` must close the ternary, not start a range step.
    assert_eq!(shape(&expression("flag ? 2..4 : 9")), "(flag ? (2..4) : 9)");
    // An explicit group lets a stepped range appear there anyway.
    assert_eq!(
        shape(&expression("flag ? (2..4:1) : 9")),
        "(flag ? (2..4:1) : 9)"
    );
}

#[test]
fn valid_collection_literal_forms() {
    assert_eq!(shape(&expression("[]")), "[]");
    assert_eq!(shape(&expression("[1, 2, 3]")), "[1, 2, 3]");
    assert_eq!(shape(&expression("[0..5]")), "[(0..5)]");
    assert_eq!(shape(&expression("[1, 5..8, 9]")), "[1, (5..8), 9]");
    assert_eq!(shape(&expression("[0..10:2]")), "[(0..10:2)]");
    assert_eq!(shape(&expression("[1, 2,]")), "[1, 2]");
    assert_eq!(shape(&expression("[0, ...values, 4]")), "[0, ...values, 4]");
    assert_eq!(shape(&expression("[...xs]")), "[...xs]");
}

#[test]
fn valid_record_literal_forms() {
    assert_eq!(
        shape(&expression("{ name: \"Ada\", active: true }")),
        "{name: \"Ada\", active: true}"
    );
    assert_eq!(
        shape(&expression("{ ...profile, name: \"Grace\" }")),
        "{...profile, name: \"Grace\"}"
    );
    assert_eq!(shape(&expression("{ ...source }")), "{...source}");
}

#[test]
fn valid_quoted_key_object_is_an_object_expression() {
    let source = "{\n    \"status\": \"ok\",\n    \"nested\": { \"count\": 3 }\n}";
    let Expr::Object(object) = expression(source) else {
        panic!("quoted keys must be parsed as ordinary object properties");
    };
    assert_eq!(object.elements.len(), 2);
    let ObjectLiteralElement::Field(status) = &object.elements[0] else {
        panic!("expected a status property");
    };
    assert_eq!(status.name.name, "status");
    assert!(status.dynamic_key.is_none());
    let ObjectLiteralElement::Field(nested) = &object.elements[1] else {
        panic!("expected a nested property");
    };
    assert_eq!(nested.name.name, "nested");
    assert!(matches!(nested.value, Expr::Object(_)));
}

#[test]
fn valid_interpolated_object_key_is_kept_as_a_runtime_expression() {
    let expr = expression("{ \"{name}\": null }");
    let Expr::Object(object) = expr else {
        panic!("interpolated keys must be parsed as object expressions");
    };
    let ObjectLiteralElement::Field(field) = &object.elements[0] else {
        panic!("expected a dynamic property");
    };
    assert!(matches!(field.dynamic_key, Some(Expr::Interpolated(_))));
    assert!(matches!(field.value, Expr::Null(_)));
}

#[test]
fn interpolated_object_key_requires_a_value() {
    let output = errors("fn main(): Void { mut value = { \"{key}\": }; }");
    assert!(
        !output.is_empty(),
        "missing interpolated-key value was accepted"
    );
}

#[test]
fn object_pattern_with_rest_is_partial_and_parses_named_bindings() {
    let expr = expression(
        "match value { { name, active: enabled, ...remaining } => enabled, _ => false }",
    );
    let Expr::Match(matched) = expr else {
        panic!("expected a match expression");
    };
    let Pattern::Object(pattern) = &matched.arms[0].pattern else {
        panic!("expected an object-property pattern");
    };
    assert_eq!(pattern.fields.len(), 2);
    assert_eq!(pattern.fields[0].name.name, "name");
    assert!(pattern.fields[0].binding.is_none());
    assert_eq!(pattern.fields[1].name.name, "active");
    assert_eq!(pattern.fields[1].binding.as_ref().unwrap().name, "enabled");
    assert_eq!(pattern.rest.as_ref().unwrap().name, "remaining");
}

#[test]
fn valid_postfix_index_and_slice_still_parse_after_a_receiver() {
    assert_eq!(shape(&expression("values[0]")), "values[0]");
    assert_eq!(shape(&expression("values[1:4:2]")), "values[1:4:2]");
}

#[test]
fn valid_fixed_size_array_type() {
    let stmts = statements("inmut buffer: Int32[6];");
    let Stmt::Let(l) = &stmts[0] else {
        panic!("expected a declaration, got {:?}", stmts[0]);
    };
    let ty = l.ty.as_ref().expect("an annotation");
    assert_eq!(ty.name, "Array");
    assert_eq!(ty.arguments[0].name, "Int32");
    assert_eq!(ty.fixed_size.as_ref().map(|n| n.value), Some(6));
}

#[test]
fn valid_break_and_continue() {
    let stmts = statements("loop { break; continue; }");
    let Stmt::Loop(l) = &stmts[0] else {
        panic!("expected a loop");
    };
    assert!(matches!(l.body.statements[0], Stmt::Break(_)));
    assert!(matches!(l.body.statements[1], Stmt::Continue(_)));
}

// --- Compound assignment and increment -------------------------------------

#[test]
fn valid_compound_assignment_desugars() {
    // The whole point of the desugaring is that nothing downstream can tell
    // the two forms apart.
    let compound = statements("total += 5;");
    let explicit = statements("total = total + 5;");

    let (Stmt::Assign(a), Stmt::Assign(b)) = (&compound[0], &explicit[0]) else {
        panic!("expected two assignments");
    };
    assert_eq!(shape(&a.value), shape(&b.value));
    assert_eq!(a.target.name(), b.target.name());
}

#[test]
fn valid_increment_desugars_in_both_positions() {
    for source_text in ["i++;", "++i;"] {
        let stmts = statements(source_text);
        let Stmt::Assign(a) = &stmts[0] else {
            panic!("expected an assignment for `{source_text}`");
        };
        assert_eq!(shape(&a.value), "(i + 1)", "for `{source_text}`");
    }
}

// --- Functions, lambdas and calls ------------------------------------------

#[test]
fn valid_optional_default_and_variadic_parameters() {
    let p = program("fn f(a?: Int32, b: Int32 = 2, ...rest: Int32): Void { }");
    let params = &p.functions[0].params;

    assert!(params[0].optional);
    assert!(params[1].default.is_some());
    assert!(params[2].variadic);
}

#[test]
fn valid_named_arguments() {
    assert_eq!(shape(&expression("f(name: 1, 2)")), "f(name: 1, 2)");
}

#[test]
fn valid_explicit_generic_function_and_method_calls() {
    let Expr::Call(function) = expression("identity<Int32>(1)") else {
        panic!("expected an explicitly specialized function call");
    };
    assert_eq!(function.type_args.len(), 1);
    assert_eq!(function.type_args[0].name, "Int32");
    assert_eq!(function.args.len(), 1);

    let Expr::Call(method) = expression("Env.get<Map<String, Int32>>(\"SETTINGS\")") else {
        panic!("expected an explicitly specialized static method call");
    };
    assert_eq!(method.type_args.len(), 1);
    assert_eq!(method.type_args[0].name, "Map");
    assert_eq!(method.type_args[0].arguments.len(), 2);
    assert_eq!(method.args.len(), 1);
}

#[test]
fn less_than_expression_is_not_misparsed_as_generic_call() {
    let Expr::Binary(binary) = expression("left < right") else {
        panic!("expected a comparison expression");
    };
    assert_eq!(binary.op, BinaryOp::Lt);
}

#[test]
fn a_later_parenthesized_comparison_does_not_make_an_earlier_one_a_generic_call() {
    for source in ["a < b && c > (d)", "a < b || c > (d)", "a < b == c > (d)"] {
        assert!(
            matches!(expression(source), Expr::Binary(_)),
            "`{source}` compares"
        );
    }
    program("fn f(): Void { inmut x = a < b; inmut y = c > (d); }");
}

#[test]
fn very_long_type_argument_chains_report_the_nesting_limit_once() {
    let comparisons = "a < ".repeat(10_000);
    let lists = "List<".repeat(10_000);
    for source in [
        format!("mut x: {comparisons}a;"),
        format!("mut x = {comparisons}a;"),
        format!("mut x: {lists}Int32;"),
        format!("mut x = {lists}Int32;"),
    ] {
        let rendered = errors(&format!("fn f(): Void {{ {source} }}"));
        assert_eq!(
            rendered.matches("nests too deeply").count(),
            1,
            "{}: {rendered:.2000}",
            &source[..24]
        );
        // The limit and the ordinary recovery at the end of the statement.
        assert!(rendered.matches("error[").count() <= 2, "{}", &source[..24]);
    }
}

#[test]
fn forty_nested_type_arguments_parse() {
    let ty = format!("{}Int32{}", "List<".repeat(40), ">".repeat(40));
    program(&format!(
        "fn f(): Void {{ mut x: {ty}; mut y = g<{ty}>(); }}"
    ));
}

#[test]
fn named_argument_shorthand_desugars_to_the_identifier_path() {
    for source in ["f(value:)", "object.method(value:)", "Type(value:)"] {
        let Expr::Call(call) = expression(source) else {
            panic!("expected a call for {source}");
        };
        assert_eq!(
            call.args[0].name.as_ref().map(|name| name.name.as_str()),
            Some("value")
        );
        assert!(matches!(&call.args[0].value, Expr::Path(path) if path.name == "value"));
        // The written argument is `value:` — the span covers the colon so
        // source-slicing tools (the formatter) keep the shorthand marker.
        let name_span = call.args[0].name.as_ref().unwrap().span;
        assert_eq!(call.args[0].span.start, name_span.start);
        assert_eq!(call.args[0].span.end, name_span.end + 1);
    }
}

#[test]
fn valid_lambda_with_expression_body() {
    let e = expression("(a: Int32, b: Int32): Int32 => a + b");
    let Expr::Lambda(l) = &e else {
        panic!("expected a lambda, got {e:?}");
    };
    assert_eq!(l.params.len(), 2);
    assert_eq!(l.return_type.name, "Int32");
    assert!(matches!(*l.body, LambdaBody::Expr(_)));
}

#[test]
fn valid_lambda_with_block_body() {
    let e = expression("(): Void => { stdout.println(\"ok\"); }");
    let Expr::Lambda(l) = &e else {
        panic!("expected a lambda");
    };
    assert!(matches!(*l.body, LambdaBody::Block(_)));
}

#[test]
fn valid_parenthesized_expression_is_not_a_lambda() {
    // Both start with `(`; only the `:` after the closing paren tells them
    // apart.
    assert_eq!(shape(&expression("(1 + 2) * 3")), "((1 + 2) * 3)");
}

// --- Type aliases --------------------------------------------------------------

#[test]
fn valid_type_alias_declaration() {
    let p = program("type UserId = Int32;\nfn main(): Void { }");
    let a = &p.type_aliases[0];

    assert_eq!(a.name.name, "UserId");
    assert_eq!(a.target.name, "Int32");
}

#[test]
fn invalid_type_alias_without_a_target() {
    let output = errors("type UserId = ;\nfn main(): Void { }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

// --- Casts -------------------------------------------------------------------

#[test]
fn valid_postfix_cast() {
    assert_eq!(shape(&expression("value as String")), "(value as String)");
}

#[test]
fn valid_satisfies_expression_preserves_source_and_target() {
    let e = expression("value satisfies String | Null");
    let Expr::Satisfies(satisfies) = e else {
        panic!("expected a checked satisfies expression");
    };
    assert!(matches!(*satisfies.expr, Expr::Path(_)));
    assert_eq!(satisfies.target.union_with.len(), 1);
}

#[test]
fn valid_prefix_cast() {
    let e = expression("<String>value");
    let Expr::Cast(c) = &e else {
        panic!("expected a cast, got {e:?}");
    };
    assert_eq!(c.target.name, "String");
    assert!(matches!(*c.expr, Expr::Path(_)));
}

#[test]
fn valid_prefix_cast_chains_a_field_access_after_it() {
    // `<T>(x).field` casts `(x)`, then reads `.field` off the cast — not the
    // other way around.
    let e = expression("<CustomObject>(obj).field");
    let Expr::Field(f) = &e else {
        panic!("expected a field access, got {e:?}");
    };
    assert!(matches!(*f.object, Expr::Cast(_)));
}

#[test]
fn reserved_with_keyword_is_allowed_after_member_access_operator() {
    let e = expression("mutex.with");
    let Expr::Field(field) = e else {
        panic!("expected a member access, got {e:?}");
    };
    assert_eq!(field.name.name, "with");
}

#[test]
fn valid_postfix_cast_binds_tighter_than_a_following_call() {
    let e = expression("value as String");
    assert_eq!(shape(&e), "(value as String)");
}

#[test]
fn invalid_prefix_cast_missing_its_closing_angle_bracket() {
    let output = errors("fn main(): Void { mut x = <String value; }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

#[test]
fn invalid_postfix_cast_without_a_target_type() {
    let output = errors("fn main(): Void { mut x = value as ; }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

// --- Function types (rejected on purpose, D9) --------------------------------

// --- Callable types (`Fn(...) => R` / `Function(...) => R`, roadmap Phase 4d) ---

#[test]
fn valid_function_type_on_a_parameter() {
    let p = program("fn apply(f: Fn(Int32) => Int32): Void { }\nfn main(): Void { }");
    let ty = &p.functions[0].params[0].ty;
    let function = ty.function.as_ref().expect("a callable type");
    assert_eq!(ty.name, "Fn");
    assert_eq!(function.params.len(), 1);
    assert_eq!(function.params[0].ty.name, "Int32");
    assert_eq!(function.returns.name, "Int32");
}

#[test]
fn valid_function_type_alias_is_also_recognized() {
    let p = program("fn apply(f: Function(Int32) => Int32): Void { }\nfn main(): Void { }");
    let ty = &p.functions[0].params[0].ty;
    assert_eq!(ty.name, "Function");
    assert!(ty.function.is_some());
}

#[test]
fn valid_function_type_on_a_return_type() {
    let p = program("fn make(): Fn(Int32) => Int32 { }\nfn main(): Void { }");
    let ty = &p.functions[0].return_type.as_ref().unwrap();
    let function = ty.function.as_ref().expect("a callable type");
    assert_eq!(function.params.len(), 1);
}

#[test]
fn valid_function_type_on_a_field() {
    let p = program("class Box { handler: Fn(Int32) => Void; }\nfn main(): Void { }");
    let ty = &p.classes[0].fields[0].ty;
    assert!(ty.function.is_some());
}

#[test]
fn valid_function_type_as_a_generic_argument() {
    let p = program(
        "class Box<T> { value: T; }\nclass Holder { b: Box<Fn(Int32) => Int32>; }\nfn main(): Void { }",
    );
    let argument = &p.classes[1].fields[0].ty.arguments[0];
    assert!(argument.function.is_some());
}

#[test]
fn valid_function_type_on_a_local_annotation() {
    let stmts = statements("mut f: Fn(Int32) => Int32 = (n: Int32): Int32 => n;");
    let Stmt::Let(let_stmt) = &stmts[0] else {
        panic!("expected a let statement");
    };
    let ty = let_stmt.ty.as_ref().expect("an annotation");
    assert!(ty.function.is_some());
}

#[test]
fn valid_function_type_with_no_parameters() {
    let p = program("fn apply(f: Fn() => Void): Void { }\nfn main(): Void { }");
    let ty = &p.functions[0].params[0].ty;
    assert!(ty.function.as_ref().unwrap().params.is_empty());
}

#[test]
fn valid_function_type_parameter_labels_optional_and_variadic() {
    let p = program(
        "fn apply(f: Fn(name: String, extra?: Int32, ...values: Int32) => Void): Void { }\nfn main(): Void { }",
    );
    let function = p.functions[0].params[0].ty.function.as_ref().unwrap();
    assert_eq!(function.params.len(), 3);
    assert_eq!(function.params[0].label.as_ref().unwrap().name, "name");
    assert!(!function.params[0].optional);
    assert!(!function.params[0].variadic);
    assert_eq!(function.params[1].label.as_ref().unwrap().name, "extra");
    assert!(function.params[1].optional);
    assert!(function.params[2].variadic);
    assert_eq!(function.params[2].label.as_ref().unwrap().name, "values");
}

#[test]
fn invalid_function_type_missing_the_arrow() {
    let output = errors("fn apply(f: Fn(Int32) Int32): Void { }\nfn main(): Void { }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

#[test]
fn invalid_function_type_missing_the_result_type() {
    let output = errors("fn apply(f: Fn(Int32) =>): Void { }\nfn main(): Void { }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

// --- Union types -----------------------------------------------------------

#[test]
fn valid_union_type_on_a_parameter() {
    let p = program("fn f(x: String | Int32): Void { }\nfn main(): Void { }");
    let ty = &p.functions[0].params[0].ty;

    assert_eq!(ty.name, "String");
    assert_eq!(ty.union_with.len(), 1);
    assert_eq!(ty.union_with[0].name, "Int32");
    assert!(
        matches!(ty.expression.as_deref(), Some(TypeExpr::Union { members, .. }) if members.len() == 2)
    );
}

#[test]
fn valid_union_type_with_several_alternatives() {
    let p = program("fn f(x: A | B | C): Void { }\nfn main(): Void { }");
    let ty = &p.functions[0].params[0].ty;
    assert_eq!(ty.union_with.len(), 2);
}

#[test]
fn valid_intersection_binds_more_tightly_than_union() {
    let p = program("fn f(x: A & B & E | C | D): Void { }\nfn main(): Void { }");
    let ty = &p.functions[0].params[0].ty;

    assert_eq!(ty.name, "A");
    assert_eq!(ty.intersection_with.len(), 2);
    assert_eq!(ty.intersection_with[0].name, "B");
    assert_eq!(ty.intersection_with[1].name, "E");
    assert_eq!(ty.union_with.len(), 2);
    assert_eq!(ty.union_with[0].name, "C");
    assert_eq!(ty.union_with[1].name, "D");
}

#[test]
fn valid_parentheses_preserve_union_operands_inside_intersection() {
    let p = program("fn f(x: (A | B) & (C | D)): Void { }\nfn main(): Void { }");
    let ty = &p.functions[0].params[0].ty;

    assert!(ty.grouped);
    assert_eq!(ty.union_with.len(), 1);
    assert_eq!(ty.union_with[0].name, "B");
    assert_eq!(ty.intersection_with.len(), 1);
    assert!(ty.intersection_with[0].grouped);
    assert_eq!(ty.intersection_with[0].name, "C");
    assert_eq!(ty.intersection_with[0].union_with[0].name, "D");
}

#[test]
fn valid_recursive_type_ast_retains_grouped_union_before_outer_union() {
    let p = program("type Example = (A | B) & C | D;\nfn main(): Void { }");
    let TypeExpr::Union { members, .. } = p.type_aliases[0]
        .target
        .expression
        .as_deref()
        .expect("composite type expression is preserved")
    else {
        panic!("outer union should be the root type expression");
    };
    assert_eq!(members.len(), 2);
    let TypeExpr::Intersection {
        members: first_branch,
        ..
    } = &members[0]
    else {
        panic!("first union alternative should be an intersection");
    };
    let TypeExpr::Group { expression, .. } = &first_branch[0] else {
        panic!("parenthesized union should remain grouped");
    };
    let TypeExpr::Union {
        members: grouped_union,
        ..
    } = expression.as_ref()
    else {
        panic!("group should contain the original union: {expression:#?}");
    };
    assert_eq!(grouped_union.len(), 2);
    assert!(matches!(&members[1], TypeExpr::Named { name, .. } if name == "D"));
}

#[test]
fn valid_builtin_literal_singletons_preserve_exact_payloads_in_type_position() {
    let source_text = "type Literal = true | false | 42 | -1 | 1.5f32 | 250ms | \"ready\" | 'x' | null;\n\
         fn main(): Void { }";
    let p = program(source_text);
    let TypeExpr::Union { members, .. } = p.type_aliases[0]
        .target
        .expression
        .as_deref()
        .expect("literal union has recursive type syntax")
    else {
        panic!("literal alternatives should be one union");
    };
    assert_eq!(members.len(), 9);
    let written_values = [
        "true",
        "false",
        "42",
        "-1",
        "1.5f32",
        "250ms",
        "\"ready\"",
        "'x'",
        "null",
    ];
    for (member, spelling) in members.iter().zip(written_values) {
        let TypeExpr::Value { span, .. } = member else {
            panic!("literal alternative should retain its value node");
        };
        assert_eq!(
            &source_text[span.start as usize..span.end as usize],
            spelling,
            "source span should retain the exact literal spelling"
        );
    }
    assert!(matches!(
        &members[0],
        TypeExpr::Value {
            value: TypeValue::Boolean(BoolLit { value: true, .. }),
            ..
        }
    ));
    assert!(matches!(
        &members[2],
        TypeExpr::Value {
            value: TypeValue::Int(IntLit { value: 42, .. }),
            ..
        }
    ));
    assert!(matches!(
        &members[3],
        TypeExpr::Value {
            value: TypeValue::Int(IntLit { value: -1, .. }),
            ..
        }
    ));
    assert!(
        matches!(&members[4], TypeExpr::Value { value: TypeValue::Float(FloatLit { width: Some(width), .. }), .. } if width == "f32")
    );
    assert!(matches!(
        &members[5],
        TypeExpr::Value {
            value: TypeValue::Duration(DurationLit {
                nanos: 250_000_000,
                ..
            }),
            ..
        }
    ));
    assert!(
        matches!(&members[6], TypeExpr::Value { value: TypeValue::String(StrLit { value, .. }), .. } if value == "ready")
    );
    assert!(
        matches!(&members[7], TypeExpr::Value { value: TypeValue::Char(CharLit { value, .. }), .. } if value == "x")
    );
    assert!(matches!(
        &members[8],
        TypeExpr::Value {
            value: TypeValue::Null(_),
            ..
        }
    ));
}

#[test]
fn temporal_literals_and_structural_shape_preserve_source_and_modifiers() {
    let source = "type State = Date(2026, 12, 25);\n\
         type User = { inmut id: String; name?: String; mut active: Boolean };\n\
         fn main(): Void { }";
    let p = program(source);
    let TypeExpr::Value {
        value: TypeValue::Temporal { kind, text },
        span,
    } = p.type_aliases[0]
        .target
        .expression
        .as_deref()
        .expect("temporal literal node is preserved")
    else {
        panic!("Date constructor should produce a temporal literal type node");
    };
    assert_eq!(*kind, TemporalType::Date);
    assert_eq!(text, "2026-12-25");
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        "Date(2026, 12, 25)"
    );

    let TypeExpr::Object { properties, .. } = p.type_aliases[1]
        .target
        .expression
        .as_deref()
        .expect("object shape node is preserved")
    else {
        panic!("object type syntax should produce a shape node");
    };
    assert_eq!(properties.len(), 3);
    assert!(properties[0].readonly);
    assert!(!properties[0].optional);
    assert!(properties[1].optional);
    assert!(!properties[1].readonly);
    assert!(!properties[2].readonly);
}

#[test]
fn direct_iso_temporal_values_are_rejected_in_type_position() {
    for source in [
        "type D = 2026-12-25; fn main(): Void { }",
        "type T = 09:30; fn main(): Void { }",
        "type DT = 2026-12-25 09:30; fn main(): Void { }",
    ] {
        assert!(!errors(source).is_empty(), "accepted {source}");
    }
}

#[test]
fn temporal_constructor_type_values_accept_only_direct_components() {
    let source = "type D = Date(2026, 12, 25); type T = Time(9, 30, 15, 250000000); type DT = DateTime(Date(2026, 12, 25), Time(9, 30));\nfn main(): Void { }";
    let p = program(source);
    let expected = [
        (TemporalType::Date, "2026-12-25", "Date(2026, 12, 25)"),
        (
            TemporalType::Time,
            "09:30:15.25",
            "Time(9, 30, 15, 250000000)",
        ),
        (
            TemporalType::DateTime,
            "2026-12-25 09:30",
            "DateTime(Date(2026, 12, 25), Time(9, 30))",
        ),
    ];
    for (alias, (expected_kind, expected_text, expected_source)) in
        p.type_aliases.iter().zip(expected)
    {
        let Some(TypeExpr::Value {
            value: TypeValue::Temporal { kind, text },
            span,
        }) = alias.target.expression.as_deref()
        else {
            panic!(
                "expected temporal constructor type value for {}",
                alias.name.name
            );
        };
        assert_eq!(*kind, expected_kind);
        assert_eq!(text, expected_text);
        assert_eq!(
            &source[span.start as usize..span.end as usize],
            expected_source
        );
    }
}

#[test]
fn temporal_type_constructors_reject_calls_and_computed_components() {
    for source in [
        "type Today = Date.today();\nfn main(): Void { }",
        "type Offset = Date(2026 + 1, 12, 25);\nfn main(): Void { }",
        "type Clock = Time(next_hour(), 30);\nfn main(): Void { }",
        "type Moment = DateTime(make_date(), Time(9, 30));\nfn main(): Void { }",
    ] {
        let output = errors(source);
        assert!(output.contains("error[E0301]"), "{source}: {output}");
    }
}

#[test]
fn invalid_structural_type_rejects_duplicate_property_names() {
    let output = errors("type User = { id: String; id?: Int32 };\nfn main(): Void { }");
    assert!(
        output.contains("duplicate structural property `id`"),
        "{output}"
    );
}

#[test]
fn invalid_structural_type_modifier_reports_its_position() {
    let output = errors("type User = { inmut::shared id: String };\nfn main(): Void { }");
    assert!(
        output.contains("expected `strict` after `inmut::` in a type shape"),
        "{output}"
    );
}

#[test]
fn call_shaped_singleton_type_syntax_is_rejected() {
    let empty = errors("type Empty = const();\nfn main(): Void { }");
    assert!(empty.contains("direct literals"), "{empty}");

    let malformed = errors("type Bad = const(Date(, 12, 25));\nfn main(): Void { }");
    assert!(malformed.contains("direct literals"), "{malformed}");

    let incomplete = errors("type Open = const(Date(2026, 12, 25);\nfn main(): Void { }");
    assert!(incomplete.contains("direct literals"), "{incomplete}");
}

#[test]
fn invalid_incomplete_constant_type_recovers_at_the_next_declaration() {
    let source = SourceFile::new(
        "types.zrk",
        "type Open = const(Date(2026, 12, 25);\nfn main(): Void { }",
    );
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    let parsed = parse(&source, &tokens, &mut sink);

    assert!(sink.has_errors());
    assert!(
        parsed
            .functions
            .iter()
            .any(|function| function.name.name == "main"),
        "an incomplete const type must not hide later declarations"
    );
    assert!(sink.render(RenderStyle::Human).contains("direct literals"));
}

#[test]
fn invalid_nested_type_recovers_at_the_next_declaration() {
    let source = SourceFile::new(
        "types.zrk",
        "type Open = List<{ active: true | false;\nfn preserved(): Void { }",
    );
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    let parsed = parse(&source, &tokens, &mut sink);

    assert!(
        sink.has_errors(),
        "the incomplete nested type must be diagnosed"
    );
    assert!(
        parsed
            .functions
            .iter()
            .any(|function| function.name.name == "preserved"),
        "an incomplete nested type must not hide a later function declaration"
    );
}

#[test]
fn valid_union_type_on_a_field() {
    let p = program("class Box { value: String | Int32; }\nfn main(): Void { }");
    assert_eq!(p.classes[0].fields[0].ty.union_with.len(), 1);
}

#[test]
fn invalid_union_type_missing_an_alternative() {
    let output = errors("fn f(x: String | ): Void { }\nfn main(): Void { }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

#[test]
fn valid_generic_arguments_admit_recursive_type_expressions() {
    let p = program(
        "class Box<T> { value: T; }\n\
         class Holder { b: Box<A | B>; c: Box<A & B>; }\n\
         fn main(): Void { }",
    );
    let holder = &p.classes[1];
    assert_eq!(holder.fields[0].ty.arguments[0].union_with.len(), 1);
    assert_eq!(holder.fields[1].ty.arguments[0].intersection_with.len(), 1);
}

// --- Abstract classes ----------------------------------------------------------

#[test]
fn valid_abstract_class_declaration() {
    let p = program(
        "abstract class Shape { name: String; abstract  area(): Int32; }
         fn main(): Void { }",
    );
    let a = &p.classes[0];

    assert_eq!(a.kind, ClassKind::Abstract);
    assert_eq!(a.fields.len(), 1);
    assert_eq!(a.methods.len(), 1);
    assert!(a.methods[0].is_abstract);
    assert!(a.methods[0].body.is_none());
    assert!(a.constructors.is_empty());
}

#[test]
fn invalid_abstract_method_outside_an_abstract_class_still_states_its_phase() {
    // An ordinary class does not gain `abstract fn` just because the parser
    // now accepts it inside `abstract class`.
    let output = errors("class Shape { abstract  area(): Int32; }\nfn main(): Void { }");
    assert!(
        output.contains(codes::ABSTRACT_OUTSIDE_ABSTRACT_CLASS.as_str()),
        "{output}"
    );
    assert!(output.contains("abstract"), "{output}");
}

#[test]
fn invalid_abstract_method_with_a_body() {
    let output = errors(
        "abstract class Shape { abstract  area(): Int32 { return 1; } }
         fn main(): Void { }",
    );
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

// --- Contracts and class value-bearing declarations -------------------------

#[test]
fn valid_contract_declaration() {
    let p = program("contract Point { x: Float64; y: Float64; }\nfn main(): Void { }");

    assert_eq!(p.contracts[0].name.name, "Point");
    assert_eq!(p.contracts[0].properties.len(), 2);
}

#[test]
fn valid_class_with_a_method() {
    let p = program(
        "class Point { x: Float64; y: Float64;  length(): Float64 { return this.x; } }
         fn main(): Void { }",
    );
    assert_eq!(p.classes[0].methods.len(), 1);
}

#[test]
fn invalid_record_without_a_name() {
    let output = errors("record { }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

#[test]
fn valid_value_does_not_stop_being_an_ordinary_identifier() {
    // `value` is an ordinary identifier: there is no `value` keyword.
    let stmts = statements("mut value = 1;");
    let Stmt::Let(l) = &stmts[0] else {
        panic!("expected a declaration");
    };
    assert_eq!(l.pattern.binding_name().unwrap(), "value");
}

#[test]
fn invalid_unclosed_record() {
    let output = errors("record UserId { value: Int32\nfn main(): Void { }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

// --- Enums and match -------------------------------------------------------

#[test]
fn valid_enum_declaration() {
    let p = program("enum Direction { North, South, East, West }\nfn main(): Void { }");
    let e = &p.enums[0];

    assert_eq!(e.name.name, "Direction");
    assert_eq!(e.variants.len(), 4);
    assert_eq!(e.variants[0].name.name, "North");
    assert!(e.variants[0].associated.is_empty());
    assert!(e.variants[0].mapping.is_none());
    assert!(!e.shared);
}

#[test]
fn valid_enum_variant_as_a_value() {
    assert_eq!(shape(&expression("Direction.North")), "Direction.North");
}

#[test]
fn valid_match_as_an_expression() {
    let e = expression("match d { Direction.North => 1, _ => 0 }");
    let Expr::Match(m) = &e else {
        panic!("expected a match, got {e:?}");
    };
    assert_eq!(m.arms.len(), 2);
    assert!(matches!(m.arms[0].pattern, Pattern::Variant(_)));
    assert!(matches!(m.arms[1].pattern, Pattern::Wildcard(_)));
}

#[test]
fn valid_variant_pattern_destructures_associated_data() {
    let e = expression("match s { Shape.Circle(radius) => radius, Shape.Point => 0, _ => 0 }");
    let Expr::Match(m) = &e else {
        panic!("expected a match, got {e:?}");
    };
    let Pattern::Variant(v) = &m.arms[0].pattern else {
        panic!("expected a variant pattern, got {:?}", m.arms[0].pattern);
    };
    assert_eq!(v.variant.name, "Circle");
    assert_eq!(v.bindings.len(), 1);
    assert!(matches!(v.bindings[0], Pattern::Binding(_)));

    let Pattern::Variant(bare) = &m.arms[1].pattern else {
        panic!("expected a variant pattern, got {:?}", m.arms[1].pattern);
    };
    assert!(bare.bindings.is_empty());
}

#[test]
fn valid_match_as_a_statement() {
    let stmts = statements("match d { _ => { } }");
    let Stmt::Expr(e) = &stmts[0] else {
        panic!("expected an expression statement, got {:?}", stmts[0]);
    };
    assert!(matches!(e.expr, Expr::Match(_)));
}

#[test]
fn valid_patterns_cover_the_forms_of_this_phase() {
    let e = expression(
        "match x { 1 => a, \"s\" => b, 'x' => c, true => d, null => e, other => f, _ => g }",
    );
    let Expr::Match(m) = &e else {
        panic!("expected a match");
    };
    assert!(matches!(m.arms[0].pattern, Pattern::Int(_)));
    assert!(matches!(m.arms[1].pattern, Pattern::Str(_)));
    assert!(matches!(m.arms[2].pattern, Pattern::Char(_)));
    assert!(matches!(m.arms[3].pattern, Pattern::Bool(_)));
    assert!(matches!(m.arms[4].pattern, Pattern::Null(_)));
    assert!(matches!(m.arms[5].pattern, Pattern::Binding(_)));
    assert!(matches!(m.arms[6].pattern, Pattern::Wildcard(_)));
}

#[test]
fn valid_float_patterns_preserve_width_and_negative_spelling() {
    let e = expression("match x { 1.5f32 => a, -0.0f64 => b, _ => c }");
    let Expr::Match(m) = &e else {
        panic!("expected a match");
    };
    let Pattern::Float(positive) = &m.arms[0].pattern else {
        panic!("expected a Float pattern");
    };
    assert_eq!(positive.text, "1.5");
    assert_eq!(positive.width.as_deref(), Some("f32"));
    let Pattern::Float(negative_zero) = &m.arms[1].pattern else {
        panic!("expected a negative Float pattern");
    };
    assert_eq!(negative_zero.text, "-0.0");
    assert_eq!(negative_zero.width.as_deref(), Some("f64"));
}

#[test]
fn valid_temporal_patterns_preserve_duration_and_constructor_expressions() {
    let e = expression("match x { 250ms => a, Date(2026, 12, 25) => b, Time(9, 30) => c, _ => d }");
    let Expr::Match(m) = &e else {
        panic!("expected a match");
    };
    let Pattern::Duration(duration) = &m.arms[0].pattern else {
        panic!("expected a Duration pattern");
    };
    assert_eq!(duration.nanos, 250_000_000);
    let Pattern::Constant(date) = &m.arms[1].pattern else {
        panic!("expected a deterministic constructor pattern");
    };
    assert!(matches!(date, Expr::Call(_)));
    let Pattern::Constant(time) = &m.arms[2].pattern else {
        panic!("expected a deterministic constructor pattern");
    };
    assert!(matches!(time, Expr::Call(_)));
}

#[test]
fn valid_match_with_binding() {
    let e = expression("match File.open(path) with file { Ok(file) => a, Error(error) => b }");
    let Expr::Match(m) = &e else {
        panic!("expected a match");
    };
    assert_eq!(
        m.with_binding.as_ref().map(|i| i.name.as_str()),
        Some("file")
    );
    assert!(matches!(m.arms[0].pattern, Pattern::Variant(_)));
}

#[test]
fn valid_match_without_with_binding_is_still_none() {
    let e = expression("match x { _ => a }");
    let Expr::Match(m) = &e else {
        panic!("expected a match");
    };
    assert!(m.with_binding.is_none());
}

// --- Nullability -----------------------------------------------------------

#[test]
fn valid_nullable_type_annotation() {
    let stmts = statements("mut name: String? = null;");
    let Stmt::Let(l) = &stmts[0] else {
        panic!("expected a declaration");
    };
    let ty = l.ty.as_ref().expect("annotated");
    assert_eq!(ty.name, "String");
    assert!(ty.nullable);
    assert!(matches!(l.init, Some(Expr::Null(_))));
}

#[test]
fn valid_coalescing_binds_tighter_than_logical_operators() {
    assert_eq!(shape(&expression("a ?? b || c")), "((a ?? b) || c)");
}

#[test]
fn valid_coalescing_binds_tighter_than_comparison() {
    // Otherwise `name ?? "x" == "x"` would coalesce against a boolean, which
    // is the C# gotcha this precedence avoids.
    assert_eq!(shape(&expression("a ?? b == c")), "((a ?? b) == c)");
}

// --- Modules ---------------------------------------------------------------

#[test]
fn valid_import_from_a_local_path() {
    let p = program("import { User, Role } from \"./domain/user\";\nfn main(): Void { }");
    let i = &p.imports[0];

    assert_eq!(i.names.len(), 2);
    assert_eq!(i.names[0].name.name, "User");
    assert!(matches!(&i.source, ImportSource::Local { path, .. } if path == "./domain/user"));
}

#[test]
fn valid_import_with_alias() {
    let p = program("import { Role -> DomainRole } from \"./user\";\nfn main(): Void { }");
    let name = &p.imports[0].names[0];

    assert_eq!(name.name.name, "Role");
    assert_eq!(name.bound_name().name, "DomainRole");
}

#[test]
fn valid_import_from_a_standard_module() {
    let p = program("import { stdout } from std.io;\nfn main(): Void { }");
    assert!(matches!(&p.imports[0].source, ImportSource::Package { path, .. } if path == "std.io"));
}

#[test]
fn valid_import_from_an_external_package_and_its_module() {
    let p =
        program("import { clear } from acme.cli::terminal;\nfn main(): Void { terminal.clear(); }");
    assert!(
        matches!(&p.imports[0].source, ImportSource::Package { path, .. } if path == "acme.cli::terminal")
    );
    let Stmt::Expr(ExprStmt {
        expr: Expr::Call(call),
        ..
    }) = &p.functions[0].body.statements[0]
    else {
        panic!("expected qualified call");
    };
    let Expr::Field(field) = &*call.callee else {
        panic!("expected module access");
    };
    assert_eq!(field.access, FieldAccess::Dot);
}

#[test]
fn valid_package_inline_module_and_root_reexport() {
    let p = program(
        "package std.io;\nshare mod stdout { fn println(): Void { } }\nshare mod stdin from \"./stdin\";",
    );
    assert_eq!(p.package.as_ref().unwrap().path, "std.io");
    assert!(p.modules[0].shared);
    assert_eq!(p.modules[0].name.name, "stdout");
    assert_eq!(p.module_reexports[0].source_path, "./stdin");
}

#[test]
fn valid_module_type_is_retained() {
    let p = program("fn main(value: model.User): Void { }");
    assert_eq!(p.functions[0].params[0].ty.name, "model.User");
}

#[test]
fn valid_qualified_stdout_call_is_an_ordinary_call() {
    // `stdout.println(...)` is a call through the `stdout` module; only the
    // lowering knows the bundled standard-library body.
    let p = program("fn main(): Void { stdout.println(\"ready\"); }");
    assert!(matches!(
        &p.functions[0].body.statements[0],
        Stmt::Expr(ExprStmt { expr, .. }) if !matches!(expr, Expr::Println(_))
    ));
}

#[test]
fn valid_use_declaration() {
    let p = program("use stdout;\nfn main(): Void { }");
    assert_eq!(p.uses[0].name.name, "stdout");
}

#[test]
fn valid_share_marks_the_declaration() {
    let p = program("share fn helper(): Void { }\nshare enum E { A }\nfn main(): Void { }");
    assert!(p.functions[0].shared);
    assert!(p.enums[0].shared);
    assert!(!p.functions[1].shared);
}

// --- Location --------------------------------------------------------------

#[test]
fn valid_every_node_exposes_its_span() {
    let source = SourceFile::new("test.zrk", "fn main(): Void { mut x = 42; }");
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    let p = parse(&source, &tokens, &mut sink);

    let f = &p.functions[0];
    assert_eq!(source.slice(f.name.span), "main");
    assert_eq!(source.slice(f.return_type.as_ref().unwrap().span), "Void");

    let Stmt::Let(l) = &f.body.statements[0] else {
        panic!("expected a declaration");
    };
    assert_eq!(source.slice(l.pattern.span()), "x");
    assert_eq!(source.slice(l.init.as_ref().unwrap().span()), "42");
}

// --- Recovery -----------------------------------------------------------

#[test]
fn invalid_one_error_does_not_prevent_parsing_the_rest() {
    let source = SourceFile::new("test.zrk", "fn a(): Void;\nfn b(): Void { }");
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    let p = parse(&source, &tokens, &mut sink);

    assert!(sink.has_errors());
    assert!(
        p.functions.iter().any(|f| f.name.name == "b"),
        "the valid function after the error must still parse"
    );
}

#[test]
fn invalid_the_parser_always_terminates() {
    // Pathological inputs: what matters is that they do not hang.
    for source_text in ["fn", "fn main(", "fn main(): { {{{", "}}}", "((((", "= = ="] {
        let source = SourceFile::new("test.zrk", source_text);
        let mut sink = DiagnosticSink::new();
        let tokens = tokenize(&source, &mut sink);
        parse(&source, &tokens, &mut sink);
    }
}

// --- No duplicate errors -------------------------------------------------

#[test]
fn invalid_a_token_that_cannot_start_an_expression_is_reported_once() {
    let source = SourceFile::new("test.zrk", "fn main(): Void { mut x = ; }");
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    parse(&source, &tokens, &mut sink);

    let expected_count = sink
        .diagnostics()
        .iter()
        .filter(|d| d.message.contains("expected an expression"))
        .count();

    assert_eq!(
        expected_count,
        1,
        "the same token must not be reported twice:\n{}",
        sink.render(RenderStyle::Human)
    );
}

// --- Diagnostic ordering ----------------------------------------------

#[test]
fn invalid_diagnostics_come_out_in_source_order() {
    // The lexical error is on line 3 and the syntactic one on line 2. Stages
    // emit all lexing first, so without sorting they would come out reversed.
    let source_text = "fn main(): Void {\n    fn helper(): Void { }\n    mut x = 123abc;\n}\n";
    let source = SourceFile::new("test.zrk", source_text);
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    parse(&source, &tokens, &mut sink);

    let output = sink.render(RenderStyle::Human);
    let line_2 = output
        .find(":2:")
        .expect("there must be an error on line 2");
    let line_3 = output
        .find(":3:")
        .expect("there must be an error on line 3");

    assert!(
        line_2 < line_3,
        "diagnostics must come out top to bottom:\n{output}"
    );
}

#[test]
fn valid_a_negative_literal_is_one_literal() {
    // Otherwise `-2147483648` would be rejected: its magnitude does not fit in
    // `Int32` even though the value does.
    let e = expression("-2147483648");
    let Expr::Int(lit) = &e else {
        panic!("expected an integer literal, got {e:?}");
    };
    assert_eq!(lit.value, -2_147_483_648);
}

#[test]
fn valid_negation_of_a_name_is_still_unary() {
    assert_eq!(shape(&expression("-x")), "(-x)");
}

#[test]
fn invalid_nesting_beyond_the_limit_is_reported_not_crashed() {
    // Recursive descent costs stack: without a limit this aborts the process
    // with no diagnostic at all.
    let source = format!(
        "fn main(): Void {{ mut x = {}1{}; }}",
        "(".repeat(500),
        ")".repeat(500)
    );
    let output = errors(&source);

    assert!(
        output.contains(codes::NESTING_TOO_DEEP.as_str()),
        "{}",
        &output[..200.min(output.len())]
    );
}

#[test]
fn invalid_recursive_callable_type_nesting_is_reported_not_crashed() {
    let mut nested = "Int32".to_owned();
    for _ in 0..270 {
        nested = format!("Fn({nested}) => Void");
    }
    let source = format!("type Deep = {nested};\nfn main(): Void {{ }}");
    let output = errors(&source);
    assert!(
        output.contains(codes::NESTING_TOO_DEEP.as_str()),
        "nested callable types must stop at the parser recursion limit: {}",
        &output[..500.min(output.len())]
    );
}

#[test]
fn valid_float_literal_shapes() {
    assert_eq!(shape(&expression("1.5")), "1.5");
    assert_eq!(shape(&expression("6.02e23")), "6.02e23");
    assert_eq!(shape(&expression("1.5f32")), "1.5f32");
}

#[test]
fn valid_duration_literal_becomes_nanoseconds() {
    match expression("250ms") {
        Expr::Duration(d) => assert_eq!(d.nanos, 250_000_000),
        other => panic!("expected a duration literal, got {other:?}"),
    }
    match expression("1.5s") {
        Expr::Duration(d) => assert_eq!(d.nanos, 1_500_000_000),
        other => panic!("expected a duration literal, got {other:?}"),
    }
    match expression("0.25s") {
        Expr::Duration(d) => assert_eq!(d.nanos, 250_000_000),
        other => panic!("expected a duration literal, got {other:?}"),
    }
    match expression("2h") {
        Expr::Duration(d) => assert_eq!(d.nanos, 7_200_000_000_000),
        other => panic!("expected a duration literal, got {other:?}"),
    }
}

#[test]
fn valid_char_literal_shapes() {
    assert_eq!(shape(&expression("'a'")), "'a'");
    assert_eq!(shape(&expression("'é'")), "'é'");
}

#[test]
fn valid_ordinary_string_is_unaffected_by_interpolation() {
    assert_eq!(shape(&expression("\"hola\"")), "\"hola\"");
}

#[test]
fn valid_string_interpolation_parses_its_parts_in_order() {
    assert_eq!(
        shape(&expression(r#""a {1} b {2} c""#)),
        r#"interp("a ", 1, " b ", 2, " c")"#
    );
}

#[test]
fn valid_string_interpolation_escaped_brace_is_literal_text() {
    assert_eq!(
        shape(&expression(r#""\{not interpolated\}""#)),
        r#""{not interpolated}""#
    );
}

#[test]
fn valid_string_interpolation_embeds_a_full_expression() {
    // The braces count depth, so a nested `{...}` inside the expression —
    // here, a lambda's own block — does not close the interpolation early.
    assert_eq!(
        shape(&expression(r#""{1 + 2 * 3}""#)),
        "interp((1 + (2 * 3)))"
    );
}

// --- Clases ------------------------------------------------------------------

#[test]
fn valid_class_with_fields_constructor_and_method() {
    let p = program(
        "class User {
             inmut id: Int32;
             name: String;

             construct(id: Int32, name: String) {
                 this.id = id;
                 this.name = name;
             }

              greeting(): String { return this.name; }
         }
         fn main(): Void { }",
    );

    let class = &p.classes[0];
    assert_eq!(class.name.name, "User");
    assert_eq!(class.fields.len(), 2);
    assert_eq!(class.constructors.len(), 1);
    assert_eq!(class.constructors[0].params.len(), 2);
    assert_eq!(class.methods.len(), 1);
    assert_eq!(class.methods[0].name.name, "greeting");
}

#[test]
fn valid_unmodified_field_is_public_mut() {
    // `LANGUAGE_SPEC` section 7: a field with no modifiers is `public mut`.
    let p = program("class User { name: String; }\nfn main(): Void { }");
    let field = &p.classes[0].fields[0];

    assert_eq!(field.visibility, Visibility::Public);
    assert_eq!(field.mutability, Mutability::Mutable);
    assert!(!field.explicit_modifiers);
}

#[test]
fn valid_explicit_modifiers_mean_the_same_and_say_so() {
    let p = program("class User { public mut name: String; }\nfn main(): Void { }");
    let field = &p.classes[0].fields[0];

    assert_eq!(field.visibility, Visibility::Public);
    assert_eq!(field.mutability, Mutability::Mutable);
    assert!(field.explicit_modifiers, "the source did write them");
}

#[test]
fn valid_field_visibility_and_mutability() {
    let p = program(
        "class User { private inmut id: Int32; protected mut role: String; }
         fn main(): Void { }",
    );
    let fields = &p.classes[0].fields;

    assert_eq!(fields[0].visibility, Visibility::Private);
    assert_eq!(fields[0].mutability, Mutability::Immutable);
    assert_eq!(fields[1].visibility, Visibility::Protected);
    assert_eq!(fields[1].mutability, Mutability::Mutable);
}

#[test]
fn valid_several_constructors() {
    // `LANGUAGE_SPEC` section 7 admits more than one when their effective
    // signatures differ. Which ones are valid is a semantic question.
    let p = program(
        "class Point {
             x: Int32;
             construct(x: Int32) { this.x = x; }
             construct() { this.x = 0; }
         }
         fn main(): Void { }",
    );

    assert_eq!(p.classes[0].constructors.len(), 2);
}

#[test]
fn valid_shared_class() {
    let p = program("share class User { name: String; }\nfn main(): Void { }");
    assert!(p.classes[0].shared);
}

#[test]
fn invalid_class_without_a_name() {
    let output = errors("class { }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

#[test]
fn invalid_field_without_a_type() {
    let output = errors("class User { name; }\nfn main(): Void { }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

// --- Genéricos -----------------------------------------------------------

#[test]
fn valid_class_type_parameter() {
    let p = program("class Box<T> { value: T; }\nfn main(): Void { }");
    let class = &p.classes[0];

    assert_eq!(class.type_params.len(), 1);
    assert_eq!(class.type_params[0].name.name, "T");
    assert!(class.type_params[0].constraints.is_empty());
}

#[test]
fn valid_contract_type_parameter() {
    let p = program("contract Box<out T> {  value(): T; }\nfn main(): Void { }");
    let contract = &p.contracts[0];

    assert_eq!(contract.type_params.len(), 1);
    assert_eq!(contract.type_params[0].name.name, "T");
    assert_eq!(contract.type_params[0].variance, Variance::Out);
}

#[test]
fn valid_enum_type_parameter() {
    let p = program("enum Box<T> { Full(value: T), Empty }\nfn main(): Void { }");
    let e = &p.enums[0];

    assert_eq!(e.type_params.len(), 1);
    assert_eq!(e.type_params[0].name.name, "T");
}

#[test]
fn valid_implements_with_type_arguments() {
    let p = program(
        "class Counter implements Iterable<Int32> { construct() { } }\nfn main(): Void { }",
    );
    let implements = &p.classes[0].implements;

    assert_eq!(implements.len(), 1);
    assert_eq!(implements[0].name, "Iterable");
    assert_eq!(implements[0].arguments.len(), 1);
    assert_eq!(implements[0].arguments[0].name, "Int32");
}

#[test]
fn valid_contract_keyword_creates_contract_declaration() {
    let parsed = program("contract Named { label(): String; }\nfn main(): Void { }");
    assert_eq!(parsed.contracts.len(), 1);
    assert_eq!(parsed.contracts[0].name.name, "Named");
    assert_eq!(parsed.contracts[0].kind, ContractKind::Contract);
}

#[test]
fn interface_keyword_reports_the_contract_migration() {
    let output = errors("interface Named { label(): String; }\nfn main(): Void { }");
    assert!(
        output.contains("`interface` has been replaced by `contract`"),
        "{output}"
    );
    assert!(
        output.contains("replace `interface` with `contract`"),
        "{output}"
    );
}

#[test]
fn record_declaration_explains_available_migration_paths() {
    let output = errors("record Point { x: Int32; y: Int32; }\nfn main(): Void { }");
    assert!(
        output.contains("`record` declarations have been removed"),
        "{output}"
    );
    assert!(
        output.contains("contract` plus an `Object` literal"),
        "{output}"
    );
    assert!(output.contains("class, tuple, or enum"), "{output}");
}

#[test]
fn contract_parses_required_properties_and_operations() {
    let parsed = program(
        "contract Named { name: String; mut age: Int32; label(): String; }\nfn main(): Void { }",
    );
    assert_eq!(parsed.contracts[0].properties.len(), 2);
    assert_eq!(parsed.contracts[0].properties[0].name.name, "name");
    assert_eq!(parsed.contracts[0].methods[0].name.name, "label");
}

#[test]
fn valid_type_parameter_with_combined_constraints() {
    let p = program("class Box<T from Clone & Serializable> { value: T; }\nfn main(): Void { }");
    let constraints = &p.classes[0].type_params[0].constraints;

    assert_eq!(constraints.len(), 2);
    assert_eq!(constraints[0].name, "Clone");
    assert_eq!(constraints[1].name, "Serializable");
}

#[test]
fn valid_generic_function_and_method() {
    let p = program(
        "fn identity<T>(value: T): T { return value; }
         class Box<T> { value: T;  get<U>(other: U): U { return other; } }
         fn main(): Void { }",
    );

    assert_eq!(p.functions[0].type_params[0].name.name, "T");
    assert_eq!(p.classes[0].methods[0].type_params[0].name.name, "U");
}

#[test]
fn valid_type_arguments_on_a_type_reference() {
    let p = program("class Box<T> { value: Array<T>; }\nfn main(): Void { }");
    let ty = &p.classes[0].fields[0].ty;

    assert_eq!(ty.name, "Array");
    assert_eq!(ty.arguments.len(), 1);
    assert_eq!(ty.arguments[0].name, "T");
}

#[test]
fn valid_nested_type_arguments_split_the_shift_right_token() {
    // The lexer emits `>>` as one token (`token.rs` explains why), so this
    // exercises the parser splitting it back into two `>` to close both
    // levels of nesting.
    let p = program("class Nested { value: Box<Box<Int32>>; }\nfn main(): Void { }");
    let ty = &p.classes[0].fields[0].ty;

    assert_eq!(ty.name, "Box");
    assert_eq!(ty.arguments[0].name, "Box");
    assert_eq!(ty.arguments[0].arguments[0].name, "Int32");
}

#[test]
fn valid_nullable_generic_type() {
    let p = program("class Holder { value: Box<Int32>?; }\nfn main(): Void { }");
    let ty = &p.classes[0].fields[0].ty;

    assert!(ty.nullable);
    assert_eq!(ty.arguments[0].name, "Int32");
}

#[test]
fn invalid_unclosed_type_parameter_list() {
    let output = errors("class Box<T { value: T; }\nfn main(): Void { }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

#[test]
fn invalid_unclosed_type_argument_list() {
    let output = errors("class Box { value: Array<Int32; }\nfn main(): Void { }");
    assert!(
        output.contains(codes::UNEXPECTED_TOKEN.as_str()),
        "{output}"
    );
}

#[test]
fn valid_declared_variance_on_a_type_parameter() {
    let p = program("class Box<out T> { value: T; }\nfn main(): Void { }");
    assert_eq!(p.classes[0].type_params[0].variance, Variance::Out);

    let p = program("class Sink<in T> { value: T; }\nfn main(): Void { }");
    assert_eq!(p.classes[0].type_params[0].variance, Variance::In);
}

#[test]
fn valid_type_parameter_without_variance_is_invariant() {
    let p = program("class Box<T> { value: T; }\nfn main(): Void { }");
    assert_eq!(p.classes[0].type_params[0].variance, Variance::Invariant);
}

// --- Phase 4e: unsafe/Pointer<T>/commit/extern -----------------------------

#[test]
fn valid_unsafe_fn_modifier() {
    let p = program("unsafe fn danger(): Void { }");
    assert!(p.functions[0].is_unsafe);
}

#[test]
fn valid_unsafe_block_statement() {
    let stmts = statements("unsafe { mut x: Int32 = 1; }");
    assert!(matches!(stmts[0], Stmt::Unsafe(_)));
}

#[test]
fn valid_unsafe_block_expression() {
    let e = expression("unsafe { 1 }");
    assert!(matches!(e, Expr::Unsafe(_)));
}

#[test]
fn valid_commit_block_nested_in_unsafe() {
    let stmts = statements("unsafe { commit { mut x: Int32 = 1; } }");
    let Stmt::Unsafe(u) = &stmts[0] else {
        panic!("expected an unsafe block")
    };
    assert!(matches!(u.body.statements[0], Stmt::Commit(_)));
}

#[test]
fn valid_bare_commit_block_parses() {
    // The grammar parses a bare `commit {}` outside `unsafe` too — the
    // "only inside unsafe" rule is the checker's job (tasks.md 3.3).
    let stmts = statements("commit { mut x: Int32 = 1; }");
    assert!(matches!(stmts[0], Stmt::Commit(_)));
}

#[test]
fn valid_extern_c_fn_declaration() {
    let p = program("extern \"C\" fn strlen(s: Pointer<Byte>): UInt64;\nfn main(): Void { }");
    assert_eq!(p.externs.len(), 1);
    assert_eq!(p.externs[0].name.name, "strlen");
    assert_eq!(p.externs[0].convention.value, "C");
    assert_eq!(p.externs[0].params[0].ty.name, "Pointer");
    assert_eq!(p.externs[0].return_type.name, "UInt64");
}

#[test]
fn invalid_extern_unsupported_convention() {
    let output = errors("extern \"system\" fn f(): Void;\nfn main(): Void { }");
    assert!(
        output.contains(zirk_parser::codes::EXTERN_BAD_CONVENTION.as_str()),
        "{output}"
    );
}

#[test]
fn invalid_extern_with_body() {
    let output = errors("extern \"C\" fn f(): Void { }\nfn main(): Void { }");
    assert!(
        output.contains(zirk_parser::codes::EXTERN_HAS_BODY.as_str()),
        "{output}"
    );
}

#[test]
fn valid_pointer_type_in_every_position() {
    let p = program(
        "class Holder { value: Pointer<Int32>; }\nfn take(p: Pointer<Int32>): Pointer<Int32> { return p; }",
    );
    assert_eq!(p.classes[0].fields[0].ty.name, "Pointer");
    assert_eq!(p.classes[0].fields[0].ty.arguments[0].name, "Int32");
    assert_eq!(p.functions[0].params[0].ty.name, "Pointer");
    assert_eq!(p.functions[0].return_type.as_ref().unwrap().name, "Pointer");
}

// --- `task` / `await` / `select` were removed (`remove-task-await-model`) ---

#[test]
fn invalid_task_is_a_removed_construct() {
    for source in [
        "fn main(): Void { task f(1); }",
        "fn main(): Void { task 42; }",
    ] {
        let output = errors(source);
        assert!(
            output.contains(codes::REMOVED_CONSTRUCT.as_str()),
            "{output}"
        );
        assert!(output.contains("`task` was removed"), "{output}");
        assert!(output.contains("concurrent"), "{output}");
        assert!(
            !output.contains(codes::UNEXPECTED_TOKEN.as_str()),
            "{output}"
        );
    }
}

#[test]
fn invalid_await_is_a_removed_construct() {
    let output = errors("fn main(): Void { mut h = 0; _ = await h; }");
    assert!(
        output.contains(codes::REMOVED_CONSTRUCT.as_str()),
        "{output}"
    );
    assert!(output.contains("`await` was removed"), "{output}");
}

#[test]
fn invalid_select_is_a_removed_construct() {
    let output = errors("fn main(): Void { select { } }");
    assert!(
        output.contains(codes::REMOVED_CONSTRUCT.as_str()),
        "{output}"
    );
    assert!(output.contains("`select` was removed"), "{output}");
}

#[test]
fn valid_task_and_select_are_ordinary_identifiers() {
    // The words are free again: only their construct-shaped form is diagnosed.
    let stmts = statements("mut task = 1; mut select = 2; task = select;");
    assert_eq!(stmts.len(), 3);
}

#[test]
fn invalid_select_and_cancellation_shield_are_removed_constructs() {
    for (source, construct) in [
        ("fn main(): Void { select { } }", "select"),
        (
            "fn main(): Void { cancellation shield { } }",
            "cancellation shield",
        ),
    ] {
        let output = errors(source);
        assert!(
            output.contains(codes::REMOVED_CONSTRUCT.as_str()),
            "{output}"
        );
        assert!(output.contains(construct), "{output}");
        assert!(
            !output.contains(codes::UNEXPECTED_TOKEN.as_str()),
            "{output}"
        );
    }
}

// --- Structured concurrency (`concurrent-blocks-and-timers`) --------------

#[test]
fn valid_concurrent_block_records_direct_bindings() {
    let p = program("fn main(): Void { concurrent { inmut a = load(); mut b = save(); } }");
    let Stmt::Concurrent(scope) = &p.functions[0].body.statements[0] else {
        panic!("expected a concurrent statement");
    };
    assert_eq!(scope.bindings.len(), 2);
    assert_eq!(scope.bindings[0].name.name, "a");
    assert_eq!(scope.bindings[1].name.name, "b");
}

#[test]
fn valid_spawn_expression_and_block_parse() {
    let p = program("fn main(): Void { concurrent { inmut h = spawn work(); spawn { work(); } } }");
    let Stmt::Concurrent(scope) = &p.functions[0].body.statements[0] else {
        panic!("expected a concurrent statement");
    };
    let Stmt::Let(binding) = &scope.body.statements[0] else {
        panic!("expected a binding");
    };
    assert!(matches!(binding.init, Some(Expr::Spawn(_))));
    let Stmt::Expr(ExprStmt {
        expr:
            Expr::Spawn(SpawnExpr {
                body: SpawnBody::Block(_),
                ..
            }),
        ..
    }) = &scope.body.statements[1]
    else {
        panic!("expected a block spawn");
    };
}

#[test]
fn valid_spawn_in_a_loop_and_outside_a_concurrent_block_parse() {
    let p = program(
        "fn main(): Void { for item in items { inmut h = spawn work(item); } spawn work(); }",
    );
    let Stmt::ForIn(loop_stmt) = &p.functions[0].body.statements[0] else {
        panic!("expected a for-in statement");
    };
    let Stmt::Let(binding) = &loop_stmt.body.statements[0] else {
        panic!("expected a loop-local binding");
    };
    assert!(matches!(binding.init, Some(Expr::Spawn(_))));
    assert!(matches!(
        p.functions[0].body.statements[1],
        Stmt::Expr(ExprStmt {
            expr: Expr::Spawn(_),
            ..
        })
    ));
}

// --- Parallel CPU regions (`parallel-cpu-regions`) -------------------------

#[test]
fn valid_bare_parallel_block_parses_with_no_options() {
    let p = program("fn main(): Void { parallel { work(); } }");
    let Stmt::Parallel(region) = &p.functions[0].body.statements[0] else {
        panic!("expected a parallel statement");
    };
    assert!(region.options.is_empty());
    assert_eq!(region.body.statements.len(), 1);
}

#[test]
fn valid_parallel_block_with_a_cores_option_parses() {
    let p = program("fn main(): Void { parallel; cores: 4 { work(); } }");
    let Stmt::Parallel(region) = &p.functions[0].body.statements[0] else {
        panic!("expected a parallel statement");
    };
    assert_eq!(region.options.len(), 1);
    assert_eq!(region.options[0].0.name, "cores");
    assert!(matches!(region.options[0].1, Expr::Int(_)));
}

#[test]
fn valid_parallel_block_with_cores_and_chunk_options_parses() {
    let p = program("fn main(): Void { parallel; cores: -1; chunk: 1000 { work(); } }");
    let Stmt::Parallel(region) = &p.functions[0].body.statements[0] else {
        panic!("expected a parallel statement");
    };
    assert_eq!(region.options.len(), 2);
    assert_eq!(region.options[0].0.name, "cores");
    assert_eq!(shape(&region.options[0].1), "-1");
    assert_eq!(region.options[1].0.name, "chunk");
    assert!(matches!(region.options[1].1, Expr::Int(_)));
}

#[test]
fn valid_parallel_block_as_an_expression_parses() {
    let p = program("fn main(): Void { mut total = parallel { reduce_all() }; }");
    let Stmt::Let(binding) = &p.functions[0].body.statements[0] else {
        panic!("expected a binding");
    };
    assert!(matches!(binding.init, Some(Expr::Parallel(_))));
}

#[test]
fn valid_cores_as_an_ordinary_identifier_outside_a_parallel_header() {
    let p = program("fn main(): Void { mut cores = 4; report(cores); }");
    let Stmt::Let(binding) = &p.functions[0].body.statements[0] else {
        panic!("expected a binding");
    };
    assert!(matches!(binding.init, Some(Expr::Int(_))));
}

#[test]
fn valid_promoted_constructor_parameters_preserve_their_contract() {
    let p = program(
        "class User { construct(public name?: String, private inmut id: UInt64 = 1) { } } fn main(): Void { }",
    );
    let params = &p.classes[0].constructors[0].params;
    assert!(params[0].promoted.is_some());
    assert!(params[0].optional);
    assert!(params[1].promoted.is_some());
    assert!(params[1].default.is_some());
}

#[test]
fn invalid_member_modifier_on_a_function_parameter_is_targeted() {
    let output = errors("fn f(public name: String): Void { } fn main(): Void { }");
    assert!(
        output.contains("only to `construct` parameters"),
        "{output}"
    );
}

#[test]
fn valid_unmodified_constructor_parameter_is_not_promoted() {
    let p = program("class User { construct(name: String) { } } fn main(): Void { }");
    assert!(p.classes[0].constructors[0].params[0].promoted.is_none());
}

#[test]
fn a_decorator_names_its_families_beside_the_order_constraints() {
    let parsed = program(
        "fn dec Query(path: String) requires decorators [Route] implements RouteDecorator, InputDecorator before decorators [Audit] { method(target) {} }",
    );
    let declaration = &parsed.decorator_declarations[0];
    assert_eq!(
        declaration
            .families
            .iter()
            .map(|family| family.name.as_str())
            .collect::<Vec<_>>(),
        ["RouteDecorator", "InputDecorator"]
    );
    assert_eq!(declaration.dependencies.len(), 2);
    assert_eq!(declaration.targets.len(), 1);
}

#[test]
fn decorator_declarations_parse_repeatability_targets_and_order_constraints() {
    let source_text = "fn dec Pipeline(label: String)\n\
        requires decorators [Route]\n\
        before decorators [Audit]\n\
        after decorators [Cache, Retry] {\n\
            class(target) {}\n\
            attribute(target) {}\n\
            function(target) {}\n\
            method(target) {}\n\
            parameter(target) {}\n\
        }\n\
        repeatable fn dec Middleware(name: String) { function(target) {} }";
    let parsed = program(source_text);

    let declaration = &parsed.decorator_declarations[0];
    assert!(!declaration.repeatable);
    assert_eq!(declaration.name.name, "Pipeline");
    assert_eq!(declaration.parameters[0].name.name, "label");
    assert_eq!(
        declaration
            .dependencies
            .iter()
            .map(|dependency| dependency.kind)
            .collect::<Vec<_>>(),
        [
            DecoratorDependencyKind::Requires,
            DecoratorDependencyKind::Before,
            DecoratorDependencyKind::After,
        ]
    );
    assert_eq!(declaration.dependencies[2].names[0].name, "Cache");
    assert_eq!(declaration.dependencies[2].names[1].name, "Retry");
    assert_eq!(
        declaration
            .targets
            .iter()
            .map(|target| target.kind)
            .collect::<Vec<_>>(),
        [
            DecoratorTargetKind::Class,
            DecoratorTargetKind::Attribute,
            DecoratorTargetKind::Function,
            DecoratorTargetKind::Method,
            DecoratorTargetKind::Parameter,
        ]
    );
    assert_eq!(declaration.targets[0].binding.name, "target");
    assert!(declaration.span.start < declaration.targets[0].span.start);
    assert!(declaration.span.end > declaration.targets[4].span.end);
    assert!(parsed.decorator_declarations[1].repeatable);
    assert_eq!(parsed.decorator_declarations[1].name.name, "Middleware");
}

#[test]
fn decorator_phase_and_wrapper_patterns_have_typed_variant_shapes_and_exact_payloads() {
    let parsed = program(
        "fn dec Trace() { function(item) {\n\
             match item.transform {\n\
                 Inspect(context) => {},\n\
                 Augment(builder) => {},\n\
                 Wrap(wrapper) => {\n\
                     match item.wrap {\n\
                         Before() => {},\n\
                         After() => {},\n\
                         After(result, _) => {},\n\
                         Catch(error) => {},\n\
                         Around(next) => {}\n\
                     }\n\
                 }\n\
             }\n\
         } }",
    );
    let body = &parsed.decorator_declarations[0].targets[0].body;
    let Stmt::Expr(statement) = &body.statements[0] else {
        panic!("transform match is an expression statement");
    };
    let Expr::Match(transform) = &statement.expr else {
        panic!("target.transform is matched");
    };
    assert_eq!(transform.arms.len(), 3);
    for (arm, variant) in transform.arms.iter().zip(["Inspect", "Augment", "Wrap"]) {
        let Pattern::Variant(pattern) = &arm.pattern else {
            panic!("phase patterns use the synthetic typed variant node");
        };
        assert_eq!(pattern.enum_name.name, "DecoratorTransform");
        assert_eq!(pattern.variant.name, variant);
        assert_eq!(pattern.bindings.len(), 1);
    }

    let ArmBody::Block(wrap_body) = &transform.arms[2].body else {
        panic!("Wrap payload introduces a nested wrapper match");
    };
    let Stmt::Expr(statement) = &wrap_body.statements[0] else {
        panic!("target.wrap is an expression statement");
    };
    let Expr::Match(wrappers) = &statement.expr else {
        panic!("target.wrap is matched");
    };
    assert_eq!(
        wrappers
            .arms
            .iter()
            .map(|arm| match &arm.pattern {
                Pattern::Variant(pattern) => {
                    assert_eq!(pattern.enum_name.name, "DecoratorWrapper");
                    (pattern.variant.name.as_str(), pattern.bindings.len())
                }
                _ => panic!("wrapper cases use the synthetic typed variant node"),
            })
            .collect::<Vec<_>>(),
        [
            ("Before", 0),
            ("After", 0),
            ("After", 2),
            ("Catch", 1),
            ("Around", 1)
        ]
    );
    assert!(matches!(
        &wrappers.arms[2].pattern,
        Pattern::Variant(pattern) if matches!(pattern.bindings[1], Pattern::Wildcard(_))
    ));
}

#[test]
fn decorator_target_type_implements_accessor_parses_as_a_member_call() {
    let source = "fn dec Check() { class(target) {\n\
        if target.type.implements(Length) { target.warning(\"checked\"); }\n\
    } }";
    let mut sources = SourceMap::new();
    let file = sources.add(SourceFile::new("decorator-type-accessor.zrk", source));
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(sources.file(file), &mut sink);
    let program = parse(sources.file(file), &tokens, &mut sink);
    assert!(
        !sink.has_errors(),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );
    assert_eq!(program.decorator_declarations.len(), 1);
    assert_eq!(program.decorator_declarations[0].targets.len(), 1);
}

#[test]
fn decorator_phase_patterns_reject_wrong_group_and_wrapper_arities() {
    let source = "fn dec Single() { function(item) { match item.transform { Inspect(context, applications) => {} } } }\n\
                  repeatable fn dec Group() { function(item) { match item.transform { Inspect(context) => {} } } }\n\
                  fn dec BadWrap() { function(item) { match item.wrap { Before(context) => {}, After(a, b, c) => {}, Catch() => {} } } }\n\
                  fn dec AttributeWrap() { attribute(item) { match item.wrap { Before() => {} } } }\n\
                  fn dec WrongTransform() { function(item) { match item.transform { Before() => {} } } }\n\
                  fn dec WrongWrapper() { function(item) { match item.wrap { Inspect(context) => {} } } }";
    let source = SourceFile::new("decorator-phases.zrk", source);
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    let _ = parse(&source, &tokens, &mut sink);
    let phase_errors = sink
        .diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.code == codes::MALFORMED_DECORATOR)
        .count();
    assert!(
        phase_errors >= 8,
        "{phase_errors} targeted phase errors expected"
    );
}

#[test]
fn decorator_applications_attach_in_order_to_every_supported_target_and_keep_hash_marker() {
    let source_text = "@ClassTag\n\
        class User {\n\
            @FieldRule\n\
            private inmut title: String;\n\
            #override @Audit() save(@Validated id: Int32): Void {}\n\
            construct(@Injected public initial: Int32, @Required label: String) {}\n\
        }\n\
        abstract class Base { @Signature abstract read(): String; }\n\
        contract Reader { @ContractSignature read(): String; }\n\
        @TopTag(2) @Second\n\
        fn process(@Input value: String): Void {}\n\
        fn main(): Void { mut f = (@LambdaParam x: Int32): Int32 => x; }";
    let parsed = program(source_text);
    let class = &parsed.classes[0];
    assert_eq!(class.decorators.len(), 1);
    assert_eq!(class.decorators[0].name.name, "ClassTag");
    assert_eq!(
        source_text
            .get(class.decorators[0].span.start as usize..class.decorators[0].span.end as usize),
        Some("@ClassTag")
    );
    assert_eq!(class.fields[0].decorators[0].name.name, "FieldRule");
    assert_eq!(
        source_text.get(
            class.fields[0].decorators[0].span.start as usize
                ..class.fields[0].decorators[0].span.end as usize
        ),
        Some("@FieldRule")
    );

    let method = &class.methods[0];
    assert!(method.is_override, "#override remains a separate marker");
    assert_eq!(method.decorators[0].name.name, "Audit");
    assert_eq!(
        source_text
            .get(method.decorators[0].span.start as usize..method.decorators[0].span.end as usize),
        Some("@Audit()")
    );
    assert_eq!(method.params[0].decorators[0].name.name, "Validated");
    assert_eq!(
        source_text.get(
            method.params[0].decorators[0].span.start as usize
                ..method.params[0].decorators[0].span.end as usize
        ),
        Some("@Validated")
    );

    let constructor_params = &class.constructors[0].params;
    assert_eq!(constructor_params[0].decorators[0].name.name, "Injected");
    assert_eq!(
        source_text.get(
            constructor_params[0].decorators[0].span.start as usize
                ..constructor_params[0].decorators[0].span.end as usize
        ),
        Some("@Injected")
    );
    assert!(constructor_params[0].promoted.is_some());
    assert_eq!(constructor_params[1].decorators[0].name.name, "Required");
    assert_eq!(
        source_text.get(
            constructor_params[1].decorators[0].span.start as usize
                ..constructor_params[1].decorators[0].span.end as usize
        ),
        Some("@Required")
    );
    assert!(constructor_params[1].promoted.is_none());

    let function = &parsed.functions[0];
    assert_eq!(
        function
            .decorators
            .iter()
            .map(|item| item.name.name.as_str())
            .collect::<Vec<_>>(),
        ["TopTag", "Second"]
    );
    assert_eq!(
        source_text.get(
            function.decorators[0].span.start as usize..function.decorators[0].span.end as usize
        ),
        Some("@TopTag(2)")
    );
    assert_eq!(function.params[0].decorators[0].name.name, "Input");
    assert_eq!(
        source_text.get(
            function.params[0].decorators[0].span.start as usize
                ..function.params[0].decorators[0].span.end as usize
        ),
        Some("@Input")
    );
    assert_eq!(parsed.classes[1].kind, ClassKind::Abstract);
    assert_eq!(
        parsed.classes[1].methods[0].decorators[0].name.name,
        "Signature"
    );
    assert_eq!(
        parsed.contracts[0].methods[0].decorators[0].name.name,
        "ContractSignature"
    );
    let Stmt::Let(local) = &parsed.functions[1].body.statements[0] else {
        panic!("expected a local lambda");
    };
    let Expr::Lambda(lambda) = local.init.as_ref().expect("lambda initializer") else {
        panic!("expected lambda expression");
    };
    assert_eq!(lambda.params[0].decorators[0].name.name, "LambdaParam");
    assert_eq!(
        source_text.get(
            lambda.params[0].decorators[0].span.start as usize
                ..lambda.params[0].decorators[0].span.end as usize
        ),
        Some("@LambdaParam")
    );
}

#[test]
fn unsupported_decorator_targets_and_malformed_clauses_report_targeted_errors_and_recover() {
    let source_text = "fn dec Bad() requires decorators [] { construct(target) {} }\n\
        @Wrong enum Status { Ready }\n\
        fn survivor(): Void {}";
    let source = SourceFile::new("decorators.zrk", source_text);
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    let parsed = parse(&source, &tokens, &mut sink);
    let rendered = sink.render(RenderStyle::Human);
    assert!(
        rendered.contains(codes::MALFORMED_DECORATOR.as_str()),
        "{rendered}"
    );
    assert!(
        rendered.contains(codes::INVALID_DECORATOR_TARGET.as_str()),
        "{rendered}"
    );
    assert!(parsed.decorator_declarations.len() == 1);
    assert!(parsed.enums.iter().any(|item| item.name.name == "Status"));
    assert!(
        parsed
            .functions
            .iter()
            .any(|item| item.name.name == "survivor")
    );
}

#[test]
fn every_other_declaration_family_rejects_decorators_with_targeted_diagnostics() {
    let source_text = "@Ignored mod hidden { fn nested(): Void {} }\n\
        @Ignored extern \"C\" fn foreign(): Void;\n\
        @Ignored enum Status { Ready }\n\
        @Ignored type Alias = Int32;\n\
        @Ignored contract Named {}\n\
        @Ignored trait Printable {}\n\
        class User { @Ignored construct() {} }\n\
        fn survivor(): Void {}";
    let source = SourceFile::new("unsupported-decorators.zrk", source_text);
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    let parsed = parse(&source, &tokens, &mut sink);
    let invalid_targets = sink
        .diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.code == codes::INVALID_DECORATOR_TARGET)
        .count();
    assert!(invalid_targets >= 7, "{}", sink.render(RenderStyle::Human));
    assert!(parsed.enums.iter().any(|item| item.name.name == "Status"));
    assert!(
        parsed
            .contracts
            .iter()
            .any(|item| item.name.name == "Named")
    );
    assert!(
        parsed
            .contracts
            .iter()
            .any(|item| item.name.name == "Printable")
    );
    assert!(parsed.classes.iter().any(|item| item.name.name == "User"));
    assert!(
        parsed
            .functions
            .iter()
            .any(|item| item.name.name == "survivor")
    );
}

#[test]
fn malformed_application_recovers_at_next_declaration_without_absorbing_member_markers() {
    let source = SourceFile::new(
        "decorators.zrk",
        "@Broken(]\nfn survivor(): Void {}\nclass Child { #override @Audit update(): Void {} }",
    );
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(&source, &mut sink);
    let parsed = parse(&source, &tokens, &mut sink);
    let rendered = sink.render(RenderStyle::Human);
    assert!(
        rendered.contains(codes::MALFORMED_DECORATOR.as_str()),
        "{rendered}"
    );
    assert!(
        parsed
            .functions
            .iter()
            .any(|item| item.name.name == "survivor")
    );
    assert!(parsed.classes[0].methods[0].is_override);
    assert_eq!(
        parsed.classes[0].methods[0].decorators[0].name.name,
        "Audit"
    );
}

#[test]
fn standard_io_sources_are_ordinary_package_and_module_declarations() {
    let root = program(include_str!("../../../stdlib/std/io/package.zrk"));
    assert_eq!(root.package.as_ref().unwrap().path, "std.io");
    assert_eq!(root.module_reexports.len(), 3);

    let stdout = program(include_str!("../../../stdlib/std/io/stdout.zrk"));
    // The public surface is shared; `write` and `write_line` are the private
    // leaves the lowering reaches the host through.
    let shared: Vec<&str> = stdout
        .functions
        .iter()
        .filter(|function| function.shared)
        .map(|function| function.name.name.as_str())
        .collect();
    assert_eq!(
        shared,
        [
            "print",
            "println",
            "flush",
            "print_async",
            "println_async",
            "write_async",
            "flush_async"
        ]
    );
    assert_eq!(stdout.functions[1].name.name, "println");
}

#[test]
fn forwarded_arguments_are_accepted_only_by_the_around_binding() {
    let parsed = program(
        "fn dec Trace() { function(target) { match target.wrap { Around(next) => { return next(...); } _ => {} } } }\n\
         fn main(): Void { }",
    );
    assert_eq!(parsed.decorator_declarations.len(), 1);

    for source in [
        "fn main(): Void { other(...); }",
        "fn main(): Void { value.other(...); }",
        "fn dec Trace() { function(target) { match target.wrap { Around(next) => { return other(...); } _ => {} } } }",
        "fn dec Trace() { function(target) { match target.wrap { Before() => { next(...); } _ => {} } } }",
    ] {
        let output = errors(source);
        assert!(
            output.contains("can only be passed to the binding of `Around`"),
            "{source}\n{output}"
        );
    }
}

/// The initializer of the only binding in `main`.
fn initializer(source: &str) -> Expr {
    let parsed = program(&format!("fn main(): Void {{ inmut x = {source}; }}"));
    let Stmt::Let(binding) = &parsed.functions[0].body.statements[0] else {
        panic!("local declaration expected");
    };
    binding.init.clone().expect("an initializer")
}

fn call(expr: &Expr) -> &CallExpr {
    let Expr::Call(call) = expr else {
        panic!("a call was expected, found {expr:?}");
    };
    call
}

#[test]
fn a_pipe_is_an_ordinary_call_with_the_left_side_first() {
    let expr = initializer("2 + 3 |> double |> add(1)");
    let add = call(&expr);
    assert_eq!(add.args.len(), 2);
    let double = call(&add.args[0].value);
    assert!(matches!(double.args[0].value, Expr::Binary(_)));

    // Every operator but assignment binds tighter.
    let expr = initializer("a ?? b == c |> f");
    assert!(matches!(call(&expr).args[0].value, Expr::Binary(_)));
    let expr = initializer("a ? b : c |> f");
    assert!(matches!(call(&expr).args[0].value, Expr::Ternary(_)));
}

#[test]
fn a_parenthesized_step_is_called_with_the_value() {
    let expr = initializer("1 |> (make(2))");
    let outer = call(&expr);
    assert_eq!(outer.args.len(), 1);
    assert_eq!(call(&outer.callee).args.len(), 1);
}

#[test]
fn a_step_of_a_pipe_must_take_the_value() {
    for (source, expected) in [
        ("1 |> 5", "must be a call or a callable"),
        ("1 |> f + 1", "must be a call or a callable"),
        ("1 |> (v: Int32): Int32 => v", "needs parentheses"),
        ("1 |> a?.m()", "cannot be reached through `?.`"),
    ] {
        let output = errors(&format!("fn main(): Void {{ inmut x = {source}; }}"));
        assert!(output.contains(expected), "{source}:\n{output}");
        assert_eq!(output.matches("error[").count(), 1, "{source}:\n{output}");
    }
}

#[test]
fn a_long_chain_is_read_up_to_its_limit_and_reported_once_past_it() {
    let binding = |step: &str, links: usize| {
        format!("fn main(): Void {{ inmut x = 0{}; }}", step.repeat(links))
    };
    for step in [" + 1", " |> f"] {
        program(&binding(step, 1_000));
        for links in [1_001, 5_000, 20_000] {
            let output = errors(&binding(step, links));
            assert!(
                output.contains("chains more than 1000 operators"),
                "{step} x {links}:\n{output}"
            );
            assert_eq!(output.matches("error[").count(), 1, "{step} x {links}");
        }
    }
}

#[test]
fn many_comparisons_in_one_list_are_not_read_as_nested_type_arguments() {
    let list = vec!["a < b"; 200].join(", ");
    program(&format!("fn main(): Void {{ inmut x = [{list}]; }}"));
}
