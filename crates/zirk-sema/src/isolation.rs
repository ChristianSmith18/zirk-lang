//! Keeps declarations of different packages apart when they share a name.
//!
//! Semantic analysis and lowering see one program with flat names, so a loader
//! reads the files of one side of a clash with the identifier qualified by its
//! package (`std_http$HTTPHeaders`). `$` cannot be written in source.

use std::collections::{HashMap, HashSet};
use zirk_ast::{ImportDecl, ImportName, ImportSource, Program};
use zirk_diagnostics::{DiagnosticSink, SourceMap};
use zirk_lexer::{Keyword, Token, TokenKind};
use zirk_parser::Renames;

/// Package name to the names of its declarations that are read under a
/// package-qualified name.
pub type IsolatedNames = HashMap<String, HashSet<String>>;

fn import_package(source: &ImportSource) -> Option<&str> {
    match source {
        ImportSource::Package { path, .. } => path.split("::").next(),
        ImportSource::Local { .. } => None,
    }
}

/// The package a file belongs to. Files without an identity are the program's.
fn package_of<'a>(sources: &'a SourceMap, program: &Program) -> &'a str {
    let identity = sources.file(program.span.file).identity();
    identity.map_or("local", |identity| identity.package.as_str())
}

/// Whether an import leaves the name itself free: its alias cannot be written
/// in source, or repeats the name once [`settle_private_imports`] ran.
fn is_private(imported: &ImportName) -> bool {
    imported
        .alias
        .as_ref()
        .is_some_and(|alias| alias.name.contains('$') || alias.name == imported.name.name)
}

/// The entry of the renames of a file for the declaration `name` that it
/// imports from `package` under another name. It is not an identifier, so it
/// renames nothing else.
fn aliased_import(package: Option<&str>, name: &str) -> String {
    format!("{} {name}", package.unwrap_or("import"))
}

/// After a file was read with [`renames_for`], gives its imports the names of
/// the declarations they bring. `written` are the same imports as the source
/// has them. A privately bound one takes the name the file's uses of it now
/// carry; its alias stays, equal to the name, so the import still reads as
/// private.
pub fn settle_imports(imports: &mut [ImportDecl], written: &[ImportDecl], renames: &Renames) {
    for (import, written) in imports.iter_mut().zip(written) {
        for (imported, written) in import.names.iter_mut().zip(&written.names) {
            let aliased = aliased_import(import_package(&import.source), &written.name.name);
            if let Some(alias) = &imported.alias
                && alias.name.contains('$')
            {
                imported.name = alias.clone();
            } else if let Some(name) = renames.get(&aliased) {
                imported.name.name = name.clone();
            }
        }
    }
}

/// Chooses which side of each clash is renamed. A type is renamed in the
/// library, so the program's own name is what it prints and what diagnostics
/// show. A function is renamed outside the standard library, whose module
/// members (`stdout.println`) keep their names.
pub fn colliding_library_names(sources: &SourceMap, programs: &[&Program]) -> IsolatedNames {
    let mut declared: HashMap<&str, HashMap<&str, bool>> = HashMap::new();
    for &program in programs {
        let package = package_of(sources, program);
        let types = (program.classes.iter().map(|class| &class.name))
            .chain(program.enums.iter().map(|decl| &decl.name))
            .chain(program.contracts.iter().map(|decl| &decl.name))
            .chain(program.decorator_declarations.iter().map(|decl| &decl.name))
            // `type Date = Date;` only gives a built-in type an import name.
            .chain(
                program
                    .type_aliases
                    .iter()
                    .filter(|alias| alias.target.name != alias.name.name)
                    .map(|alias| &alias.name),
            );
        for (name, is_function) in types
            .map(|name| (name, false))
            .chain(program.functions.iter().map(|f| (&f.name, true)))
        {
            declared
                .entry(name.name.as_str())
                .or_default()
                .insert(package, is_function);
        }
    }

    let mut isolated = IsolatedNames::new();
    for (name, packages) in &declared {
        // The pipeline's prefix is reserved: semantic analysis reports the
        // clash, so it is not hidden by a rename.
        let reserved = name.starts_with("__zirk_") || name.starts_with("__Zirk");
        if packages.len() < 2 || reserved || crate::Type::from_name(name).is_some() {
            continue;
        }
        // Two declarations that a file has under the same name are a real
        // conflict, which semantic analysis reports.
        let mut in_conflict = HashSet::new();
        for (&package, &is_function) in packages {
            for program in programs {
                let user = package_of(sources, program);
                if user != package
                    && packages.contains_key(user)
                    && has_of_its_package(program, name)
                    && imports_from(sources, programs, program, package, name, is_function)
                {
                    in_conflict.extend([package, user]);
                }
            }
        }
        for (&package, &is_function) in packages {
            let keeps_its_name = if is_function {
                package.starts_with("std.")
                    || !only_a_function_name(sources, programs, package, name)
            } else {
                package == "local"
            };
            if !keeps_its_name && !in_conflict.contains(package) {
                isolated
                    .entry(package.to_owned())
                    .or_default()
                    .insert((*name).to_owned());
            }
        }
    }
    isolated
}

/// Whether a file has the declaration `name` of its own package: it declares it,
/// or imports it from another file under that name.
fn has_of_its_package(program: &Program, name: &str) -> bool {
    let types = (program.classes.iter().map(|class| &class.name))
        .chain(program.enums.iter().map(|decl| &decl.name))
        .chain(program.contracts.iter().map(|decl| &decl.name))
        .chain(program.decorator_declarations.iter().map(|decl| &decl.name))
        .chain(program.type_aliases.iter().map(|decl| &decl.name))
        .chain(program.functions.iter().map(|decl| &decl.name));
    let imported = (program.imports.iter())
        .filter(|import| import_package(&import.source).is_none())
        .flat_map(|import| &import.names)
        .map(ImportName::bound_name);
    types.chain(imported).any(|found| found.name == name)
}

