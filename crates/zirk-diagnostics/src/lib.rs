//! # zirk-diagnostics
//!
//! **Responsibility:** define the shape of a compiler diagnostic and render it,
//! both for humans and for tooling.
//!
//! Implements the contract of `ZIRK_COMPILER_SPEC.md` section 8: every
//! diagnostic carries a severity, a stable code, a location, a cause and —when
//! a clear fix exists— actionable help.
//!
//! **Boundary:** this crate does not know Zirk syntax, does not read files and
//! does not decide when to emit a diagnostic. It only represents and formats
//! one. Whoever detects the error is responsible for building it and for
//! supplying the source snippet if it has one.
//!
//! It is the one cross-cutting dependency the workspace allows: any pipeline
//! stage may depend on it, regardless of its position.

mod color;
mod render;
mod source;

pub use color::Color;
pub use render::RenderStyle;
pub use source::{FileId, Places, RefusedImport, SourceFile, SourceIdentity, SourceMap, Span};

/// A phase of `docs/init/ZIRK_ROADMAP.md`.
///
/// It lives here, and not in the lexer or the checker, because both of them
/// name phases in their diagnostics and neither depends on the other. A phase
/// is part of the shared vocabulary of what the compiler tells the user.
///
/// It is a label rather than a number because the roadmap has `3b` and `7b`:
/// they were inserted between existing phases without renumbering the ones
/// that follow, which had been stable since the roadmap was written.
/// Drops the qualifier of every `owner$Name` in `text`.
pub fn written_names(text: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        let (before, after) = (&rest[..at], &rest[at + 1..]);
        if after.starts_with(word) && before.ends_with(word) {
            out.push_str(before.trim_end_matches(word));
        } else {
            out.push_str(&rest[..=at]);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Phase(&'static str);

impl Phase {
    /// Objects and the type system.
    pub const THREE: Phase = Phase("3");
    /// Complete scalars, conversions and text.
    pub const THREE_B: Phase = Phase("3b");
    /// Errors and memory.
    pub const FOUR: Phase = Phase("4");
    /// Concurrency and parallelism.
    pub const FIVE: Phase = Phase("5");
    /// Project system and CLI.
    pub const SIX: Phase = Phase("6");
    /// Standard library.
    pub const SEVEN: Phase = Phase("7");
    /// Functional style and generators.
    pub const SEVEN_B: Phase = Phase("7b");
    /// Developer experience: formatter, linter, LSP, debugger.
    pub const NINE: Phase = Phase("9");
    /// Metaprogramming.
    pub const TEN: Phase = Phase("10");

    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl std::fmt::Display for Phase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// Severity of a diagnostic.
///
/// Warnings never alter program semantics; they only inform. Promoting them to
/// errors is a configuration decision, not one made at the emission site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warning,
    Note,
}

impl Severity {
    /// Label used in both the human-readable and the structured output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Note => "note",
        }
    }
}

/// Stable code of a diagnostic.
///
/// A published code is never reused for a semantically different error: tooling,
/// documentation and suppressions depend on that stability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Code(&'static str);

impl Code {
    pub const fn new(code: &'static str) -> Self {
        Self(code)
    }

    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// Location of a diagnostic in the source.
///
/// `line` and `column` are one-based, as any editor expects. `column` counts
/// Unicode characters, not bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

impl Location {
    pub fn new(file: impl Into<String>, line: u32, column: u32) -> Self {
        Self {
            file: file.into(),
            line,
            column,
        }
    }
}

/// Source snippet accompanying the diagnostic.
///
/// It is optional on purpose: a diagnostic emitted without access to the source
/// is still valid and must render while preserving the rest of its information.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    /// Full text of the reported line, without its trailing newline.
    pub line_text: String,
    /// How many characters the marker spans. Always at least 1.
    pub width: u32,
    /// Localized explanation printed next to the marker.
    pub label: Option<String>,
}

/// A secondary source location that explains how the primary diagnostic was
/// produced, such as the decorator application responsible for generated code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelatedLocation {
    pub message: String,
    pub location: Location,
    pub snippet: Option<Snippet>,
}

