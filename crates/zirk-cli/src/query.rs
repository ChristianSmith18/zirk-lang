//! `zirk info` and `zirk api`: compiler knowledge from a terminal.
//!
//! Both commands only read. `info` answers over the same semantic index the
//! language server queries; `api` lists declarations from the parsed source, so
//! a signature reads as it was written.
//!
//! Sources may come from a dependency, so the readable forms print their text
//! through [`shown`] and the JSON forms through [`escape_json_controls`].
//!
//! Answers use the positions diagnostics use: one-based lines and one-based
//! columns counted in Unicode characters. [`query_position`] is the only place
//! that converts them into the UTF-16 positions `zirk-ide` speaks.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Serialize;
use zirk_ast::{ClassDecl, ClassKind, ContractKind, Program, Visibility};
use zirk_diagnostics::{
    Code, Diagnostic, DiagnosticSink, FileId, Severity, SourceFile, SourceMap, Span,
};
use zirk_ide::{IdeSnapshot, Position};
use zirk_lexer::{StrPart, TokenKind};
use zirk_runtime_core::display::escape_display;
use zirk_sema::bundled;
use zirk_sema::{SemanticIndex, SemanticSymbol, SemanticSymbolKind, TypeMapKind};

use crate::{codes, frontend, modules};

/// Version of the JSON answers. Adding a field keeps it; changing or removing
/// one raises it.
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourcePosition {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiagnosticSummary {
    pub severity: &'static str,
    pub code: &'static str,
    pub message: String,
    pub location: Option<SourcePosition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolAnswer {
    pub name: String,
    pub kind: &'static str,
    /// The declared type as the checker renders it.
    #[serde(rename = "type")]
    pub type_text: Option<String>,
    /// The type the checker gave this exact occurrence, when it differs from
    /// the declared one (a narrowed union, for instance).
    pub type_at_position: Option<String>,
    pub signature: Option<String>,
    pub documentation: Option<String>,
    pub standard_library: bool,
    pub definition: SourcePosition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReferenceAnswer {
    #[serde(flatten)]
    pub position: SourcePosition,
    pub role: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct InfoAnswer {
    pub version: u32,
    pub position: SourcePosition,
    pub symbol: Option<SymbolAnswer>,
    /// The name at the position when there is one and the compiler's index does
    /// not record it, so there is no `symbol`.
    #[serde(rename = "unindexedName")]
    pub unindexed_name: Option<String>,
    /// Present only when references were requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub references: Option<Vec<ReferenceAnswer>>,
    pub diagnostics: Vec<DiagnosticSummary>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoutesAnswer {
    pub version: u32,
    pub routes: Vec<RouteAnswer>,
    /// What the program runs for every request around its routes: middleware,
    /// the search of the route and the answers to errors.
    pub around: AroundAnswer,
}

#[derive(Debug, Clone, Serialize)]
pub struct AroundAnswer {
    pub independent: bool,
    pub obstacles: Vec<ObstacleAnswer>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RouteAnswer {
    pub route: String,
    pub position: SourcePosition,
    /// Whether several threads could run it. Zirk does not do it yet.
    pub independent: bool,
    pub obstacles: Vec<ObstacleAnswer>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ObstacleAnswer {
    pub reason: String,
    /// Absent when it happens inside the standard library.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<SourcePosition>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Declaration {
    pub name: String,
    pub kind: &'static str,
    /// Import path of the standard-library module that declares it.
    pub module: Option<String>,
    pub signature: String,
    pub documentation: Option<String>,
    pub location: SourcePosition,
    /// A standard-library name for a type built into the compiler. No source
    /// declares its members, so `members` is empty whatever the type offers.
    #[serde(rename = "compilerProvided")]
    pub compiler_provided: bool,
    pub members: Vec<Declaration>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApiAnswer {
    pub version: u32,
    pub target: String,
    pub declarations: Vec<Declaration>,
    pub diagnostics: Vec<DiagnosticSummary>,
}

/// Why a query could not be answered, as the diagnostics to report.
pub struct QueryFailure {
    sink: DiagnosticSink,
}

impl QueryFailure {
    fn new(code: Code, message: impl Into<String>, cause: impl Into<String>) -> Self {
        Self::diagnostic(Diagnostic::error(code, message).with_cause(cause))
    }

    fn diagnostic(diagnostic: Diagnostic) -> Self {
        let mut sink = DiagnosticSink::new();
        sink.emit(diagnostic);
        Self { sink }
    }

    fn usage(message: impl Into<String>, help: &str) -> Self {
        Self::diagnostic(
            Diagnostic::error(codes::INVALID_USAGE, message)
                .with_cause("the command cannot tell what to query")
                .with_help(help),
        )
    }

    /// What the frontend reported, or `otherwise` if it stopped silently.
    fn reported(sink: DiagnosticSink, otherwise: Self) -> Self {
        if sink.is_empty() {
            otherwise
        } else {
            Self { sink }
        }
    }

    /// The first reason.
    pub fn message(&self) -> &str {
        self.sink
            .diagnostics()
            .first()
            .map_or("", |diagnostic| diagnostic.message.as_str())
    }
}

/// Converts a diagnostic position into the query position of the same
/// character. `None` when the source has no character there.
pub fn query_position(source: &SourceFile, line: u32, column: u32) -> Option<Position> {
    let text = source
        .text()
        .split('\n')
        .nth(line.checked_sub(1)? as usize)?
        .trim_end_matches('\r');
    let before = column.checked_sub(1)? as usize;
    text.chars().nth(before)?;
    Some(Position {
        line: line - 1,
        character: text
            .chars()
            .take(before)
            .map(|c| c.len_utf16() as u32)
            .sum(),
    })
}

/// Answers what is at `line`:`column` of the source file at `path`.
pub fn info_answer(
    path: &Path,
    line: u32,
    column: u32,
    with_references: bool,
) -> Result<InfoAnswer, QueryFailure> {
    let path = existing_source(path)?;
    let mut sink = DiagnosticSink::new();
    let Some(result) = frontend::run_frontend_ide_with_overlay(&path, &HashMap::new(), &mut sink)
    else {
        let silent = QueryFailure::new(
            codes::UNREADABLE_FILE,
            format!("`{}` could not be analyzed", path.display()),
            "the compiler stopped before it could resolve names",
        );
        return Err(QueryFailure::reported(sink, silent));
    };
    let file = file_id(&result.sources, &path).ok_or_else(|| {
        QueryFailure::new(
            codes::UNREADABLE_FILE,
            format!("`{}` is not part of the loaded program", path.display()),
            "the loader read a different set of files",
        )
    })?;
    let source = result.sources.file(file);
    let index = &result.checked.semantic_index;
    let snapshot = IdeSnapshot::new(0, &result.sources, index);

    let found = query_position(source, line, column).and_then(|position| {
        let word = word_at(source, position)?;
        let symbol = snapshot.symbol_at(file, position)?;
        // The index treats the end of a name as part of it, which suits a
        // cursor; here the position must be on the name itself.
        let on_name = source.slice(word) == symbol.name
            || index
                .reference_at_position(file, word.start)
                .is_some_and(|reference| reference.span == word);
        on_name.then_some((position, word, symbol))
    });

    let mut symbol = None;
    let mut references = with_references.then(Vec::new);
    if let Some((position, word, found)) = found {
        symbol = Some(symbol_answer(
            &result.sources,
            &result.checked.type_map,
            word,
            found,
        ));
        if with_references {
            references = Some(
                snapshot
                    .references(file, position, false)
                    .into_iter()
                    .map(|item| ReferenceAnswer {
                        position: source_position(&result.sources, item.location.span),
                        role: item.role.map_or("declaration", role_name),
                    })
                    .collect(),
            );
        }
    }

    let unindexed_name = query_position(source, line, column)
        .filter(|_| symbol.is_none())
        .and_then(|position| {
            let offset = source.offset_at_utf16(position.line, position.character);
            identifier_at(source.text(), offset)
        });

    Ok(InfoAnswer {
        version: VERSION,
        position: SourcePosition {
            file: file_to_open(source.name().to_owned()),
            line,
            column,
        },
        symbol,
        unindexed_name,
        references,
        diagnostics: summaries(&sink),
    })
}

/// Which HTTP routes of a program could run on several threads, and what keeps
/// each of the others on one.
pub fn routes_answer(path: &Path) -> Result<RoutesAnswer, QueryFailure> {
    let path = existing_source(path)?;
    let mut sink = DiagnosticSink::new();
    let checked = frontend::run_frontend_ide_with_overlay(&path, &HashMap::new(), &mut sink);
    // With an error the routes are not examined, and none is not an answer.
    let result = match checked {
        Some(result) if !sink.has_errors() => result,
        _ => {
            let silent = QueryFailure::new(
                codes::UNREADABLE_FILE,
                format!("`{}` could not be analyzed", path.display()),
                "the compiler stopped before it could examine the routes",
            );
            return Err(QueryFailure::reported(sink, silent));
        }
    };
    let told = |obstacles: &[zirk_sema::RouteObstacle]| -> Vec<ObstacleAnswer> {
        (obstacles.iter())
            .map(|obstacle| ObstacleAnswer {
                reason: obstacle.reason.clone(),
                position: obstacle.at.map(|at| source_position(&result.sources, at)),
            })
            .collect()
    };
    let mut around: Vec<zirk_sema::RouteObstacle> = Vec::new();
    for obstacle in (result.checked.http_servers.iter()).flat_map(|server| &server.obstacles) {
        if !around.contains(obstacle) {
            around.push(obstacle.clone());
        }
    }
    let around = AroundAnswer {
        independent: around.is_empty(),
        obstacles: told(&around),
    };
    let routes = result
        .checked
        .http_routes
        .iter()
        .map(|route| RouteAnswer {
            route: route.label.clone(),
            position: source_position(&result.sources, route.at),
            independent: route.obstacles.is_empty(),
            obstacles: told(&route.obstacles),
        })
        .collect();
    Ok(RoutesAnswer {
        version: 1,
        routes,
        around,
    })
}

fn symbol_answer(
    sources: &SourceMap,
    type_map: &[zirk_sema::TypeMapEntry],
    word: Span,
    symbol: &SemanticSymbol,
) -> SymbolAnswer {
    use SemanticSymbolKind as Kind;

    let declaring = SourceText::new(sources.file(symbol.selection_span.file));
    let start = declaring.signature_start(symbol.selection_span.start);
    // An alias records only the name of its target, without its arguments.
    let type_text = symbol
        .type_text
        .clone()
        .filter(|_| symbol.kind != Kind::TypeAlias);
    let name = &symbol.name;
    let signature = match (symbol.kind, type_text.as_deref()) {
        (Kind::Function, Some(ty)) if ty.starts_with("fn(") => {
            Some(format!("fn {name}{}", &ty[2..]))
        }
        (Kind::Method, Some(ty)) if ty.starts_with("fn(") => Some(format!("{name}{}", &ty[2..])),
        (Kind::Variable | Kind::Parameter | Kind::Field, Some(ty)) => Some(format!("{name}: {ty}")),
        (Kind::Class | Kind::Enum | Kind::Contract | Kind::Module, _) => {
            Some(declaring.signature(start, &["{", ";"]))
        }
        (Kind::TypeAlias, _) => Some(declaring.signature(start, &[";"])),
        (Kind::EnumVariant, _) => Some(declaring.signature(start, &[",", "}"])),
        _ => None,
    };
    let type_at_position = type_map
        .iter()
        .find(|entry| entry.kind == TypeMapKind::Expression && entry.span == word)
        .map(|entry| entry.text.clone())
        .filter(|text| Some(text) != type_text.as_ref());
    // Locals and parameters have no documentation of their own.
    let documentation = match symbol.kind {
        Kind::Variable | Kind::Parameter | Kind::Import | Kind::TypeParameter => None,
        _ => declaring.documentation(start),
    };
    SymbolAnswer {
        name: symbol.name.clone(),
        kind: kind_name(symbol.kind),
        type_text,
        type_at_position,
        signature,
        documentation,
        standard_library: symbol.is_standard_library,
        definition: source_position(sources, symbol.selection_span),
    }
}

/// The folder of a dependency of the project of the current folder. A package
/// without sources has there the declarations of what it shares.
fn dependency_folder(name: &str) -> Option<PathBuf> {
    use crate::project;

    let manifest_path = project::discover(Path::new("."))?;
    let root = manifest_path.parent()?;
    let manifest = project::read_manifest(&manifest_path).ok()?;
    let lock = project::read_lockfile(&root.join("zirk.lock")).ok()?;
    let entries = project::resolve_package_roots_with_dev(root, &manifest, &lock, true).ok()?;
    let manifest_path = project::discover(entries.get(name)?)?;
    Some(manifest_path.parent()?.to_path_buf())
}

/// Lists the public API of a source file, a project directory, a dependency of
/// the current project, or a bundled standard-library package, optionally only
/// the declarations called `name`.
pub fn api_answer(target: &str, name: Option<&str>) -> Result<ApiAnswer, QueryFailure> {
    let mut sink = DiagnosticSink::new();
    let raw = Path::new(target);
    let is_project = raw.is_dir() || raw.file_name().is_some_and(|file| file == ".zkinit");
    let is_file = !is_project && (raw.is_file() || frontend::resolve_source_path(target).is_file());

    let (entry, loaded, package) = if is_project {
        if crate::project::discover(raw).is_none() {
            return Err(QueryFailure::new(
                codes::INVALID_PROJECT,
                format!("`{target}` is not a project"),
                "no `.zkinit` manifest was found in it or above it",
            ));
        }
        (
            raw.to_path_buf(),
            modules::load_project(raw, &mut sink),
            None,
        )
    } else if is_file {
        let path = existing_source(raw)?;
        let loaded = if crate::project::discover(&path).is_some() {
            modules::load_project_entry(&path, &path, &mut sink)
        } else {
            modules::load(&path, &mut sink)
        };
        (path, loaded, None)
    } else {
        let entry = target
            .strip_prefix("std.")
            .map(|name| format!("{name}/package.zrk"))
            .filter(|relative| bundled::source(relative).is_some());
        let Some(entry) = entry else {
            if let Some(folder) = dependency_folder(target) {
                let mut answer = api_answer(&folder.to_string_lossy(), name)?;
                target.clone_into(&mut answer.target);
                return Ok(answer);
            }
            return Err(QueryFailure::diagnostic(
                Diagnostic::error(codes::INVALID_USAGE, format!("unknown target: `{target}`"))
                    .with_cause(
                        "it is not a source file, a project directory, a dependency of this project, or a standard-library package",
                    )
                    .with_help(
                        "write `zirk api program.zrk`, `zirk api .`, `zirk api acme.http`, or `zirk api std.path`",
                    ),
            ));
        };
        let loaded = modules::load_bundled_package(target, &mut sink);
        (PathBuf::from(bundled::name(&entry)), loaded, Some(target))
    };
    let not_analyzed = || {
        QueryFailure::new(
            codes::UNREADABLE_FILE,
            format!("`{target}` could not be analyzed"),
            "its sources could not be loaded",
        )
    };
    let Some(loaded) = loaded else {
        return Err(QueryFailure::reported(sink, not_analyzed()));
    };
    let only_file = if is_file {
        file_id(&loaded.sources, &entry)
    } else {
        None
    };
    let selected = |program: &Program| {
        let file = program.span.file;
        if let Some(only) = only_file {
            return file == only;
        }
        let owner = loaded
            .sources
            .file(file)
            .identity()
            .map(|identity| identity.package.as_str());
        match package {
            Some(package) => owner == Some(package),
            None => matches!(owner, Some("local") | None),
        }
    };

    let mut lister = Lister {
        sources: &loaded.sources,
        package,
        entry: &entry,
        semantics: None,
    };
    let mut declarations = Vec::new();
    for unit in &loaded.units {
        if selected(&unit.program) {
            // What the parser recovered from a broken file is not its API.
            if !parses(loaded.sources.file(unit.program.span.file)) {
                return Err(QueryFailure::reported(sink, not_analyzed()));
            }
            lister.program(&unit.program, &mut declarations);
        }
    }
    declarations.sort_by(|left, right| {
        (
            &left.name,
            &left.module,
            &left.location.file,
            left.location.line,
            left.location.column,
        )
            .cmp(&(
                &right.name,
                &right.module,
                &right.location.file,
                right.location.line,
                right.location.column,
            ))
    });
    if let Some(name) = name {
        declarations.retain(|declaration| declaration.name == name);
        if declarations.is_empty() {
            return Err(QueryFailure::new(
                codes::INVALID_USAGE,
                format!("`{target}` has no public declaration named `{name}`"),
                "only shared declarations are part of an API",
            ));
        }
    }

    Ok(ApiAnswer {
        version: VERSION,
        target: target.to_owned(),
        declarations,
        diagnostics: summaries(&sink),
    })
}

fn parses(source: &SourceFile) -> bool {
    let mut sink = DiagnosticSink::new();
    let tokens = zirk_lexer::tokenize(source, &mut sink);
    zirk_parser::parse(source, &tokens, &mut sink);
    !sink.has_errors()
}

struct Lister<'a> {
    sources: &'a SourceMap,
    package: Option<&'a str>,
    entry: &'a Path,
    /// Checked facts, read only when a signature omits its return type.
    semantics: Option<Option<(SemanticIndex, SourceMap)>>,
}

impl Lister<'_> {
    fn program(&mut self, program: &Program, output: &mut Vec<Declaration>) {
        let text = SourceText::new(self.sources.file(program.span.file));
        for function in program.functions.iter().filter(|item| item.shared) {
            let mut declaration =
                self.declare(&text, function.name.span, &function.name.name, "function");
            declaration.signature = text.cut(
                text.signature_start(function.name.span.start),
                function.body.span.start,
            );
            if function.return_type.is_none() {
                self.append_inferred(&mut declaration.signature, function.name.span);
            }
            output.push(declaration);
        }
        for class in program.classes.iter().filter(|item| item.shared) {
            let declaration = self.class(&text, class);
            output.push(declaration);
        }
        for enumeration in program.enums.iter().filter(|item| item.shared) {
            let span = enumeration.name.span;
            let mut declaration = self.declare(&text, span, &enumeration.name.name, "enum");
            declaration.signature = text.signature(text.signature_start(span.start), &["{"]);
            for variant in &enumeration.variants {
                let mut member =
                    self.declare(&text, variant.name.span, &variant.name.name, "variant");
                member.signature = text.cut(variant.span.start, variant.span.end);
                declaration.members.push(member);
            }
            output.push(declaration);
        }
        for contract in program.contracts.iter().filter(|item| item.shared) {
            let span = contract.name.span;
            let kind = match contract.kind {
                ContractKind::Contract => "contract",
                ContractKind::Trait => "trait",
            };
            let mut declaration = self.declare(&text, span, &contract.name.name, kind);
            declaration.signature = text.signature(text.signature_start(span.start), &["{"]);
            for property in &contract.properties {
                let span = property.name.span;
                let mut member = self.declare(&text, span, &property.name.name, "field");
                member.signature = text.signature(text.signature_start(span.start), &[";", "}"]);
                declaration.members.push(member);
            }
            for method in contract
                .methods
                .iter()
                .filter(|method| listed(&text, method))
            {
                declaration.members.push(self.method(&text, method));
            }
            sort_by_position(&mut declaration.members);
            output.push(declaration);
        }
        for alias in program.type_aliases.iter().filter(|item| item.shared) {
            let span = alias.name.span;
            let mut declaration = self.declare(&text, span, &alias.name.name, "type alias");
            declaration.signature = text.signature(text.signature_start(span.start), &[";"]);
            // `share type List<T> = List<T>;` names the built-in type itself.
            declaration.compiler_provided = alias.target.name == alias.name.name
                && self
                    .sources
                    .file(span.file)
                    .identity()
                    .is_some_and(|identity| identity.package.starts_with("std."));
            output.push(declaration);
        }
        for decorator in program
            .decorator_declarations
            .iter()
            .filter(|item| item.shared)
        {
            let span = decorator.name.span;
            let mut declaration = self.declare(&text, span, &decorator.name.name, "decorator");
            declaration.signature = text.signature(text.signature_start(span.start), &["{"]);
            output.push(declaration);
        }
        // The loader also inlines the file of `share mod x from "./x"`, whose
        // declarations are already listed under their own import path.
        let reexported = |name: &str| {
            program
                .module_reexports
                .iter()
                .any(|module| module.name.name == name)
        };
        for module in program
            .modules
            .iter()
            .filter(|item| item.shared && !reexported(&item.name.name))
        {
            let span = module.name.span;
            let mut declaration = self.declare(&text, span, &module.name.name, "module");
            declaration.signature = text.signature(text.signature_start(span.start), &["{"]);
            self.program(&module.body, &mut declaration.members);
            sort_by_position(&mut declaration.members);
            output.push(declaration);
        }
        for module in &program.module_reexports {
            let span = module.name.span;
            let mut declaration = self.declare(&text, span, &module.name.name, "module");
            declaration.signature = text.signature(text.signature_start(span.start), &[";"]);
            output.push(declaration);
        }
    }

    fn declare(
        &self,
        text: &SourceText,
        name_span: Span,
        name: &str,
        kind: &'static str,
    ) -> Declaration {
        let module = self.package.and_then(|package| {
            let identity = self.sources.file(name_span.file).identity()?;
            Some(match identity.canonical_module_path.as_str() {
                "package" | "" => package.to_owned(),
                path => format!("{package}::{}", path.replace('.', "::")),
            })
        });
        Declaration {
            name: name.to_owned(),
            kind,
            module,
            signature: String::new(),
            documentation: text.documentation(text.signature_start(name_span.start)),
            location: source_position(self.sources, name_span),
            compiler_provided: false,
            members: Vec::new(),
        }
    }

    fn class(&mut self, text: &SourceText, class: &ClassDecl) -> Declaration {
        let span = class.name.span;
        let kind = match class.kind {
            ClassKind::Class => "class",
            ClassKind::Abstract => "abstract class",
        };
        let mut declaration = self.declare(text, span, &class.name.name, kind);
        declaration.signature = text.signature(text.signature_start(span.start), &["{"]);
        for field in class
            .fields
            .iter()
            .filter(|field| field.visibility == Visibility::Public)
        {
            let span = field.name.span;
            let mut member = self.declare(text, span, &field.name.name, "field");
            member.signature = text.signature(text.signature_start(span.start), &["=", ";", "}"]);
            declaration.members.push(member);
        }
        for constructor in &class.constructors {
            for parameter in constructor.params.iter().filter(|parameter| {
                parameter
                    .promoted
                    .is_some_and(|promoted| promoted.visibility == Visibility::Public)
            }) {
                let span = parameter.name.span;
                let mut member = self.declare(text, span, &parameter.name.name, "field");
                member.signature =
                    text.signature(text.signature_start(span.start), &["=", ",", ")"]);
                declaration.members.push(member);
            }
            if constructor.visibility == Visibility::Public {
                let keyword = text.keyword_at_or_after(constructor.span.start, "construct");
                let span = Span::in_file(constructor.span.file, keyword, keyword);
                let mut member = self.declare(text, span, "construct", "constructor");
                member.signature =
                    text.cut(text.signature_start(keyword), constructor.body.span.start);
                declaration.members.push(member);
            }
        }
        for method in class
            .methods
            .iter()
            .filter(|method| method.visibility == Visibility::Public && listed(text, method))
        {
            declaration.members.push(self.method(text, method));
        }
        for nested in &class.nested {
            declaration.members.push(self.class(text, nested));
        }
        sort_by_position(&mut declaration.members);
        declaration
    }

    fn method(&mut self, text: &SourceText, method: &zirk_ast::MethodDecl) -> Declaration {
        let span = method.name.span;
        let mut member = self.declare(text, span, &method.name.name, "method");
        let start = text.signature_start(span.start);
        let end = method
            .body
            .as_ref()
            .map_or(method.span.end, |body| body.span.start);
        member.signature = text.cut(start, end).trim_end_matches(';').to_owned();
        if method.return_type.is_none() && method.body.is_some() {
            self.append_inferred(&mut member.signature, span);
        }
        member
    }

    /// Adds the return type the checker inferred, or says it is unknown.
    fn append_inferred(&mut self, signature: &mut String, name_span: Span) {
        let inferred = self.inferred_return(name_span);
        let written = format!(": {}", inferred.as_deref().unwrap_or("<unknown>"));
        // `throws` follows the return type.
        match signature.find(" throws ") {
            Some(at) => signature.insert_str(at, &written),
            None => signature.push_str(&written),
        }
    }

    fn inferred_return(&mut self, name_span: Span) -> Option<String> {
        let entry = self.entry;
        let (index, sources) = self
            .semantics
            .get_or_insert_with(|| {
                frontend::run_frontend_ide_with_overlay(
                    entry,
                    &HashMap::new(),
                    &mut DiagnosticSink::new(),
                )
                .map(|result| (result.checked.semantic_index, result.sources))
            })
            .as_ref()?;
        let name = self.sources.file(name_span.file).name();
        let symbol = index.symbols().iter().find(|symbol| {
            symbol.selection_span.start == name_span.start
                && symbol.selection_span.end == name_span.end
                && sources.file(symbol.selection_span.file).name() == name
        })?;
        return_type_of(symbol.type_text.as_deref()?).map(str::to_owned)
    }
}

/// The return type of a rendered `fn(params): Return` signature.
fn return_type_of(signature: &str) -> Option<&str> {
    let mut depth = 0usize;
    for (at, c) in signature.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return signature[at + 1..].strip_prefix(": ");
                }
            }
            _ => {}
        }
    }
    None
}

fn sort_by_position(declarations: &mut [Declaration]) {
    declarations.sort_by_key(|item| (item.location.line, item.location.column));
}

/// One source file with its tokens, used to quote declarations as written.
/// Whether a method belongs in the public API. A standard library name that
/// starts with two underscores is there for generated code.
fn listed(text: &SourceText, method: &zirk_ast::MethodDecl) -> bool {
    !method.name.name.starts_with("__")
        || !text
            .source
            .identity()
            .is_some_and(|identity| identity.package.starts_with("std."))
}

struct SourceText<'a> {
    source: &'a SourceFile,
    tokens: Vec<Span>,
}

impl<'a> SourceText<'a> {
    fn new(source: &'a SourceFile) -> Self {
        let tokens = zirk_lexer::tokenize(source, &mut DiagnosticSink::new())
            .into_iter()
            .map(|token| token.span)
            .filter(|span| span.start < span.end)
            .collect();
        Self { source, tokens }
    }

    fn token(&self, index: usize) -> &str {
        let span = self.tokens[index];
        &self.source.text()[span.start as usize..span.end as usize]
    }

    fn index_at(&self, offset: u32) -> usize {
        self.tokens.partition_point(|span| span.start < offset)
    }

    /// Where the declaration naming the token at `offset` begins: its first
    /// modifier or keyword. Decorators and `#override` are not part of it.
    fn signature_start(&self, offset: u32) -> u32 {
        let mut index = self.index_at(offset);
        while index > 0 {
            let previous = self.token(index - 1);
            let word = previous == "::" || previous.starts_with(char::is_alphabetic);
            let marker = index >= 2 && matches!(self.token(index - 2), "@" | "#");
            if !word || marker {
                break;
            }
            index -= 1;
        }
        self.tokens.get(index).map_or(offset, |span| span.start)
    }

    fn keyword_at_or_after(&self, offset: u32, keyword: &str) -> u32 {
        (self.index_at(offset)..self.tokens.len())
            .find(|index| self.token(*index) == keyword)
            .map_or(offset, |index| self.tokens[index].start)
    }

    /// The source from `start` up to the first of `stops` that is not inside
    /// brackets or type arguments.
    fn signature(&self, start: u32, stops: &[&str]) -> String {
        let mut depth = 0i32;
        let mut end = self.source.text().len() as u32;
        for index in self.index_at(start)..self.tokens.len() {
            let token = self.token(index);
            if depth == 0 && stops.contains(&token) {
                end = self.tokens[index].start;
                break;
            }
            match token {
                "(" | "[" | "<" | "{" => depth += 1,
                ")" | "]" | ">" | "}" => depth -= 1,
                ">>" => depth -= 2,
                _ => {}
            }
        }
        self.cut(start, end)
    }

    /// The tokens between two offsets on one line, without comments.
    fn cut(&self, start: u32, end: u32) -> String {
        let mut output = String::new();
        let mut previous_end = None;
        for index in self.index_at(start)..self.tokens.len() {
            let span = self.tokens[index];
            if span.start >= end {
                break;
            }
            let token = self.token(index);
            let spaced = previous_end.is_some_and(|previous| previous < span.start)
                && !output.ends_with(['(', '['])
                && !matches!(token, ")" | "]" | ",");
            if spaced {
                output.push(' ');
            }
            // A trailing comma of a multi-line list.
            if matches!(token, ")" | "]") && output.ends_with(',') {
                output.pop();
            }
            output.push_str(token);
            previous_end = Some(span.end);
        }
        output
    }

    /// The `///` lines above the declaration that begins at `start`.
    fn documentation(&self, start: u32) -> Option<String> {
        let before = &self.source.text()[..start as usize];
        let (above, own_line) = before.rsplit_once('\n')?;
        let own_line = own_line.trim();
        // A declaration that shares its line with its owner has no comment of
        // its own.
        if !(own_line.is_empty() || own_line.starts_with('@')) {
            return None;
        }
        let mut lines = Vec::new();
        for line in above.lines().rev() {
            let line = line.trim();
            if let Some(text) = line.strip_prefix("///") {
                lines.push(text.strip_prefix(' ').unwrap_or(text));
            } else if lines.is_empty()
                && (line.is_empty() || line.starts_with('@') || line.starts_with('#'))
            {
                continue;
            } else {
                break;
            }
        }
        lines.reverse();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

/// The identifier that covers the character at `position`.
fn word_at(source: &SourceFile, position: Position) -> Option<Span> {
    let text = source.text();
    let offset = source.offset_at_utf16(position.line, position.character) as usize;
    let word = |c: char| c.is_alphanumeric() || c == '_';
    if !text[offset..].starts_with(word) {
        return None;
    }
    let start = text[..offset]
        .char_indices()
        .rev()
        .take_while(|(_, c)| word(*c))
        .last()
        .map_or(offset, |(at, _)| at);
    let end = text[offset..]
        .find(|c| !word(c))
        .map_or(text.len(), |length| offset + length);
    Some(Span::new(start as u32, end as u32))
}

/// The name written at `offset`, also inside a string interpolation. Keywords
/// and literals are not names.
fn identifier_at(text: &str, offset: u32) -> Option<String> {
    let source = SourceFile::new("<query>", text);
    let token = zirk_lexer::tokenize(&source, &mut DiagnosticSink::new())
        .into_iter()
        .find(|token| token.span.start <= offset && offset < token.span.end)?;
    match token.kind {
        // Words the parser reads as type operators.
        TokenKind::Identifier(name)
            if !matches!(name.as_str(), "const" | "infer" | "keyof" | "satisfies") =>
        {
            Some(name)
        }
        TokenKind::InterpolatedStr(parts) => parts.into_iter().find_map(|part| match part {
            StrPart::Expr { text, span } if span.start <= offset && offset < span.end => {
                identifier_at(&text, offset - span.start)
            }
            _ => None,
        }),
        _ => None,
    }
}

/// `path`, or `path` with the `.zrk` extension it was written without.
fn existing_source(path: &Path) -> Result<PathBuf, QueryFailure> {
    if path.is_file() {
        return Ok(path.to_path_buf());
    }
    let with_extension = frontend::resolve_source_path(&path.to_string_lossy());
    if with_extension.is_file() {
        return Ok(with_extension);
    }
    Err(QueryFailure::new(
        codes::UNREADABLE_FILE,
        format!("could not read `{}`", path.display()),
        "there is no such source file",
    ))
}

fn file_id(sources: &SourceMap, path: &Path) -> Option<FileId> {
    let wanted = std::fs::canonicalize(path).ok()?;
    sources.files().find_map(|(id, source)| {
        (std::fs::canonicalize(source.name()).ok()? == wanted).then_some(id)
    })
}

/// The file an answer names: a bundled source is answered with its copy on disk.
fn file_to_open(name: String) -> String {
    crate::bundled::path_to_open(&name)
        .to_string_lossy()
        .into_owned()
}

fn source_position(sources: &SourceMap, span: Span) -> SourcePosition {
    let location = sources.location(span);
    SourcePosition {
        file: file_to_open(location.file),
        line: location.line,
        column: location.column,
    }
}

fn summaries(sink: &DiagnosticSink) -> Vec<DiagnosticSummary> {
    sink.diagnostics()
        .iter()
        .map(|diagnostic| DiagnosticSummary {
            severity: match diagnostic.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Note => "note",
            },
            code: diagnostic.code.as_str(),
            message: diagnostic.message.clone(),
            location: diagnostic.location.as_ref().map(|location| SourcePosition {
                file: location.file.clone(),
                line: location.line,
                column: location.column,
            }),
        })
        .collect()
}

fn kind_name(kind: SemanticSymbolKind) -> &'static str {
    use SemanticSymbolKind as Kind;
    match kind {
        Kind::Function => "function",
        Kind::Method => "method",
        Kind::Variable => "variable",
        Kind::Parameter => "parameter",
        Kind::Field => "field",
        Kind::Type => "type",
        Kind::Class => "class",
        Kind::Contract => "contract",
        Kind::Enum => "enum",
        Kind::EnumVariant => "variant",
        Kind::TypeAlias => "type alias",
        Kind::TypeParameter => "type parameter",
        Kind::Import => "import",
        Kind::Module => "module",
    }
}

fn role_name(role: zirk_sema::ReferenceRole) -> &'static str {
    use zirk_sema::ReferenceRole as Role;
    match role {
        Role::Read => "read",
        Role::Write => "write",
        Role::Call => "call",
        Role::MemberRead => "member read",
        Role::MemberCall => "member call",
        Role::Import => "import",
        Role::TypeUse => "type use",
    }
}

