//! Source handling: spans and their conversion into readable locations.
//!
//! This lives in this crate because it is what turns a compiler position into
//! the [`Location`](crate::Location) a diagnostic needs, and because every
//! stage of the pipeline needs it — the same reason `zirk-diagnostics` is the
//! one cross-cutting dependency that is allowed.

use crate::{Location, Snippet};

/// A byte range within a source file.
///
/// Byte offsets are stored rather than line/column because they are cheap to
/// produce and propagate; the conversion into readable coordinates happens only
/// when a diagnostic has to be emitted.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct Span {
    /// The file the offsets belong to.
    ///
    /// Offsets stay local to their file rather than living in one global
    /// address space: editing a file must not shift the spans of every file
    /// after it. See `docs/decisions/ADR-010-ubicaciones-multiarchivo.md`.
    pub file: FileId,
    pub start: u32,
    pub end: u32,
}

/// Identifies a file within a [`SourceMap`].
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct FileId(pub u32);

impl FileId {
    /// The first file, which is the entry point of a compilation.
    pub const ENTRY: FileId = FileId(0);
}

/// Spans are the keys of most tables of the compiler, so they are hashed in
/// two steps and not in one per field.
impl std::hash::Hash for Span {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u64(u64::from(self.start) << 32 | u64::from(self.end));
        state.write_u32(self.file.0);
    }
}

impl Span {
    pub const fn new(start: u32, end: u32) -> Self {
        Self::in_file(FileId::ENTRY, start, end)
    }

    pub const fn in_file(file: FileId, start: u32, end: u32) -> Self {
        Self { file, start, end }
    }

    /// An empty span at a position, useful to point at "something is missing
    /// here".
    pub const fn empty(at: u32) -> Self {
        Self::in_file(FileId::ENTRY, at, at)
    }

    pub const fn empty_in(file: FileId, at: u32) -> Self {
        Self::in_file(file, at, at)
    }

    /// A span covering from the start of this one to the end of the other.
    ///
    /// The result is in the file of this one. Both belong to it, except in the
    /// code that a decorator writes: its parts use the names of several files,
    /// and each of those is then a [`SourceFile::reading_as`] of one text, in
    /// which the positions of all of them mean the same.
    pub fn to(self, other: Span) -> Span {
        Span::in_file(
            self.file,
            self.start.min(other.start),
            self.end.max(other.end),
        )
    }

    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }
}

/// A source file together with its line index.
///
/// The index is computed once at construction: converting offsets into line and
/// column is a frequent operation on the error path, and walking the whole text
/// for every diagnostic does not scale.
#[derive(Debug, Clone)]
pub struct SourceFile {
    /// Which file this is within its [`SourceMap`].
    ///
    /// The file carries its own id so every stage that already holds the file
    /// can build spans for it without threading a second parameter alongside.
    id: FileId,
    name: String,
    text: std::sync::Arc<str>,
    /// Byte offset where each line starts. Always begins with 0.
    line_starts: std::sync::Arc<[u32]>,
    identity: Option<SourceIdentity>,
    generated_for: Option<FileId>,
    /// The package that answers for what the code does, when it is not the
    /// one whose names it has.
    written_by: Option<String>,
    edited: Option<Edited>,
}

/// The text of a file that changed after it was read.
///
/// A process that stays open keeps what it knows about a file by position. So
/// that a change inside one function does not move everything after it, the
/// positions go on meaning the text that was read first, and the new code gets
/// positions after its end. This is what turns them into real places.
#[derive(Debug, Clone)]
struct Edited {
    text: String,
    line_starts: Vec<u32>,
    /// The stretches of `text`, in order and without gaps.
    pieces: Vec<Piece>,
}

/// `len` bytes that are at `real` in the file and have the positions from `at`.
#[derive(Debug, Clone, Copy)]
struct Piece {
    real: u32,
    at: u32,
    len: u32,
}

/// Where the code of each file is now.
///
/// The new code of a file that was edited has positions after its end, so the
/// positions of two spans do not tell which one is written first, nor whether
/// one is inside the other. This does.
#[derive(Debug, Clone, Default)]
pub struct Places(Vec<(FileId, Edited)>);

