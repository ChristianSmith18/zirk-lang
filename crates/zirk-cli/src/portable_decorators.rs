//! Collects the decorators a package exports and the code they need.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use zirk_ast::{ImportSource, Program};
use zirk_diagnostics::{DiagnosticSink, SourceFile, SourceMap, Span};
use zirk_lexer::TokenKind;
use zirk_package_core::decorators::{
    DECORATORS_SCHEMA_VERSION, PortableDecoratorFunction, PortableDecoratorModule,
    PortableDecorators,
};

use crate::project::ProjectError;

struct Module<'a> {
    source: &'a SourceFile,
    program: Program,
}

/// A top-level declaration that a decorator can reach by name.
enum Found {
    /// Not in the public API: its text travels with the decorators.
    Private(Span),
    /// In the public API: only the body is missing there.
    PublicFunction(Span),
    /// The public API already describes it.
    Public,
}

/// Returns the exported decorators of the files in `paths`, which maps each
/// source file of the package to its path inside the package.
pub(crate) fn collect(
    package: &str,
    sources: &SourceMap,
    paths: &BTreeMap<u32, String>,
) -> Result<Option<PortableDecorators>, ProjectError> {
    // The checked program no longer has decorators, so the files are read again.
    let modules = sources
        .files()
        .filter_map(|(id, source)| {
            let path = paths.get(&id.0)?;
            let mut sink = DiagnosticSink::new();
            let tokens = zirk_lexer::tokenize(source, &mut sink);
            let tokens = zirk_parser::expand_std_net_namespace(tokens);
            let program = zirk_parser::parse(source, &tokens, &mut sink);
            Some((path.as_str(), Module { source, program }))
        })
        .collect::<BTreeMap<_, _>>();

    let mut pending = Vec::new();
    for (&path, module) in &modules {
        if let Some(name) = shared_decorator_in_a_module(&module.program) {
            return Err(ProjectError(format!(
                "decorator `{name}` of `{path}` is inside a `mod`; a package can export only the decorators written at the top level of a file"
            )));
        }
        let shared = module.program.decorator_declarations.iter();
        pending.extend(
            shared
                .filter(|declaration| declaration.shared)
                .map(|declaration| (path, declaration.name.name.clone())),
        );
    }
    if pending.is_empty() {
        return Ok(None);
    }

    let mut visited = BTreeSet::new();
    let mut texts: BTreeMap<&str, BTreeMap<u32, String>> = BTreeMap::new();
    let mut functions = BTreeMap::new();
    while let Some((path, name)) = pending.pop() {
        if !visited.insert((path, name.clone())) {
            continue;
        }
        let module = &modules[path];
        let Some(found) = find(&module.program, &name) else {
            if let Some(origin) = imported_from(path, &module.program, &name)
                && let Some((&origin, _)) = modules.get_key_value(origin.as_str())
            {
                let original = imported_name(&module.program, &name);
                pending.push((origin, original));
            }
            continue;
        };
        let span = match found {
            Found::Private(span) => {
                let shared = module
                    .program
                    .decorator_declarations
                    .iter()
                    .any(|item| item.shared && item.name.name == name);
                let text = module.source.slice(span);
                let text = match shared && !text.starts_with("share") {
                    true => format!("share {text}"),
                    false => text.to_owned(),
                };
                texts.entry(path).or_default().insert(span.start, text);
                span
            }
            Found::PublicFunction(body) => {
                functions.insert((path, name), module.source.slice(body).to_owned());
                body
            }
            Found::Public => continue,
        };
        // A name that only looks like a declaration adds code that is not used.
        pending.extend(identifiers(module.source, span).map(|used| (path, used)));
    }

    Ok(Some(PortableDecorators {
        schema_version: DECORATORS_SCHEMA_VERSION,
        package: package.to_owned(),
        modules: texts
            .into_iter()
            .map(|(path, texts)| PortableDecoratorModule {
                source_file: path.to_owned(),
                declarations: texts.into_values().map(|text| text + "\n").collect(),
            })
            .collect(),
        functions: functions
            .into_iter()
            .map(|((path, name), body)| PortableDecoratorFunction {
                source_file: path.to_owned(),
                name,
                body,
            })
            .collect(),
    }))
}

