//! Leaves out of a program what it does not use of the standard library.
//!
//! An import loads a whole file of the library, and some are long: checking
//! all of `std.http` was most of the time of a program that only asks for a
//! page.

use std::collections::{HashMap, HashSet};

use zirk_ast::Program;
use zirk_diagnostics::{FileId, SourceMap, Span};

/// The files this takes apart: the long ones. In the others the compiler looks
/// up many names by itself, and when one is missing it can skip a check
/// without an error, so they stay whole.
const TAKEN_APART: &[&str] = &["std.fs", "std.http", "std.json", "std.net"];

/// What the compiler looks up by itself in those files. A test finds the names
/// that are missing here.
const LOOKED_UP: &[&str] = &[
    "FileLine",
    "HTTPMethod",
    "HTTPStatus",
    "JSON",
    "JsonIssuesError",
    "JsonItems",
    "decode_json",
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
    "_zirk_http_module",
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
/// Every word of a declaration counts as a use, in its texts too, so this
/// keeps too much rather than too little. The compiler also looks some names up by
/// itself, so an error in what this leaves is not one of the program: the
/// caller checks the whole program then.
pub(crate) fn leave_out_the_rest(program: &mut Program, sources: &SourceMap) {
    let library: HashSet<FileId> = sources
        .files()
        .filter(|(_, source)| {
            source
                .identity()
                .and_then(|source| source.package.split("::").next())
                .is_some_and(|package| TAKEN_APART.contains(&package))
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

/// The words of `text` that are not in a line with only a comment.
fn words_of(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(|line| {
            line.split(|character: char| character != '_' && !character.is_alphanumeric())
        })
        .filter(|word| !word.is_empty())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;

    use zirk_diagnostics::DiagnosticSink;

    use super::{LOOKED_UP, TAKEN_APART, USED_BY_ROUTES, words_of};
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

    /// The compiler only asks whether a class that it already has is this one.
    const ASKED_OF_ITSELF: &[&str] = &["HTTPClient"];

    /// The compiler writes the names it looks up as texts of its own source.
    #[test]
    fn what_the_compiler_looks_up_is_always_kept() {
        fn read(directory: &Path, extension: &str, texts: &mut Vec<String>) {
            for entry in std::fs::read_dir(directory).expect("directory") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    read(&path, extension, texts);
                } else if path.extension().is_some_and(|it| it == extension)
                    && !path.ends_with("used_library.rs")
                {
                    let text = std::fs::read_to_string(path).expect("text");
                    let code = text.split("#[cfg(test)]\nmod tests {").next();
                    texts.push(code.unwrap_or_default().to_owned());
                }
            }
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut compiler = Vec::new();
        for name in [
            "zirk-sema",
            "zirk-decorators",
            "zirk-ir",
            "zirk-cli",
            "zirk-codegen-llvm",
            "zirk-interpreter",
        ] {
            read(
                &root.join("crates").join(name).join("src"),
                "rs",
                &mut compiler,
            );
        }
        let named: HashSet<&str> = compiler.iter().flat_map(|text| text.split('"')).collect();
        let mut missing = Vec::new();
        for package in TAKEN_APART {
            let mut library = Vec::new();
            let directory = root.join("stdlib").join(package.replace('.', "/"));
            read(&directory, "zrk", &mut library);
            assert!(!library.is_empty(), "{package}");
            for line in library.iter().flat_map(|text| text.lines()) {
                if line.starts_with([' ', '}', '/', '@']) {
                    continue;
                }
                let words: Vec<&str> = words_of(line).collect();
                let declared = words.windows(2).find(|pair| {
                    matches!(
                        pair[0],
                        "class" | "contract" | "enum" | "type" | "fn" | "dec"
                    ) && pair[1] != "dec"
                });
                if let Some([_, name]) = declared
                    && named.contains(name)
                    && !ASKED_OF_ITSELF.contains(name)
                    && !LOOKED_UP.contains(name)
                    && !USED_BY_ROUTES.contains(name)
                {
                    missing.push((*name).to_owned());
                }
            }
        }
        assert!(missing.is_empty(), "add to LOOKED_UP: {missing:?}");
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
