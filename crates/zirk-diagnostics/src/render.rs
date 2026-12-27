//! Diagnostic rendering.
//!
//! The human-readable format reproduces `ZIRK_COMPILER_SPEC.md` section 8:
//!
//! ```text
//! error[E1234]: precise description
//!   src/users.zrk:18:12
//!    |
//! 18 |     problematic expression
//!    |            ^ localized explanation
//!    |
//!    = cause: semantic reason
//!    = help: concrete action
//! ```
//!
//! The labels are in English. The spec illustrates them in Spanish because that
//! document is written in Spanish, but compiler output is addressed to whoever
//! uses Zirk. See `docs/decisions/ADR-006-language-of-the-codebase.md`.

use crate::color::Style;
use crate::{Color, Diagnostic, Severity};
use std::borrow::Cow;
use std::fmt::Write as _;

/// Requested output form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderStyle {
    /// Human-readable format.
    Human,
    /// Structured format for tooling (`--json`).
    Json,
}

/// Whether `c` could drive a terminal or reorder what it shows.
fn is_unsafe_to_show(c: char) -> bool {
    c.is_control() || crate::is_bidi_control(c)
}

/// Text on its way to a terminal: what is unsafe to show becomes `U+FFFD`, one
/// character wide, so columns stay. Tabs stay, and so do line breaks where the
/// text may have several `lines`.
fn inert(text: &str, lines: bool) -> Cow<'_, str> {
    let hidden = |c: char| is_unsafe_to_show(c) && c != '\t' && !(lines && c == '\n');
    if text.contains(hidden) {
        Cow::Owned(text.replace(hidden, "\u{FFFD}"))
    } else {
        Cow::Borrowed(text)
    }
}

pub(crate) fn human(diagnostic: &Diagnostic, color: Color) -> String {
    let mut out = String::new();

    let severity_style = match diagnostic.severity {
        Severity::Error => Style::Error,
        Severity::Warning => Style::Warning,
        Severity::Note => Style::Note,
    };

    // error[E0403]: incompatible types
    let header = format!(
        "{}[{}]: {}",
        diagnostic.severity.as_str(),
        diagnostic.code,
        inert(&diagnostic.message, true)
    );
    let _ = writeln!(out, "{}", color.paint(severity_style, &header));

    // The width of the left gutter depends on how many digits the line has.
    let gutter = diagnostic
        .location
        .as_ref()
        .map(|l| l.line.to_string().len())
        .unwrap_or(0);
    let pad = " ".repeat(gutter);
    let bar = color.paint(Style::Gutter, "|");

    if let Some(location) = &diagnostic.location {
        let where_ = format!(
            "{}:{}:{}",
            inert(&location.file, false),
            location.line,
            location.column
        );
        let _ = writeln!(out, "{pad} {}", color.paint(Style::Location, &where_));

        // The snippet is optional: without source, the diagnostic keeps its
        // header, location, cause and help.
        if let Some(snippet) = &diagnostic.snippet {
            let _ = writeln!(out, "{pad} {bar}");

            let number = color.paint(Style::Gutter, &location.line.to_string());
            // The carriage return of a CRLF line ending is not part of the line.
            let text = snippet.line_text.trim_end_matches('\r');
            let text = inert(text, false);
            let line = highlight(&text, location.column, snippet.width, color);
            let _ = writeln!(out, "{number} {bar} {line}");

            let offset = " ".repeat(location.column.saturating_sub(1) as usize);
            let marker = color.paint(Style::Marker, &"^".repeat(snippet.width as usize));
            match &snippet.label {
                Some(label) => {
                    let label = color.paint(Style::Marker, &inert(label, false));
                    let _ = writeln!(out, "{pad} {bar} {offset}{marker} {label}");
                }
                None => {
                    let _ = writeln!(out, "{pad} {bar} {offset}{marker}");
                }
            }
            let _ = writeln!(out, "{pad} {bar}");
        }
    }

    if let Some(cause) = &diagnostic.cause {
        let _ = writeln!(
            out,
            "{pad} {} {}",
            color.paint(Style::Cause, "= cause:"),
            inert(cause, true)
        );
    }
    if let Some(help) = &diagnostic.help {
        let _ = writeln!(
            out,
            "{pad} {} {}",
            color.paint(Style::Help, "= help:"),
            inert(help, true)
        );
    }
    for related in &diagnostic.related {
        let _ = writeln!(
            out,
            "{pad} = related: {} ({}:{}:{})",
            inert(&related.message, true),
            inert(&related.location.file, false),
            related.location.line,
            related.location.column
        );
    }

    out
}

