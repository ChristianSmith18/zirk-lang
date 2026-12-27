//! The compile-time side of `std.testing` that tools share with the checker:
//! which files hold tests and what the testing decorators declare.

mod plan;
mod registry;

pub(crate) use plan::{Bound, bind_fixtures, case_arguments};
pub(crate) use registry::{BENCH_BATCH, EVENT, INIT, KEEP, NEXT, RETURNED, SNAPSHOT};
pub use registry::{TestCase, TestRegistry, append_test_registry};

use std::path::Path;
use zirk_ast::{CollectionElement, DecoratorApplication, Expr, Program};
use zirk_diagnostics::{FileId, Span};

/// The decorators the compiler recognizes in test files, without an import.
pub const TEST_DECORATORS: [&str; 9] = [
    "test",
    "e2e",
    "bench",
    "suite",
    "before_all",
    "before_each",
    "after_each",
    "after_all",
    "fixture",
];

/// What a file may declare, decided by its name alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestFileKind {
    /// `*.spec.zrk`
    Unit,
    /// `test/*.e2e.zrk`
    EndToEnd,
    /// `*.bench.zrk`
    Benchmark,
}

pub fn test_file_kind(path: &Path) -> Option<TestFileKind> {
    let name = path.file_name()?.to_str()?;
    if name.ends_with(".spec.zrk") {
        Some(TestFileKind::Unit)
    } else if name.ends_with(".e2e.zrk") {
        let in_test_directory = path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|directory| directory == "test");
        in_test_directory.then_some(TestFileKind::EndToEnd)
    } else if name.ends_with(".bench.zrk") {
        Some(TestFileKind::Benchmark)
    } else {
        None
    }
}

/// Whether `application` means the testing decorator of that name. A decorator
/// the file declares or imports under the same name takes precedence.
pub fn is_testing_decorator(program: &Program, application: &DecoratorApplication) -> bool {
    let name = application.name.name.as_str();
    if !TEST_DECORATORS.contains(&name) {
        return false;
    }
    let file: FileId = application.span.file;
    let declared = program
        .decorator_declarations
        .iter()
        .any(|declaration| declaration.span.file == file && declaration.name.name == name);
    let imported = program.imports.iter().any(|import| {
        import.span.file == file
            && import
                .names
                .iter()
                .any(|imported| imported.bound_name().name == name)
    });
    !declared && !imported
}

/// The arguments of `@test`, `@e2e`, `@bench` or `@suite`.
#[derive(Debug, Clone, Default)]
pub struct TestOptions {
    pub name: Option<String>,
    pub tags: Vec<String>,
    pub timeout_nanos: Option<i64>,
    /// One entry per case; empty when the test is not parameterized.
    pub cases: Vec<Expr>,
}

/// Reads the arguments of a testing decorator. The runner reads them from the
/// source without executing anything, so they are literals.
pub fn test_options(application: &DecoratorApplication) -> Result<TestOptions, (Span, String)> {
    let decorator = application.name.name.as_str();
    let allowed: &[&str] = match decorator {
        "test" | "e2e" => &["name", "tags", "timeout", "cases"],
        "bench" => &["name", "tags", "timeout"],
        "suite" => &["name"],
        _ => &[],
    };
    let mut options = TestOptions::default();
    let mut seen: Vec<&str> = Vec::new();
    for argument in &application.arguments {
        let span = argument.span;
        let Some(name) = argument.name.as_ref().map(|name| name.name.as_str()) else {
            return Err((span, format!("`@{decorator}` takes named arguments only")));
        };
        if !allowed.contains(&name) {
            return Err((span, format!("`@{decorator}` has no argument `{name}`")));
        }
        if seen.contains(&name) {
            return Err((span, format!("argument `{name}` is given twice")));
        }
        seen.push(name);
        match (name, &argument.value) {
            ("name", Expr::Str(text)) => options.name = Some(text.value.clone()),
            ("tags", Expr::Collection(list)) => {
                for element in &list.elements {
                    let CollectionElement::Scalar(Expr::Str(tag)) = element else {
                        return Err((span, "`tags` is a list of string literals".into()));
                    };
                    options.tags.push(tag.value.clone());
                }
            }
            ("timeout", Expr::Duration(duration)) if duration.nanos > 0 => {
                options.timeout_nanos = Some(duration.nanos);
            }
            ("cases", Expr::Collection(list)) if !list.elements.is_empty() => {
                for element in &list.elements {
                    let CollectionElement::Scalar(case) = element else {
                        return Err((span, "`cases` cannot be spread".into()));
                    };
                    options.cases.push(case.clone());
                }
            }
            ("name", _) => return Err((span, "`name` is a string literal".into())),
            ("tags", _) => return Err((span, "`tags` is a list of string literals".into())),
            ("timeout", _) => {
                return Err((span, "`timeout` is a positive duration literal".into()));
            }
            _ => return Err((span, "`cases` is a non-empty list".into())),
        }
    }
    Ok(options)
}