/// `zirk info FILE:LINE:COLUMN [--json] [--references]` and
/// `zirk info FILE --routes [--json]`.
pub fn info(args: &[String]) -> i32 {
    const USAGE: &str = "write `zirk info FILE:LINE:COLUMN [--json] [--references]` or `zirk info FILE --routes [--json]`";
    run(
        args,
        &["--references", "--routes"],
        |operands, flags, json| {
            if flags.contains(&"--routes") {
                let [path] = operands else {
                    return Err(QueryFailure::usage(
                        "`zirk info --routes` needs one file",
                        USAGE,
                    ));
                };
                let answer = routes_answer(Path::new(path))?;
                return Ok(if json {
                    to_json(&answer)
                } else {
                    readable_routes(&answer)
                });
            }
            let [operand] = operands else {
                return Err(QueryFailure::usage("`zirk info` needs one position", USAGE));
            };
            let (path, line, column) = parse_position(operand).ok_or_else(|| {
                QueryFailure::usage(format!("malformed position: `{operand}`"), USAGE)
            })?;
            let references = flags.contains(&"--references");
            let answer = info_answer(Path::new(path), line, column, references)?;
            Ok(if json {
                to_json(&answer)
            } else {
                readable_info(&answer)
            })
        },
    )
}

/// `zirk api TARGET [NAME] [--json]`.
pub fn api(args: &[String]) -> i32 {
    const USAGE: &str = "write `zirk api TARGET [NAME] [--json]`";
    run(args, &[], |operands, _, json| {
        let (target, name) = match operands {
            [target] => (*target, None),
            [target, name] => (*target, Some(*name)),
            _ => return Err(QueryFailure::usage("`zirk api` needs a target", USAGE)),
        };
        let answer = api_answer(target, name)?;
        Ok(if json {
            to_json(&answer)
        } else {
            readable_api(&answer)
        })
    })
}

