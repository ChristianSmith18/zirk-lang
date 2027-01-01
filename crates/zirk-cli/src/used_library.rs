//! Leaves out of a program what it does not use of the standard library.
//!
//! An import loads a whole file of the library, and some are long: checking
//! all of `std.http` was most of the time of a program that only asks for a
//! page.

use std::collections::{HashMap, HashSet};

use zirk_ast::Program;
use zirk_diagnostics::{FileId, SourceMap, Span};

/// What the compiler looks up by itself in a file of the library that the
/// program loads. They are small, and a missing one is not always an error.
const LOOKED_UP: &[&str] = &[
    "EnvironmentParsable",
    "FileLine",
    "HTTPMethod",
    "HTTPStatus",
    "JsonData",
    "JsonIssuesError",
    "JsonValidationError",
    "ParameterError",
    "SecretString",
    "Validated",
    "ValidationError",
    "ValidationIssue",
    "from_json",
    "from_object",
    "list_from_json",
    "to_json",
    "to_object",
];

/// What the code written for the routes of a framework names.
const USED_BY_ROUTES: &[&str] = &[
    "HTTPFormData",
    "HTTPModule",
    "HTTPModuleDocument",
    "HTTPModuleEvent",
    "HTTPModuleEventKind",
    "HTTPModuleObject",
    "HTTPModuleRoutes",
    "HTTPModuleStart",
    "HTTPModuleStep",
    "HTTPMultipartPart",
    "HTTPNext",
    "HTTPRequest",
    "HTTPRequestScope",
    "HTTPResponder",
    "HTTPResponse",
    "HTTPResponseEditor",
    "HTTPRouteHandler",
    "HTTPRouteParameters",
    "HTTPRouteStep",
    "HTTPRouter",
    "JSON",
    "JsonItems",
];

/// The word that a program with such routes has somewhere.
const WRITES_ROUTES: &str = "emit_metadata";

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Declaration {
    Class(usize),
    Contract(usize),
    Enum(usize),
    Alias(usize),
    Function(usize),
    Decorator(usize),
}

