//! The statements `zirk test` appends to a test file: ask the runner for a
//! case, run it, report it, and ask for the next. `zirk bench` appends the
//! same for benchmarks.

use zirk_ast::*;
use zirk_diagnostics::SourceMap;
use zirk_runtime_core::test_protocol as protocol;

use crate::synth::Synth;
use crate::testing::{
    Bound, TestFileKind, bind_fixtures, case_arguments, is_testing_decorator, test_options,
};

pub(crate) const INIT: &str = "$test_init";
pub(crate) const NEXT: &str = "$test_next";
pub(crate) const EVENT: &str = "$test_event";
/// `$test_returned(kind, case, error)`: the checker turns the error into its
/// text.
pub(crate) const RETURNED: &str = "$test_returned";
/// `$test_snapshot(value, location)`.
pub(crate) const SNAPSHOT: &str = "$test_snapshot";
/// `$test_bench_batch()`.
pub(crate) const BENCH_BATCH: &str = "$test_bench_batch";
/// A use of a value that the optimizer cannot see into.
pub(crate) const KEEP: &str = "$test_keep";

/// Longest source text of a parameter tuple that a case is named with.
const CASE_NAME_LIMIT: usize = 60;

#[derive(Debug, Clone, Default)]
pub struct TestCase {
    /// What reports show: the display name, after its suite's, before the
    /// parameters of one case.
    pub name: String,
    /// What names the case's snapshots: it has no program values in it.
    pub snapshot: String,
    pub tags: Vec<String>,
    pub timeout_nanos: Option<i64>,
    /// Position in [`TestRegistry::suites`].
    pub suite: Option<u32>,
}

#[derive(Debug, Default)]
pub struct TestRegistry {
    /// In declaration order, the cases of a suite together: a case's number is
    /// its position.
    pub cases: Vec<TestCase>,
    pub suites: Vec<String>,
}

/// How one case calls its test.
struct Body {
    /// The method or function.
    function: String,
    returns_result: bool,
    arguments: Arguments,
}

enum Arguments {
    Values(Vec<Expr>),
    Fixtures(Bound),
    /// A benchmark takes a new value of this type.
    Construct(String),
}

struct Hook {
    method: String,
    returns_result: bool,
}

#[derive(Default)]
struct Hooks {
    before_all: Option<Hook>,
    before_each: Option<Hook>,
    after_each: Option<Hook>,
    after_all: Option<Hook>,
}

struct Suite {
    class: String,
    hooks: Hooks,
    first: usize,
    end: usize,
}

enum Item<'a> {
    Test(&'a FnDecl),
    Suite(&'a ClassDecl),
}

fn returns_result(ty: Option<&TypeRef>) -> bool {
    ty.is_some_and(|ty| ty.name == "Result")
}

fn applications<'a>(
    program: &'a Program,
    decorators: &'a [DecoratorApplication],
    name: &'a str,
) -> Option<&'a DecoratorApplication> {
    decorators.iter().find(|application| {
        application.name.name == name && is_testing_decorator(program, application)
    })
}

