//! The statements `zirk test` appends to a test file: ask the runner for a
//! case, run it, report it, and ask for the next.

use zirk_ast::*;
use zirk_diagnostics::SourceMap;
use zirk_runtime_core::test_protocol as protocol;

use crate::synth::Synth;
use crate::testing::{TestFileKind, is_testing_decorator, test_options};

pub(crate) const INIT: &str = "$test_init";
pub(crate) const NEXT: &str = "$test_next";
pub(crate) const EVENT: &str = "$test_event";
/// `$test_returned(case, error)`: the checker turns the error into its text.
pub(crate) const RETURNED: &str = "$test_returned";

#[derive(Debug, Clone)]
pub struct TestCase {
    /// The display name, or the function's name.
    pub name: String,
    pub tags: Vec<String>,
    pub timeout_nanos: Option<i64>,
}

#[derive(Debug, Default)]
pub struct TestRegistry {
    /// In declaration order: a case's number is its position.
    pub cases: Vec<TestCase>,
    /// Declared tests the registry cannot run, each with why.
    pub unsupported: Vec<String>,
}

/// Appends the registry for the tests of the file `program` was read from.
pub fn append_test_registry(
    program: &mut Program,
    sources: &SourceMap,
    kind: TestFileKind,
) -> TestRegistry {
    let file = program.span.file;
    let decorator = match kind {
        TestFileKind::Unit => "test",
        TestFileKind::EndToEnd => "e2e",
        TestFileKind::Benchmark => "bench",
    };
    // Past the end of the file, where no node the user wrote can be.
    let mut synth = Synth::new(
        file,
        sources.file(file).text().len() as u32,
        Default::default(),
    );
    let case = synth.name("$case");
    // Without `std.testing` loaded no assertion can have thrown.
    let assertion_error = program
        .classes
        .iter()
        .find(|class| {
            zirk_ast::declared_name(&class.name.name) == "AssertionError"
                && sources
                    .file(class.span.file)
                    .identity()
                    .is_some_and(|identity| identity.package == "std.testing")
        })
        .map(|class| class.name.name.clone());
    let mut registry = TestRegistry::default();
    let cases = &mut registry.cases;
    let mut bodies = Vec::new();
    for function in &program.functions {
        if function.span.file != file {
            continue;
        }
        let Some(application) = function.decorators.iter().find(|application| {
            application.name.name == decorator && is_testing_decorator(program, application)
        }) else {
            continue;
        };
        // Declarations the checker rejects stay out, so that its diagnostic is
        // the only one.
        let Ok(options) = test_options(application) else {
            continue;
        };
        if !function.params.is_empty() || !options.cases.is_empty() {
            registry.unsupported.push(format!(
                "`{}` was not run: parameterized tests and fixtures are not supported yet",
                function.name.name
            ));
            continue;
        }
        // The checker rejects a generic test.
        if !function.type_params.is_empty() {
            continue;
        }
        let number = cases.len() as i128;
        bodies.push((number, function.name.name.clone(), returns_result(function)));
        cases.push(TestCase {
            name: options.name.unwrap_or_else(|| function.name.name.clone()),
            tags: options.tags,
            timeout_nanos: options.timeout_nanos,
        });
    }

    let suite_tests = program
        .classes
        .iter()
        .filter(|class| class.span.file == file)
        .flat_map(|class| &class.methods)
        .any(|method| {
            method.decorators.iter().any(|application| {
                application.name.name == decorator && is_testing_decorator(program, application)
            })
        });
    if suite_tests {
        registry
            .unsupported
            .push("suite tests were not run: `@suite` is not supported yet".into());
    }

    let init = synth.call_named(INIT, Vec::new());
    let init = synth.statement(init);
    let next = synth.call_named(NEXT, Vec::new());
    let mut body = vec![synth.declare(Mutability::Immutable, &case, None, next)];
    let current = synth.path(&case.name);
    let zero = synth.int(0);
    let finished = synth.binary(BinaryOp::Lt, current, zero);
    let stop = Stmt::Break(JumpStmt { span: synth.span() });
    body.push(synth.when(finished, vec![stop]));
    for (number, function, returns_result) in bodies {
        let current = synth.path(&case.name);
        let number = synth.int(number);
        let chosen = synth.binary(BinaryOp::Eq, current, number);
        let run = run_case(
            &mut synth,
            &case,
            &function,
            returns_result,
            assertion_error.as_deref(),
        );
        body.push(synth.when(chosen, run));
    }
    let body = synth.block(body);
    let run = Stmt::Loop(LoopStmt {
        kind: LoopKind::Loop,
        init: None,
        condition: None,
        step: None,
        body,
        span: synth.span(),
    });
    // Loading gathers the top-level statements of every file under one
    // function; the cases run after them.
    let statements = match program
        .functions
        .iter_mut()
        .find(|function| function.name.name == GENERATED_ENTRYPOINT)
    {
        Some(entry) => &mut entry.body.statements,
        None => &mut program.body,
    };
    statements.extend([init, run]);
    registry
}