/// Emphasizes the fragment of the source line the diagnostic points at.
///
/// The line keeps its own reading and only the marked span is bold, so the eye
/// lands on the exact spot without the surrounding code losing legibility.
///
/// Columns and widths count Unicode characters, so the split is done over
/// characters and not bytes: cutting `ñ` in half would corrupt the output.
fn highlight(line: &str, column: u32, width: u32, color: Color) -> String {
    if !color.enabled() {
        return line.to_string();
    }

    let start = column.saturating_sub(1) as usize;
    let chars: Vec<char> = line.chars().collect();

    // A location past the end of the line is not an error worth aborting on:
    // the line is emitted as it is.
    if start >= chars.len() {
        return line.to_string();
    }

    let end = (start + width as usize).min(chars.len());

    let before: String = chars[..start].iter().collect();
    let marked: String = chars[start..end].iter().collect();
    let after: String = chars[end..].iter().collect();

    format!("{before}{}{after}", color.paint(Style::Marked, &marked))
}

pub(crate) fn json(diagnostic: &Diagnostic) -> String {
    let mut out = String::from("{");

    let _ = write!(out, "\"severity\":\"{}\"", diagnostic.severity.as_str());
    let _ = write!(out, ",\"code\":\"{}\"", diagnostic.code);
    let _ = write!(out, ",\"message\":{}", quote(&diagnostic.message));

    match &diagnostic.location {
        Some(location) => {
            let _ = write!(
                out,
                ",\"location\":{{\"file\":{},\"line\":{},\"column\":{}}}",
                quote(&location.file),
                location.line,
                location.column
            );
        }
        None => out.push_str(",\"location\":null"),
    }

    match &diagnostic.cause {
        Some(cause) => {
            let _ = write!(out, ",\"cause\":{}", quote(cause));
        }
        None => out.push_str(",\"cause\":null"),
    }

    match &diagnostic.help {
        Some(help) => {
            let _ = write!(out, ",\"help\":{}", quote(help));
        }
        None => out.push_str(",\"help\":null"),
    }

    out.push_str(",\"related\":[");
    for (index, related) in diagnostic.related.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"message\":{},\"location\":{{\"file\":{},\"line\":{},\"column\":{}}}",
            quote(&related.message),
            quote(&related.location.file),
            related.location.line,
            related.location.column
        );
        if let Some(snippet) = &related.snippet {
            let label = related
                .snippet
                .as_ref()
                .and_then(|snippet| snippet.label.as_deref())
                .map_or_else(|| "null".to_owned(), quote);
            let _ = write!(
                out,
                ",\"snippet\":{{\"lineText\":{},\"width\":{},\"label\":{label}}}",
                quote(&snippet.line_text),
                snippet.width
            );
        }
        out.push('}');
    }
    out.push(']');

    out.push('}');
    out
}