/// Whether `c` is one of the Unicode bidirectional controls, which change the
/// order text is displayed in without changing what it means.
pub fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

impl Snippet {
    /// Builds a snippet with the line as it is in the source; rendering is
    /// what makes it safe to show.
    pub fn new(line_text: impl Into<String>, width: u32) -> Self {
        let line_text = line_text.into();
        Self {
            line_text,
            width: width.max(1),
            label: None,
        }
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }
}

/// A compiler diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: Code,
    /// Precise description, shown in the header.
    pub message: String,
    pub location: Option<Location>,
    pub snippet: Option<Snippet>,
    /// Semantic reason for the error.
    pub cause: Option<String>,
    /// Concrete fix. Omitted when there is no clear fix: generic help with no
    /// actionable value is worse than none.
    pub help: Option<String>,
    /// Additional source locations that provide diagnostic provenance.
    pub related: Vec<RelatedLocation>,
}

impl Diagnostic {
    pub fn error(code: Code, message: impl Into<String>) -> Self {
        Self::new(Severity::Error, code, message)
    }

    pub fn warning(code: Code, message: impl Into<String>) -> Self {
        Self::new(Severity::Warning, code, message)
    }

    pub fn note(code: Code, message: impl Into<String>) -> Self {
        Self::new(Severity::Note, code, message)
    }

    pub fn new(severity: Severity, code: Code, message: impl Into<String>) -> Self {
        Self {
            severity,
            code,
            message: message.into(),
            location: None,
            snippet: None,
            cause: None,
            help: None,
            related: Vec::new(),
        }
    }

    pub fn at(mut self, location: Location) -> Self {
        self.location = Some(location);
        self
    }

    pub fn with_snippet(mut self, snippet: Snippet) -> Self {
        self.snippet = Some(snippet);
        self
    }

    pub fn with_cause(mut self, cause: impl Into<String>) -> Self {
        self.cause = Some(cause.into());
        self
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub fn with_related(
        mut self,
        message: impl Into<String>,
        location: Location,
        snippet: Option<Snippet>,
    ) -> Self {
        self.related.push(RelatedLocation {
            message: message.into(),
            location,
            snippet,
        });
        self
    }

    /// Renders in the human-readable format of `COMPILER_SPEC` section 8.
    ///
    /// Without colour: it is the form tooling and tests read, and the one that
    /// keeps the output deterministic when it is piped.
    pub fn render(&self) -> String {
        render::human(self, Color::Never)
    }

    /// Renders in the human-readable format, with colour.
    pub fn render_colored(&self, color: Color) -> String {
        render::human(self, color)
    }

    /// Renders as a JSON object for consumption by tooling.
    pub fn render_json(&self) -> String {
        render::json(self)
    }

    /// Moves the diagnostic to the heap so it can be returned in a
    /// [`DiagnosticResult`].
    pub fn boxed(self) -> Box<Self> {
        Box::new(self)
    }
}

/// Result of an operation that can fail with a diagnostic.
///
/// The error goes on the heap on purpose: `Diagnostic` is around 200 bytes and
/// this alias appears in the return type of nearly every compiler operation.
/// Without the `Box`, the success path pays that size on every call.
pub type DiagnosticResult<T> = Result<T, Box<Diagnostic>>;

/// Accumulates diagnostics and applies the severity policy.
///
/// This is the only place where a warning can become an error: emission sites
/// declare the natural severity of the finding and know nothing of the policy.
#[derive(Debug, Clone, Default)]
pub struct DiagnosticSink {
    diagnostics: Vec<Diagnostic>,
    warnings_as_errors: bool,
    /// How many were dropped once the limit was reached.
    suppressed: usize,
    /// Whether an error or a warning was ever emitted, kept or not.
    errored: bool,
    warned: bool,
}

/// Diagnostic codes owned by this crate.
pub mod codes {
    use crate::Code;

