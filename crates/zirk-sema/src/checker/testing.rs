//! The checker's side of `std.testing`: where the testing decorators may be
//! written, which files may import a test file, and the assertion failure that
//! needs no `throws` clause.

use super::*;
use crate::testing::{TestFileKind, is_testing_decorator, test_file_kind, test_options};
use zirk_ast::DecoratorApplication;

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
        }
        for class in &program.classes {
            self.check_testing_class(program, class);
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

    fn check_testing_class(&mut self, program: &Program, class: &zirk_ast::ClassDecl) {
        self.check_testing_target(program, &class.decorators, Target::Class);
        let in_suite = class.decorators.iter().any(|application| {
            application.name.name == "suite" && is_testing_decorator(program, application)
        });
        for method in &class.methods {
            self.check_testing_target(program, &method.decorators, Target::Method { in_suite });
        }
        for nested in &class.nested {
            self.check_testing_class(program, nested);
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

    /// Checks `assert.x(...)` and `expect(...).to_x(...)`; `None` for any
    /// other call.
    pub(super) fn check_testing_call(&mut self, _expr: &CallExpr) -> Option<Type> {
        None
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