/// Checks that the text of an artifact only declares what [`collect`] writes.
pub(crate) fn validate(decorators: &PortableDecorators) -> Result<(), ProjectError> {
    let parse = |text: &str| {
        let source = SourceFile::new("<package decorators>", text);
        let mut sink = DiagnosticSink::new();
        let tokens = zirk_lexer::tokenize(&source, &mut sink);
        let program = zirk_parser::parse(&source, &tokens, &mut sink);
        (!sink.has_errors()).then_some(program)
    };
    let refused = |file: &str| {
        ProjectError(format!(
            "the decorators of package `{}` have code in `{file}` that is not a decorator or a private declaration one uses",
            decorators.package
        ))
    };
    for module in &decorators.modules {
        parse(&module.declarations)
            .filter(|program| {
                program.package.is_none()
                    && program.imports.is_empty()
                    && program.modules.is_empty()
                    && program.module_reexports.is_empty()
                    && program.uses.is_empty()
                    && program.externs.is_empty()
                    && program.body.is_empty()
                    && !program.functions.iter().any(|item| item.shared)
                    && !program.classes.iter().any(|item| item.shared)
                    && !program.contracts.iter().any(|item| item.shared)
                    && !program.enums.iter().any(|item| item.shared)
                    && !program.type_aliases.iter().any(|item| item.shared)
            })
            .ok_or_else(|| refused(&module.source_file))?;
    }
    for function in &decorators.functions {
        parse(&format!("fn body() {}", function.body))
            .filter(|program| {
                let mut only_function = program.clone();
                only_function.functions.clear();
                let empty = parse("").expect("an empty file is valid");
                only_function.span = empty.span;
                program.functions.len() == 1 && only_function == empty
            })
            .ok_or_else(|| refused(&function.source_file))?;
    }
    Ok(())
}

fn shared_decorator_in_a_module(program: &Program) -> Option<&str> {
    program.modules.iter().find_map(|module| {
        let shared = module.body.decorator_declarations.iter();
        shared
            .clone()
            .find(|declaration| declaration.shared)
            .map(|declaration| declaration.name.name.as_str())
            .or_else(|| shared_decorator_in_a_module(&module.body))
    })
}

fn find(program: &Program, name: &str) -> Option<Found> {
    let item = |shared: bool, span: Span| match shared {
        true => Found::Public,
        false => Found::Private(span),
    };
    if let Some(declaration) =
        (program.decorator_declarations.iter()).find(|item| item.name.name == name)
    {
        return Some(Found::Private(declaration.span));
    }
    if let Some(function) = program.functions.iter().find(|item| item.name.name == name) {
        return Some(match function.shared {
            // The package already carries the code of its generic functions.
            true if !function.type_params.is_empty() => Found::Public,
            true => Found::PublicFunction(function.body.span),
            false => Found::Private(with_applications(function.span, &function.decorators)),
        });
    }
    if let Some(class) = program.classes.iter().find(|item| item.name.name == name) {
        return Some(item(
            class.shared,
            with_applications(class.span, &class.decorators),
        ));
    }
    let contracts = program
        .contracts
        .iter()
        .map(|item| (&item.name, item.shared, item.span));
    let enums = program
        .enums
        .iter()
        .map(|item| (&item.name, item.shared, item.span));
    let aliases = program
        .type_aliases
        .iter()
        .map(|item| (&item.name, item.shared, item.span));
    contracts
        .chain(enums)
        .chain(aliases)
        .find(|(declared, ..)| declared.name == name)
        .map(|(_, shared, span)| item(shared, span))
}

/// Widens a declaration's span to include the decorators applied to it.
fn with_applications(span: Span, applications: &[zirk_ast::DecoratorApplication]) -> Span {
    let start = applications.iter().map(|item| item.span.start).min();
    Span::in_file(
        span.file,
        span.start.min(start.unwrap_or(span.start)),
        span.end,
    )
}

fn imported<'a>(
    program: &'a Program,
    name: &str,
) -> Option<(&'a zirk_ast::ImportDecl, &'a zirk_ast::ImportName)> {
    program.imports.iter().find_map(|import| {
        let found = import
            .names
            .iter()
            .find(|item| item.bound_name().name == name)?;
        Some((import, found))
    })
}

fn imported_name(program: &Program, name: &str) -> String {
    imported(program, name).map_or_else(|| name.to_owned(), |(_, item)| item.name.name.clone())
}

/// The package file a name of `path` is imported from.
fn imported_from(path: &str, program: &Program, name: &str) -> Option<String> {
    let (import, _) = imported(program, name)?;
    let ImportSource::Local { path: written, .. } = &import.source else {
        return None;
    };
    let target = Path::new(path).parent()?.join(format!("{written}.zrk"));
    let mut parts = Vec::new();
    for part in target.components() {
        match part {
            std::path::Component::Normal(part) => parts.push(part.to_string_lossy()),
            std::path::Component::CurDir => {}
            _ => {
                parts.pop()?;
            }
        }
    }
    Some(parts.join("/"))
}

fn identifiers(source: &SourceFile, span: Span) -> impl Iterator<Item = String> {
    // Interpolated text is read again as code, so its names count too.
    let slice = SourceFile::new("<declaration>", source.slice(span));
    let tokens = zirk_lexer::tokenize(&slice, &mut DiagnosticSink::new());
    let mut names = BTreeSet::new();
    for token in tokens {
        match token.kind {
            TokenKind::Identifier(name) => {
                names.insert(name);
            }
            _ if slice.slice(token.span).contains('{') => {
                let words = slice.slice(token.span);
                names.extend(
                    words
                        .split(|letter: char| !letter.is_alphanumeric() && letter != '_')
                        .filter(|word| !word.is_empty())
                        .map(str::to_owned),
                );
            }
            _ => {}
        }
    }
    names.into_iter()
}