    /// The report was truncated for exceeding the limit.
    pub const TOO_MANY_DIAGNOSTICS: Code = Code::new("E0106");
    /// A generated program terminated because of an unrecoverable runtime error.
    pub const RUNTIME_FAILURE: Code = Code::new("E0601");
}

/// How many diagnostics one compilation reports.
///
/// A single mistake can cascade: deeply nested code that hits the parser's
/// limit produces one real error and tens of thousands of derived ones on the
/// way out. Nobody reads past the first screen, and the ones that matter are at
/// the top — so the rest are counted instead of printed.
pub const MAX_DIAGNOSTICS: usize = 100;

impl DiagnosticSink {
    pub fn new() -> Self {
        Self::default()
    }

    /// Promotes warnings to errors, per `--warnings-as-errors`.
    pub fn warnings_as_errors(mut self, enabled: bool) -> Self {
        self.warnings_as_errors = enabled;
        self
    }

    pub fn emit(&mut self, mut diagnostic: Diagnostic) {
        if self.warnings_as_errors && diagnostic.severity == Severity::Warning {
            diagnostic.severity = Severity::Error;
        }
        // Before the limit: what is not shown still happened.
        self.errored |= diagnostic.severity == Severity::Error;
        self.warned |= diagnostic.severity == Severity::Warning;

        // A loader may read a declaration under a qualified name, `owner$Name`;
        // what a person reads is the name as written.
        for text in [
            Some(&mut diagnostic.message),
            diagnostic.cause.as_mut(),
            diagnostic.help.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            if text.contains('$') {
                *text = written_names(text);
            }
        }

        if self.diagnostics.len() >= MAX_DIAGNOSTICS {
            self.suppressed += 1;
            return;
        }

        // Two diagnostics with the same code, place and message are the same
        // report as far as anyone reading them is concerned. A block left open
        // at end of file produces one per enclosing block, and printing the
        // identical text twice says nothing the first one did not.
        let duplicate = self.diagnostics.iter().any(|previous| {
            previous.code == diagnostic.code
                && previous.message == diagnostic.message
                && previous.location == diagnostic.location
        });

        if !duplicate {
            self.diagnostics.push(diagnostic);
        }
    }

    /// Takes over what `from` could not keep, for a caller that emits the
    /// diagnostics of `from` into this sink one by one.
    pub fn carry_dropped(&mut self, from: &DiagnosticSink) {
        self.suppressed += from.suppressed;
        self.errored |= from.errored;
        self.warned |= from.warned;
    }

    /// If at least one warning was emitted, shown or not.
    pub fn has_warnings(&self) -> bool {
        self.warned
    }

    /// How many diagnostics were dropped for exceeding the limit.
    pub fn suppressed(&self) -> usize {
        self.suppressed
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Enriches already emitted diagnostics after a later compiler phase has
    /// resolved their source provenance.
    pub fn update_diagnostics(&mut self, mut update: impl FnMut(&mut Diagnostic)) {
        for diagnostic in &mut self.diagnostics {
            update(diagnostic);
        }
    }

    /// If there is at least one error, compilation cannot continue.
    pub fn has_errors(&self) -> bool {
        self.errored
            || self
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error)
    }

    pub fn is_empty(&self) -> bool {
        self.diagnostics.is_empty()
    }

    pub fn len(&self) -> usize {
        self.diagnostics.len()
    }

    /// Whether an error was added after the sink held `len` diagnostics.
    pub fn has_errors_since(&self, len: usize) -> bool {
        self.diagnostics
            .iter()
            .skip(len)
            .any(|d| d.severity == Severity::Error)
    }

    /// Renders every accumulated diagnostic, without colour.
    pub fn render(&self, style: RenderStyle) -> String {
        render::sink(&self.diagnostics, self.suppressed, style, Color::Never)
    }

