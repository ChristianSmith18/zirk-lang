//! `zirk lint`: a few findings the compiler accepts but that are almost always
//! mistakes.
//!
//! The rules read the syntax tree and the tokens of one file at a time, so a
//! file is linted without its dependencies and nothing is run. Only an import
//! that no name uses looks further, at the files of the project it brings in. Each rule
//! prefers missing a case to reporting a correct program: any mention of a
//! name that is not plainly a write counts as a use.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use zirk_ast::{ImportDecl, ImportName, ImportSource, Stmt};
use zirk_diagnostics::{Code, Diagnostic, DiagnosticSink, SourceFile, SourceMap, Span};
use zirk_lexer::{Comment, Keyword, StrPart, Token, TokenKind};

pub const UNUSED_BINDING: &str = "unused-binding";
pub const UNUSED_IMPORT: &str = "unused-import";
pub const EMPTY_CATCH: &str = "empty-catch";
/// Reports a suppression that hides nothing; it cannot itself be suppressed.
pub const UNUSED_SUPPRESSION: &str = "unused-suppression";

const RULES: [&str; 3] = [UNUSED_BINDING, UNUSED_IMPORT, EMPTY_CATCH];

/// `// lint: allow(rule, rule)`
const MARKER: &str = "lint: allow(";

struct Finding {
    rule: &'static str,
    span: Span,
    message: String,
    cause: &'static str,
    help: String,
}

/// The `.zrk` files of `target`, in path order. Hidden directories, build
/// output and symbolic links are not entered.
pub fn sources_of(target: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if !target.is_dir() {
        found.push(target.to_path_buf());
        return Ok(());
    }
    let mut entries = std::fs::read_dir(target)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let kind = entry.file_type()?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if kind.is_dir() {
            if !name.starts_with('.') && name != "target" && name != "build" {
                sources_of(&path, found)?;
            }
        } else if kind.is_file() && name.ends_with(".zrk") {
            found.push(path);
        }
    }
    Ok(())
}

/// Lints `text`, the content of the file at `path` shown as `name`, into
/// `sink`. A file that does not parse gets its syntax errors and no findings.
pub fn lint(
    sources: &mut SourceMap,
    name: String,
    path: &Path,
    text: String,
    sink: &mut DiagnosticSink,
) {
    let id = sources.add(SourceFile::new(name, text));
    let file = sources.file(id);
    let mut own = DiagnosticSink::new();
    let (tokens, comments) = zirk_lexer::tokenize_with_trivia(file, &mut own);
    let program = zirk_parser::parse(file, &tokens, &mut own);
    if own.has_errors() {
        for diagnostic in own.diagnostics() {
            sink.emit(diagnostic.clone());
        }
        sink.carry_dropped(&own);
        return;
    }
    let Ok(tree) = serde_json::to_value(&program) else {
        return;
    };

    let mut findings = Vec::new();
    unused_imports(file, path, &program, &tokens, &mut findings);
    walk(file, &tree, None, &tokens, &comments, &mut findings);
    let findings = suppressed(file, &comments, findings);

    for finding in findings {
        sink.emit(
            Diagnostic::warning(Code::new(finding.rule), finding.message)
                .at(file.location(finding.span))
                .with_snippet(file.snippet(finding.span))
                .with_cause(finding.cause)
                .with_help(finding.help),
        );
    }
}

/// Whether `text` mentions `name` as a whole word.
fn mentions(text: &str, name: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| word == name)
}

/// Whether some token other than those `ignored` accepts mentions `name`.
/// Text counts too: it may be interpolation or a template. So does a keyword
/// that is also a name here.
fn used(file: &SourceFile, tokens: &[Token], name: &str, ignored: &dyn Fn(usize) -> bool) -> bool {
    tokens.iter().enumerate().any(|(index, token)| {
        !ignored(index)
            && match &token.kind {
                TokenKind::Identifier(word) => word == name,
                TokenKind::Keyword(_) => {
                    &file.text()[token.span.start as usize..token.span.end as usize] == name
                }
                TokenKind::Str(text) => mentions(text, name),
                TokenKind::InterpolatedStr(parts) => parts.iter().any(|part| match part {
                    StrPart::Literal(text) => mentions(text, name),
                    StrPart::Expr { text, .. } => mentions(text, name),
                }),
                _ => false,
            }
    })
}