/// Takes out of `program` the declarations of the library that the rest of it
/// does not name, directly or through what it names.
///
/// Every word of a declaration counts as a use, comments too, so this keeps
/// too much rather than too little. The compiler also looks some names up by
/// itself, so an error in what this leaves is not one of the program: the
/// caller checks the whole program then.
pub(crate) fn leave_out_the_rest(program: &mut Program, sources: &SourceMap) {
    let library: HashSet<FileId> = sources
        .files()
        .filter(|(_, source)| {
            source.identity().is_some_and(|source| {
                source.package.starts_with("std.")
                    // The compiler loads these two for its own use, and no
                    // import has to name them.
                    && source.package != "std.reflect"
                    && source.canonical_module_path != "pipeline"
            })
        })
        .map(|(id, _)| id)
        .collect();

    let mut declared = HashMap::<&str, Vec<(Declaration, Span)>>::new();
    macro_rules! declare {
        ($($declarations:ident => $declaration:expr),* $(,)?) => {$(
            for (index, it) in program.$declarations.iter().enumerate() {
                if library.contains(&it.span.file) {
                    let name = it.name.name.as_str();
                    declared.entry(name).or_default().push(($declaration(index), it.span));
                }
            }
        )*};
    }
    declare!(
        classes => Declaration::Class,
        contracts => Declaration::Contract,
        enums => Declaration::Enum,
        type_aliases => Declaration::Alias,
        functions => Declaration::Function,
        decorator_declarations => Declaration::Decorator,
    );
    let mut original_names = HashMap::<&str, Vec<&str>>::new();
    for name in program.imports.iter().flat_map(|import| &import.names) {
        if let Some(alias) = &name.alias {
            original_names
                .entry(alias.name.as_str())
                .or_default()
                .push(&name.name.name);
        }
    }

    let mut words: Vec<&str> = LOOKED_UP.to_vec();
    for (id, source) in sources.files() {
        if !library.contains(&id) {
            words.extend(words_of(source.text()));
        }
    }
    if words.contains(&WRITES_ROUTES) {
        words.extend(USED_BY_ROUTES);
    }
    // The functions that run the statements of a file have no name in a text.
    for function in &program.functions {
        if library.contains(&function.span.file)
            && function
                .name
                .name
                .starts_with(zirk_ast::GENERATED_NAME_PREFIX)
        {
            words.push(&function.name.name);
        }
    }
    let mut seen = HashSet::new();
    let mut kept = HashSet::new();
    while let Some(word) = words.pop() {
        if !seen.insert(word) {
            continue;
        }
        words.extend(original_names.get(word).into_iter().flatten());
        for &(declaration, span) in declared.get(word).into_iter().flatten() {
            if kept.insert(declaration) {
                words.extend(words_of(sources.slice(span)));
            }
        }
    }

    // A file of the library can import a name that only what is left out uses.
    let left_out: HashSet<String> = declared
        .iter()
        .filter(|(_, places)| places.iter().all(|(place, _)| !kept.contains(place)))
        .map(|(name, _)| (*name).to_owned())
        .collect();
    macro_rules! keep {
        ($($declarations:ident => $declaration:expr),* $(,)?) => {$(
            let mut index = 0;
            program.$declarations.retain(|it| {
                let place = $declaration(index);
                index += 1;
                !library.contains(&it.span.file) || kept.contains(&place)
            });
        )*};
    }
    keep!(
        classes => Declaration::Class,
        contracts => Declaration::Contract,
        enums => Declaration::Enum,
        type_aliases => Declaration::Alias,
        functions => Declaration::Function,
        decorator_declarations => Declaration::Decorator,
    );
    for import in &mut program.imports {
        if library.contains(&import.span.file) {
            import
                .names
                .retain(|name| !left_out.contains(&name.name.name));
        }
    }
    let decorated: Vec<Span> = (program.classes.iter().map(|it| it.span))
        .chain(program.contracts.iter().map(|it| it.span))
        .chain(program.functions.iter().map(|it| it.span))
        .chain(program.decorator_declarations.iter().map(|it| it.span))
        .filter(|span| library.contains(&span.file))
        .collect();
    program.decorator_syntax_spans.retain(|span| {
        !library.contains(&span.file)
            || decorated
                .iter()
                .any(|it| it.file == span.file && it.start <= span.start && span.end <= it.end)
    });
}

fn words_of(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| character != '_' && !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
}

#[cfg(test)]
mod tests {
    use zirk_diagnostics::DiagnosticSink;

    use crate::frontend::{run_frontend, run_frontend_to_build};

    fn classes(source: &str, everything: bool) -> Vec<String> {
        let directory = std::env::temp_dir().join(format!(
            "zirk-used-library-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&directory).expect("create");
        let path = directory.join("program.zrk");
        std::fs::write(&path, source).expect("write");
        let mut sink = DiagnosticSink::new();
        let result = if everything {
            run_frontend(&path, &mut sink)
        } else {
            run_frontend_to_build(&path, &|_, _| {}, &mut sink)
        };
        let _ = std::fs::remove_dir_all(&directory);
        assert!(sink.is_empty(), "{:?}", sink.diagnostics());
        let program = result.expect("a program").program;
        program
            .classes
            .into_iter()
            .map(|class| class.name.name)
            .collect()
    }

    #[test]
    fn a_program_has_only_what_it_uses() {
        let source = "import { HTTPStatus } from std.http;\n\
                      fn main(): Void { inmut ok = HTTPStatus.Ok; }\nmain();\n";
        let whole = classes(source, true);
        let used = classes(source, false);
        assert!(whole.iter().any(|name| name == "HTTPRouter"));
        assert!(!used.iter().any(|name| name == "HTTPRouter"), "{used:?}");
    }

    #[test]
    fn what_it_uses_keeps_what_that_uses() {
        let source = "import { HTTPRouter -> Router } from std.http;\n\
                      fn main(): Void { inmut router = Router(); }\nmain();\n";
        let used = classes(source, false);
        for name in ["HTTPRouter", "HTTPRequest", "HTTPResponse"] {
            assert!(used.iter().any(|used| used == name), "{name}: {used:?}");
        }
    }
}