/// Adds the cases of one test. Declarations the checker rejects add none, so
/// that its diagnostic is the only one.
#[allow(clippy::too_many_arguments)]
fn add_cases(
    program: &Program,
    sources: &SourceMap,
    application: &DecoratorApplication,
    function: &str,
    params: &[Param],
    return_type: Option<&TypeRef>,
    suite: Option<(u32, &str)>,
    kind: TestFileKind,
    cases: &mut Vec<TestCase>,
    bodies: &mut Vec<Body>,
) {
    let Ok(options) = test_options(application) else {
        return;
    };
    let display = options.name.clone().unwrap_or_else(|| function.to_string());
    let case = |name: String, snapshot: String| TestCase {
        name: match suite {
            Some((_, suite)) => format!("{suite} > {name}"),
            None => name,
        },
        snapshot: match suite {
            Some((_, suite)) => format!("{suite}.{snapshot}"),
            None => snapshot,
        },
        tags: options.tags.clone(),
        timeout_nanos: options.timeout_nanos,
        suite: suite.map(|(number, _)| number),
    };
    let body = |arguments| Body {
        function: function.to_string(),
        returns_result: returns_result(return_type),
        arguments,
    };
    if kind == TestFileKind::Benchmark {
        if let [bench] = params {
            cases.push(case(display.clone(), display));
            bodies.push(body(Arguments::Construct(bench.ty.name.clone())));
        }
    } else if options.cases.is_empty() {
        let Ok(bound) = bind_fixtures(program, application.span.file, params) else {
            return;
        };
        cases.push(case(display.clone(), display));
        bodies.push(body(Arguments::Fixtures(bound)));
    } else {
        let mut written = Vec::new();
        for (position, entry) in options.cases.iter().enumerate() {
            let Ok(values) = case_arguments(entry, params.len()) else {
                return;
            };
            let span = entry.span();
            let text = sources.file(span.file).slice(span);
            let mut text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if let Some((cut, _)) = text.char_indices().nth(CASE_NAME_LIMIT) {
                text.truncate(cut);
                text.push_str("...");
            }
            if !matches!(entry, Expr::Tuple(_)) {
                text = format!("({text})");
            }
            let repeats = written.iter().filter(|seen| **seen == text).count();
            written.push(text.clone());
            if repeats > 0 {
                text = format!("{text} #{}", repeats + 1);
            }
            cases.push(case(
                format!("{display} {text}"),
                format!("{display}[{}]", position + 1),
            ));
            bodies.push(body(Arguments::Values(values)));
        }
    }
}

fn hooks(program: &Program, class: &ClassDecl) -> Hooks {
    let find = |name: &str| {
        class
            .methods
            .iter()
            .find(|method| applications(program, &method.decorators, name).is_some())
            .map(|method| Hook {
                method: method.name.name.clone(),
                returns_result: returns_result(method.return_type.as_ref()),
            })
    };
    Hooks {
        before_all: find("before_all"),
        before_each: find("before_each"),
        after_each: find("after_each"),
        after_all: find("after_all"),
    }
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

    let functions = program.functions.iter().map(Item::Test);
    let classes = program.classes.iter().map(Item::Suite);
    let mut items = functions
        .chain(classes)
        .map(|item| {
            let span = match item {
                Item::Test(function) => function.span,
                Item::Suite(class) => class.span,
            };
            (span, item)
        })
        .filter(|(span, _)| span.file == file)
        .collect::<Vec<_>>();
    items.sort_by_key(|(span, _)| span.start);

    let mut registry = TestRegistry::default();
    let mut bodies = Vec::new();
    let mut suites = Vec::new();
    for (_, item) in items {
        match item {
            Item::Test(function) => {
                // The checker rejects a generic test.
                if let Some(application) = applications(program, &function.decorators, decorator)
                    && function.type_params.is_empty()
                {
                    add_cases(
                        program,
                        sources,
                        application,
                        &function.name.name,
                        &function.params,
                        function.return_type.as_ref(),
                        None,
                        kind,
                        &mut registry.cases,
                        &mut bodies,
                    );
                }
            }
            Item::Suite(class) => {
                let Some(application) = applications(program, &class.decorators, "suite") else {
                    continue;
                };
                let Ok(options) = test_options(application) else {
                    continue;
                };
                let name = options
                    .name
                    .unwrap_or_else(|| zirk_ast::declared_name(&class.name.name).to_string());
                let number = registry.suites.len() as u32;
                let first = registry.cases.len();
                for method in &class.methods {
                    if let Some(application) = applications(program, &method.decorators, decorator)
                    {
                        add_cases(
                            program,
                            sources,
                            application,
                            &method.name.name,
                            &method.params,
                            method.return_type.as_ref(),
                            Some((number, &name)),
                            kind,
                            &mut registry.cases,
                            &mut bodies,
                        );
                    }
                }
                let end = registry.cases.len();
                if end > first {
                    registry.suites.push(name);
                    suites.push(Suite {
                        class: class.name.name.clone(),
                        hooks: hooks(program, class),
                        first,
                        end,
                    });
                }
            }
        }
    }

    let mut writer = Writer {
        // Past the end of the file, where no node the user wrote can be.
        synth: Synth::new(
            file,
            sources.file(file).text().len() as u32,
            Default::default(),
        ),
        assertion_error,
        bodies: bodies.into_iter().map(Some).collect(),
    };
    let appended = writer.registry(&suites);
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
    statements.extend(appended);
    registry
}