fn run(
    args: &[String],
    accepted: &[&str],
    command: impl FnOnce(&[&str], &[&str], bool) -> Result<String, QueryFailure>,
) -> i32 {
    let json = args.iter().any(|arg| arg == "--json");
    let color = frontend::resolve_color(args.iter().find_map(|arg| arg.strip_prefix("--color=")));
    let (flags, operands): (Vec<&str>, Vec<&str>) = args
        .iter()
        .map(String::as_str)
        .partition(|arg| arg.starts_with('-'));
    let unknown = flags.iter().find(|flag| {
        **flag != "--json" && !flag.starts_with("--color=") && !accepted.contains(flag)
    });
    let outcome = match unknown {
        Some(flag) => Err(QueryFailure::usage(
            format!("unknown option: `{flag}`"),
            "run `zirk --help` to see what is available",
        )),
        None => command(&operands, &flags, json),
    };
    match outcome {
        Ok(output) => {
            println!("{}", output.trim_end());
            0
        }
        Err(failure) => {
            eprint!("{}", render_failure(&failure.sink, json, color));
            1
        }
    }
}

/// Renders what stopped a query without letting source text drive the terminal.
/// The shared renderer quotes its input as it is, so the input is escaped here.
fn render_failure(sink: &DiagnosticSink, json: bool, color: zirk_diagnostics::Color) -> String {
    if json {
        return escape_json_controls(frontend::render(sink, true, color));
    }
    let mut sink = sink.clone();
    sink.update_diagnostics(|diagnostic| {
        diagnostic.message = shown(&diagnostic.message).into_owned();
        for text in [&mut diagnostic.cause, &mut diagnostic.help]
            .into_iter()
            .flatten()
        {
            *text = shown_lines(text);
        }
        if let Some(location) = &mut diagnostic.location {
            location.file = shown_path(&location.file).into_owned();
        }
        // An escape before the column would move the marker off its character.
        let column = diagnostic.location.as_ref().map_or(0, |at| at.column);
        if let Some(snippet) = &mut diagnostic.snippet {
            let before: String = snippet
                .line_text
                .chars()
                .take(column.saturating_sub(1) as usize)
                .collect();
            if matches!(shown(&before), Cow::Owned(_)) {
                diagnostic.snippet = None;
            } else {
                snippet.line_text = shown(&snippet.line_text).into_owned();
                if let Some(label) = &mut snippet.label {
                    *label = shown(label).into_owned();
                }
            }
        }
        for related in &mut diagnostic.related {
            related.message = shown(&related.message).into_owned();
            related.location.file = shown_path(&related.location.file).into_owned();
        }
    });
    frontend::render(&sink, false, color)
}

