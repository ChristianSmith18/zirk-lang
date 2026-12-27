//! `zirk doc`: one static HTML page with the signatures and documentation
//! comments of a project's shared declarations.
//!
//! The sources are only parsed. Everything taken from them is escaped, the
//! page has no scripts and loads nothing, and the same sources always give the
//! same bytes. Documentation comments are `/** ... */` and `///`.

use std::path::{Path, PathBuf};

use zirk_ast::{Program, Visibility};
use zirk_diagnostics::{DiagnosticSink, SourceFile, SourceMap, Span, is_bidi_control};
use zirk_lexer::{Comment, Token, TokenKind};

use crate::project;

/// What to document.
#[derive(Debug, Clone)]
pub struct Options {
    /// A project directory, or a directory of sources without a manifest.
    pub root: PathBuf,
    /// Also the declarations and members that are not shared or public.
    pub all: bool,
}

#[derive(Debug)]
pub enum Failure {
    /// The sources do not parse.
    Syntax(DiagnosticSink),
    Message(String),
}

/// A declaration as the page shows it.
struct Entry {
    name: String,
    signature: String,
    comment: String,
    members: Vec<Entry>,
}

/// The page for the project of `options`.
pub fn render(options: &Options) -> Result<String, Failure> {
    let (root, title, mut files) = sources(&options.root)?;
    files.sort();
    let mut map = SourceMap::new();
    let mut sink = DiagnosticSink::new();
    let mut sections = Vec::new();
    for path in files {
        let name = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let text = std::fs::read_to_string(&path)
            .map_err(|error| Failure::Message(format!("could not read `{name}`: {error}")))?;
        let id = map.add(SourceFile::new(name.clone(), text));
        let file = map.file(id);
        let (tokens, comments) = zirk_lexer::tokenize_with_trivia(file, &mut sink);
        let program = zirk_parser::parse(file, &tokens, &mut sink);
        let source = Source {
            file,
            tokens,
            comments,
            all: options.all,
        };
        let entries = source.entries(&program, "");
        if !entries.is_empty() {
            sections.push((name, entries));
        }
    }
    if sink.has_errors() {
        return Err(Failure::Syntax(sink));
    }
    Ok(page(&title, &sections))
}

/// The directory the names are relative to, the title, and the source files.
fn sources(start: &Path) -> Result<(PathBuf, String, Vec<PathBuf>), Failure> {
    let failed = |error: String| Failure::Message(error);
    let start = start
        .canonicalize()
        .map_err(|error| failed(format!("could not open the project: {error}")))?;
    let manifest = start.join(".zkinit");
    let (title, roots) = if manifest.is_file() {
        let manifest = project::read_manifest(&manifest).map_err(|error| failed(error.0))?;
        let mut roots = manifest
            .source_roots
            .iter()
            .map(|source| start.join(source))
            .collect::<Vec<_>>();
        if roots.is_empty() {
            roots.push(start.clone());
        }
        (manifest.name, roots)
    } else {
        let title = start
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        (title, vec![start.clone()])
    };
    let mut files = Vec::new();
    for root in roots {
        let root = root
            .canonicalize()
            .map_err(|error| failed(format!("could not open a source root: {error}")))?;
        if !root.starts_with(&start) {
            return Err(failed("a source root is outside the project".into()));
        }
        crate::lint::sources_of(&root, &mut files)
            .map_err(|error| failed(format!("could not list the sources: {error}")))?;
    }
    files.retain(|path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        !name.ends_with(".spec.zrk") && !name.ends_with(".e2e.zrk")
    });
    files.sort();
    files.dedup();
    Ok((start, title, files))
}

struct Source<'a> {
    file: &'a SourceFile,
    tokens: Vec<Token>,
    comments: Vec<Comment>,
    all: bool,
}