/// Whether `program` imports the declaration `name` of `package` under its own
/// name, or the module that brings that function.
fn imports_from(
    sources: &SourceMap,
    programs: &[&Program],
    program: &Program,
    package: &str,
    name: &str,
    is_function: bool,
) -> bool {
    (program.imports.iter())
        .filter(|import| import_package(&import.source) == Some(package))
        .flat_map(|import| &import.names)
        .filter(|imported| !is_private(imported))
        .any(|imported| {
            (imported.name.name == name && imported.alias.is_none())
                || (is_function
                    && is_module_member(sources, programs, package, &imported.name.name, name))
        })
}

/// Whether `package` declares `function` in its module `module`, which makes
/// importing the module bring the function with it (`stdout` and `println`).
fn is_module_member(
    sources: &SourceMap,
    programs: &[&Program],
    package: &str,
    module: &str,
    function: &str,
) -> bool {
    programs.iter().any(|program| {
        sources
            .file(program.span.file)
            .identity()
            .is_some_and(|identity| {
                identity.package == package && identity.canonical_module_path == module
            })
            && program.functions.iter().any(|f| f.name.name == function)
    })
}

/// Whether every unqualified use of `name` in `package` can be renamed with its
/// function: none of them names a method, a field, a parameter or a typed local.
fn only_a_function_name(
    sources: &SourceMap,
    programs: &[&Program],
    package: &str,
    name: &str,
) -> bool {
    programs
        .iter()
        .filter(|program| package_of(sources, program) == package)
        .all(|program| {
            let source = sources.file(program.span.file);
            let tokens = zirk_lexer::tokenize(source, &mut DiagnosticSink::new());
            (0..tokens.len()).all(|at| {
                !matches!(&tokens[at].kind, TokenKind::Identifier(found) if found == name)
                    || (at > 0
                        && matches!(
                            tokens[at - 1].kind,
                            TokenKind::Dot
                                | TokenKind::QuestionDot
                                | TokenKind::Keyword(Keyword::Fn)
                        ))
                    || !declares_a_member_or_binding(&tokens[at + 1..])
            })
        })
}

/// Whether the tokens after a name read as `name: Type` or as a method header,
/// `name(..): Type` or `name(..) {`.
fn declares_a_member_or_binding(after: &[Token]) -> bool {
    match after.first().map(|token| &token.kind) {
        Some(TokenKind::Colon) => true,
        Some(TokenKind::LParen) => {
            let mut depth = 0usize;
            let close = after.iter().position(|token| {
                match token.kind {
                    TokenKind::LParen => depth += 1,
                    TokenKind::RParen => depth -= 1,
                    _ => {}
                }
                depth == 0
            });
            close
                .and_then(|at| after.get(at + 1))
                .is_some_and(|next| matches!(next.kind, TokenKind::Colon | TokenKind::LBrace))
        }
        _ => false,
    }
}

/// Whether a class of the file implements `std.json`'s `JSONCodec`, so the
/// generated codec needs that module's `JSON`.
pub fn derives_json_codec(program: &Program) -> bool {
    let bound = program
        .imports
        .iter()
        .filter(|import| {
            matches!(&import.source, ImportSource::Package { path, .. } if path == "std.json")
        })
        .flat_map(|import| &import.names)
        .filter(|name| zirk_ast::declared_name(&name.name.name) == "JSONCodec")
        .map(|name| name.bound_name().name.as_str())
        .collect::<HashSet<_>>();
    program.classes.iter().any(|class| {
        class
            .implements
            .iter()
            .any(|implemented| bound.contains(implemented.name.as_str()))
    })
}

/// The name `package`'s declaration `name` is read under when it is isolated.
pub fn qualified_name(package: &str, name: &str) -> String {
    format!("{}${name}", package.replace('.', "_"))
}

/// The identifiers a file of `package` reads under another name: the isolated
/// declarations of its own package and those it imports.
pub fn renames_for(isolated: &IsolatedNames, package: &str, imports: &[ImportDecl]) -> Renames {
    let mut renames = Renames::new();
    for name in isolated.get(package).into_iter().flatten() {
        renames.insert(name.to_owned(), qualified_name(package, name));
    }
    let of = |from: &str, name: &str| {
        let isolated = isolated.get(from).is_some_and(|names| names.contains(name));
        isolated.then(|| qualified_name(from, name))
    };
    for import in imports {
        let Some(from) = import_package(&import.source) else {
            continue;
        };
        for imported in &import.names {
            let name = &imported.name.name;
            let target = of(from, name);
            // A privately bound import leaves the file's own uses of the name
            // alone: only its alias is read as the library's declaration.
            if let Some(alias) = imported.alias.as_ref().filter(|_| is_private(imported)) {
                renames.insert(alias.name.clone(), target.unwrap_or_else(|| name.clone()));
            } else if imported.alias.is_none() {
                // The file means the declaration it imports, not the one that
                // its package has in another file.
                match target {
                    Some(target) => renames.insert(name.clone(), target),
                    None => renames.remove(name),
                };
            }
        }
    }
    // The name of an import is read like any other use of it, which is wrong
    // when the file has another declaration under that name.
    for import in imports {
        let from = import_package(&import.source);
        for imported in import.names.iter().filter(|name| !is_private(name)) {
            let name = &imported.name.name;
            let target = of(from.unwrap_or(package), name).unwrap_or_else(|| name.clone());
            if renames.get(name).unwrap_or(name) != &target {
                renames.insert(aliased_import(from, name), target);
            }
        }
    }
    renames
}