/// Whether the program needs the file at `path` for more than its names: it has
/// decorators, which can declare a route or a provider, or statements that run,
/// or it imports such a file. Only regular files inside `root`, which is
/// canonical, are read.
fn acts_when_imported(path: &Path, root: &Path, visited: &mut BTreeSet<PathBuf>) -> bool {
    let Ok(path) = path.canonicalize() else {
        return false;
    };
    if visited.contains(&path) || !path.starts_with(root) || !path.is_file() {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(&path) else {
        return false;
    };
    let source = SourceFile::new(path.to_string_lossy(), text);
    visited.insert(path.clone());
    let mut sink = DiagnosticSink::new();
    let tokens = zirk_lexer::tokenize(&source, &mut sink);
    let program = zirk_parser::parse(&source, &tokens, &mut sink);
    !program.decorator_syntax_spans.is_empty()
        || program
            .body
            .iter()
            .any(|statement| !matches!(statement, Stmt::Let(_) | Stmt::MultiLet(_)))
        || program
            .imports
            .iter()
            .filter_map(|import| imported_file(&path, import))
            .any(|imported| acts_when_imported(&imported, root, visited))
}

/// The canonical folder whose files the imports of the file at `path` can name:
/// that of its project, or its own when it has none.
fn import_root(path: &Path) -> Option<PathBuf> {
    let path = path.canonicalize().ok()?;
    let inside = crate::project::discover(&path).unwrap_or(path);
    inside.parent()?.canonicalize().ok()
}

/// The file of the same project that `import`, written in `path`, names.
fn imported_file(path: &Path, import: &ImportDecl) -> Option<PathBuf> {
    match &import.source {
        ImportSource::Local { path: written, .. } => {
            Some(path.parent()?.join(format!("{written}.zrk")))
        }
        ImportSource::Package { .. } => None,
    }
}

fn unused_imports(
    file: &SourceFile,
    path: &Path,
    program: &zirk_ast::Program,
    tokens: &[Token],
    findings: &mut Vec<Finding>,
) {
    let inside_import = |index: usize| {
        let at = tokens[index].span.start;
        program
            .imports
            .iter()
            .any(|import| import.span.start <= at && at < import.span.end)
    };
    let root = import_root(path);
    for import in &program.imports {
        let unused = |item: &&ImportName| {
            let bound = item.bound_name();
            bound.span.file == file.id() && !used(file, tokens, &bound.name, &inside_import)
        };
        let names = import.names.iter().filter(unused).collect::<Vec<_>>();
        // Without any of its names the import would go, and the file with it.
        if !names.is_empty()
            && names.len() == import.names.len()
            && let Some(root) = &root
            && let Some(imported) = imported_file(path, import)
            && acts_when_imported(&imported, root, &mut BTreeSet::new())
        {
            continue;
        }
        for item in names {
            let bound = item.bound_name();
            findings.push(Finding {
                rule: UNUSED_IMPORT,
                span: bound.span,
                message: format!("`{}` is imported and never used", bound.name),
                cause: "nothing in this file names it",
                help: "remove it from the import".into(),
            });
        }
    }
}

/// Where a `{"start":..,"end":..}` of the serialized tree lies.
fn range(value: &serde_json::Value) -> Option<(u32, u32)> {
    let span = value.get("span")?;
    let at = |key: &str| span.get(key)?.as_u64().and_then(|n| u32::try_from(n).ok());
    Some((at("start")?, at("end")?))
}

/// Visits every node of the syntax tree; `block` is the innermost one around.
fn walk(
    file: &SourceFile,
    node: &serde_json::Value,
    block: Option<(u32, u32)>,
    tokens: &[Token],
    comments: &[Comment],
    findings: &mut Vec<Finding>,
) {
    match node {
        serde_json::Value::Object(object) => {
            if let Some(binding) = object
                .get("Let")
                .and_then(|node| node.pointer("/pattern/Binding"))
            {
                unused_binding(file, binding, block, tokens, findings);
            }
            if let Some(clauses) = object.get("catches").and_then(|node| node.as_array()) {
                for clause in clauses {
                    empty_catch(file, clause, comments, findings);
                }
            }
            let block = if object.contains_key("statements") {
                range(node).or(block)
            } else {
                block
            };
            // The bindings of a `concurrent` or `parallel` body are read after
            // it, so it opens no scope of its own.
            let hoists = object.contains_key("bindings") || object.contains_key("options");
            for (key, child) in object {
                match child.get("statements") {
                    Some(statements) if hoists && key == "body" => {
                        walk(file, statements, block, tokens, comments, findings);
                    }
                    _ => walk(file, child, block, tokens, comments, findings),
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                walk(file, item, block, tokens, comments, findings);
            }
        }
        _ => {}
    }
}

fn is_write(tokens: &[Token], index: usize) -> bool {
    let starts_a_statement = index.checked_sub(1).is_none_or(|before| {
        matches!(
            tokens[before].kind,
            TokenKind::LBrace | TokenKind::RBrace | TokenKind::Semicolon
        )
    });
    starts_a_statement
        && tokens.get(index + 1).is_some_and(|next| {
            matches!(
                next.kind,
                TokenKind::Assign
                    | TokenKind::PlusEq
                    | TokenKind::MinusEq
                    | TokenKind::StarEq
                    | TokenKind::SlashEq
                    | TokenKind::PercentEq
                    | TokenKind::StarStarEq
                    | TokenKind::AmpEq
                    | TokenKind::PipeEq
                    | TokenKind::CaretEq
                    | TokenKind::ShlEq
                    | TokenKind::ShrEq
                    | TokenKind::PlusPlus
                    | TokenKind::MinusMinus
            )
        })
}

/// A `mut` or `inmut` name that its block only ever writes.
fn unused_binding(
    file: &SourceFile,
    binding: &serde_json::Value,
    block: Option<(u32, u32)>,
    tokens: &[Token],
    findings: &mut Vec<Finding>,
) {
    let (Some(name), Some((start, end))) = (
        binding.get("name").and_then(|name| name.as_str()),
        range(binding),
    ) else {
        return;
    };
    if name.starts_with('_') {
        return;
    }
    let Some(declared) = tokens.iter().position(|token| token.span.start == start) else {
        return;
    };
    // Only what the source declares, not what the parser writes for it.
    let written = declared.checked_sub(1).is_some_and(|before| {
        matches!(
            tokens[before].kind,
            TokenKind::Keyword(Keyword::Mut | Keyword::Inmut)
        )
    });
    if !written {
        return;
    }
    let outside = |index: usize| {
        index == declared
            || block.is_some_and(|(from, to)| {
                tokens[index].span.start < from || tokens[index].span.start >= to
            })
            || is_write(tokens, index)
    };
    if !used(file, tokens, name, &outside) {
        findings.push(Finding {
            rule: UNUSED_BINDING,
            span: file.span(start, end),
            message: format!("`{name}` is never read"),
            cause: "the value it holds is not used",
            help: format!("remove the binding, or rename it `_{name}` if that is intended"),
        });
    }
}

/// A `catch` that does nothing and does not say why.
fn empty_catch(
    file: &SourceFile,
    clause: &serde_json::Value,
    comments: &[Comment],
    findings: &mut Vec<Finding>,
) {
    let (Some(body), Some((start, end))) = (clause.get("body"), range(clause)) else {
        return;
    };
    let empty = body
        .get("statements")
        .and_then(|statements| statements.as_array())
        .is_some_and(Vec::is_empty);
    let explained = comments
        .iter()
        .any(|comment| comment.span.start >= start && comment.span.start < end);
    if empty && !explained {
        findings.push(Finding {
            rule: EMPTY_CATCH,
            span: file.span(start, end),
            message: "this `catch` discards the error".into(),
            cause: "its body is empty",
            help: "handle the error, or say in a comment why ignoring it is correct".into(),
        });
    }
}

/// Removes what a comment allows, and reports the allowances that hid nothing.
/// A comment covers its own line, or the next one when it stands alone.
fn suppressed(file: &SourceFile, comments: &[Comment], mut findings: Vec<Finding>) -> Vec<Finding> {
    let mut unused = Vec::new();
    for comment in comments {
        let Some(list) = comment
            .text
            .trim_start_matches(['/', '*'])
            .trim_start()
            .strip_prefix(MARKER)
            .and_then(|rest| rest.split_once(')'))
            .map(|(list, _)| list)
        else {
            continue;
        };
        let line = file.location(comment.span).line;
        let start = comment.span.start as usize;
        let alone = file.text()[..start]
            .rsplit('\n')
            .next()
            .is_some_and(|before| before.trim().is_empty());
        let covered = if alone { line + 1 } else { line };
        for rule in list.split(',').map(str::trim) {
            let before = findings.len();
            findings.retain(|finding| {
                finding.rule != rule || file.location(finding.span).line != covered
            });
            if findings.len() == before {
                let known = RULES.contains(&rule);
                unused.push(Finding {
                    rule: UNUSED_SUPPRESSION,
                    span: comment.span,
                    message: if known {
                        format!("nothing here needs `{rule}` allowed")
                    } else {
                        format!(
                            "there is no rule `{}`",
                            zirk_runtime_core::display::escape_display(rule)
                        )
                    },
                    cause: "the suppression hides no finding",
                    help: format!("remove it; the rules are {}", RULES.join(", ")),
                });
            }
        }
    }
    findings.extend(unused);
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rule and line of every diagnostic of `text`.
    fn findings(text: &str) -> Vec<(String, u32)> {
        let mut sink = DiagnosticSink::new();
        lint(
            &mut SourceMap::new(),
            "a.zrk".into(),
            Path::new("a.zrk"),
            text.into(),
            &mut sink,
        );
        let mut found = sink
            .diagnostics()
            .iter()
            .map(|diagnostic| {
                (
                    diagnostic.code.to_string(),
                    diagnostic.location.as_ref().map_or(0, |at| at.line),
                )
            })
            .collect::<Vec<_>>();
        found.sort_by_key(|(_, line)| *line);
        found
    }

    fn expect(text: &str, expected: &[(&str, u32)]) {
        let expected = expected
            .iter()
            .map(|(rule, line)| (rule.to_string(), *line))
            .collect::<Vec<_>>();
        assert_eq!(findings(text), expected, "{text}");
    }

    #[test]
    fn a_binding_that_is_only_written_is_reported() {
        expect(
            "fn f(): Void {\n    inmut a = 1;\n    mut b = 1;\n    b = 2;\n    b += 3;\n    b++;\n}\n",
            &[(UNUSED_BINDING, 2), (UNUSED_BINDING, 3)],
        );
        // A top-level binding, and one that shadows nothing outside its block.
        expect(
            "fn f(c: Boolean): Void {\n    if c {\n        inmut a = 1;\n    }\n    g(a);\n}\ninmut t = 1;\n",
            &[(UNUSED_BINDING, 3), (UNUSED_BINDING, 7)],
        );
    }

    #[test]
    fn any_read_is_a_use() {
        for use_of_a in [
            "g(a);",
            "a.run();",
            "stdout.println(\"v {a}\");",
            "inmut _b = { value: a };",
            "mut _b = 0; _b = a;",
            "inmut _f = (): Int32 => a;",
            "if a > 0 { }",
            "g(x: a);",
        ] {
            expect(&format!("fn f(): Void {{ mut a = 1; {use_of_a} }}\n"), &[]);
        }
        expect("fn f(): Void { inmut _ignored = 1; }\n", &[]);
    }

    #[test]
    fn a_name_read_after_its_concurrent_block_or_spelled_like_a_keyword_is_used() {
        expect(
            "fn f(): Void {\n    concurrent {\n        inmut total = g();\n    }\n    h(total);\n    inmut inner = g();\n    inner.next();\n}\n",
            &[],
        );
    }

    #[test]
    fn fields_and_parameters_are_not_bindings() {
        expect(
            "class C {\n    mut n: Int32;\n    public construct(n: Int32) { this.n = n; }\n}\nfn f(p: Int32): Void { }\n",
            &[],
        );
    }

    #[test]
    fn an_import_nothing_names_is_reported() {
        expect(
            "import { stdout, stderr } from std.io;\nimport { expect -> verify } from std.testing;\nstdout.println(1);\n",
            &[(UNUSED_IMPORT, 1), (UNUSED_IMPORT, 2)],
        );
        expect(
            "import { test, Point, Failure, name } from \"./a\";\n@test\nfn f(p: Point): Void throws Failure { g(\"{name}\"); }\n",
            &[],
        );
    }

    #[test]
    fn a_silent_catch_is_reported() {
        expect(
            "fn f(): Void {\n    try { g(); } catch Failure(e) { }\n}\n",
            &[(EMPTY_CATCH, 2)],
        );
        expect(
            "fn f(): Void {\n    try { g(); } catch Failure(e) {\n        // Absence is expected.\n    }\n    try { g(); } catch Failure(e) { h(e); }\n}\n",
            &[],
        );
    }

    #[test]
    fn a_suppression_names_the_rule_and_must_hide_something() {
        expect(
            "fn f(): Void {\n    inmut a = 1; // lint: allow(unused-binding)\n    // lint: allow(unused-binding)\n    inmut b = 1;\n}\n",
            &[],
        );
        expect(
            "fn f(): Void {\n    // lint: allow(empty-catch)\n    inmut a = 1;\n    // lint: allow(no-such-rule)\n}\n",
            &[
                (UNUSED_SUPPRESSION, 2),
                (UNUSED_BINDING, 3),
                (UNUSED_SUPPRESSION, 4),
            ],
        );
    }

    #[test]
    fn a_file_that_does_not_parse_gets_its_errors_only() {
        let found = findings("fn f(: Void { inmut a = 1; }\n");
        assert!(!found.is_empty());
        assert!(
            found.iter().all(|(code, _)| code.starts_with('E')),
            "{found:?}"
        );
    }
}