impl Source<'_> {
    fn text(&self, start: u32, end: u32) -> String {
        self.file.text()[start as usize..end as usize]
            .trim()
            .trim_end_matches(';')
            .trim_end()
            .to_string()
    }

    /// Where the body opens that follows `from`: the first `{` outside
    /// parentheses and brackets.
    fn opening_brace(&self, from: u32, to: u32) -> u32 {
        let mut depth = 0i32;
        for token in &self.tokens {
            if token.span.start < from || token.span.start >= to {
                continue;
            }
            match token.kind {
                TokenKind::LParen | TokenKind::LBracket => depth += 1,
                TokenKind::RParen | TokenKind::RBracket => depth -= 1,
                TokenKind::LBrace if depth == 0 => return token.span.start,
                _ => {}
            }
        }
        to
    }

    /// The documentation comment written before the declaration at `span`,
    /// above whatever markers and decorators precede it.
    fn comment(&self, span: Span) -> String {
        // The declaration starts after the last token that ends another one.
        let before = self
            .tokens
            .iter()
            .rev()
            .find(|token| {
                token.span.end <= span.start
                    && matches!(
                        token.kind,
                        TokenKind::LBrace | TokenKind::RBrace | TokenKind::Semicolon
                    )
            })
            .map_or(0, |token| token.span.end);
        let text = self.file.text();
        let mut lines = Vec::new();
        for comment in &self.comments {
            let start = comment.span.start;
            if start < before || start >= span.start {
                continue;
            }
            let alone = text[..start as usize]
                .rsplit('\n')
                .next()
                .is_some_and(|before| before.trim().is_empty());
            if !alone {
                continue;
            }
            if let Some(line) = comment.text.strip_prefix("///") {
                lines.push(line.strip_prefix(' ').unwrap_or(line).to_string());
            } else if let Some(body) = comment.text.strip_prefix("/**") {
                let body = body.strip_suffix("*/").unwrap_or(body);
                lines.extend(body.lines().map(|line| {
                    let line = line.trim_start();
                    let line = line.strip_prefix('*').unwrap_or(line);
                    line.strip_prefix(' ').unwrap_or(line).to_string()
                }));
            }
        }
        lines.join("\n").trim().to_string()
    }

    /// Where the declaration at `span` begins, with the words such as
    /// `share` or `class` written before what its span covers.
    fn start_of(&self, span: Span) -> u32 {
        self.tokens
            .iter()
            .rev()
            .skip_while(|token| token.span.start >= span.start)
            .take_while(|token| matches!(token.kind, TokenKind::Keyword(_)))
            .last()
            .map_or(span.start, |token| token.span.start)
    }

    fn entry(&self, name: &str, span: Span, signature_end: u32, members: Vec<Entry>) -> Entry {
        Entry {
            name: name.to_string(),
            signature: self.text(self.start_of(span), signature_end),
            comment: self.comment(span),
            members,
        }
    }

    fn visible(&self, visibility: Visibility) -> bool {
        self.all || visibility == Visibility::Public
    }

    fn method(&self, method: &zirk_ast::MethodDecl) -> Entry {
        let end = self.opening_brace(method.name.span.end, method.span.end);
        self.entry(&method.name.name, method.span, end, Vec::new())
    }

    fn class(&self, class: &zirk_ast::ClassDecl, prefix: &str) -> Entry {
        let mut members = Vec::new();
        for field in class.fields.iter().filter(|f| self.visible(f.visibility)) {
            members.push(self.entry(&field.name.name, field.span, field.span.end, Vec::new()));
        }
        for construct in class
            .constructors
            .iter()
            .filter(|c| self.visible(c.visibility))
        {
            let end = self.opening_brace(construct.span.start, construct.span.end);
            members.push(self.entry("construct", construct.span, end, Vec::new()));
        }
        for method in class.methods.iter().filter(|m| self.visible(m.visibility)) {
            members.push(self.method(method));
        }
        for nested in class.nested.iter().filter(|c| self.all || c.shared) {
            members.push(self.class(nested, ""));
        }
        let end = self.opening_brace(class.name.span.end, class.span.end);
        self.entry(
            &format!("{prefix}{}", class.name.name),
            class.span,
            end,
            members,
        )
    }

    /// The declarations of `program`, in source order.
    fn entries(&self, program: &Program, prefix: &str) -> Vec<Entry> {
        let mut found: Vec<(u32, Entry)> = Vec::new();
        let named = |name: &str| format!("{prefix}{name}");
        for function in program.functions.iter().filter(|f| self.all || f.shared) {
            let end = self.opening_brace(function.name.span.end, function.span.end);
            found.push((
                function.span.start,
                self.entry(&named(&function.name.name), function.span, end, Vec::new()),
            ));
        }
        for class in program.classes.iter().filter(|c| self.all || c.shared) {
            found.push((class.span.start, self.class(class, prefix)));
        }
        for contract in program.contracts.iter().filter(|c| self.all || c.shared) {
            let mut members = Vec::new();
            for field in &contract.properties {
                members.push(self.entry(&field.name.name, field.span, field.span.end, Vec::new()));
            }
            members.extend(contract.methods.iter().map(|method| self.method(method)));
            let end = self.opening_brace(contract.name.span.end, contract.span.end);
            found.push((
                contract.span.start,
                self.entry(&named(&contract.name.name), contract.span, end, members),
            ));
        }
        for item in program.enums.iter().filter(|e| self.all || e.shared) {
            found.push((
                item.span.start,
                self.entry(
                    &named(&item.name.name),
                    item.span,
                    item.span.end,
                    Vec::new(),
                ),
            ));
        }
        for alias in program.type_aliases.iter().filter(|a| self.all || a.shared) {
            found.push((
                alias.span.start,
                self.entry(
                    &named(&alias.name.name),
                    alias.span,
                    alias.span.end,
                    Vec::new(),
                ),
            ));
        }
        for module in program.modules.iter().filter(|m| self.all || m.shared) {
            let inner = self.entries(&module.body, &named(&format!("{}.", module.name.name)));
            found.extend(inner.into_iter().map(|entry| (module.span.start, entry)));
        }
        found.sort_by_key(|(start, _)| *start);
        found.into_iter().map(|(_, entry)| entry).collect()
    }
}