    /// Renders every accumulated diagnostic, with colour.
    ///
    /// Colour never reaches the structured form: what a tool consumes must be
    /// parseable, and an escape sequence inside a JSON string is not.
    pub fn render_colored(&self, style: RenderStyle, color: Color) -> String {
        let color = match style {
            RenderStyle::Human => color,
            RenderStyle::Json => Color::Never,
        };
        render::sink(&self.diagnostics, self.suppressed, style, color)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_limit_drops_still_counts() {
        let mut sink = DiagnosticSink::new();
        for index in 0..MAX_DIAGNOSTICS {
            sink.emit(Diagnostic::warning(Code::new("W0001"), format!("{index}")));
        }
        assert!(!sink.has_errors());
        sink.emit(Diagnostic::error(Code::new("E0001"), "late"));
        assert!(sink.has_errors() && sink.has_warnings());

        let mut outer = DiagnosticSink::new();
        outer.carry_dropped(&sink);
        assert!(outer.has_errors() && outer.has_warnings());
        assert_eq!(outer.suppressed(), 1);
    }

    #[test]
    fn warnings_as_errors_promotes_the_severity() {
        let mut sink = DiagnosticSink::new().warnings_as_errors(true);
        sink.emit(Diagnostic::warning(Code::new("W0001"), "unused symbol"));

        assert_eq!(sink.diagnostics()[0].severity, Severity::Error);
        assert!(sink.has_errors());
    }

    #[test]
    fn without_the_flag_a_warning_does_not_stop_compilation() {
        let mut sink = DiagnosticSink::new();
        sink.emit(Diagnostic::warning(Code::new("W0001"), "unused symbol"));

        assert_eq!(sink.diagnostics()[0].severity, Severity::Warning);
        assert!(!sink.has_errors());
    }

    #[test]
    fn a_note_is_renderable_but_never_stops_compilation() {
        let mut sink = DiagnosticSink::new();
        sink.emit(Diagnostic::note(Code::new("N0001"), "context only"));
        assert!(!sink.has_errors());
        assert_eq!(sink.diagnostics()[0].severity, Severity::Note);
        assert_eq!(
            sink.render(RenderStyle::Human).lines().next(),
            Some("note[N0001]: context only")
        );
    }

    #[test]
    fn errors_always_stop_compilation() {
        let mut sink = DiagnosticSink::new();
        sink.emit(Diagnostic::error(Code::new("E0001"), "incompatible type"));

        assert!(sink.has_errors());
    }

    #[test]
    fn a_snippet_has_a_marker_of_at_least_one_character() {
        assert_eq!(Snippet::new("texto", 0).width, 1);
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    fn error(n: usize) -> Diagnostic {
        Diagnostic::error(Code::new("E9999"), format!("problem {n}"))
    }

    #[test]
    fn every_diagnostic_is_kept_below_the_limit() {
        let mut sink = DiagnosticSink::new();
        for n in 0..10 {
            sink.emit(error(n));
        }

        assert_eq!(sink.len(), 10);
        assert_eq!(sink.suppressed(), 0);
    }

    #[test]
    fn diagnostics_past_the_limit_are_counted_not_kept() {
        let mut sink = DiagnosticSink::new();
        for n in 0..MAX_DIAGNOSTICS + 25 {
            sink.emit(error(n));
        }

        assert_eq!(sink.len(), MAX_DIAGNOSTICS);
        assert_eq!(sink.suppressed(), 25);
    }

    #[test]
    fn the_truncation_is_reported_where_a_tool_can_see_it() {
        let mut sink = DiagnosticSink::new();
        for n in 0..MAX_DIAGNOSTICS + 1 {
            sink.emit(error(n));
        }

        let json = sink.render(RenderStyle::Json);
        assert!(json.contains("E0106"), "{json}");
        assert!(json.contains("1 more problem"), "{json}");
    }

    #[test]
    fn an_identical_diagnostic_is_reported_once() {
        let mut sink = DiagnosticSink::new();
        sink.emit(error(1));
        sink.emit(error(1));

        assert_eq!(sink.len(), 1);
    }

    #[test]
    fn diagnostics_differing_in_message_are_both_kept() {
        let mut sink = DiagnosticSink::new();
        sink.emit(error(1));
        sink.emit(error(2));

        assert_eq!(sink.len(), 2);
    }
}
