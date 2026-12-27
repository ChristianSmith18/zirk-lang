//! Where the testing decorators may be written and what the declarations they
//! mark may look like, which `zirk check` reports without running anything.

use super::*;
use crate::testing::{
    TestFileKind, bind_fixtures, case_arguments, is_testing_decorator, test_file_kind, test_options,
};
use zirk_ast::DecoratorApplication;

/// What a function and a method share.
struct Signature<'a> {
    name: &'a str,
    type_params: bool,
    params: &'a [zirk_ast::Param],
    return_type: Option<&'a TypeRef>,
    body: Option<&'a Block>,
}

/// Whether a body without a written return type returns something, which would
/// make an ignored result of the test.
fn returns_a_value(source: &str) -> bool {
    source.match_indices("return").any(|(at, word)| {
        let before = source[..at].chars().next_back();
        let after = source[at + word.len()..].chars().next();
        let inside_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        !inside_word(before)
            && !inside_word(after)
            && !source[at + word.len()..]
                .trim_start()
                .starts_with([';', '}'])
    })
}

/// The declaration a testing decorator is written on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Function,
    Class,
    Method { in_suite: bool },
}

impl Checker<'_> {
    /// Checks every testing decorator and test-file import in the program.
    pub(super) fn check_testing_declarations(&mut self, program: &Program) {
        for function in &program.functions {
            self.check_testing_target(program, &function.decorators, Target::Function);
            self.check_function_signature(program, function);
        }
        for class in &program.classes {
            self.check_testing_class(program, class, false);
        }
        for import in &program.imports {
            let zirk_ast::ImportSource::Local { path, span } = &import.source else {
                continue;
            };
            let names_test_file = [".spec", ".e2e", ".bench"]
                .iter()
                .any(|suffix| path.ends_with(suffix));
            if names_test_file && self.testing_file_kind(import.span).is_none() {
                self.error(
                    codes::TEST_IMPORT,
                    *span,
                    "only a test file may import a test file",
                    "test code never enters a build of the project",
                    Some("move what both need into an ordinary file".into()),
                );
            }
        }
    }

    fn check_function_signature(&mut self, program: &Program, function: &zirk_ast::FnDecl) {
        let decorated = |name: &str| {
            function.decorators.iter().find(|application| {
                application.name.name == name && is_testing_decorator(program, application)
            })
        };
        let signature = Signature {
            name: &function.name.name,
            type_params: !function.type_params.is_empty(),
            params: &function.params,
            return_type: function.return_type.as_ref(),
            body: Some(&function.body),
        };
        for name in ["test", "e2e"] {
            if let Some(application) = decorated(name) {
                self.check_test_signature(program, application, &signature);
            }
        }
        if let Some(application) = decorated("bench") {
            let takes_bench = matches!(signature.params, [bench] if bench.ty.name == "Bench");
            if !takes_bench || signature.type_params || !self.returns_nothing(&signature) {
                self.declaration_error(
                    application.span,
                    format!("`{}` cannot be a benchmark", signature.name),
                    "a benchmark is written `fn name(bench: Bench): Void`",
                );
            }
        }
        if let Some(application) = decorated("fixture") {
            if signature.type_params || signature.return_type.is_none_or(|ty| ty.name == "Void") {
                self.declaration_error(
                    application.span,
                    format!("`{}` cannot be a fixture", signature.name),
                    "a fixture is not generic and writes the type it produces",
                );
            } else if let Err((span, message)) =
                bind_fixtures(program, function.span.file, signature.params)
            {
                self.declaration_error(span, message, "a fixture takes other fixtures");
            }
        }
    }

    fn check_test_signature(
        &mut self,
        program: &Program,
        application: &DecoratorApplication,
        signature: &Signature<'_>,
    ) {
        let returns_outcome = signature.return_type.map_or_else(
            || !returns_a_value(self.body_source(signature)),
            |ty| matches!(ty.name.as_str(), "Void" | "Result"),
        );
        if !returns_outcome || signature.type_params {
            self.declaration_error(
                application.span,
                format!("`{}` cannot be a test", signature.name),
                "a test is not generic and returns `Void` or `Result<Void, E>`, written when not `Void`",
            );
            return;
        }
        let Ok(options) = test_options(application) else {
            return;
        };
        if options.cases.is_empty() {
            if let Err((span, message)) =
                bind_fixtures(program, application.span.file, signature.params)
            {
                self.declaration_error(
                    span,
                    message,
                    "a parameter is bound by `cases` or a fixture",
                );
            }
            return;
        }
        if signature.params.is_empty() {
            self.declaration_error(
                application.span,
                format!("`{}` takes no parameters for its cases", signature.name),
                "each case passes its values to the parameters",
            );
            return;
        }
        for case in &options.cases {
            if let Err((span, message)) = case_arguments(case, signature.params.len()) {
                self.declaration_error(span, message, "cases bind parameters in order");
            }
        }
    }

    fn body_source(&self, signature: &Signature<'_>) -> &str {
        signature.body.map_or("", |body| {
            self.sources.file(body.span.file).slice(body.span)
        })
    }

    fn returns_nothing(&self, signature: &Signature<'_>) -> bool {
        signature.return_type.map_or_else(
            || !returns_a_value(self.body_source(signature)),
            |ty| ty.name == "Void",
        )
    }

    /// A method the registry calls on the suite object.
    fn check_suite_method(&mut self, program: &Program, method: &zirk_ast::MethodDecl) {
        let Some(application) = method.decorators.iter().find(|application| {
            is_testing_decorator(program, application)
                && !matches!(
                    application.name.name.as_str(),
                    "suite" | "fixture" | "bench"
                )
        }) else {
            return;
        };
        let signature = Signature {
            name: &method.name.name,
            type_params: !method.type_params.is_empty(),
            params: &method.params,
            return_type: method.return_type.as_ref(),
            body: method.body.as_ref(),
        };
        if method.is_static
            || method.is_abstract
            || method.visibility != zirk_ast::Visibility::Public
        {
            self.declaration_error(
                application.span,
                format!("`{}` cannot be called by the runner", signature.name),
                "a suite's tests and hooks are public instance methods",
            );
        }
        if matches!(application.name.name.as_str(), "test" | "e2e") {
            self.check_test_signature(program, application, &signature);
            return;
        }
        let returns_outcome = signature.return_type.map_or_else(
            || !returns_a_value(self.body_source(&signature)),
            |ty| matches!(ty.name.as_str(), "Void" | "Result"),
        );
        if !signature.params.is_empty() || signature.type_params || !returns_outcome {
            self.declaration_error(
                application.span,
                format!("`{}` cannot be a hook", signature.name),
                "a hook takes nothing and returns `Void` or `Result<Void, E>`",
            );
        }
    }

    fn check_suite(&mut self, program: &Program, class: &zirk_ast::ClassDecl, nested: bool) {
        let Some(application) = class.decorators.iter().find(|application| {
            application.name.name == "suite" && is_testing_decorator(program, application)
        }) else {
            return;
        };
        let constructible = class.constructors.is_empty()
            || class.constructors.iter().any(|constructor| {
                constructor.visibility == zirk_ast::Visibility::Public
                    && constructor
                        .params
                        .iter()
                        .all(|param| param.default.is_some() || param.optional)
            });
        if nested
            || !constructible
            || !class.type_params.is_empty()
            || !matches!(class.kind, zirk_ast::ClassKind::Class)
        {
            self.declaration_error(
                application.span,
                format!("`{}` cannot be a suite", class.name.name),
                "a suite is a top-level class, not generic, that is created with no arguments",
            );
        }
        for hook in ["before_all", "before_each", "after_each", "after_all"] {
            let declared = class.methods.iter().filter_map(|method| {
                method.decorators.iter().find(|application| {
                    application.name.name == hook && is_testing_decorator(program, application)
                })
            });
            for again in declared.skip(1) {
                self.declaration_error(
                    again.span,
                    format!("`@{hook}` is declared twice in this suite"),
                    "a suite has at most one of each hook",
                );
            }
        }
    }

    fn declaration_error(&mut self, span: Span, message: impl Into<String>, cause: &str) {
        self.error(codes::TEST_DECORATOR, span, message, cause, None);
    }

    fn check_testing_class(
        &mut self,
        program: &Program,
        class: &zirk_ast::ClassDecl,
        nested: bool,
    ) {
        self.check_suite(program, class, nested);
        self.check_testing_target(program, &class.decorators, Target::Class);
        let in_suite = class.decorators.iter().any(|application| {
            application.name.name == "suite" && is_testing_decorator(program, application)
        });
        for method in &class.methods {
            self.check_testing_target(program, &method.decorators, Target::Method { in_suite });
            if in_suite {
                self.check_suite_method(program, method);
            }
        }
        for nested in &class.nested {
            self.check_testing_class(program, nested, true);
        }
    }

    fn testing_file_kind(&self, span: Span) -> Option<TestFileKind> {
        test_file_kind(std::path::Path::new(self.sources.file(span.file).name()))
    }

    fn check_testing_target(
        &mut self,
        program: &Program,
        applications: &[DecoratorApplication],
        target: Target,
    ) {
        for application in applications {
            if !is_testing_decorator(program, application) {
                continue;
            }
            let name = application.name.name.as_str();
            let kind = self.testing_file_kind(application.span);
            let belongs = match name {
                "test" => kind == Some(TestFileKind::Unit),
                "e2e" => kind == Some(TestFileKind::EndToEnd),
                "bench" => kind == Some(TestFileKind::Benchmark),
                _ => kind.is_some(),
            };
            if !belongs {
                let place = match name {
                    "test" => "`@test` belongs in a `.spec.zrk` file",
                    "e2e" => "`@e2e` belongs in a `test/*.e2e.zrk` file",
                    "bench" => "`@bench` belongs in a `.bench.zrk` file",
                    _ => "suites, hooks and fixtures belong in a test file",
                };
                self.error(
                    codes::TEST_DECORATOR,
                    application.span,
                    format!("`@{name}` cannot be used in this file"),
                    place,
                    Some("tests live in their own files and never enter a build".into()),
                );
                continue;
            }
            let fits = match name {
                "suite" => target == Target::Class,
                "before_all" | "before_each" | "after_each" | "after_all" => {
                    target == Target::Method { in_suite: true }
                }
                "test" | "e2e" => {
                    matches!(target, Target::Function | Target::Method { in_suite: true })
                }
                _ => target == Target::Function,
            };
            if !fits {
                let expected = match name {
                    "suite" => "a class",
                    "before_all" | "before_each" | "after_each" | "after_all" => {
                        "a method of a `@suite` class"
                    }
                    "test" | "e2e" => "a function or a method of a `@suite` class",
                    _ => "a function",
                };
                self.error(
                    codes::TEST_DECORATOR,
                    application.span,
                    format!("`@{name}` does not apply here"),
                    format!("it decorates {expected}"),
                    None,
                );
            }
            if let Err((span, message)) = test_options(application) {
                self.error(
                    codes::TEST_DECORATOR,
                    span,
                    message,
                    "the runner reads these from the source",
                    None,
                );
            }
        }
    }
}