impl Places {
    /// The span that has the positions of the text as it is now. Code that is
    /// not in it, because the compiler generated it, goes after the end.
    pub fn now(&self, span: Span) -> Span {
        let Some((_, edited)) = self.0.iter().find(|(file, _)| *file == span.file) else {
            return span;
        };
        let place = |offset: u32| {
            (edited.pieces.iter())
                .find(|piece| piece.at <= offset && offset - piece.at < piece.len)
                .map_or_else(
                    || offset.saturating_add(edited.text.len() as u32),
                    |piece| piece.real + (offset - piece.at),
                )
        };
        let end = match span.end {
            end if end > span.start => place(end - 1) + 1,
            _ => place(span.start),
        };
        Span::in_file(span.file, place(span.start), end)
    }

    /// Whether `inner` is written inside `outer`.
    pub fn encloses(&self, outer: Span, inner: Span) -> bool {
        if outer.file != inner.file {
            return false;
        }
        let (outer, inner) = (self.now(outer), self.now(inner));
        outer.start <= inner.start && inner.end <= outer.end
    }

    /// Sorts spans as they are written.
    pub fn order(&self, span: Span) -> (FileId, u32, u32) {
        let now = self.now(span);
        (now.file, now.start, now.end)
    }
}

/// Code that the compiler generates for a file can have positions after its
/// end. What is added to an edited file keeps this distance from it.
const BEYOND_THE_END: usize = 1 << 20;

fn line_starts(text: &str) -> Vec<u32> {
    let mut starts = vec![0u32];
    for (offset, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(offset as u32 + 1);
        }
    }
    starts
}

/// Loader-assigned ownership metadata for a source file. The diagnostics crate
/// intentionally stores strings only, so the AST and source map stay acyclic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIdentity {
    pub package: String,
    pub canonical_module_path: String,
    pub written_path: String,
    pub package_root: String,
}