/// One value on one line of a readable answer.
fn shown(text: &str) -> Cow<'_, str> {
    escape_display(text)
}

/// A path, with the separators of the host as they are typed.
fn shown_path(path: &str) -> Cow<'_, str> {
    if cfg!(windows) && path.contains('\\') {
        let parts: Vec<_> = path.split('\\').map(escape_display).collect();
        return parts.join("\\").into();
    }
    escape_display(path)
}

/// Text whose line breaks are part of the layout.
fn shown_lines(text: &str) -> String {
    let lines: Vec<_> = text.split('\n').map(escape_display).collect();
    lines.join("\n")
}

/// JSON already escapes the controls below U+0020. A terminal also obeys the
/// ones above and reorders text around bidirectional controls; written as
/// `\u` escapes, which only occur inside strings here, the value is the same.
fn escape_json_controls(json: String) -> String {
    let unsafe_in_terminal = |c| {
        matches!(c, '\u{7f}'..='\u{9f}' | '\u{61c}' | '\u{200e}' | '\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    if !json.contains(unsafe_in_terminal) {
        return json;
    }
    let mut output = String::with_capacity(json.len());
    for character in json.chars() {
        if unsafe_in_terminal(character) {
            output.push_str(&format!("\\u{:04x}", u32::from(character)));
        } else {
            output.push(character);
        }
    }
    output
}

/// Splits from the right, so that a path may contain colons.
fn parse_position(operand: &str) -> Option<(&str, u32, u32)> {
    let mut parts = operand.rsplitn(3, ':');
    let column = parts.next()?.parse().ok().filter(|column| *column > 0)?;
    let line = parts.next()?.parse().ok().filter(|line| *line > 0)?;
    let path = parts.next().filter(|path| !path.is_empty())?;
    Some((path, line, column))
}

fn to_json(answer: &impl Serialize) -> String {
    escape_json_controls(
        serde_json::to_string_pretty(answer).expect("an answer of strings and numbers serializes"),
    )
}

fn readable_position(position: &SourcePosition) -> String {
    format!(
        "{}:{}:{}",
        shown_path(&position.file),
        position.line,
        position.column
    )
}

fn push_documentation(output: &mut String, documentation: Option<&str>, indent: &str) {
    for line in documentation.into_iter().flat_map(str::lines) {
        output.push_str(&format!("{indent}/// {}\n", shown(line)));
    }
}

fn push_diagnostics(output: &mut String, diagnostics: &[DiagnosticSummary]) {
    if diagnostics.is_empty() {
        return;
    }
    output.push_str("diagnostics:\n");
    for diagnostic in diagnostics {
        let at = diagnostic
            .location
            .as_ref()
            .map(|location| format!("{}: ", readable_position(location)))
            .unwrap_or_default();
        output.push_str(&format!(
            "  {at}{} {}: {}\n",
            diagnostic.severity,
            diagnostic.code,
            shown(&diagnostic.message)
        ));
    }
}

fn readable_info(answer: &InfoAnswer) -> String {
    let mut output = String::new();
    match &answer.symbol {
        None => {
            let at = readable_position(&answer.position);
            output.push_str(&match &answer.unindexed_name {
                Some(name) => format!(
                    "`{}` at {at} is a name the compiler does not index here, \
                     so there is no symbol information\n",
                    shown(name)
                ),
                None => format!("no name at {at}\n"),
            });
        }
        Some(symbol) => {
            let origin = if symbol.standard_library {
                " (standard library)"
            } else {
                ""
            };
            output.push_str(&format!(
                "{} {}{origin}\n",
                symbol.kind,
                shown(&symbol.name)
            ));
            if let Some(signature) = &symbol.signature {
                output.push_str(&format!("  {}\n", shown(signature)));
            }
            if let Some(ty) = &symbol.type_at_position {
                output.push_str(&format!("type here: {}\n", shown(ty)));
            }
            output.push_str(&format!(
                "defined at {}\n",
                readable_position(&symbol.definition)
            ));
            push_documentation(&mut output, symbol.documentation.as_deref(), "  ");
        }
    }
    if let Some(references) = &answer.references
        && answer.symbol.is_some()
    {
        output.push_str(&format!("references: {}\n", references.len()));
        for reference in references {
            output.push_str(&format!(
                "  {} ({})\n",
                readable_position(&reference.position),
                reference.role
            ));
        }
    }
    push_diagnostics(&mut output, &answer.diagnostics);
    output
}

fn readable_routes(answer: &RoutesAnswer) -> String {
    if answer.routes.is_empty() {
        return "this program registers no HTTP route\n".to_owned();
    }
    let verdict = |independent| {
        if independent {
            "may run on several threads"
        } else {
            "needs one thread"
        }
    };
    let tell = |output: &mut String, obstacles: &[ObstacleAnswer]| {
        for obstacle in obstacles {
            let at = obstacle
                .position
                .as_ref()
                .map(|position| format!("{}: ", readable_position(position)))
                .unwrap_or_default();
            output.push_str(&format!("  {at}{}\n", shown(&obstacle.reason)));
        }
    };
    let mut output = format!(
        "around every route: {}\n",
        verdict(answer.around.independent)
    );
    tell(&mut output, &answer.around.obstacles);
    for route in &answer.routes {
        output.push_str(&format!(
            "{} ({}): {}\n",
            shown(&route.route),
            readable_position(&route.position),
            verdict(route.independent)
        ));
        tell(&mut output, &route.obstacles);
    }
    output.push_str(
        "A server sends a route that may to other threads only while it takes long to answer.\n",
    );
    output
}

fn readable_api(answer: &ApiAnswer) -> String {
    fn push(output: &mut String, declaration: &Declaration, depth: usize) {
        let indent = "  ".repeat(depth);
        push_documentation(output, declaration.documentation.as_deref(), &indent);
        output.push_str(&format!("{indent}{}", shown(&declaration.signature)));
        if declaration.compiler_provided {
            output.push_str("  (built into the compiler; members not listed)");
        }
        if depth == 0
            && let Some(module) = &declaration.module
        {
            output.push_str(&format!("  [{}]", shown(module)));
        }
        output.push_str(&format!(
            "\n{indent}  at {}\n",
            readable_position(&declaration.location)
        ));
        for member in &declaration.members {
            push(output, member, depth + 1);
        }
    }

    let mut output = String::new();
    if answer.declarations.is_empty() {
        output.push_str(&format!(
            "`{}` has no public declarations\n",
            shown(&answer.target)
        ));
    }
    for declaration in &answer.declarations {
        push(&mut output, declaration, 0);
    }
    push_diagnostics(&mut output, &answer.diagnostics);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str, line: u32, column: u32) -> Option<(u32, u32)> {
        query_position(&SourceFile::new("t.zrk", text), line, column)
            .map(|position| (position.line, position.character))
    }

    #[test]
    fn diagnostic_columns_become_utf16_columns() {
        // `é` is one UTF-16 unit, the emoji two, and a tab one.
        assert_eq!(at("é😀x", 1, 1), Some((0, 0)));
        assert_eq!(at("é😀x", 1, 2), Some((0, 1)));
        assert_eq!(at("é😀x", 1, 3), Some((0, 3)));
        assert_eq!(at("a\n\tb", 2, 2), Some((1, 1)));
        assert_eq!(at("ab\r\ncd\r\n", 2, 2), Some((1, 1)));
    }

    #[test]
    fn positions_without_a_character_are_rejected() {
        assert_eq!(at("ab\r\ncd", 1, 3), None);
        assert_eq!(at("ab\ncd", 2, 3), None);
        assert_eq!(at("ab\n", 2, 1), None);
        assert_eq!(at("ab", 3, 1), None);
        assert_eq!(at("ab", 0, 1), None);
        assert_eq!(at("ab", 1, 0), None);
    }

    #[test]
    fn the_converted_position_matches_the_diagnostic_one() {
        let source = SourceFile::new("t.zrk", "x\n  é😀 name");
        let offset = source.text().find("name").unwrap() as u32;
        let (line, column) = source.line_column(offset);
        let position = query_position(&source, line, column).unwrap();
        assert_eq!(
            source.offset_at_utf16(position.line, position.character),
            offset
        );
    }
}