/// Text as HTML shows it, safe in an element and in a quoted attribute.
/// Characters that could hide or reorder it are replaced.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\n' | '\t' => out.push(character),
            '\r' => {}
            other if other.is_control() || is_bidi_control(other) => out.push('\u{FFFD}'),
            other => out.push(other),
        }
    }
    out
}

/// A comment's paragraph. `[label](address)` is a link only for web
/// addresses; anything else stays as written.
fn linked(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let candidate = &rest[open..];
        let link = candidate[1..].split_once("](").and_then(|(label, after)| {
            let (address, tail) = after.split_once(')')?;
            let web = address.starts_with("https://") || address.starts_with("http://");
            let plain = !address.contains(|c: char| c.is_whitespace() || c.is_control());
            (web && plain && !label.contains(['[', ']', '\n'])).then_some((label, address, tail))
        });
        out.push_str(&escape(&rest[..open]));
        match link {
            Some((label, address, tail)) => {
                out.push_str(&format!(
                    "<a href=\"{}\" rel=\"noreferrer\">{}</a>",
                    escape(address),
                    escape(label)
                ));
                rest = tail;
            }
            None => {
                out.push('[');
                rest = &candidate[1..];
            }
        }
    }
    out.push_str(&escape(rest));
    out
}

fn write_entry(out: &mut String, entry: &Entry, level: usize) {
    out.push_str(&format!(
        "<section>\n<h{level}>{}</h{level}>\n<pre><code>{}</code></pre>\n",
        escape(&entry.name),
        escape(&entry.signature)
    ));
    for paragraph in entry.comment.split("\n\n").filter(|p| !p.trim().is_empty()) {
        out.push_str(&format!(
            "<p>{}</p>\n",
            linked(paragraph.trim_matches('\n'))
        ));
    }
    for member in &entry.members {
        write_entry(out, member, (level + 1).min(6));
    }
    out.push_str("</section>\n");
}