impl SourceFile {
    pub fn new(name: impl Into<String>, text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            // A file built on its own is the entry point until a `SourceMap`
            // says otherwise, which keeps single-file use unchanged.
            id: FileId::ENTRY,
            name: name.into(),
            line_starts: line_starts(&text).into(),
            text: text.into(),
            identity: None,
            generated_for: None,
            written_by: None,
            edited: None,
        }
    }

    /// The same text, whose code `writer` wrote, with the names that `owner`
    /// has. It shares the text, so it costs almost nothing.
    ///
    /// The names are all that it takes from `owner`: what the code does is done
    /// by the package of `writer`, which is the one that needs the permissions.
    pub fn reading_as(&self, owner: &SourceFile, writer: &SourceFile) -> Self {
        Self {
            identity: owner.identity.clone(),
            generated_for: Some(owner.id),
            written_by: Some(writer.authority().unwrap_or("local").to_owned()),
            ..self.clone()
        }
    }

    /// This file once its text is `now`, which may differ only between the
    /// positions `from` and `to`. Every position outside them keeps its
    /// meaning. `None` when something else changed.
    pub fn edited(&self, now: &str, from: u32, to: u32) -> Option<Self> {
        let before = self.written();
        let (real_from, real_to) = (self.position_in_written(from), self.position_in_written(to));
        let same_start = before.as_bytes().get(..real_from as usize)?;
        let same_end = before.as_bytes().get(real_to as usize..)?;
        let new = now.len().checked_sub(same_start.len() + same_end.len())? as u32;
        if real_from > real_to
            || !now.as_bytes().starts_with(same_start)
            || !now.as_bytes().ends_with(same_end)
        {
            return None;
        }
        let inside = now.get(real_from as usize..(real_from + new) as usize)?;
        // The line between them keeps apart the end of the text and the start
        // of what is added.
        let mut text = format!("{}\n", self.text);
        if self.edited.is_none() {
            text.extend(std::iter::repeat_n('\n', BEYOND_THE_END));
        }
        let at = u32::try_from(text.len()).ok()?;
        text.push_str(inside);
        u32::try_from(text.len()).ok()?;

        let whole = [Piece {
            real: 0,
            at: 0,
            len: self.text.len() as u32,
        }];
        let old = self.edited.as_ref().map_or(&whole[..], |e| &e.pieces[..]);
        let mut pieces = Vec::with_capacity(old.len() + 2);
        for piece in old {
            let len = piece.len.min(real_from.saturating_sub(piece.real));
            if len > 0 {
                pieces.push(Piece { len, ..*piece });
            }
        }
        pieces.push(Piece {
            real: real_from,
            at,
            len: new,
        });
        for piece in old {
            let skipped = real_to.saturating_sub(piece.real).min(piece.len);
            if skipped < piece.len {
                pieces.push(Piece {
                    real: piece.real + skipped - real_to + real_from + new,
                    at: piece.at + skipped,
                    len: piece.len - skipped,
                });
            }
        }
        Some(Self {
            text: text.into(),
            edited: Some(Edited {
                line_starts: line_starts(now),
                text: now.to_owned(),
                pieces,
            }),
            ..self.clone()
        })
    }

    /// What the file contains, which is not [`text`](Self::text) once it was
    /// [`edited`](Self::edited).
    pub fn written(&self) -> &str {
        self.edited.as_ref().map_or(&*self.text, |e| &*e.text)
    }

    /// The position in [`written`](Self::written) of one in
    /// [`text`](Self::text).
    pub fn position_in_written(&self, offset: u32) -> u32 {
        let Some(edited) = &self.edited else {
            return offset;
        };
        let holds = |piece: &&Piece| piece.at <= offset && offset - piece.at < piece.len;
        let ends = |piece: &&Piece| piece.at + piece.len == offset;
        (edited.pieces.iter().find(holds))
            .or_else(|| edited.pieces.iter().find(ends))
            .map_or(edited.text.len() as u32, |piece| {
                piece.real + (offset - piece.at)
            })
    }

    /// The position in [`text`](Self::text) of the byte at `real` in
    /// [`written`](Self::written).
    fn kept(&self, real: u32) -> u32 {
        let Some(edited) = &self.edited else {
            return real;
        };
        (edited.pieces.iter())
            .find(|piece| piece.real <= real && real - piece.real < piece.len)
            .or(edited.pieces.last())
            .map_or(real, |piece| piece.at + (real - piece.real))
    }

    /// The span of the bytes from `start` to `end` of
    /// [`written`](Self::written).
    pub fn span_of_written(&self, start: u32, end: u32) -> Span {
        let first = self.kept(start);
        // What ends where a stretch ends belongs to that one and not to the
        // next.
        let last = if end > start {
            self.kept(end - 1) + 1
        } else {
            first
        };
        self.span(first, last)
    }

    pub fn id(&self) -> FileId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// A span within this file.
    pub fn span(&self, start: u32, end: u32) -> Span {
        Span::in_file(self.id, start, end)
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Marks this file as code the compiler wrote for a declaration of
    /// `owner`, whose names it can use.
    pub fn set_generated_for(&mut self, owner: FileId) {
        self.generated_for = Some(owner);
    }

    pub fn generated_for(&self) -> Option<FileId> {
        self.generated_for
    }

    pub fn set_identity(&mut self, identity: SourceIdentity) {
        self.identity = Some(identity);
    }

    /// Whether a decorator wrote this.
    pub fn is_written(&self) -> bool {
        self.written_by.is_some()
    }

    /// Whether a decorator wrote both at once, as parts of one code.
    pub fn is_written_with(&self, other: &SourceFile) -> bool {
        self.written_by.is_some()
            && other.written_by.is_some()
            && std::sync::Arc::ptr_eq(&self.text, &other.text)
    }

    /// The package that answers for what this code does: the one that asks for
    /// its permissions. `None` for a file that is in no package.
    pub fn authority(&self) -> Option<&str> {
        let own = || self.identity.as_ref().map(|identity| &*identity.package);
        self.written_by.as_deref().or_else(own)
    }

    pub fn identity(&self) -> Option<&SourceIdentity> {
        self.identity.as_ref()
    }

    /// The text covered by a span.
    pub fn slice(&self, span: Span) -> &str {
        let start = (span.start as usize).min(self.text.len());
        let end = (span.end as usize).min(self.text.len());
        // A malformed span must not abort the compiler in the middle of an
        // error report.
        if start > end {
            return "";
        }
        &self.text[start..end]
    }

    fn written_line_starts(&self) -> &[u32] {
        self.edited
            .as_ref()
            .map_or(&self.line_starts, |e| &e.line_starts)
    }

    /// Zero-based index of the line containing an offset of the written text.
    fn line_index(&self, offset: u32) -> usize {
        match self.written_line_starts().binary_search(&offset) {
            Ok(exact) => exact,
            Err(next) => next - 1,
        }
    }

    /// Converts an offset into a one-based line and column.
    ///
    /// The column counts Unicode characters, not bytes, as an editor expects.
    pub fn line_column(&self, offset: u32) -> (u32, u32) {
        let (offset, text) = (self.position_in_written(offset), self.written());
        let line = self.line_index(offset);
        let start = self.written_line_starts()[line] as usize;
        let up_to = (offset as usize).min(text.len());
        let column = text[start..up_to].chars().count() as u32 + 1;
        (line as u32 + 1, column)
    }

    /// Converts an offset into a zero-based line and a zero-based column
    /// counted in UTF-16 code units — the coordinate system the Language
    /// Server Protocol speaks.
    ///
    /// Unlike [`line_column`](Self::line_column), which counts whole Unicode
    /// characters, a character outside the Basic Multilingual Plane advances
    /// the column by two here, matching what editors send and expect.
    pub fn line_column_utf16(&self, offset: u32) -> (u32, u32) {
        let (offset, text) = (self.position_in_written(offset), self.written());
        let line = self.line_index(offset);
        let start = self.written_line_starts()[line] as usize;
        let up_to = (offset as usize).min(text.len());
        let column: usize = text[start..up_to].chars().map(char::len_utf16).sum();
        (line as u32, column as u32)
    }

    /// The byte offset of a zero-based line and a zero-based UTF-16 column —
    /// the inverse of [`line_column_utf16`](Self::line_column_utf16).
    ///
    /// Out-of-range input clamps: a missing line lands at the end of the
    /// text, and a column past the line's end lands before its newline.
    pub fn offset_at_utf16(&self, line: u32, utf16_column: u32) -> u32 {
        let (starts, text) = (self.written_line_starts(), self.written());
        let Some(&start) = starts.get(line as usize) else {
            return self.kept(text.len() as u32);
        };
        let end = starts
            .get(line as usize + 1)
            .map(|&s| s as usize)
            .unwrap_or(text.len());

        let mut units = 0usize;
        for (byte, ch) in text[start as usize..end].char_indices() {
            if matches!(ch, '\n' | '\r') || units >= utf16_column as usize {
                return self.kept(start + byte as u32);
            }
            units += ch.len_utf16();
        }
        self.kept(end as u32)
    }

    /// Text of a one-based line, without its trailing newline.
    pub fn line_text(&self, line: u32) -> &str {
        let index = (line.saturating_sub(1)) as usize;
        let (starts, text) = (self.written_line_starts(), self.written());
        let Some(&start) = starts.get(index) else {
            return "";
        };
        let end = starts
            .get(index + 1)
            .map(|&s| s as usize)
            .unwrap_or(text.len());
        text[start as usize..end].trim_end_matches(['\n', '\r'])
    }

    /// Readable location of the start of a span.
    pub fn location(&self, span: Span) -> Location {
        let (line, column) = self.line_column(span.start);
        Location::new(self.name.clone(), line, column)
    }

    /// Source snippet for a span, clamped to its first line.
    ///
    /// A multi-line span is trimmed at the end of its starting line: the format
    /// in `COMPILER_SPEC` section 8 shows one line with a marker underneath, and
    /// a marker spanning several lines would have nowhere to be drawn.
    pub fn snippet(&self, span: Span) -> Snippet {
        let (line, column) = self.line_column(span.start);
        let text = self.line_text(line);

        let chars_to_end = text.chars().count().saturating_sub((column - 1) as usize);
        let written = self.written();
        let end = (self.position_in_written(span.end) as usize).min(written.len());
        let start = (self.position_in_written(span.start) as usize).min(end);
        let width = written
            .get(start..end)
            .unwrap_or_default()
            .chars()
            .count()
            .max(1)
            .min(chars_to_end.max(1)) as u32;

        Snippet::new(text, width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> SourceFile {
        SourceFile::new(
            "test.zrk",
            "fn main(): Void {\n    stdout.println(\"hola\");\n}\n",
        )
    }

    #[test]
    fn first_position_is_line_one_column_one() {
        assert_eq!(file().line_column(0), (1, 1));
    }

    #[test]
    fn an_offset_converts_into_line_and_column() {
        let f = file();
        // The first byte of the second line comes after "fn main(): Void {\n".
        assert_eq!(f.line_column(18), (2, 1));
    }

    #[test]
    fn the_column_counts_characters_not_bytes() {
        let f = SourceFile::new("t.zrk", "mut café = 1;");
        // 'é' takes two bytes; '=' is at byte 10 but at column 10.
        let offset = f.text().find('=').unwrap() as u32;
        assert_eq!(offset, 10);
        assert_eq!(f.line_column(offset), (1, 10));
    }

    #[test]
    fn the_text_of_a_line_is_recovered() {
        assert_eq!(file().line_text(2), "    stdout.println(\"hola\");");
    }

    #[test]
    fn a_missing_line_does_not_abort() {
        assert_eq!(file().line_text(99), "");
    }

    #[test]
    fn a_span_slices_the_matching_text() {
        let f = SourceFile::new("t.zrk", "fn main");
        assert_eq!(f.slice(Span::new(3, 7)), "main");
    }

    #[test]
    fn an_out_of_range_span_does_not_abort() {
        let f = SourceFile::new("t.zrk", "abc");
        assert_eq!(f.slice(Span::new(1, 999)), "bc");
    }

    #[test]
    fn the_marker_does_not_run_past_the_end_of_the_line() {
        let f = SourceFile::new("t.zrk", "ab\ncd");
        // A span starting on the first line and extending beyond it.
        let s = f.snippet(Span::new(1, 5));
        assert_eq!(s.line_text, "ab");
        assert!(s.width <= 2);
    }

    #[test]
    fn a_span_in_the_trimmed_line_ending_has_a_single_marker() {
        let f = SourceFile::new("t.zrk", "ab  \r\ncd");
        let snippet = f.snippet(Span::new(5, 8));
        assert_eq!(snippet.line_text, "ab  ");
        assert_eq!(snippet.width, 1);
    }

    #[test]
    fn two_spans_combine_covering_both() {
        assert_eq!(Span::new(2, 5).to(Span::new(8, 10)), Span::new(2, 10));
    }

    #[test]
    fn utf16_positions_are_zero_based() {
        let f = file();
        assert_eq!(f.line_column_utf16(0), (0, 0));
        // The first byte of the second line.
        assert_eq!(f.line_column_utf16(18), (1, 0));
    }

    #[test]
    fn utf16_columns_count_astral_characters_as_two() {
        // Each '😀' is one char but two UTF-16 code units: the '=' sits at
        // UTF-16 column 4 while `line_column` reports char column 3.
        let f = SourceFile::new("t.zrk", "😀😀=x");
        let offset = f.text().find('=').unwrap() as u32;
        assert_eq!(f.line_column_utf16(offset), (0, 4));
        assert_eq!(f.line_column(offset), (1, 3));
    }

    #[test]
    fn utf16_offsets_round_trip() {
        let f = SourceFile::new("t.zrk", "mut a😀b = 1;\nfn f() {}\n");
        let offset = f.text().find('=').unwrap() as u32;
        let (line, column) = f.line_column_utf16(offset);
        assert_eq!(f.offset_at_utf16(line, column), offset);
    }

    /// The place in the text of `needle`, which is there once.
    fn at(file: &SourceFile, needle: &str) -> u32 {
        assert_eq!(file.written().matches(needle).count(), 1, "{needle}");
        file.written().find(needle).unwrap() as u32
    }

    #[test]
    fn an_edit_leaves_every_other_position_as_it_was() {
        let first = "fn a() {\n  one;\n}\nfn b() {\n  two;\n}\n";
        let mut file = SourceFile::new("t.zrk", first);
        let inside = |name: &str| {
            let open = first.find(&format!("fn {name}() {{")).unwrap() + 8;
            let close = open + first[open..].find('}').unwrap();
            (open as u32, close as u32)
        };
        let (a, b) = (inside("a"), inside("b"));
        for (text, zone) in [
            ("fn a() {\n  é;\n  uno;\n}\nfn b() {\n  two;\n}\n", a),
            ("fn a() {\n  é;\n  uno;\n}\nfn b() { dos; }\n", b),
            ("fn a() {}\nfn b() { dos; }\n", a),
            ("fn a() { tres; }\nfn b() { dos; }\n", a),
        ] {
            file = file.edited(text, zone.0, zone.1).expect("an edit inside");
            assert_eq!(file.written(), text);
            let fresh = SourceFile::new("t.zrk", text);
            for (offset, _) in text.char_indices().chain([(text.len(), ' ')]) {
                let offset = offset as u32;
                let span = file.span_of_written(offset, offset);
                assert_eq!(
                    file.line_column(span.start),
                    fresh.line_column(offset),
                    "{text} {offset}"
                );
                let (line, column) = fresh.line_column_utf16(offset);
                assert_eq!(file.line_column_utf16(span.start), (line, column));
                assert_eq!(file.offset_at_utf16(line, column), span.start);
            }
            // Of what did not change, the positions are the first ones.
            assert_eq!(
                file.span_of_written(at(&file, "fn b"), at(&file, "fn b"))
                    .start,
                { first.find("fn b").unwrap() as u32 }
            );
        }
        let dos = at(&file, "dos;");
        let span = file.span_of_written(dos, dos + 4);
        assert_eq!(file.slice(span), "dos;");
        assert_eq!(file.snippet(span).line_text, "fn b() { dos; }");
        assert_eq!(file.snippet(span).width, 4);
        // The whole of a function reaches from its first text to its last.
        let whole = at(&file, "fn b");
        let whole = file.span_of_written(whole, file.written().trim_end().len() as u32);
        assert_eq!(file.snippet(whole).width, 15);
    }

    #[test]
    fn an_edit_outside_its_place_is_refused() {
        let file = SourceFile::new("t.zrk", "a { b } c");
        assert!(file.edited("a { x } c", 3, 6).is_some());
        assert!(file.edited("a { x } d", 3, 6).is_none());
        assert!(file.edited("z { b } c", 3, 6).is_none());
        assert!(file.edited("a }", 3, 6).is_none());
    }

    #[test]
    fn utf16_offset_clamps_out_of_range_input() {
        let f = SourceFile::new("t.zrk", "ab\ncd");
        // Line 99 does not exist: lands at the end.
        assert_eq!(f.offset_at_utf16(99, 0), 5);
        // Column 99 past the end of line 0 lands before the newline.
        assert_eq!(f.offset_at_utf16(0, 99), 2);
    }
}

/// The files of one compilation.
///
/// It owns every [`SourceFile`] and resolves a [`Span`] against the one its
/// [`FileId`] names, so no stage has to carry the right file alongside the
/// span. See `docs/decisions/ADR-010-ubicaciones-multiarchivo.md`.
#[derive(Debug, Default)]
pub struct SourceMap {
    files: Vec<SourceFile>,
    /// Packages whose manifest does not require `native.call`, so their code
    /// may neither declare nor call native functions.
    pub packages_without_native_call: std::collections::BTreeSet<String>,
    /// The manifest name of the project being built, whose own files are
    /// identified as `local`. Absent for a file outside any project.
    pub project_name: Option<String>,
    /// The version that its manifest gives it.
    pub project_version: String,
    /// The imports that name what the imported file does not offer. Only the
    /// loader knows which file an import reads.
    pub refused_imports: Vec<RefusedImport>,
}

/// A name that an `import` cannot bring in.
#[derive(Debug, Clone)]
pub struct RefusedImport {
    /// The name, where the import writes it.
    pub span: Span,
    /// The file that the import reads.
    pub target: FileId,
    /// What the name is there and where it is declared, when it is there but
    /// without `share`.
    pub private: Option<(&'static str, Span)>,
}

impl SourceMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a file and returns the id that names it.
    ///
    /// The first file added is the entry point, and gets [`FileId::ENTRY`].
    pub fn add(&mut self, mut file: SourceFile) -> FileId {
        let id = FileId(self.files.len() as u32);
        file.id = id;
        self.files.push(file);
        id
    }

    /// The file compilation started from.
    pub fn entry(&self) -> &SourceFile {
        self.file(FileId::ENTRY)
    }

    pub fn file(&self, id: FileId) -> &SourceFile {
        &self.files[id.0 as usize]
    }

    pub fn places(&self) -> Places {
        let edited = |(id, file): (FileId, &SourceFile)| Some((id, file.edited.clone()?));
        Places(self.files().filter_map(edited).collect())
    }

    /// Leaves only the first `count` files.
    pub fn truncate(&mut self, count: usize) {
        self.files.truncate(count);
    }

    /// Puts `file` in the place of the one called `id`.
    pub fn replace(&mut self, id: FileId, mut file: SourceFile) {
        file.id = id;
        self.files[id.0 as usize] = file;
    }

    pub fn files(&self) -> impl Iterator<Item = (FileId, &SourceFile)> {
        self.files
            .iter()
            .enumerate()
            .map(|(index, file)| (FileId(index as u32), file))
    }

    /// The bundled standard library files among the sources, whose host
    /// declarations an interpreter accepts until a program reaches them.
    pub fn standard_library_files(&self) -> Vec<FileId> {
        self.files()
            .filter(|(_, source)| {
                source
                    .identity()
                    .is_some_and(|identity| identity.package.starts_with("std."))
            })
            .map(|(id, _)| id)
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Looks a file up by the name it was added with.
    pub fn find(&self, name: &str) -> Option<FileId> {
        self.files
            .iter()
            .position(|f| f.name() == name)
            .map(|index| FileId(index as u32))
    }

    pub fn location(&self, span: Span) -> Location {
        self.file(span.file).location(span)
    }

    pub fn snippet(&self, span: Span) -> Snippet {
        self.file(span.file).snippet(span)
    }

    pub fn slice(&self, span: Span) -> &str {
        self.file(span.file).slice(span)
    }
}

#[cfg(test)]
mod source_map_tests {
    use super::*;

    #[test]
    fn the_first_file_added_is_the_entry_point() {
        let mut map = SourceMap::new();
        let id = map.add(SourceFile::new("main.zrk", "fn main(): Void { }"));
        assert_eq!(id, FileId::ENTRY);
    }

    #[test]
    fn a_span_resolves_against_its_own_file() {
        let mut map = SourceMap::new();
        let first = map.add(SourceFile::new("a.zrk", "alpha"));
        let second = map.add(SourceFile::new("b.zrk", "beta"));

        // The same offsets in different files name different text: that is
        // exactly what the file id is for.
        assert_eq!(map.slice(Span::in_file(first, 0, 5)), "alpha");
        assert_eq!(map.slice(Span::in_file(second, 0, 4)), "beta");
    }

    #[test]
    fn a_location_names_the_file_it_belongs_to() {
        let mut map = SourceMap::new();
        map.add(SourceFile::new("a.zrk", "one\ntwo"));
        let second = map.add(SourceFile::new("b.zrk", "uno\ndos"));

        let location = map.location(Span::in_file(second, 4, 7));
        assert_eq!(location.file, "b.zrk");
        assert_eq!(location.line, 2);
    }

    #[test]
    fn a_file_can_be_found_by_name() {
        let mut map = SourceMap::new();
        map.add(SourceFile::new("a.zrk", ""));
        let second = map.add(SourceFile::new("b.zrk", ""));

        assert_eq!(map.find("b.zrk"), Some(second));
        assert_eq!(map.find("c.zrk"), None);
    }
}