struct Writer {
    synth: Synth,
    assertion_error: Option<String>,
    /// Taken as each case is written, so that its argument expressions appear
    /// once.
    bodies: Vec<Option<Body>>,
}

impl Writer {
    fn event(&mut self, kind: u8, case: Expr, fields: Vec<Expr>) -> Stmt {
        let mut args = vec![self.synth.int(kind.into()), case];
        args.extend(fields);
        while args.len() < 6 {
            args.push(self.synth.text(""));
        }
        let call = self.synth.call_named(EVENT, args);
        self.synth.statement(call)
    }

    fn mark(&mut self, kind: u8, case: usize) -> Stmt {
        let case = self.synth.int(case as i128);
        self.event(kind, case, Vec::new())
    }

    /// `catch ty($t) { $test_event(kind, case, $t.accessors()...) }`
    fn report_catch(&mut self, ty: &str, accessors: &[&str], kind: u8, case: usize) -> CatchClause {
        let failure = self.synth.fresh();
        let fields = accessors
            .iter()
            .map(|accessor| {
                let object = self.synth.path(&failure.name);
                self.synth.method(object, accessor)
            })
            .collect();
        let number = self.synth.int(case as i128);
        let report = self.event(kind, number, fields);
        let ty = TypeRef::new(ty, self.synth.span());
        self.synth.catch(ty, failure, vec![report])
    }

    fn catch_any(&mut self, kind: u8, case: usize) -> CatchClause {
        self.report_catch("Throwable", &["message", "code"], kind, case)
    }

    /// The call, reporting under `kind` the `Error` it may return, followed by
    /// `then` when it did not.
    fn outcome(
        &mut self,
        call: Expr,
        returns_result: bool,
        kind: u8,
        case: usize,
        then: Vec<Stmt>,
    ) -> Vec<Stmt> {
        if !returns_result {
            let mut statements = vec![self.synth.statement(call)];
            statements.extend(then);
            return statements;
        }
        let error = self.synth.fresh();
        let kind = self.synth.int(kind.into());
        let number = self.synth.int(case as i128);
        let value = self.synth.path(&error.name);
        let returned = self.synth.call_named(RETURNED, vec![kind, number, value]);
        let returned = self.synth.statement(returned);
        vec![
            self.synth
                .match_result(call, None, then, &error, vec![returned]),
        ]
    }

    fn hook_call(&mut self, object: &Ident, hook: &Hook) -> Expr {
        let object = self.synth.path(&object.name);
        self.synth.method(object, &hook.method)
    }

    /// Runs a cleanup hook or release, reporting whatever it fails with.
    fn cleanup(&mut self, call: Expr, returns_result: bool, kind: u8, case: usize) -> Stmt {
        let body = self.outcome(call, returns_result, kind, case, Vec::new());
        let catch = self.catch_any(kind, case);
        self.synth.attempt(body, vec![catch])
    }

    /// Creates the fixtures from `position` on, calls the test with them, and
    /// releases them in reverse order however the call ends.
    fn with_fixtures(
        &mut self,
        bound: &Bound,
        position: usize,
        values: &mut Vec<Ident>,
        object: Option<&Ident>,
        body: &Body,
        case: usize,
    ) -> Vec<Stmt> {
        let Some(fixture) = bound.fixtures.get(position) else {
            let args = bound
                .args
                .iter()
                .map(|&index| self.synth.path(&values[index].name))
                .collect();
            return self.call_test(object, body, args, case);
        };
        let value = self.synth.fresh();
        let args = fixture
            .args
            .iter()
            .map(|&index| self.synth.path(&values[index].name))
            .collect();
        let call = self.synth.call_named(&fixture.function, args);
        values.push(value.clone());
        let mut rest = self.with_fixtures(bound, position + 1, values, object, body, case);
        if fixture.closes {
            let resource = self.synth.path(&value.name);
            let close = self.synth.method(resource, "close");
            let release = self.cleanup(close, true, protocol::CLEANUP_FAILED, case);
            rest = vec![self.synth.finally(rest, vec![release])];
        }
        if !fixture.returns_result {
            let declare = self
                .synth
                .declare(Mutability::Immutable, &value, None, call);
            rest.insert(0, declare);
            return rest;
        }
        let error = self.synth.fresh();
        let kind = self.synth.int(protocol::RETURNED_ERROR.into());
        let number = self.synth.int(case as i128);
        let held = self.synth.path(&error.name);
        let returned = self.synth.call_named(RETURNED, vec![kind, number, held]);
        let returned = self.synth.statement(returned);
        vec![
            self.synth
                .match_result(call, Some(&value), rest, &error, vec![returned]),
        ]
    }