fn page(title: &str, sections: &[(String, Vec<Entry>)]) -> String {
    let title = escape(title);
    let mut out = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{title}</title>\n\
         <style>body{{font-family:sans-serif;max-width:60rem;margin:auto;padding:1rem}}\
         pre{{overflow-x:auto;background:#8882;padding:.5rem}}p{{white-space:pre-wrap}}\
         section section{{margin-left:1rem}}</style>\n\
         </head>\n<body>\n<h1>{title}</h1>\n"
    );
    for (file, entries) in sections {
        out.push_str(&format!("<h2>{}</h2>\n", escape(file)));
        for entry in entries {
            write_entry(&mut out, entry, 3);
        }
    }
    out.push_str("</body>\n</html>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("zirk-doc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("create");
            std::fs::write(path, text).expect("write");
        }
        root
    }

    const LIBRARY: &str = r#"/** Adds two numbers.
 *
 * See [the guide](https://example.org/a?b=1&c="2"), not [this](javascript:alert(1)).
 * <script>alert(2)</script>
 */
share fn add(a: Int32, b: Int32): Int32 {
    return a + b;
}

/// Not shared.
fn helper(): Void { }

// An internal note.
share class Box {
    private inmut hidden: Int32;
    public inmut size: Int32;
    public construct() { this.hidden = 1; this.size = 2; }
    /// The size, doubled.
    public doubled(): Int32 { return this.size * 2; }
    private secret(): Void { }
}

share enum Colour { Red, Green }
share type Name = String;
"#;

    #[test]
    fn only_the_shared_surface_is_documented_and_text_is_escaped() {
        let root = project(
            "library",
            &[
                ("lib.zrk", LIBRARY),
                ("lib.spec.zrk", "share fn from_a_test(): Void { }\n"),
            ],
        );
        let options = Options {
            root: root.clone(),
            all: false,
        };
        let html = render(&options).unwrap_or_else(|failure| panic!("{failure:?}"));

        for expected in [
            "<h2>lib.zrk</h2>",
            "share fn add(a: Int32, b: Int32): Int32</code>",
            "Adds two numbers.",
            "<a href=\"https://example.org/a?b=1&amp;c=&quot;2&quot;\" rel=\"noreferrer\">the guide</a>",
            "[this](javascript:alert(1))",
            "&lt;script&gt;alert(2)&lt;/script&gt;",
            "share class Box</code>",
            "public inmut size: Int32</code>",
            "The size, doubled.",
            "share enum Colour",
            "share type Name = String",
        ] {
            assert!(html.contains(expected), "no `{expected}` in\n{html}");
        }
        for absent in [
            "helper",
            "Not shared",
            "hidden:",
            "secret",
            "internal note",
            "from_a_test",
            "return a + b",
            "<script",
            "href=\"javascript",
        ] {
            assert!(!html.contains(absent), "`{absent}` in\n{html}");
        }
        assert!(!html.contains(&*root.to_string_lossy()), "{html}");
        assert_eq!(render(&options).expect("again"), html);

        let all = render(&Options {
            root: root.clone(),
            all: true,
        })
        .expect("everything");
        assert!(all.contains("helper") && all.contains("secret"), "{all}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn sources_that_do_not_parse_give_no_page() {
        let root = project("broken", &[("a.zrk", "share fn (\n")]);
        let result = render(&Options {
            root: root.clone(),
            all: false,
        });
        assert!(matches!(result, Err(Failure::Syntax(_))));
        let _ = std::fs::remove_dir_all(root);
    }
}