fn returns_result(function: &FnDecl) -> bool {
    function
        .return_type
        .as_ref()
        .is_some_and(|ty| ty.name == "Result")
}

fn event(synth: &mut Synth, kind: u8, case: &Ident, fields: Vec<Expr>) -> Stmt {
    let mut args = vec![synth.int(kind.into()), synth.path(&case.name)];
    args.extend(fields);
    while args.len() < 6 {
        args.push(synth.text(""));
    }
    let call = synth.call_named(EVENT, args);
    synth.statement(call)
}

fn run_case(
    synth: &mut Synth,
    case: &Ident,
    function: &str,
    returns_result: bool,
    assertion_error: Option<&str>,
) -> Vec<Stmt> {
    let started = event(synth, protocol::STARTED, case, Vec::new());
    let call = synth.call_named(function, Vec::new());
    let passed = event(synth, protocol::PASSED, case, Vec::new());
    let body = if returns_result {
        let error = synth.name("$error");
        let number = synth.path(&case.name);
        let value = synth.path(&error.name);
        let returned = synth.call_named(RETURNED, vec![number, value]);
        let returned = synth.statement(returned);
        let ok = Pattern::Wildcard(synth.span());
        let ok = result_arm(synth, "Ok", ok, passed);
        let failed = result_arm(synth, "Error", Pattern::Binding(error), returned);
        let matched = Expr::Match(MatchExpr {
            scrutinee: Box::new(call),
            with_binding: None,
            arms: vec![ok, failed],
            acquisitions: Vec::new(),
            body: None,
            error: None,
            span: synth.span(),
        });
        vec![synth.statement(matched)]
    } else {
        let call = synth.statement(call);
        vec![call, passed]
    };

    let mut catches = Vec::new();
    if let Some(assertion_error) = assertion_error {
        let failure = synth.fresh();
        let fields = ["message", "location", "actual", "expected"]
            .map(|accessor| {
                let object = synth.path(&failure.name);
                synth.method(object, accessor)
            })
            .to_vec();
        let report = event(synth, protocol::ASSERTION_FAILED, case, fields);
        let ty = TypeRef::new(assertion_error, synth.span());
        catches.push(synth.catch(ty, failure, vec![report]));
    }
    let thrown = synth.fresh();
    let fields = ["message", "code"]
        .map(|accessor| {
            let object = synth.path(&thrown.name);
            synth.method(object, accessor)
        })
        .to_vec();
    let report = event(synth, protocol::THREW, case, fields);
    let ty = TypeRef::new("Throwable", synth.span());
    catches.push(synth.catch(ty, thrown, vec![report]));
    vec![started, synth.attempt(body, catches)]
}

fn result_arm(synth: &mut Synth, variant: &str, binding: Pattern, then: Stmt) -> MatchArm {
    let pattern = Pattern::Variant(VariantPattern {
        enum_name: synth.name("Result"),
        variant: synth.name(variant),
        bindings: vec![binding],
        span: synth.span(),
    });
    MatchArm {
        pattern,
        body: ArmBody::Block(synth.block(vec![then])),
        span: synth.span(),
    }
}