    fn call_test(
        &mut self,
        object: Option<&Ident>,
        body: &Body,
        args: Vec<Expr>,
        case: usize,
    ) -> Vec<Stmt> {
        let callee = match object {
            Some(object) => {
                let object = self.synth.path(&object.name);
                self.synth.field(object, &body.function)
            }
            None => self.synth.path(&body.function),
        };
        let call = self.synth.call(callee, args);
        self.outcome(
            call,
            body.returns_result,
            protocol::RETURNED_ERROR,
            case,
            Vec::new(),
        )
    }

    /// Everything one case does, from `STARTED` to `ENDED`.
    fn case(&mut self, case: usize, suite: Option<(&Ident, &Hooks)>) -> Vec<Stmt> {
        let Some(mut body) = self.bodies[case].take() else {
            return Vec::new();
        };
        let object = suite.map(|(object, _)| object);
        let arguments = std::mem::replace(&mut body.arguments, Arguments::Values(Vec::new()));
        let mut run = match arguments {
            Arguments::Values(values) => self.call_test(object, &body, values, case),
            Arguments::Fixtures(bound) => {
                self.with_fixtures(&bound, 0, &mut Vec::new(), object, &body, case)
            }
            Arguments::Construct(ty) => {
                let value = self.synth.call_named(&ty, Vec::new());
                self.call_test(object, &body, vec![value], case)
            }
        };
        if let Some((object, hooks)) = suite
            && let Some(hook) = &hooks.before_each
        {
            let call = self.hook_call(object, hook);
            run = self.outcome(
                call,
                hook.returns_result,
                protocol::RETURNED_ERROR,
                case,
                run,
            );
        }
        let mut catches = Vec::new();
        if let Some(assertion_error) = self.assertion_error.clone() {
            catches.push(self.report_catch(
                &assertion_error,
                &["message", "location", "actual", "expected"],
                protocol::ASSERTION_FAILED,
                case,
            ));
        }
        catches.push(self.catch_any(protocol::THREW, case));
        let mut statements = vec![
            self.mark(protocol::STARTED, case),
            self.synth.attempt(run, catches),
        ];
        if let Some((object, hooks)) = suite
            && let Some(hook) = &hooks.after_each
        {
            let call = self.hook_call(object, hook);
            statements.push(self.cleanup(
                call,
                hook.returns_result,
                protocol::CLEANUP_FAILED,
                case,
            ));
        }
        statements.push(self.mark(protocol::ENDED, case));
        statements
    }

    /// `$current = $test_next();`
    fn advance(&mut self, current: &Ident) -> Stmt {
        let next = self.synth.call_named(NEXT, Vec::new());
        self.synth.assign(current, next)
    }

    /// `if $current == case { run; $current = $test_next(); continue; }`
    fn dispatch(&mut self, current: &Ident, case: usize, mut run: Vec<Stmt>) -> Stmt {
        let value = self.synth.path(&current.name);
        let number = self.synth.int(case as i128);
        let chosen = self.synth.binary(BinaryOp::Eq, value, number);
        run.push(self.advance(current));
        run.push(Stmt::Continue(JumpStmt {
            span: self.synth.span(),
        }));
        self.synth.when(chosen, run)
    }

    /// Whether `$current` is outside the cases of `suite`.
    fn outside(&mut self, current: &Ident, suite: &Suite) -> Expr {
        let value = self.synth.path(&current.name);
        let first = self.synth.int(suite.first as i128);
        let before = self.synth.binary(BinaryOp::Lt, value, first);
        let value = self.synth.path(&current.name);
        let end = self.synth.int(suite.end as i128);
        let after = self.synth.binary(BinaryOp::GtEq, value, end);
        self.synth.binary(BinaryOp::Or, before, after)
    }