pub(crate) fn sink(
    diagnostics: &[Diagnostic],
    suppressed: usize,
    style: RenderStyle,
    color: Color,
) -> String {
    // Diagnostics are sorted by location before rendering. Pipeline stages emit
    // in the order they work — all of the lexing first, then all of the
    // parsing — so without this an error on line 3 can appear before one on
    // line 2. Readers expect to walk their file from top to bottom.
    let mut sorted: Vec<&Diagnostic> = diagnostics.iter().collect();
    sorted.sort_by_key(|d| sort_key(d));

    // The count of what was dropped travels as a diagnostic of its own, so it
    // reaches the structured form too: a tool that reads only the array would
    // otherwise have no way to tell a full report from a truncated one.
    let truncated = (suppressed > 0).then(|| {
        Diagnostic::error(
            crate::codes::TOO_MANY_DIAGNOSTICS,
            format!("{suppressed} more problem(s) were not shown"),
        )
        .with_cause(format!(
            "one compilation reports at most {} diagnostics",
            crate::MAX_DIAGNOSTICS
        ))
        .with_help("fix the ones above first: most of the rest are usually derived from them")
    });
    if let Some(note) = &truncated {
        sorted.push(note);
    }

    match style {
        RenderStyle::Human => sorted
            .into_iter()
            .map(|d| human(d, color))
            .collect::<Vec<_>>()
            .join("\n"),
        RenderStyle::Json => {
            let items = sorted.into_iter().map(json).collect::<Vec<_>>().join(",");
            format!("[{items}]")
        }
    }
}

/// Sort key of a diagnostic: file, line and column.
///
/// Diagnostics without a location go last: they belong to no point in the file,
/// and putting them first would displace the ones that do.
fn sort_key(d: &Diagnostic) -> (bool, String, u32, u32) {
    match &d.location {
        Some(l) => (false, l.file.clone(), l.line, l.column),
        None => (true, String::new(), 0, 0),
    }
}