    fn set_up(&mut self, object: &Ident, suite: &Suite, ready: &Ident) -> Vec<Stmt> {
        let yes = self.synth.boolean(true);
        let mut then = vec![self.synth.assign(ready, yes)];
        if let Some(hook) = &suite.hooks.before_all {
            let call = self.hook_call(object, hook);
            then = self.outcome(
                call,
                hook.returns_result,
                protocol::SETUP_FAILED,
                suite.first,
                then,
            );
            let catch = self.catch_any(protocol::SETUP_FAILED, suite.first);
            then = vec![self.synth.attempt(then, vec![catch])];
        }
        then
    }

    fn suite(&mut self, current: &Ident, suite: &Suite) -> Stmt {
        let object = self.synth.fresh();
        let ready = self.synth.fresh();
        let no = self.synth.boolean(false);
        let declare_ready = self.synth.declare(Mutability::Mutable, &ready, None, no);

        let constructor = self.synth.call_named(&suite.class, Vec::new());
        let mut body = vec![
            self.synth
                .declare(Mutability::Immutable, &object, None, constructor),
        ];
        body.extend(self.set_up(&object, suite, &ready));
        let succeeded = self.synth.path(&ready.name);
        let end = self.mark(protocol::SETUP_END, suite.first);
        body.push(self.synth.when(succeeded, vec![end]));

        // A suite that could not be set up only takes its cases off the list.
        let outside = self.outside(current, suite);
        let mut cases = vec![self.synth.break_when(outside)];
        for case in suite.first..suite.end {
            let mut run = self.case(case, Some((&object, &suite.hooks)));
            let value = self.synth.path(&current.name);
            let number = self.synth.int(case as i128);
            let chosen = self.synth.binary(BinaryOp::Eq, value, number);
            let succeeded = self.synth.path(&ready.name);
            let chosen = self.synth.binary(BinaryOp::And, succeeded, chosen);
            run = vec![self.synth.when(chosen, run)];
            cases.append(&mut run);
        }
        cases.push(self.advance(current));
        body.push(self.synth.forever(cases));

        body.push(self.mark(protocol::TEARDOWN_BEGIN, suite.first));
        if let Some(hook) = &suite.hooks.after_all {
            let call = self.hook_call(&object, hook);
            body.push(self.cleanup(
                call,
                hook.returns_result,
                protocol::TEARDOWN_FAILED,
                suite.first,
            ));
        }
        body.push(self.mark(protocol::TEARDOWN_END, suite.first));

        let begin = self.mark(protocol::SETUP_BEGIN, suite.first);
        let catch = self.catch_any(protocol::SETUP_FAILED, suite.first);
        let attempt = self.synth.attempt(body, vec![catch]);
        // Its constructor may have thrown before any case was taken.
        let outside = self.outside(current, suite);
        let drain = vec![self.synth.break_when(outside), self.advance(current)];
        let drain = self.synth.forever(drain);
        let next = Stmt::Continue(JumpStmt {
            span: self.synth.span(),
        });
        let outside = self.outside(current, suite);
        let inside = self.synth.not(outside);
        self.synth
            .when(inside, vec![declare_ready, begin, attempt, drain, next])
    }

    fn registry(&mut self, suites: &[Suite]) -> Vec<Stmt> {
        let init = self.synth.call_named(INIT, Vec::new());
        let init = self.synth.statement(init);
        let current = self.synth.name("$case");
        let first = self.synth.call_named(NEXT, Vec::new());
        let declare = self
            .synth
            .declare(Mutability::Mutable, &current, None, first);

        let value = self.synth.path(&current.name);
        let zero = self.synth.int(0);
        let finished = self.synth.binary(BinaryOp::Lt, value, zero);
        let mut body = vec![self.synth.break_when(finished)];
        for case in 0..self.bodies.len() {
            if suites
                .iter()
                .all(|suite| case < suite.first || case >= suite.end)
            {
                let run = self.case(case, None);
                body.push(self.dispatch(&current, case, run));
            }
        }
        for suite in suites {
            body.push(self.suite(&current, suite));
        }
        // Only a number the runner did not send reaches this.
        body.push(Stmt::Break(JumpStmt {
            span: self.synth.span(),
        }));
        vec![init, declare, self.synth.forever(body)]
    }
}