/// Serializes a string as a JSON literal, escaping what RFC 8259 requires and
/// what would be unsafe to show, so the value is the same.
fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if is_unsafe_to_show(c) => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use crate::{Code, Color, Diagnostic, DiagnosticSink, Location, RenderStyle, Snippet};

    #[test]
    fn no_text_of_a_diagnostic_drives_the_terminal() {
        let hostile = "a\u{1b}[2J\u{9b}\u{7f}\u{202e}b";
        let mut diagnostic = Diagnostic::error(Code::new("E1234"), hostile)
            .at(Location::new(hostile, 1, 3))
            .with_snippet(Snippet::new(format!("\t{hostile}\r"), 1).with_label(hostile))
            .with_cause(format!("first\n{hostile}"))
            .with_help(hostile);
        diagnostic.related.push(crate::RelatedLocation {
            message: hostile.into(),
            location: Location::new(hostile, 1, 1),
            snippet: Some(Snippet::new(hostile, 1)),
        });

        let human = diagnostic.render();
        assert!(
            !human
                .chars()
                .any(|c| c != '\n' && c != '\t' && super::is_unsafe_to_show(c)),
            "{human:?}"
        );
        assert!(human.contains("first\n"), "{human:?}");
        // One for one, so the marker stays under its character.
        assert!(
            human.contains("\ta\u{FFFD}[2J\u{FFFD}\u{FFFD}\u{FFFD}b\n"),
            "{human:?}"
        );

        let json = diagnostic.render_json();
        assert!(!json.chars().any(super::is_unsafe_to_show), "{json:?}");
        assert!(json.contains("a\\u001b[2J\\u009b\\u007f\\u202eb"), "{json}");
    }

    fn complete_diagnostic() -> Diagnostic {
        Diagnostic::error(Code::new("E1234"), "precise description")
            .at(Location::new("src/users.zrk", 18, 12))
            .with_snippet(
                Snippet::new("    problematic expression", 1).with_label("localized explanation"),
            )
            .with_cause("semantic reason")
            .with_help("concrete action")
    }

    #[test]
    fn human_format_reproduces_the_spec() {
        let expected = "\
error[E1234]: precise description
   src/users.zrk:18:12
   |
18 |     problematic expression
   |            ^ localized explanation
   |
   = cause: semantic reason
   = help: concrete action
";
        assert_eq!(complete_diagnostic().render(), expected);
    }

    #[test]
    fn without_a_snippet_the_rest_is_preserved() {
        let rendered = Diagnostic::error(Code::new("E0002"), "no source available")
            .at(Location::new("src/main.zrk", 3, 5))
            .with_cause("the file could not be read")
            .with_help("check the file permissions")
            .render();

        assert!(rendered.contains("error[E0002]: no source available"));
        assert!(rendered.contains("src/main.zrk:3:5"));
        assert!(rendered.contains("= cause: the file could not be read"));
        assert!(rendered.contains("= help: check the file permissions"));
        // Without a snippet there must be no source gutter and no marker.
        assert!(!rendered.contains('^'));
    }

    #[test]
    fn without_help_no_generic_one_is_invented() {
        let rendered = Diagnostic::error(Code::new("E0003"), "error with no clear fix")
            .with_cause("state is not representable")
            .render();

        assert!(!rendered.contains("help"));
    }

    #[test]
    fn the_marker_lines_up_with_the_column() {
        let rendered = Diagnostic::error(Code::new("E0004"), "unexpected token")
            .at(Location::new("a.zrk", 1, 5))
            .with_snippet(Snippet::new("abcdefgh", 3))
            .render();

        let marker_line = rendered
            .lines()
            .find(|l| l.contains('^'))
            .expect("there must be a marker line");

        // Gutter "1 | " (4 characters) plus 4 spaces for column 5.
        assert_eq!(marker_line, "  |     ^^^");
    }

    #[test]
    fn json_escapes_quotes_and_newlines() {
        let rendered =
            Diagnostic::error(Code::new("E0005"), "said \"hello\"\nand left").render_json();

        assert!(rendered.contains(r#""message":"said \"hello\"\nand left""#));
    }

    #[test]
    fn related_origins_render_in_human_and_json_forms() {
        let diagnostic = Diagnostic::error(Code::new("E1234"), "generated code is invalid")
            .with_related(
                "generated by `@Build` Augment",
                Location::new("src/main.zrk", 12, 4),
                Some(Snippet::new("   @Build class Widget {}", 6)),
            );
        let human = diagnostic.render();
        assert!(human.contains("= related: generated by `@Build` Augment"));
        assert!(human.contains("src/main.zrk:12:4"));

        let json = diagnostic.render_json();
        assert!(json.contains("\"related\":[{\"message\":\"generated by `@Build` Augment\""));
        assert!(json.contains("\"file\":\"src/main.zrk\",\"line\":12,\"column\":4"));
    }

    #[test]
    fn json_keeps_the_required_fields() {
        let rendered = complete_diagnostic().render_json();

        assert!(rendered.contains(r#""severity":"error""#));
        assert!(rendered.contains(r#""code":"E1234""#));
        assert!(rendered.contains(r#""line":18"#));
        assert!(rendered.contains(r#""column":12"#));
        assert!(rendered.contains(r#""cause":"semantic reason""#));
        assert!(rendered.contains(r#""help":"concrete action""#));
    }

    #[test]
    fn json_represents_missing_fields_as_null() {
        let rendered = Diagnostic::warning(Code::new("W0001"), "something").render_json();

        assert!(rendered.contains(r#""location":null"#));
        assert!(rendered.contains(r#""cause":null"#));
        assert!(rendered.contains(r#""help":null"#));
    }

    #[test]
    fn the_json_sink_produces_an_array() {
        let mut sink = DiagnosticSink::new();
        sink.emit(Diagnostic::error(Code::new("E0001"), "one"));
        sink.emit(Diagnostic::warning(Code::new("W0001"), "two"));

        let rendered = sink.render(RenderStyle::Json);
        assert!(rendered.starts_with('['));
        assert!(rendered.ends_with(']'));
        assert_eq!(rendered.matches(r#""severity""#).count(), 2);
    }

    // --- Colour -------------------------------------------------------------

    #[test]
    fn without_colour_the_output_carries_no_escape_sequences() {
        // This is the property that keeps the output deterministic when piped,
        // as `COMPILER_SPEC` section 9 requires.
        let plain = complete_diagnostic().render();
        assert!(!plain.contains('\x1b'), "{plain:?}");
    }

    #[test]
    fn colour_does_not_alter_the_text() {
        // Stripping the escape sequences must give exactly the plain rendering:
        // colour adds emphasis, it does not change what is said.
        let plain = complete_diagnostic().render();
        let colored = complete_diagnostic().render_colored(Color::Ansi);
        assert_eq!(strip(&colored), plain);
    }

    #[test]
    fn the_error_the_cause_and_the_help_are_distinguishable() {
        let colored = complete_diagnostic().render_colored(Color::Ansi);

        let line_of = |needle: &str| {
            colored
                .lines()
                .find(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("no line with `{needle}`"))
                .to_string()
        };

        let error = line_of("E1234");
        let cause = line_of("cause:");
        let help = line_of("help:");

        for line in [&error, &cause, &help] {
            assert!(line.contains('\x1b'), "uncoloured: {line:?}");
        }
        assert_ne!(prefix_of(&error), prefix_of(&cause));
        assert_ne!(prefix_of(&cause), prefix_of(&help));
    }

    #[test]
    fn the_marked_fragment_is_emphasized() {
        let colored = complete_diagnostic().render_colored(Color::Ansi);

        // The marker is one character wide at column 12, which lands inside
        // `problematic`. The word is therefore split by the emphasis, and
        // looking for it whole would not find it — which is exactly the point:
        // the bold covers the marked span and nothing more.
        let source_line = colored
            .lines()
            .find(|l| l.contains("expression"))
            .expect("the source line");

        assert!(
            source_line.contains("\x1b[1m"),
            "the marked fragment must be bold: {source_line:?}"
        );
        assert_eq!(
            strip(source_line)
                .trim_start_matches(['1', '8', ' ', '|'])
                .trim(),
            "problematic expression",
            "stripping the emphasis must give the original line back"
        );
    }

    #[test]
    fn a_marker_past_the_end_of_the_line_does_not_abort() {
        // A malformed location must not take the compiler down while it is
        // already reporting an error.
        let rendered = Diagnostic::error(Code::new("E0001"), "beyond")
            .at(Location::new("a.zrk", 1, 99))
            .with_snippet(Snippet::new("short", 3))
            .render_colored(Color::Ansi);

        assert!(rendered.contains("short"));
    }

    #[test]
    fn the_emphasis_respects_unicode() {
        // Splitting by bytes would cut `ñ` in half and corrupt the output.
        let rendered = Diagnostic::error(Code::new("E0001"), "unicode")
            .at(Location::new("a.zrk", 1, 5))
            .with_snippet(Snippet::new("mut ñandú = 1;", 5))
            .render_colored(Color::Ansi);

        assert!(rendered.contains("ñandú"), "{rendered:?}");
        assert!(strip(&rendered).contains("ñandú"));
    }

    #[test]
    fn the_structured_form_never_carries_colour() {
        // What tooling consumes must be parseable, and an escape sequence
        // inside a JSON string is not.
        let mut sink = DiagnosticSink::new();
        sink.emit(complete_diagnostic());

        let json = sink.render_colored(RenderStyle::Json, Color::Ansi);
        assert!(!json.contains('\x1b'), "{json:?}");
    }

    /// Removes the ANSI escape sequences from a text.
    fn strip(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars();

        while let Some(c) = chars.next() {
            if c != '\x1b' {
                out.push(c);
                continue;
            }
            // A sequence runs until its final letter, `m` for the ones used here.
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        }
        out
    }

    /// The escape sequence that opens a line, to compare roles.
    fn prefix_of(line: &str) -> String {
        line.chars()
            .skip_while(|c| *c != '\x1b')
            .take_while(|c| *c != 'm')
            .collect()
    }

    #[test]
    fn diagnostics_are_rendered_in_location_order() {
        let mut sink = DiagnosticSink::new();
        sink.emit(Diagnostic::error(Code::new("E0002"), "second").at(Location::new("a.zrk", 9, 1)));
        sink.emit(Diagnostic::error(Code::new("E0001"), "first").at(Location::new("a.zrk", 2, 1)));

        let rendered = sink.render(RenderStyle::Human);
        assert!(rendered.find("first").unwrap() < rendered.find("second").unwrap());
    }
}
