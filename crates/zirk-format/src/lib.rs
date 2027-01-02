//! # zirk-format
//!
//! **Responsibility:** canonical, deterministic Zirk document formatting.
//! **Boundary:** this crate is pure text-in/text-out: it performs no file,
//! network, clock, process, or other host I/O.

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::ops::Range;
use zirk_ast::{
    Block, ClassDecl, ContractDecl, DecoratorApplication, EnumDecl, Expr, FieldDecl, MethodDecl,
    Program, Stmt,
};
use zirk_diagnostics::{DiagnosticSink, SourceFile};
use zirk_lexer::{Keyword, Token, TokenKind};

/// The canonical maximum line width.
pub const LINE_WIDTH: usize = 100;
/// The canonical indentation width.
pub const INDENT_WIDTH: usize = 4;

/// Formatting output together with non-fatal directive diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatResult {
    pub source: String,
    pub warnings: Vec<String>,
}

/// A small, public pretty-printing document algebra. A group is rendered
/// flat only when all its soft lines fit; otherwise every line breaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Doc {
    Text(String),
    Line,
    SoftLine,
    Group(Vec<Doc>),
    Indent(Vec<Doc>),
}
impl Doc {
    pub fn text(value: impl Into<String>) -> Self {
        Self::Text(value.into())
    }
    pub fn line() -> Self {
        Self::Line
    }
    pub fn softline() -> Self {
        Self::SoftLine
    }
    pub fn group(parts: Vec<Self>) -> Self {
        Self::Group(parts)
    }
    pub fn indent(parts: Vec<Self>) -> Self {
        Self::Indent(parts)
    }
    pub fn join(parts: impl IntoIterator<Item = Self>, separator: Self) -> Vec<Self> {
        let mut out = Vec::new();
        for item in parts {
            if !out.is_empty() {
                out.push(separator.clone());
            }
            out.push(item);
        }
        out
    }
    pub fn render(&self) -> String {
        render(self, 0, false)
    }
}
fn flat_len(doc: &Doc) -> usize {
    match doc {
        Doc::Text(s) => s.len(),
        Doc::Line => LINE_WIDTH + 1,
        Doc::SoftLine => 1,
        Doc::Group(xs) | Doc::Indent(xs) => xs.iter().map(flat_len).sum(),
    }
}
fn render(doc: &Doc, indent: usize, broken: bool) -> String {
    match doc {
        Doc::Text(s) => s.clone(),
        Doc::Line => format!("\n{}", " ".repeat(indent)),
        Doc::SoftLine => {
            if broken {
                format!("\n{}", " ".repeat(indent))
            } else {
                " ".into()
            }
        }
        Doc::Group(xs) => {
            let b = broken || flat_len(doc) > LINE_WIDTH;
            xs.iter().map(|x| render(x, indent, b)).collect()
        }
        Doc::Indent(xs) => xs
            .iter()
            .map(|x| render(x, indent + INDENT_WIDTH, broken))
            .collect(),
    }
}

/// The text a range format replaces, as byte offsets into the source, and what
/// goes there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeEdit {
    pub range: std::ops::Range<usize>,
    pub text: String,
}

/// Formats the statements and declarations a range touches, leaving every byte
/// outside them as it was.
///
/// The range grows to whole lines that hold whole statements or declarations.
/// What goes there is what [`format`] writes for them, so indentation follows
/// their nesting, not the text around them. `None` means there is nothing to
/// change. Invalid source returns diagnostics, as in [`format`].
pub fn format_range(
    name: &str,
    text: &str,
    range: std::ops::Range<usize>,
) -> Result<Option<RangeEdit>, String> {
    let formatted = format(name, text)?;
    let before = items(text);
    let after = items(&formatted);
    if before.len() != after.len() {
        return Err("the formatter could not match the range in its output".into());
    }
    let start = range.start.min(text.len());
    let end = range.end.clamp(start, text.len());
    // A range that ends where a line starts does not take that line.
    let last_byte = if end > start { end - 1 } else { start };
    let from = line_start(text, start);
    let to = line_end(text, last_byte);
    let touches = |item: &Item| item.start < to && item.end > from;
    let (Some(mut first), Some(mut last)) = (
        before.iter().position(touches),
        before.iter().rposition(touches),
    ) else {
        return Ok(None);
    };
    let enclosing = enclosing_delimiters(&before);
    loop {
        let region = (first, last);
        // Whole lines.
        while first > 0 && line_start(text, before[first].start) < before[first - 1].end {
            first -= 1;
        }
        while last + 1 < before.len()
            && before[last + 1].start < line_end(text, before[last].end - 1)
        {
            last += 1;
        }
        // Grow backwards to where a statement starts, in both texts, and only
        // then forwards: the level to close is the one it starts on.
        if first > 0
            && (!starts_statement(&before, &enclosing, first)
                || closes_outer(&before, &enclosing, first, last)
                || line_start(&formatted, after[first].start) < after[first - 1].end)
        {
            first -= 1;
        } else if !ends_statement(&before, &enclosing, first, last)
            || after
                .get(last + 1)
                .is_some_and(|next| next.start < line_end(&formatted, after[last].end - 1))
        {
            last = (last + 1).min(before.len() - 1);
        }
        if region == (first, last) {
            break;
        }
    }
    let from = line_start(text, before[first].start);
    let to = line_end(text, before[last].end - 1);
    let new_from = line_start(&formatted, after[first].start);
    let new_to = line_end(&formatted, after[last].end - 1);
    let mut replacement = formatted[new_from..new_to].to_owned();
    if text[from..to].ends_with('\n') != replacement.ends_with('\n') {
        if replacement.ends_with('\n') {
            replacement.pop();
        } else {
            replacement.push('\n');
        }
    }
    if text[from..to].contains("\r\n") {
        replacement = replacement.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    Ok((replacement != text[from..to]).then_some(RangeEdit {
        range: from..to,
        text: replacement,
    }))
}

/// A token or a comment.
struct Item {
    start: usize,
    end: usize,
    /// `None` for a comment.
    kind: Option<TokenKind>,
}

/// Tokens and comments in source order, without the trailing commas the
/// formatter adds and removes, so that the items of a source and of its
/// formatted text correspond one to one.
fn items(text: &str) -> Vec<Item> {
    let file = SourceFile::new("<formatter>".to_owned(), text.to_owned());
    let mut sink = DiagnosticSink::new();
    let (tokens, comments) = zirk_lexer::tokenize_with_trivia(&file, &mut sink);
    let mut items = tokens
        .into_iter()
        .filter(|token| token.kind != TokenKind::Eof)
        .map(|token| Item {
            start: token.span.start as usize,
            end: token.span.end as usize,
            kind: Some(token.kind),
        })
        .chain(comments.into_iter().map(|comment| {
            Item {
                start: comment.span.start as usize,
                end: comment.span.start as usize
                    + text[comment.span.start as usize..comment.span.end as usize]
                        .trim_end()
                        .len(),
                kind: None,
            }
        }))
        .collect::<Vec<_>>();
    items.sort_by_key(|item| item.start);
    let mut closer_follows = false;
    for index in (0..items.len()).rev() {
        match items[index].kind {
            None => {}
            Some(TokenKind::Comma) if closer_follows => {
                items.remove(index);
                closer_follows = false;
            }
            Some(TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace) => {
                closer_follows = true;
            }
            Some(_) => closer_follows = false,
        }
    }
    items
}

/// For each item, the index of the innermost delimiter open before it.
fn enclosing_delimiters(items: &[Item]) -> Vec<Option<usize>> {
    let mut open = Vec::new();
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let enclosing = open.last().copied();
            match item.kind {
                Some(TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace) => {
                    open.push(index);
                }
                Some(TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace) => {
                    open.pop();
                }
                _ => {}
            }
            enclosing
        })
        .collect()
}

/// Whether `first..=last` closes a delimiter opened before it.
fn closes_outer(items: &[Item], enclosing: &[Option<usize>], first: usize, last: usize) -> bool {
    (first..=last).any(|index| {
        matches!(
            items[index].kind,
            Some(TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace)
        ) && enclosing[index].is_some_and(|open| open < first)
    })
}

/// Whether the token at `index` carries on the statement the one before it
/// left open.
fn continues_statement(items: &[Item], enclosing: &[Option<usize>], index: usize) -> bool {
    match items[index].kind {
        Some(
            TokenKind::Semicolon
            | TokenKind::Dot
            | TokenKind::QuestionDot
            | TokenKind::PipeGt
            | TokenKind::Keyword(Keyword::Else | Keyword::Catch | Keyword::Finally),
        ) => true,
        // The condition of a `do ... while`.
        Some(TokenKind::Keyword(Keyword::While)) => items[..index]
            .iter()
            .rposition(|item| item.kind.is_some())
            .filter(|&closer| items[closer].kind == Some(TokenKind::RBrace))
            .and_then(|closer| enclosing[closer])
            .and_then(|open| {
                items[..open]
                    .iter()
                    .rev()
                    .find_map(|item| item.kind.as_ref())
            })
            .is_some_and(|kind| *kind == TokenKind::Keyword(Keyword::Do)),
        _ => false,
    }
}

/// Whether the code from `first` on starts a statement or a declaration: it
/// stands in a block or at file level, right after another one.
fn starts_statement(items: &[Item], enclosing: &[Option<usize>], first: usize) -> bool {
    let in_block = enclosing[first].is_none_or(|open| items[open].kind == Some(TokenKind::LBrace));
    let carries_on = (first..items.len())
        .find(|&index| items[index].kind.is_some())
        .is_some_and(|index| continues_statement(items, enclosing, index));
    in_block
        && !carries_on
        && items[..first]
            .iter()
            .rev()
            .find_map(|item| item.kind.as_ref())
            .is_none_or(|previous| {
                matches!(
                    previous,
                    TokenKind::Semicolon | TokenKind::LBrace | TokenKind::RBrace
                )
            })
}

/// Whether `first..=last` closes everything it opens and ends a statement or a
/// declaration.
fn ends_statement(items: &[Item], enclosing: &[Option<usize>], first: usize, last: usize) -> bool {
    let closed = items
        .get(last + 1)
        .is_none_or(|_| enclosing[last + 1] == enclosing[first]);
    let ends = items[first..=last]
        .iter()
        .rev()
        .find_map(|item| item.kind.as_ref())
        // Comments alone take the statement they belong to.
        .is_some_and(|kind| matches!(kind, TokenKind::Semicolon | TokenKind::RBrace));
    let continues = (last + 1..items.len())
        .find(|&index| items[index].kind.is_some())
        .is_some_and(|index| continues_statement(items, enclosing, index));
    closed && ends && !continues
}

fn line_start(text: &str, offset: usize) -> usize {
    text.as_bytes()[..offset]
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |newline| newline + 1)
}

/// The offset after the line break that ends the line holding `offset`.
fn line_end(text: &str, offset: usize) -> usize {
    text.as_bytes()[offset.min(text.len())..]
        .iter()
        .position(|&byte| byte == b'\n')
        .map_or(text.len(), |newline| offset + newline + 1)
}

/// Validates and formats source. Invalid source returns rendered diagnostics;
/// no caller receives a partial output that could be written accidentally.
pub fn format(name: &str, text: &str) -> Result<String, String> {
    format_with_warnings(name, text).map(|result| result.source)
}

/// Formats source and reports malformed formatter directives without turning
/// them into a syntax failure. Disabled sections are conservatively retained
/// byte-for-byte; this prevents a style tool from changing opt-out content.
pub fn format_with_warnings(name: &str, text: &str) -> Result<FormatResult, String> {
    let source = SourceFile::new(name.to_owned(), text.to_owned());
    let mut sink = DiagnosticSink::new();
    let tokens = zirk_lexer::tokenize(&source, &mut sink);
    let program = zirk_parser::parse(&source, &tokens, &mut sink);
    if sink.has_errors() {
        return Err(render_diagnostics(&sink));
    }
    let (_, comments) = zirk_lexer::tokenize_with_trivia(&source, &mut sink);
    let mut disabled_start = None;
    let mut disabled_ranges = Vec::new();
    let mut warnings = Vec::new();
    for comment in comments {
        match comment.text.trim() {
            "// zirk-compiler: fmt off" if disabled_start.is_none() => {
                disabled_start = Some(comment.span.start as usize);
            }
            "// zirk-compiler: fmt on" => match disabled_start.take() {
                Some(start) => disabled_ranges.push(start..comment.span.end as usize),
                None => {
                    warnings.push("formatter directive `fmt on` has no preceding `fmt off`".into())
                }
            },
            "// zirk-compiler: fmt off" => {}
            _ => {}
        }
    }
    if let Some(start) = disabled_start {
        disabled_ranges.push(start..text.len());
    }
    let placed = place_decorators(text, &tokens, &disabled_ranges);
    if placed != text {
        let result = format_with_warnings(name, &placed)?;
        if !same_tokens(text, &result.source) {
            return Err(changed_program(name));
        }
        return Ok(result);
    }
    let declarations = format_declaration_headers(text, &program, &tokens);
    let source = if disabled_ranges.is_empty() {
        let declarations = normalize_comment_attachment(&declarations);
        let staged = SourceFile::new(name.to_owned(), declarations.clone());
        let mut staged_sink = DiagnosticSink::new();
        let staged_tokens = zirk_lexer::tokenize(&staged, &mut staged_sink);
        let canonical = format_text(&declarations, &staged_tokens);
        let canonical_source = SourceFile::new(name.to_owned(), canonical.clone());
        let mut canonical_sink = DiagnosticSink::new();
        let canonical_tokens = zirk_lexer::tokenize(&canonical_source, &mut canonical_sink);
        let spaced = normalize_token_spacing(&canonical, &canonical_tokens);
        let broken = break_long_delimited_groups(&spaced);
        normalize_indentation(&normalize_comment_attachment(&broken))
    } else {
        normalize_outside_disabled(&declarations, &disabled_ranges)
    };
    if !same_tokens(text, &source) {
        return Err(changed_program(name));
    }
    Ok(FormatResult { source, warnings })
}

fn changed_program(name: &str) -> String {
    format!(
        "{name}: formatting would change the program, so the file was left as it is; this is a formatter bug\n"
    )
}

/// Puts each decorator of a declaration on a line of its own, above what it
/// decorates. The decorators of a parameter stay beside it: they are the ones
/// written directly inside parentheses.
///
/// A body written on one line that holds such a decorator gets a line for each
/// of its members. Placed source comes back unchanged.
fn place_decorators(source: &str, tokens: &[Token], disabled: &[Range<usize>]) -> String {
    struct Open {
        paren: bool,
        /// The indentation of what sits directly inside.
        indent: String,
        token: usize,
        decorated: bool,
    }
    let tokens = tokens
        .iter()
        .filter(|token| !matches!(token.kind, TokenKind::Eof))
        .collect::<Vec<_>>();
    let indent_at = |offset: usize| {
        let line = source[..offset].rfind('\n').map_or(0, |found| found + 1);
        leading_indent(&source[line..])
    };
    // Which token starts a line, and with what indentation.
    let mut breaks: Vec<(usize, String)> = Vec::new();
    // The delimiters around each token, and the members of each open brace
    // that need a line only if a decorator turns up inside it.
    let mut open: Vec<Open> = Vec::new();
    let mut members: Vec<Vec<usize>> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let closes = matches!(
            token.kind,
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
        );
        if closes && let Some(closed) = open.pop() {
            let inside = members.pop().unwrap_or_default();
            if closed.decorated {
                breaks.extend(
                    inside
                        .into_iter()
                        .map(|member| (member, closed.indent.clone())),
                );
                breaks.push((index, indent_at(tokens[closed.token].span.start as usize)));
            }
        } else if !closes && let Some(around) = open.last() {
            let previous = &tokens[index - 1].kind;
            let starts_member = !around.paren
                && (index == around.token + 1
                    || matches!(previous, TokenKind::Semicolon)
                    || matches!(previous, TokenKind::RBrace)
                        && matches!(
                            token.kind,
                            TokenKind::Identifier(_)
                                | TokenKind::Keyword(_)
                                | TokenKind::At
                                | TokenKind::Hash
                        ));
            if starts_member && let Some(inside) = members.last_mut() {
                inside.push(index);
            }
        }
        if matches!(token.kind, TokenKind::At) && open.last().is_none_or(|around| !around.paren) {
            let indent = open.last_mut().map_or_else(String::new, |around| {
                around.decorated = true;
                around.indent.clone()
            });
            let end = decorator_last_token(&tokens, index);
            if index > 0 {
                breaks.push((index, indent.clone()));
            }
            breaks.push((end + 1, indent));
        }
        if matches!(
            token.kind,
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace
        ) {
            let start = token.span.start as usize;
            open.push(Open {
                paren: !matches!(token.kind, TokenKind::LBrace),
                indent: format!("{}{}", indent_at(start), " ".repeat(INDENT_WIDTH)),
                token: index,
                decorated: false,
            });
            members.push(Vec::new());
        }
    }
    breaks.sort_by_key(|(index, _)| *index);
    breaks.dedup_by_key(|(index, _)| *index);
    let mut output = source.to_owned();
    for (index, indent) in breaks.into_iter().rev() {
        let (Some(previous), Some(next)) = (tokens.get(index - 1), tokens.get(index)) else {
            continue;
        };
        let start = previous.span.end as usize;
        let end = next.span.start as usize;
        let protected = disabled
            .iter()
            .any(|range| range.start < end + 1 && start < range.end);
        let gap = &source[start..end];
        if !protected && !gap.contains('\n') {
            output.replace_range(start..end, &format!("{}\n{indent}", gap.trim_end()));
        }
    }
    output
}

/// The index of the last token of the decorator whose `@` is at `at`.
fn decorator_last_token(tokens: &[&Token], at: usize) -> usize {
    let name = at + 1;
    if !matches!(
        tokens.get(name + 1).map(|token| &token.kind),
        Some(TokenKind::LParen)
    ) {
        return name;
    }
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(name + 1) {
        match token.kind {
            TokenKind::LParen => depth += 1,
            TokenKind::RParen => {
                depth -= 1;
                if depth == 0 {
                    return index;
                }
            }
            _ => {}
        }
    }
    name
}

/// Where a member starts once its decorators, which have lines of their own,
/// are left out.
fn undecorated_start(tokens: &[Token], start: usize, decorators: &[DecoratorApplication]) -> usize {
    let Some(last) = decorators.last() else {
        return start;
    };
    let next = tokens.partition_point(|token| token.span.start < last.span.end);
    tokens
        .get(next)
        .map_or(start, |token| token.span.start as usize)
}

/// Canonical block indentation is determined from braces in source text, not
/// from expression spans. This deliberately leaves expression tokens alone
/// while giving every statement, control-flow body, and nested block a stable
/// four-space base indentation. Lines inside an unclosed `(` or `[` are
/// continuations and sit one level deeper than their statement; `}` depth
/// alone does not create continuations, so enum variants and match arms
/// separated by commas keep their own indentation.
fn normalize_indentation(source: &str) -> String {
    let had_newline = source.ends_with('\n');
    let mut depth = 0usize;
    // Stack of unclosed delimiters. A `(`/`[` on top makes the next line a
    // continuation (one level deeper); a `{` on top does not, so enum
    // variants, record fields, and match arms keep their own level even
    // though their neighbours end in commas.
    let mut stack: Vec<u8> = Vec::new();
    // A line that starts with `|>` sits one level under its statement, and so
    // does everything it leaves open. Each entry is the delimiter height such
    // a line started at.
    let mut pipes: Vec<usize> = Vec::new();
    let mut triple_quoted = false;
    // How far the line that opens a triple-quoted text moved. The text moves
    // with it, since its left edge is the column of the opening delimiter.
    let mut moved = 0isize;
    let mut output: Vec<String> = Vec::new();
    for line in source.lines() {
        if triple_quoted {
            let spaces = line.len() - line.trim_start_matches(' ').len();
            output.push(if line.trim().is_empty() {
                String::new()
            } else {
                let indentation = spaces.saturating_add_signed(moved);
                format!("{}{}", " ".repeat(indentation), &line[spaces..])
            });
            if let Some(end) = line.find("'''") {
                let deltas = delimiter_deltas(&line[end + 3..], &mut stack);
                triple_quoted = deltas.opens_triple;
                pipes.retain(|&height| height < stack.len());
                depth = depth
                    .saturating_add(deltas.brace_opens)
                    .saturating_sub(deltas.brace_closes);
            }
            continue;
        }
        let trimmed = line.trim_start_matches([' ', '\t']);
        if trimmed.is_empty() {
            output.push(String::new());
            continue;
        }
        let closing_brace = trimmed.starts_with('}');
        let closing_delimiter = matches!(trimmed.as_bytes().first(), Some(b'}' | b')' | b']'));
        let triple_continuation = trimmed.starts_with("'''")
            && output.last().is_some_and(|previous| {
                let previous = previous.trim();
                previous.ends_with('=') || previous == "return" || previous.ends_with(" return")
            });
        let continuation = matches!(stack.last(), Some(b'(' | b'['));
        let pipe = trimmed.starts_with("|>");
        // A function type broken before its result.
        let result_of_a_type = trimmed.starts_with("=>");
        let shift = pipes.len() + usize::from(pipe || result_of_a_type);
        let indentation = if (continuation || triple_continuation) && !closing_delimiter {
            " ".repeat((depth + 1 + shift) * INDENT_WIDTH)
        } else {
            " ".repeat((depth + shift).saturating_sub(usize::from(closing_brace)) * INDENT_WIDTH)
        };
        output.push(format!("{indentation}{trimmed}"));
        moved = indentation.len() as isize - (line.len() - trimmed.len()) as isize;
        if pipe {
            pipes.push(stack.len());
        }
        let deltas = delimiter_deltas(trimmed, &mut stack);
        pipes.retain(|&height| height < stack.len());
        triple_quoted = deltas.opens_triple;
        depth = depth
            .saturating_add(deltas.brace_opens)
            .saturating_sub(deltas.brace_closes);
    }
    let mut result = output.join("\n");
    if had_newline {
        result.push('\n');
    }
    result
}

struct Deltas {
    brace_opens: usize,
    brace_closes: usize,
    opens_triple: bool,
}

fn delimiter_deltas(line: &str, stack: &mut Vec<u8>) -> Deltas {
    let mut deltas = Deltas {
        brace_opens: 0,
        brace_closes: 0,
        opens_triple: false,
    };
    let bytes = line.as_bytes();
    let mut quoted = None;
    let mut escaped = false;
    let mut index = 0;
    while index < bytes.len() {
        if quoted.is_none() && bytes[index..].starts_with(b"'''") {
            deltas.opens_triple = true;
            return deltas;
        }
        let byte = bytes[index];
        if let Some(quote) = quoted {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == quote {
                quoted = None;
            }
        } else if matches!(byte, b'\'' | b'\"') {
            quoted = Some(byte);
        } else if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            break;
        } else {
            match byte {
                b'{' => {
                    deltas.brace_opens += 1;
                    stack.push(b'{');
                }
                b'}' => {
                    deltas.brace_closes += 1;
                    if stack.last() == Some(&b'{') {
                        stack.pop();
                    }
                }
                b'(' | b'[' => stack.push(byte),
                b')' if stack.last() == Some(&b'(') => {
                    stack.pop();
                }
                b']' if stack.last() == Some(&b'[') => {
                    stack.pop();
                }
                b')' | b']' => {}
                _ => {}
            }
        }
        index += 1;
    }
    deltas
}

/// Re-anchor comments by line position without touching their content. A
/// standalone comment follows the indentation of the next construct; a
/// trailing comment is separated from its code by exactly one space.
fn normalize_comment_attachment(source: &str) -> String {
    let had_newline = source.ends_with('\n');
    let lines = source.lines().collect::<Vec<_>>();
    let mut output = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        let Some(comment_start) = line_comment_start(line) else {
            output.push((*line).to_owned());
            continue;
        };
        let (code, comment) = line.split_at(comment_start);
        if code.trim().is_empty() {
            let next = lines[index + 1..].iter().find(|candidate| {
                !candidate.trim().is_empty() && line_comment_start(candidate).is_none()
            });
            let indent = next.map_or_else(
                || leading_indent(line),
                |next| {
                    if next.trim_start().starts_with('}') {
                        output
                            .last()
                            .filter(|previous: &&String| previous.trim_end().ends_with('{'))
                            .map(|previous| {
                                format!("{}{}", leading_indent(previous), " ".repeat(INDENT_WIDTH))
                            })
                            .unwrap_or_else(|| leading_indent(next))
                    } else {
                        leading_indent(next)
                    }
                },
            );
            output.push(format!("{indent}{}", comment.trim_start()));
        } else {
            output.push(format!("{} {}", code.trim_end(), comment.trim_start()));
        }
    }
    let mut result = output.join("\n");
    if had_newline {
        result.push('\n');
    }
    result
}

/// Normalize spaces between adjacent lexical tokens while retaining the
/// author's line structure.  This is deliberately token based rather than a
/// string replacement: operators in strings, regexes and interpolations are
/// opaque lexer tokens and are therefore never confused with source syntax.
fn normalize_token_spacing(source: &str, tokens: &[zirk_lexer::Token]) -> String {
    let tokens = tokens
        .iter()
        .filter(|token| !matches!(token.kind, TokenKind::Eof))
        .collect::<Vec<_>>();
    let generics = type_argument_delimiters(&tokens);
    let mut output = String::with_capacity(source.len());
    let mut cursor = 0;
    // The delimiter depth of each `?` whose matching `:` is still ahead — that
    // colon is the ternary separator and takes spaces on both sides, unlike a
    // `:` type annotation or the optional marker `?:`. Boundaries at the same
    // depth and a consumed colon drop it.
    let mut ternaries: Vec<usize> = Vec::new();
    let mut depth = 0usize;
    for (index, pair) in tokens.windows(2).enumerate() {
        let previous = pair[0];
        let next = pair[1];
        let before_previous = index.checked_sub(1).map(|index| &tokens[index].kind);
        let previous_end = previous.span.end as usize;
        let next_start = next.span.start as usize;
        match previous.kind {
            TokenKind::Question if is_operand_start(&next.kind) => ternaries.push(depth),
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                depth = depth.saturating_sub(1);
                ternaries.retain(|&open| open <= depth);
            }
            TokenKind::Colon => {
                if ternaries.last() == Some(&depth) {
                    ternaries.pop();
                }
            }
            TokenKind::Comma
            | TokenKind::Semicolon
            | TokenKind::Assign
            | TokenKind::Arrow
            | TokenKind::FatArrow => ternaries.retain(|&open| open < depth),
            _ => {}
        }
        output.push_str(&source[cursor..previous_end]);
        let gap = &source[previous_end..next_start];
        if gap.contains('\n') || gap.contains("//") || gap.contains("/*") {
            output.push_str(gap);
        } else {
            // A `?` is ternary when an operand follows it; otherwise it is a
            // suffix (`name?:`, `T?`) that binds to the preceding token.
            let after_next = tokens.get(index + 2).map(|token| &token.kind);
            let replacement = match (&previous.kind, &next.kind) {
                (_, TokenKind::Question) if after_next.is_some_and(is_operand_start) => " ",
                (_, TokenKind::Question) => "",
                (TokenKind::Question, TokenKind::Colon) => "",
                (_, TokenKind::Colon) if ternaries.last() == Some(&depth) => " ",
                (TokenKind::Lt, _) if generics.contains(&index) => "",
                (_, TokenKind::Gt | TokenKind::Shr) if generics.contains(&(index + 1)) => "",
                (TokenKind::Identifier(_), TokenKind::Lt) if generics.contains(&(index + 1)) => "",
                (TokenKind::Gt | TokenKind::Shr, TokenKind::LParen)
                    if generics.contains(&index) =>
                {
                    ""
                }
                (TokenKind::Identifier(name), TokenKind::LBracket) if name == "decorators" => " ",
                (
                    TokenKind::Identifier(_) | TokenKind::RParen | TokenKind::RBracket,
                    TokenKind::LBracket,
                ) => "",
                _ => token_gap(&previous.kind, &next.kind, before_previous, gap),
            };
            output.push_str(replacement);
        }
        cursor = next_start;
    }
    if let Some(last) = tokens.last() {
        if cursor == 0 {
            return source.to_owned();
        }
        output.push_str(&source[cursor..last.span.end as usize]);
        output.push_str(&source[last.span.end as usize..]);
    } else {
        output.push_str(source);
    }
    output
}

/// How many tokens a type argument list may span and still be read as one.
const LONGEST_TYPE_ARGUMENT_LIST: usize = 512;

/// The indices of the `<`, `>` and `>>` tokens that delimit type arguments or
/// parameters, which stay closed up, unlike comparisons and shifts.
fn type_argument_delimiters(tokens: &[&zirk_lexer::Token]) -> HashSet<usize> {
    let mut delimiters = HashSet::new();
    for open in 0..tokens.len() {
        if tokens[open].kind == TokenKind::Lt
            && !delimiters.contains(&open)
            && let Some(found) = type_argument_list(tokens, open)
        {
            delimiters.extend(found);
        }
    }
    delimiters
}

/// The delimiters of the type argument list `tokens[open]` starts, if what
/// follows reads as one.
fn type_argument_list(tokens: &[&zirk_lexer::Token], open: usize) -> Option<Vec<usize>> {
    use TokenKind::*;
    // After a name the list belongs to it; anywhere else it can only be the
    // prefix of a conversion, `<T>value`.
    let named = open
        .checked_sub(1)
        .is_some_and(|before| match &tokens[before].kind {
            Identifier(_) => true,
            Keyword(keyword) => !matches!(
                keyword,
                zirk_lexer::Keyword::Return
                    | zirk_lexer::Keyword::Yield
                    | zirk_lexer::Keyword::Throw
                    | zirk_lexer::Keyword::In
            ),
            _ => false,
        });
    let mut found = Vec::new();
    let (mut angles, mut parens, mut brackets, mut braces) = (0usize, 0usize, 0usize, 0usize);
    // Every `<` starts a scan, so one that reads on and on is given up: the
    // whole stays linear in the length of the file.
    for index in open..tokens.len().min(open + LONGEST_TYPE_ARGUMENT_LIST) {
        match tokens[index].kind {
            Lt => {
                angles += 1;
                found.push(index);
            }
            Gt | Shr => {
                let closed = if tokens[index].kind == Gt { 1 } else { 2 };
                angles = angles.checked_sub(closed)?;
                found.push(index);
                if angles == 0 {
                    let follows = tokens.get(index + 1).map(|token| &token.kind);
                    let type_like = !named
                        || match follows {
                            None
                            | Some(
                                LParen | RParen | Comma | Semicolon | Assign | LBrace | RBrace
                                | LBracket | RBracket | Dot | ColonColon | Question | Pipe | Amp
                                | Colon | FatArrow | Gt | Shr | Eof,
                            ) => true,
                            Some(Keyword(_)) => true,
                            Some(Identifier(name)) => name == "satisfies",
                            _ => false,
                        };
                    return (parens == 0 && braces == 0 && type_like).then_some(found);
                }
            }
            LParen => parens += 1,
            RParen => parens = parens.checked_sub(1)?,
            // A structural type, `Box<{ name: String; }>`.
            LBrace if matches!(tokens[index - 1].kind, Lt | Comma | Pipe | Amp | Colon) => {
                braces += 1;
            }
            RBrace => braces = braces.checked_sub(1)?,
            Colon | Semicolon if braces > 0 => {}
            LBracket => brackets += 1,
            RBracket => brackets = brackets.checked_sub(1)?,
            Identifier(_) | Keyword(_) | Str(_) | InterpolatedStr(_) | Integer(_) | Comma | Dot
            | ColonColon | Question | Pipe | Amp | FatArrow | Assign | DotDotDot => {}
            _ => return None,
        }
    }
    None
}

fn token_gap(
    previous: &TokenKind,
    next: &TokenKind,
    before_previous: Option<&TokenKind>,
    original_gap: &str,
) -> &'static str {
    use TokenKind::*;
    if matches!(
        next,
        Comma | Semicolon | RParen | RBracket | Dot | QuestionDot | ColonColon
    ) || matches!(
        previous,
        LParen | LBracket | Dot | QuestionDot | ColonColon | Hash | Dollar | At | DotDotDot
    ) {
        return "";
    }
    // A keyword after a dot is a member's name, and some also name a method
    // where it is declared: its parentheses stay with it.
    if matches!(next, LParen)
        && let Keyword(keyword) = previous
        && (matches!(
            before_previous,
            Some(Dot | QuestionDot | Keyword(zirk_lexer::Keyword::Static))
        ) || original_gap.is_empty()
            && matches!(
                keyword,
                zirk_lexer::Keyword::Spawn
                    | zirk_lexer::Keyword::Transfer
                    | zirk_lexer::Keyword::Is
                    | zirk_lexer::Keyword::Extends
                    | zirk_lexer::Keyword::Implements
            ))
    {
        return "";
    }
    // `++` and `--` stay with their operand, on either side of it.
    let follows_operand = |token: Option<&TokenKind>| {
        matches!(
            token,
            Some(Identifier(_) | RParen | RBracket | Keyword(zirk_lexer::Keyword::This))
        )
    };
    if matches!(next, PlusPlus | MinusMinus) && follows_operand(Some(previous))
        || matches!(previous, PlusPlus | MinusMinus) && !follows_operand(before_previous)
    {
        return "";
    }
    // Where an operator can only be a prefix one.
    let prefix = before_previous.is_none_or(|before| {
        is_binary_operator(before)
            || is_compound_assignment(before)
            || matches!(
                before,
                LParen
                    | LBracket
                    | LBrace
                    | Comma
                    | Colon
                    | Semicolon
                    | Question
                    | FatArrow
                    | Arrow
                    | DotDot
                    | DotDotEq
                    | Keyword(
                        zirk_lexer::Keyword::Return
                            | zirk_lexer::Keyword::Yield
                            | zirk_lexer::Keyword::Throw
                            | zirk_lexer::Keyword::In
                    )
            )
    });
    if matches!(next, LParen) {
        return match previous {
            Keyword(
                zirk_lexer::Keyword::This
                | zirk_lexer::Keyword::Super
                | zirk_lexer::Keyword::Construct
                | zirk_lexer::Keyword::Fn
                | zirk_lexer::Keyword::Class,
            ) => "",
            Keyword(_) => " ",
            Minus | Plus | Star | Amp if prefix => "",
            Comma | Colon | Semicolon | LBrace | FatArrow | Arrow | Question => " ",
            DotDot | DotDotEq => " ",
            _ if is_binary_operator(previous) || is_compound_assignment(previous) => " ",
            _ => "",
        };
    }
    if matches!(previous, Not | Tilde) {
        return "";
    }
    // Generic type argument delimiters are already adjacent in canonical
    // source. Preserve that distinction from comparison operators, which are
    // separated by whitespace and are handled below.
    if original_gap.is_empty() && matches!(previous, Lt | Gt | Shr)
        || original_gap.is_empty() && matches!(next, Lt | Gt | Shr)
    {
        return "";
    }
    // Bare temporal type literals are lexed as integer/operator sequences.
    // Keep their compact separators so formatting does not turn a Date or
    // Time singleton into subtraction or a malformed declaration.
    if original_gap.is_empty()
        && matches!(
            (previous, next),
            (Integer(_), Minus) | (Minus, Integer(_)) | (Integer(_), Colon) | (Colon, Integer(_))
        )
    {
        return "";
    }
    if matches!(previous, Comma) {
        return " ";
    }
    if matches!(previous, Colon) {
        return " ";
    }
    if matches!(next, Colon) {
        return "";
    }
    if matches!(previous, LBrace) || matches!(next, RBrace) {
        return " ";
    }
    if is_binary_operator(previous) || is_binary_operator(next) {
        if matches!(previous, Minus | Plus)
            && prefix
            && matches!(
                next,
                Identifier(_) | Keyword(_) | Integer(_) | Float(_) | Duration(_, _)
            )
        {
            return "";
        }
        return " ";
    }
    if matches!(previous, Question) {
        return " ";
    }
    if matches!(previous, FatArrow | Arrow) || matches!(next, FatArrow | Arrow) {
        return " ";
    }
    // Adjacent words/literals would otherwise merge into a different token.
    " "
}

/// Whether a token can begin an operand — used to tell the ternary `?`
/// (`cond ? a : b`) from the suffix `?` (`name?:`, `T?`).
fn is_operand_start(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Identifier(_)
            | TokenKind::Keyword(_)
            | TokenKind::Integer(_)
            | TokenKind::Float(_)
            | TokenKind::Duration(..)
            | TokenKind::Str(_)
            | TokenKind::InterpolatedStr(_)
            | TokenKind::Char(_)
            | TokenKind::Regex(_)
            | TokenKind::LParen
            | TokenKind::LBracket
            | TokenKind::Minus
            | TokenKind::Plus
            | TokenKind::Not
            | TokenKind::Tilde
            | TokenKind::DotDotDot
    )
}

fn is_binary_operator(token: &TokenKind) -> bool {
    matches!(
        token,
        TokenKind::Plus
            | TokenKind::Minus
            | TokenKind::Star
            | TokenKind::Slash
            | TokenKind::Percent
            | TokenKind::Assign
            | TokenKind::Eq
            | TokenKind::NotEq
            | TokenKind::Lt
            | TokenKind::LtEq
            | TokenKind::Gt
            | TokenKind::GtEq
            | TokenKind::AndAnd
            | TokenKind::OrOr
            | TokenKind::QuestionQuestion
            | TokenKind::Amp
            | TokenKind::Pipe
            | TokenKind::Caret
            | TokenKind::Shl
            | TokenKind::Shr
            | TokenKind::PipeGt
            | TokenKind::StarStar
    )
}

fn is_compound_assignment(token: &TokenKind) -> bool {
    use TokenKind::*;
    matches!(
        token,
        PlusEq
            | MinusEq
            | StarEq
            | SlashEq
            | PercentEq
            | StarStarEq
            | AmpEq
            | PipeEq
            | CaretEq
            | ShlEq
            | ShrEq
    )
}

/// Apply the canonical all-or-nothing list rule to parenthesized and bracketed
/// expressions that still fit on one physical source line.  Header and call
/// formatting handles the common declaration/call forms; this pass covers
/// collection and nested expression lists without reconstructing their AST.
fn break_long_delimited_groups(source: &str) -> String {
    let file = SourceFile::new("<formatter>".to_owned(), source.to_owned());
    let mut sink = DiagnosticSink::new();
    let tokens = zirk_lexer::tokenize(&file, &mut sink);
    if sink.has_errors() {
        return source.to_owned();
    }
    let tokens = tokens
        .iter()
        .filter(|token| !matches!(token.kind, TokenKind::Eof))
        .collect::<Vec<_>>();
    let mut stack = Vec::new();
    let mut replacements = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LParen | TokenKind::LBracket => stack.push(index),
            TokenKind::RParen | TokenKind::RBracket => {
                let Some(open_index) = stack.pop() else {
                    continue;
                };
                let open = tokens[open_index];
                let compatible = matches!(
                    (&open.kind, &token.kind),
                    (TokenKind::LParen, TokenKind::RParen)
                        | (TokenKind::LBracket, TokenKind::RBracket)
                );
                if !compatible {
                    continue;
                }
                let start = open.span.start as usize;
                let end = token.span.end as usize;
                let line_start = source[..start].rfind('\n').map_or(0, |offset| offset + 1);
                if source[start..end].contains('\n')
                    || source[line_start..end].chars().count() <= LINE_WIDTH
                {
                    continue;
                }
                let mut depth = 0usize;
                let mut element_start = open.span.end as usize;
                let mut elements = Vec::new();
                for inner in &tokens[open_index + 1..index] {
                    match inner.kind {
                        TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
                        TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                            depth = depth.saturating_sub(1)
                        }
                        TokenKind::Comma if depth == 0 => {
                            elements.push(source[element_start..inner.span.start as usize].trim());
                            element_start = inner.span.end as usize;
                        }
                        _ => {}
                    }
                }
                if elements.is_empty() {
                    continue;
                }
                elements.push(source[element_start..token.span.start as usize].trim());
                if elements.iter().any(|element| element.contains("//")) {
                    continue;
                }
                let indent = leading_indent(&source[line_start..start]);
                let inner = format!("{indent}{}", " ".repeat(INDENT_WIDTH));
                replacements.push(Replacement {
                    start,
                    end,
                    text: format!(
                        "{}\n{}\n{indent}{}",
                        &source[start..open.span.end as usize],
                        elements
                            .iter()
                            .map(|element| format!("{inner}{element},"))
                            .collect::<Vec<_>>()
                            .join("\n"),
                        &source[token.span.start as usize..end]
                    ),
                });
            }
            _ => {}
        }
    }
    replacements.sort_by_key(|replacement| replacement.start);
    let mut output = source.to_owned();
    // An outer group subsumes an inner one, so retain only non-overlapping
    // replacements and apply them from the end of the file.
    let mut covered_start = usize::MAX;
    for replacement in replacements.into_iter().rev() {
        if replacement.end <= covered_start {
            covered_start = replacement.start;
            output.replace_range(replacement.start..replacement.end, &replacement.text);
        }
    }
    output
}

fn leading_indent(line: &str) -> String {
    line.chars()
        .take_while(|character| matches!(character, ' ' | '\t'))
        .map(|character| if character == '\t' { "    " } else { " " })
        .collect()
}

fn line_comment_start(line: &str) -> Option<usize> {
    let mut quoted = None;
    let mut escaped = false;
    let bytes = line.as_bytes();
    let mut index = 0;
    while index + 1 < bytes.len() {
        let byte = bytes[index];
        if let Some(quote) = quoted {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == quote {
                quoted = None;
            }
        } else if matches!(byte, b'\'' | b'\"') {
            quoted = Some(byte);
        } else if byte == b'/' && bytes[index + 1] == b'/' {
            return Some(index);
        }
        index += 1;
    }
    None
}

#[derive(Debug)]
struct Replacement {
    start: usize,
    end: usize,
    text: String,
}

/// Formats syntactic headers without serializing the whole tree. Every range
/// is measured against `source`; applying the complete set back-to-front
/// makes independent AST replacements safe even when earlier replacements
/// change byte lengths.
fn format_declaration_headers(source: &str, program: &Program, tokens: &[Token]) -> String {
    let mut replacements = Vec::new();
    for function in &program.functions {
        collect_callable_replacements(
            source,
            tokens,
            function.span.start as usize,
            function.name.span.end as usize,
            &function.body,
            &mut replacements,
        );
    }
    for class in &program.classes {
        collect_class_header_replacements(source, tokens, class, &mut replacements);
    }
    for contract in &program.contracts {
        collect_contract_header_replacements(source, tokens, contract, &mut replacements);
    }
    for enumeration in &program.enums {
        collect_enum_header_replacements(source, enumeration, &mut replacements);
    }
    replacements.sort_by_key(|replacement| replacement.start);
    let mut output = source.to_owned();
    for replacement in replacements.into_iter().rev() {
        output.replace_range(replacement.start..replacement.end, &replacement.text);
    }
    output
}

fn collect_class_header_replacements(
    source: &str,
    tokens: &[Token],
    class: &ClassDecl,
    replacements: &mut Vec<Replacement>,
) {
    collect_braced_header_replacement(source, class.span.start as usize, replacements);
    for field in &class.fields {
        replacements.push(format_field_replacement(source, tokens, field));
    }
    for construct in &class.constructors {
        collect_callable_replacements(
            source,
            tokens,
            construct.span.start as usize,
            construct.span.start as usize + "construct".len(),
            &construct.body,
            replacements,
        );
    }
    for method in &class.methods {
        collect_method_header_replacement(source, tokens, method, replacements);
    }
    for nested in &class.nested {
        collect_class_header_replacements(source, tokens, nested, replacements);
    }
}

fn collect_contract_header_replacements(
    source: &str,
    tokens: &[Token],
    contract: &ContractDecl,
    replacements: &mut Vec<Replacement>,
) {
    collect_braced_header_replacement(source, contract.span.start as usize, replacements);
    for method in &contract.methods {
        collect_method_header_replacement(source, tokens, method, replacements);
    }
}

fn collect_enum_header_replacements(
    source: &str,
    enumeration: &EnumDecl,
    replacements: &mut Vec<Replacement>,
) {
    collect_braced_header_replacement(source, enumeration.span.start as usize, replacements);
}

fn collect_braced_header_replacement(
    source: &str,
    start: usize,
    replacements: &mut Vec<Replacement>,
) {
    let brace = source[start..]
        .find('{')
        .map(|offset| start + offset)
        .expect("parsed braced declaration has an opening brace");
    replacements.push(Replacement {
        start,
        end: brace,
        text: format!("{} ", normalize_header(&source[start..brace])),
    });
}

/// Calls are replaced only when the call node itself exceeds the width. This
/// avoids treating a parenthesized subexpression as though its AST span still
/// included the parentheses, while retaining all-or-nothing argument breaks.
fn collect_long_call_replacements(
    source: &str,
    block: &Block,
    replacements: &mut Vec<Replacement>,
) {
    for statement in &block.statements {
        let candidate = match statement {
            Stmt::Let(statement) => statement.init.as_ref(),
            Stmt::Return(statement) => statement.value.as_ref(),
            Stmt::Yield(statement) => Some(&statement.value),
            Stmt::Throw(statement) => statement.value.as_ref(),
            Stmt::Expr(statement) => Some(&statement.expr),
            Stmt::Block(block) => {
                collect_long_call_replacements(source, block, replacements);
                None
            }
            _ => None,
        };
        if let Some(Expr::Call(call)) = candidate {
            let start = call.span.start as usize;
            let end = call.span.end as usize;
            let flat = source[start..end].trim();
            let line_start = source[..start].rfind('\n').map_or(0, |offset| offset + 1);
            if source[line_start..start].chars().count() + flat.chars().count() <= LINE_WIDTH {
                continue;
            }
            let line_indent = leading_indent(&source[line_start..start]);
            // An argument's span leaves out the parentheses around it, so the
            // text comes from the tokens between the call's own parentheses.
            let Some((head, arguments)) = call_pieces(source, call) else {
                continue;
            };
            // There is nothing to put on a line of its own.
            if arguments.is_empty() {
                continue;
            }
            let inner_indent = format!("{line_indent}{}", " ".repeat(INDENT_WIDTH));
            replacements.push(Replacement {
                start,
                end,
                text: format!(
                    "{head}(\n{}\n{line_indent})",
                    arguments
                        .iter()
                        .map(|argument| format!("{inner_indent}{argument},"))
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
            });
        }
    }
}

fn format_field_replacement(source: &str, tokens: &[Token], field: &FieldDecl) -> Replacement {
    let start = undecorated_start(tokens, field.span.start as usize, &field.decorators);
    let end = field.span.end as usize;
    let prefix = collapse_inline_whitespace(&source[start..field.name.span.start as usize]);
    let prefix = if prefix.is_empty() {
        prefix
    } else {
        format!("{prefix} ")
    };
    // `TypeRef::span` covers only the type's leading name, so the type text is
    // sliced instead: everything between the `:` after the field name and the
    // `=` introducing the default (or the terminating `;`). Slicing also keeps
    // spellings `TypeRef` reserializes differently, like `T[n]` fixed arrays.
    let colon = source[field.name.span.end as usize..end]
        .find(':')
        .map(|offset| field.name.span.end as usize + offset + 1)
        .unwrap_or(end);
    let type_end = match &field.default {
        Some(default) => {
            let region = &source[colon..default.span().start as usize];
            region
                .rmatch_indices('=')
                .map(|(offset, _)| offset)
                .find(|offset| region.as_bytes().get(offset + 1) != Some(&b'>'))
                .map(|offset| colon + offset)
                .unwrap_or(colon)
        }
        None => colon + source[colon..end].find(';').unwrap_or(end - colon),
    };
    let ty = collapse_inline_whitespace(&source[colon..type_end]);
    let mut text = format!("{prefix}{}: {ty}", field.name.name);
    if let Some(default) = &field.default {
        text.push_str(" = ");
        text.push_str(source[default.span().start as usize..default.span().end as usize].trim());
    }
    if source[start..end].trim_end().ends_with(';') {
        text.push(';');
    }
    Replacement { start, end, text }
}

fn collect_method_header_replacement(
    source: &str,
    tokens: &[Token],
    method: &MethodDecl,
    replacements: &mut Vec<Replacement>,
) {
    let start = undecorated_start(tokens, method.span.start as usize, &method.decorators);
    let Some(body) = &method.body else {
        // A method span without a body ends at its name. Look for a real
        // terminator after the return type, never punctuation in a literal.
        // Leave the header alone if its optional semicolon is absent or the
        // boundary is ambiguous (e.g. a structural return type).
        let Some(result) = &method.return_type else {
            return;
        };
        let first = tokens.partition_point(|token| token.span.start < result.span.start);
        let Some(end) = tokens[first..].iter().find(|token| {
            matches!(
                token.kind,
                TokenKind::Semicolon
                    | TokenKind::LBrace
                    | TokenKind::RBrace
                    | TokenKind::LParen
                    | TokenKind::Colon
            )
        }) else {
            return;
        };
        if !matches!(end.kind, TokenKind::Semicolon) {
            return;
        }
        let semicolon = end.span.start as usize;
        replacements.push(Replacement {
            start,
            end: semicolon + 1,
            text: format!(
                "{};",
                callable_header(
                    source,
                    start,
                    method.name.span.end as usize,
                    semicolon,
                    source[..start]
                        .rfind('\n')
                        .map_or(start, |found| start - found - 1),
                    tokens
                )
                .trim_end()
            ),
        });
        return;
    };
    collect_callable_replacements(
        source,
        tokens,
        start,
        method.name.span.end as usize,
        body,
        replacements,
    );
}

/// The header of a callable with a body, and what its body needs. A body
/// written on one line with its header gets its own lines when the two do not
/// fit in the width.
fn collect_callable_replacements(
    source: &str,
    tokens: &[Token],
    start: usize,
    name_end: usize,
    body: &Block,
    replacements: &mut Vec<Replacement>,
) {
    let body_start = body.span.start as usize;
    let body_end = body.span.end as usize;
    let text = &source[body_start..body_end];
    let line = source[..start].rfind('\n').map_or(0, |found| found + 1);
    let indent = start - line;
    // Whether the first statement shares the line of the opening brace.
    let hugging = !body.statements.is_empty() && text.starts_with('{') && text.ends_with('}') && {
        let first = text[1..].lines().next().unwrap_or_default().trim();
        !first.is_empty() && !first.starts_with("//")
    };
    let flat = callable_header(source, start, name_end, body_start, 0, tokens);
    // Such a body keeps that line only when all of it fits there.
    let expand = hugging && (text.contains('\n') || indent + flat.len() + text.len() > LINE_WIDTH);
    // What follows the header on its closing line.
    let rest = if expand {
        1
    } else {
        source[body_start..]
            .lines()
            .next()
            .map_or(0, |rest| rest.trim_end().len())
    };
    replacements.push(Replacement {
        start,
        end: body_start,
        text: callable_header(source, start, name_end, body_start, indent + rest, tokens),
    });
    if expand {
        let closing = &text[..text.len() - 1];
        let closes_a_line = closing
            .rsplit_once('\n')
            .is_some_and(|(_, last)| last.trim().is_empty());
        let mut breaks = vec![body_start + 1];
        if !closes_a_line {
            breaks.push(body_end - 1);
        }
        for offset in breaks {
            replacements.push(Replacement {
                start: offset,
                end: offset,
                text: "\n".to_owned(),
            });
        }
    } else {
        collect_long_call_replacements(source, body, replacements);
    }
}

fn callable_header(
    source: &str,
    start: usize,
    name_end: usize,
    body_start: usize,
    // The columns the header shares its line with: indentation before it, and
    // whatever follows it.
    beside: usize,
    tokens: &[Token],
) -> String {
    let first = tokens.partition_point(|token| (token.span.start as usize) < name_end);
    let Some((open, close)) = parameter_list(&tokens[first..], body_start) else {
        return source[start..body_start].to_owned();
    };
    let prefix = collapse_inline_whitespace(&source[start..open]);
    let suffix = collapse_inline_whitespace(&source[close + 1..body_start]);
    let parameters = split_top_level_commas(&source[open + 1..close])
        .into_iter()
        .map(format_parameter_text)
        .collect::<Vec<_>>();
    let flat = format!("{prefix}({}){suffix} ", parameters.join(", "));
    if parameters.is_empty() || beside + flat.len() <= LINE_WIDTH {
        flat
    } else {
        format!(
            "{prefix}(\n{}\n){suffix} ",
            parameters
                .iter()
                .map(|parameter| format!("{}{},", " ".repeat(INDENT_WIDTH), parameter))
                .collect::<Vec<_>>()
                .join("\n")
        )
    }
}

/// The text of a call before its argument list, and of each argument with its
/// parentheses. `None` when a comment sits in the list: it stays as written.
fn call_pieces<'a>(source: &'a str, call: &zirk_ast::CallExpr) -> Option<(&'a str, Vec<&'a str>)> {
    let start = call.span.start as usize;
    let text = &source[start..call.span.end as usize];
    let file = SourceFile::new("<formatter>".to_owned(), text.to_owned());
    let mut sink = DiagnosticSink::new();
    let (tokens, comments) = zirk_lexer::tokenize_with_trivia(&file, &mut sink);
    if sink.has_errors() || !comments.is_empty() {
        return None;
    }
    let mut stack = Vec::new();
    let mut list = None;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LParen => stack.push(index),
            // The call ends at the parenthesis that closes its arguments.
            TokenKind::RParen => list = Some((stack.pop()?, index)),
            _ => {}
        }
    }
    let (open, close) = list?;
    let mut arguments = Vec::new();
    let mut argument_start = tokens[open].span.end as usize;
    for token in &tokens[open + 1..close] {
        let offset = token.span.start as usize;
        let inside = call.args.iter().any(|argument| {
            (argument.span.start as usize..argument.span.end as usize).contains(&(start + offset))
        });
        if matches!(token.kind, TokenKind::Comma) && !inside {
            arguments.push(text[argument_start..offset].trim());
            argument_start = token.span.end as usize;
        }
    }
    let last = text[argument_start..tokens[close].span.start as usize].trim();
    if !last.is_empty() {
        arguments.push(last);
    }
    (arguments.len() == call.args.len()).then(|| {
        (
            text[..tokens[open].span.start as usize].trim_end(),
            arguments,
        )
    })
}

/// Whether both texts hold the same tokens, but for a comma before a closing
/// delimiter, which breaking a list adds.
fn same_tokens(before: &str, after: &str) -> bool {
    let kinds = |text: &str| {
        let file = SourceFile::new("<formatter>".to_owned(), text.to_owned());
        let mut sink = DiagnosticSink::new();
        let (tokens, comments) = zirk_lexer::tokenize_with_trivia(&file, &mut sink);
        let mut kinds: Vec<TokenKind> = Vec::with_capacity(tokens.len());
        for token in tokens {
            if matches!(
                token.kind,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
            ) && matches!(kinds.last(), Some(TokenKind::Comma))
            {
                kinds.pop();
            }
            // The kind of an interpolated string holds the positions of its
            // parts, and a multi-line one moves with its indentation.
            kinds.push(match token.kind {
                TokenKind::InterpolatedStr(_) => TokenKind::Str(
                    text[token.span.start as usize..token.span.end as usize]
                        .split_whitespace()
                        .collect(),
                ),
                kind => kind,
            });
        }
        (kinds, comments.len())
    };
    kinds(before) == kinds(after)
}

fn parameter_list(tokens: &[Token], limit: usize) -> Option<(usize, usize)> {
    let mut open = None;
    let mut depth = 0usize;
    for token in tokens {
        let offset = token.span.start as usize;
        if offset >= limit {
            break;
        }
        match token.kind {
            TokenKind::LParen => {
                open.get_or_insert(offset);
                depth += 1;
            }
            TokenKind::RParen => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some((open?, offset));
                }
            }
            _ => {}
        }
    }
    None
}

/// The byte ranges of the tokens of a fragment. What they hold, literals
/// included, is never layout.
fn token_ranges(value: &str) -> Vec<(TokenKind, Range<usize>)> {
    let file = SourceFile::new("<formatter>".to_owned(), value.to_owned());
    let mut sink = DiagnosticSink::new();
    zirk_lexer::tokenize(&file, &mut sink)
        .into_iter()
        .map(|token| {
            (
                token.kind,
                token.span.start as usize..token.span.end as usize,
            )
        })
        .filter(|(_, range)| !range.is_empty())
        .collect()
}

fn collapse_inline_whitespace(value: &str) -> String {
    let collapse = |gap: &str, out: &mut String| {
        let words = gap.split_whitespace().collect::<Vec<_>>().join(" ");
        if words.is_empty() {
            if !gap.is_empty() {
                out.push(' ');
            }
            return;
        }
        if gap.starts_with(char::is_whitespace) {
            out.push(' ');
        }
        out.push_str(&words);
        if gap.ends_with(char::is_whitespace) {
            out.push(' ');
        }
    };
    let mut out = String::new();
    let mut end = 0;
    for (_, range) in token_ranges(value) {
        collapse(&value[end..range.start], &mut out);
        out.push_str(&value[range.clone()]);
        end = range.end;
    }
    collapse(&value[end..], &mut out);
    out.trim().to_owned()
}

/// The fragment with its literals blanked, so that punctuation inside them is
/// not read as punctuation of the program. Byte offsets stay the same.
fn mask_literals(value: &str) -> String {
    let mut masked = value.as_bytes().to_vec();
    for (kind, range) in token_ranges(value) {
        if matches!(
            kind,
            TokenKind::Str(_) | TokenKind::InterpolatedStr(_) | TokenKind::Char(_)
        ) {
            masked[range].fill(b'_');
        }
    }
    String::from_utf8(masked).unwrap_or_else(|_| value.to_owned())
}

fn normalize_header(value: &str) -> String {
    collapse_inline_whitespace(value)
        .replace(',', ", ")
        .replace(",  ", ", ")
}
fn format_parameter_text(value: &str) -> String {
    let value = collapse_inline_whitespace(value);
    // The colon of the parameter itself, not one inside a decorator's arguments.
    let mut nesting = 0usize;
    let colon = mask_literals(&value)
        .char_indices()
        .find(|(_, character)| {
            match character {
                '(' | '[' | '{' => nesting += 1,
                ')' | ']' | '}' => nesting = nesting.saturating_sub(1),
                _ => {}
            }
            *character == ':' && nesting == 0
        })
        .map(|(offset, _)| offset);
    let Some(colon) = colon else {
        return value;
    };
    format!("{}: {}", value[..colon].trim(), value[colon + 1..].trim())
}

fn split_top_level_commas(value: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut nesting = 0usize;
    for (offset, character) in mask_literals(value).char_indices() {
        match character {
            '<' | '(' | '[' | '{' => nesting += 1,
            '>' | ')' | ']' | '}' => nesting = nesting.saturating_sub(1),
            ',' if nesting == 0 => {
                pieces.push(value[start..offset].trim());
                start = offset + character.len_utf8();
            }
            _ => {}
        }
    }
    let last = value[start..].trim();
    if !last.is_empty() {
        pieces.push(last);
    }
    pieces
}
fn normalize_outside_disabled(text: &str, disabled: &[Range<usize>]) -> String {
    let mut output = String::new();
    let mut offset = 0;
    let mut previous_blank = false;
    for segment in text.split_inclusive('\n') {
        let end = offset + segment.len();
        let protected = disabled
            .iter()
            .any(|range| range.start < end && offset < range.end);
        if protected {
            output.push_str(segment);
            previous_blank = false;
        } else {
            let newline = segment.strip_suffix('\n').is_some();
            let line = segment.trim_end_matches('\n').replace('\t', "    ");
            let line = line.trim_end();
            if line.is_empty() {
                if !previous_blank {
                    if newline {
                        output.push('\n');
                    }
                    previous_blank = true;
                }
            } else {
                output.push_str(line);
                if newline {
                    output.push('\n');
                }
                previous_blank = false;
            }
        }
        offset = end;
    }
    output
}
fn render_diagnostics(sink: &DiagnosticSink) -> String {
    sink.diagnostics()
        .iter()
        .map(|d| format!("error[{}]: {}\n", d.code.as_str(), d.message))
        .collect()
}

/// Existing triple-string canonicalization, retained in the shared engine.
pub fn format_text(text: &str, tokens: &[zirk_lexer::Token]) -> String {
    let mut literals: Vec<_> = tokens
        .iter()
        .filter_map(|t| match t.kind {
            TokenKind::Str(_) | TokenKind::InterpolatedStr(_)
                if text[t.span.start as usize..].starts_with("'''") =>
            {
                Some((t.span.start as usize, t.span.end as usize))
            }
            _ => None,
        })
        .collect();
    literals.sort_unstable_by_key(|(start, _)| *start);
    let mut output = text.replace('\t', "    ");
    for (start, end) in literals.into_iter().rev() {
        let replacement = canonical_literal(&output, start, end);
        let line_start = output[..start].rfind('\n').map_or(0, |n| n + 1);
        let replace_start = if output[line_start..start].trim().is_empty() {
            line_start
        } else {
            output[line_start..start].trim_end().len() + line_start
        };
        output.replace_range(replace_start..end, &replacement);
    }
    let mut blank = false;
    let mut triple_quoted = false;
    output
        .lines()
        .filter_map(|line| {
            if triple_quoted {
                let rest = line.find("'''").map(|end| &line[end + 3..]);
                triple_quoted =
                    rest.is_none_or(|rest| delimiter_deltas(rest, &mut Vec::new()).opens_triple);
                blank = false;
                return Some(line);
            }
            triple_quoted = delimiter_deltas(line, &mut Vec::new()).opens_triple;
            let line = line.trim_end();
            if line.is_empty() {
                if blank {
                    None
                } else {
                    blank = true;
                    Some("")
                }
            } else {
                blank = false;
                Some(line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + if output.ends_with('\n') { "\n" } else { "" }
}
fn canonical_literal(text: &str, start: usize, end: usize) -> String {
    let line_start = text[..start].rfind('\n').map_or(0, |n| n + 1);
    let prefix = &text[line_start..start];
    let indent: String = text[line_start..]
        .chars()
        .take_while(|c| *c == ' ')
        .collect();
    let opening_is_own_line = prefix.trim().is_empty();
    let edge = if opening_is_own_line {
        indent
    } else {
        format!("{}{}", indent, " ".repeat(INDENT_WIDTH))
    };
    // The opening delimiter's column is the literal's left edge: every
    // content line keeps exactly the characters beyond it, since extra
    // indentation is string content, not layout.
    let old_edge = prefix.chars().count();
    let body = &text[start + 3..end - 3];
    let body = body.rsplit_once('\n').map_or(body, |(v, _)| v);
    // Only the line of the opening delimiter goes: the blank lines at either
    // end are part of the text.
    let body = body.strip_prefix('\n').unwrap_or(body);
    let content = body
        .split('\n')
        .map(|line| {
            if line.trim().is_empty() {
                String::new()
            } else {
                format!(
                    "{}{}",
                    edge,
                    line.chars().skip(old_edge).collect::<String>()
                )
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let opening = if opening_is_own_line {
        edge.clone()
    } else {
        format!("\n{edge}")
    };
    if content.is_empty() {
        format!("{opening}'''\n{edge}'''")
    } else {
        format!("{opening}'''\n{content}\n{edge}'''")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_triple_quoted_text_moves_with_its_opening_delimiter() {
        let formatted = |source: &str| {
            let once = format("text.zrk", source).unwrap();
            assert_eq!(format("text.zrk", &once).unwrap(), once);
            once
        };
        assert_eq!(
            formatted("fn page(): String {\n    return\n'''\na\n  b\n\n''';\n}\n"),
            "fn page(): String {\n    return\n        '''\n        a\n          b\n\n        ''';\n}\n"
        );
        // The blank lines of a text, and the spaces at the end of its lines, are
        // part of it.
        let kept =
            "fn page(): String {\n    return\n        '''\n\n\n        a  \n\n\n        ''';\n}\n";
        assert_eq!(formatted(kept), kept);
        assert_eq!(
            formatted(
                "fn page(): Void {\n    show(\n'''\na\n''');\n    inmut text =\n            '''\n            a\n            ''';\n}\n"
            ),
            "fn page(): Void {\n    show(\n        '''\n        a\n        ''');\n    inmut text =\n        '''\n        a\n        ''';\n}\n"
        );
    }

    /// Formats the range of `source` from the first occurrence of `from` to the
    /// end of the first occurrence of `to`, and applies the edit.
    fn ranged(source: &str, from: &str, to: &str) -> String {
        let start = source.find(from).unwrap();
        let end = start + source[start..].find(to).unwrap() + to.len();
        let Some(edit) = format_range("range.zrk", source, start..end).unwrap() else {
            return source.to_owned();
        };
        let mut result = source.to_owned();
        result.replace_range(edit.range, &edit.text);
        result
    }

    #[test]
    fn a_range_changes_only_the_statements_it_touches() {
        let source = "fn  a( ): Void {\n  one( );\n      two( );\n  three( );\n}\n";
        assert_eq!(
            ranged(source, "two", "two"),
            "fn  a( ): Void {\n  one( );\n    two();\n  three( );\n}\n"
        );
        assert_eq!(
            ranged(source, "one", "two"),
            "fn  a( ): Void {\n    one();\n    two();\n  three( );\n}\n"
        );
    }

    #[test]
    fn a_range_that_cuts_a_construct_takes_the_whole_of_it() {
        let source = "fn a(): Void {\n  keep( );\n  if ready {\n  go( 1,\n 2 );\n  } else {\n  stop( );\n  }\n  keep( );\n}\n";
        let whole = "fn a(): Void {\n  keep( );\n    if ready {\n        go(1,\n            2);\n    } else {\n        stop();\n    }\n  keep( );\n}\n";
        for (from, to) in [("if", "ready"), ("} else", "else"), ("if", "stop")] {
            let result = ranged(source, from, to);
            assert_eq!(result, whole, "{from}");
        }
        // A statement inside the construct stays by itself.
        let inner = ranged(source, "stop", "stop");
        assert!(inner.contains("        stop();\n"), "{inner}");
        assert!(inner.contains("go( 1,"), "{inner}");
        // An argument line is part of its statement.
        let argument = ranged(source, " 2 )", "2");
        assert!(argument.contains("go(1,"), "{argument}");
        assert!(argument.contains("stop( );"), "{argument}");
    }

    #[test]
    fn a_range_takes_declarations_with_their_decorators_and_comments() {
        let source =
            "fn  a(): Void {}\n\nfn  b(  ): Void {\n// why\n      one( );\n}\n\nfn  c(): Void {}\n";
        assert_eq!(
            ranged(source, "// why", "why"),
            "fn  a(): Void {}\n\nfn  b(  ): Void {\n    // why\n    one();\n}\n\nfn  c(): Void {}\n"
        );
        assert_eq!(
            ranged(source, "fn  b", "fn  b"),
            "fn  a(): Void {}\n\nfn b(): Void {\n    // why\n    one();\n}\n\nfn  c(): Void {}\n"
        );
    }

    #[test]
    fn a_range_keeps_line_endings_and_leaves_invalid_sources_alone() {
        let source = "fn a(): Void {\r\n  one( );\r\n  two( );\r\n}\r\n";
        assert_eq!(
            ranged(source, "one", "one"),
            "fn a(): Void {\r\n    one();\r\n  two( );\r\n}\r\n"
        );
        assert!(format_range("broken.zrk", "fn a(: Void {\n  one( );\n}\n", 16..19).is_err());
        assert_eq!(
            format_range("empty.zrk", "fn a(): Void {}\n\n", 16..16),
            Ok(None)
        );
    }

    #[test]
    fn every_range_of_a_program_formats_to_the_same_program() {
        let source = "import { stdout } from std.io;\n\nfn main(): Void {\n  inmut  p = { a: 1,\n b: 2 };\n  inmut q = 1\n |> add( 2 );\n  match q {\n 3 => stdout.println( \"x\" ),\n _ => {\n  one( ); }\n  }\n  for (mut i = 0; i < 2; i++) { go(i); }\n  run((): Void => {\n   a( );\n  });\n}\n";
        let formatted = format("range.zrk", source).unwrap();
        let offsets = (0..source.len()).filter(|&offset| source.is_char_boundary(offset));
        for start in offsets {
            let Some(edit) = format_range("range.zrk", source, start..start).unwrap() else {
                continue;
            };
            let mut result = source.to_owned();
            result.replace_range(edit.range, &edit.text);
            assert_eq!(
                format("range.zrk", &result).unwrap_or_else(|error| panic!("{error}{result}")),
                formatted,
                "from offset {start}: {result}"
            );
        }
    }

    #[test]
    fn a_broken_pipeline_is_indented_under_its_statement() {
        let source = "fn main(): Void {\n    inmut x = items\n        |> map((v: Int32): Int32 => {\n            return v;\n        })\n        |> add(\n            2,\n        );\n    x |> (identity);\n}\n";
        assert_eq!(format("pipe.zrk", source).unwrap(), source);
        let ragged = source
            .replace("        |>", "|>")
            .replace("            return", "return")
            .replace("x |> (identity)", "x|>(identity)");
        assert_eq!(format("pipe.zrk", &ragged).unwrap(), source);
    }

    #[test]
    fn an_operator_or_a_comma_keeps_its_space_before_a_parenthesis() {
        let source = "fn main(): Void {\n    stdout.println(12 % (b - 1));\n    x = a + (b) - (a) * (b) / (a);\n    x += (b);\n    x -= -(b);\n    inmut c = -(a) + !(true) && !done && a == -1;\n    inmut e = a == (b) && (a < (b)) || (a >= (b));\n    inmut f = a > 0 ? (a) : (b);\n    inmut g = { x: (a), y: [(b), (a)] };\n    inmut i = a ?? (b);\n    inmut r = 0 .. (a);\n    inmut j = a * -b;\n    match a { 1 => (b), _ => (a) };\n    Parallel.each(shared, (value: Int32): Int32 => value);\n    inmut n = a & (b) | (a) ^ (b) << (1) >> (1) ** (2);\n    identity<Int32>(n);\n    return (a);\n}\n";
        assert_eq!(format("operators.zrk", source).unwrap(), source);
        let tight = source
            .replace("% (", "%(")
            .replace("+ (", "+(")
            .replace(", (", ",(")
            .replace("=> (", "=>(");
        assert_eq!(format("operators.zrk", &tight).unwrap(), source);
    }

    #[test]
    fn nested_generics_and_increments_stay_closed_up() {
        let source = "fn main(): Void {\n    inmut a: List<List<Int32>> = List();\n    inmut b: List<List<List<Int32>>> = List();\n    g<List<List<Int32>>>(x);\n    inmut c = <List<Int32>>y;\n    for (mut j = 0; j < 2; j++) { j--; ++j; --j; }\n}\n";
        assert_eq!(format("closers.zrk", source).unwrap(), source);
        let spaced = source.replace("Int32>", "Int32 >");
        assert_eq!(format("closers.zrk", &spaced).unwrap(), source);
    }

    #[test]
    fn a_comparison_is_spaced_and_not_taken_for_type_arguments() {
        let source = "fn main(): Void {\n    inmut a = c > (d);\n    inmut b = e > (f) || c < 1;\n    f(i < n, j > 0);\n    if c >= (d) && c <= (d) { stop(); }\n    inmut e = c >> (d);\n    inmut g = c < (d);\n}\n";
        assert_eq!(format("compare.zrk", source).unwrap(), source);
        let tight = source
            .replace("c > (d)", "c >(d)")
            .replace("e > (f)", "e >(f)");
        assert_eq!(format("compare.zrk", &tight).unwrap(), source);
    }

    #[test]
    fn many_comparisons_in_one_list_format_in_linear_time() {
        let time = |elements: usize| {
            let source = format!(
                "fn main(): Void {{\n    inmut x = [{}];\n}}\n",
                vec!["a < b"; elements].join(", ")
            );
            let start = std::time::Instant::now();
            format("long.zrk", &source).unwrap();
            start.elapsed()
        };
        // A scan per `<` that ran to the end of the file would take four
        // times as long for twice the elements, and seconds here.
        let (short, long) = (time(10_000), time(20_000));
        assert!(long < short * 3, "{short:?} then {long:?}");
    }

    #[test]
    fn a_keyword_naming_a_member_keeps_its_parentheses() {
        let source = "fn main(): Void {\n    a.type();\n    a.is(B);\n    a.extends(B);\n    a.implements(B);\n    a?.spawn();\n    a.with(1);\n    a.parallel(2);\n}\n";
        assert_eq!(format("members.zrk", source).unwrap(), source);
        let spaced = source.replace("type(", "type (").replace("is(", "is (");
        assert_eq!(format("members.zrk", &spaced).unwrap(), source);
    }

    #[test]
    fn type_alias_formatting_round_trips_generic_structural_algebra() {
        let source = "type Choice<T = String> = { inmut active: true, value?: T } | { active: false };\n\
                      type Tagged = Int32 & { status?: 1 | 2 };\n\
                      type Constant = 3;\n\
                      type Callable = Fn(Int32 | String) => Boolean;\n\
                      type Nary = A & B & C | D | E;\n\
                      type Grouped = (A | B) & (C | D);\n\
                      type Temporal = Date(2026, 12, 25) | Time(9, 30);\n\
                      type TemporalConstructors = Date(2026, 12, 25) | Time(9, 30) | DateTime(Date(2026, 12, 25), Time(9, 30));\n";
        let formatted = format("types.zrk", source).unwrap();
        let formatted_again = format("types.zrk", &formatted).unwrap();
        assert_eq!(formatted, formatted_again);
        assert!(formatted.contains(" | "), "{formatted}");
        assert!(formatted.contains(" & "), "{formatted}");
        assert!(formatted.contains("value?: T"), "{formatted}");
        assert!(formatted.contains("3"), "{formatted}");
        assert!(formatted.contains("A & B & C | D | E"), "{formatted}");
        assert!(formatted.contains("A | B"), "{formatted}");
        assert!(formatted.contains("C | D"), "{formatted}");
        assert!(
            formatted.contains("Date(2026, 12, 25) | Time(9, 30)"),
            "{formatted}"
        );

        fn parse_alias(text: &str, index: usize) -> zirk_ast::TypeAliasDecl {
            let source = SourceFile::new("types.zrk", text.to_owned());
            let mut sink = DiagnosticSink::new();
            let tokens = zirk_lexer::tokenize(&source, &mut sink);
            let program = zirk_parser::parse(&source, &tokens, &mut sink);
            assert!(!sink.has_errors(), "{}", render_diagnostics(&sink));
            program.type_aliases.into_iter().nth(index).unwrap()
        }

        let before = parse_alias(source, 0);
        let after = parse_alias(&formatted, 0);
        assert_eq!(before.type_params.len(), after.type_params.len());
        assert_eq!(
            before.type_params[0].name.name,
            after.type_params[0].name.name
        );
        assert_eq!(
            before.type_params[0].default.as_ref().unwrap().name,
            after.type_params[0].default.as_ref().unwrap().name
        );
        let (
            Some(zirk_ast::TypeExpr::Union {
                members: before_members,
                ..
            }),
            Some(zirk_ast::TypeExpr::Union {
                members: after_members,
                ..
            }),
        ) = (
            before.target.expression.as_deref(),
            after.target.expression.as_deref(),
        )
        else {
            panic!("the formatter must preserve the alias union expression");
        };
        assert_eq!(before_members.len(), after_members.len());
        for (before, after) in before_members.iter().zip(after_members) {
            let (
                zirk_ast::TypeExpr::Object {
                    properties: before, ..
                },
                zirk_ast::TypeExpr::Object {
                    properties: after, ..
                },
            ) = (before, after)
            else {
                panic!("the formatter must preserve both object alternatives");
            };
            assert_eq!(before.len(), after.len());
            for (before, after) in before.iter().zip(after) {
                assert_eq!(before.name.name, after.name.name);
                assert_eq!(before.optional, after.optional);
                assert_eq!(before.readonly, after.readonly);
                assert_eq!(before.ty.name, after.ty.name);
            }
        }
        let before_tagged = parse_alias(source, 1);
        let after_tagged = parse_alias(&formatted, 1);
        for alias in [&before_tagged, &after_tagged] {
            let Some(zirk_ast::TypeExpr::Intersection { members, .. }) =
                alias.target.expression.as_deref()
            else {
                panic!("the formatter must preserve the alias intersection expression");
            };
            assert_eq!(members.len(), 2);
            let zirk_ast::TypeExpr::Object { properties, .. } = &members[1] else {
                panic!("the formatter must preserve the structural member");
            };
            assert_eq!(properties.len(), 1);
            assert_eq!(properties[0].name.name, "status");
            assert!(properties[0].optional);
            let Some(zirk_ast::TypeExpr::Union { members, .. }) =
                properties[0].ty.expression.as_deref()
            else {
                panic!("the formatter must preserve the nested property union");
            };
            assert_eq!(members.len(), 2);
            assert!(members.iter().all(|member| matches!(
                member,
                zirk_ast::TypeExpr::Value {
                    value: zirk_ast::TypeValue::Int(_),
                    ..
                }
            )));
        }
        assert!(matches!(
            parse_alias(source, 2).target.value,
            Some(zirk_ast::TypeValue::Int(_))
        ));
        assert!(matches!(
            parse_alias(&formatted, 2).target.value,
            Some(zirk_ast::TypeValue::Int(_))
        ));
        assert!(parse_alias(source, 3).target.function.is_some());
        assert!(parse_alias(&formatted, 3).target.function.is_some());
    }

    #[test]
    fn group_is_flat_when_it_fits() {
        assert_eq!(
            Doc::group(vec![Doc::text("a"), Doc::softline(), Doc::text("b")]).render(),
            "a b"
        );
    }
    #[test]
    fn group_breaks_all_soft_lines() {
        let part = "x".repeat(LINE_WIDTH);
        assert!(
            Doc::group(vec![
                Doc::text(part),
                Doc::softline(),
                Doc::text("b"),
                Doc::softline(),
                Doc::text("c")
            ])
            .render()
            .contains("\n")
        );
    }

    #[test]
    fn literals_in_a_declaration_header_keep_their_text() {
        let source = "fn item(\n    @Path(\"id\", [\"min:1\"]) id: Int32,\n    @Note(\"two  spaces, and a ) paren\") b: String = \"x:  y,z\",\n    @Inject application: ApplicationVisits,\n): Void { }\n";
        assert_eq!(format("header.zrk", source).unwrap(), source);
    }

    #[test]
    fn a_header_counts_its_indentation_and_one_line_body() {
        let source = "class Socket {\n    private static join_group_native(\n        handle: UInt64,\n        group: String,\n    ): Result<Void, SocketError> { return Error(SocketError.PermissionDenied); }\n}\n";
        let expanded = "class Socket {\n    private static join_group_native(handle: UInt64, group: String): Result<Void, SocketError> {\n        return Error(SocketError.PermissionDenied);\n    }\n}\n";
        assert_eq!(format("body.zrk", source).unwrap(), expanded);
        assert_eq!(format("body.zrk", expanded).unwrap(), expanded);
        let long = "class Cause {\n    #override to_string(): String { return \"NetworkCause(category: {this.category_value}, os_code: {this.code})\"; }\n}\n";
        let formatted = format("long.zrk", long).unwrap();
        assert!(
            formatted.contains("String {\n        return \"NetworkCause"),
            "{formatted}"
        );
        assert_eq!(format("long.zrk", &formatted).unwrap(), formatted);
    }

    #[test]
    fn a_long_call_without_arguments_keeps_its_parentheses_together() {
        let source = "fn main(): Void {\n    return a_receiver_with_a_rather_long_name.and_another_long_name.a_method_that_takes_nothing_at_all_here();\n}\n";
        assert_eq!(format("empty.zrk", source).unwrap(), source);
    }

    #[test]
    fn a_spread_and_a_transfer_stay_against_their_operand() {
        let source = "fn all(...values: Int32): Void {\n    inmut q = [...values, ...values];\n    inmut { name, ...rest } = info;\n    inmut moved = transfer(file);\n    inmut decode: Fn(source: String)\n        => Int32;\n}\n";
        assert_eq!(format("spread.zrk", source).unwrap(), source);
    }

    #[test]
    fn a_method_named_spawn_keeps_its_parentheses() {
        let source = "class C {\n    spawn(): Void {\n        this.spawn();\n    }\n    static spawn(): Void { }\n}\n";
        assert_eq!(format("test.zrk", source).unwrap(), source);
    }

    #[test]
    fn removes_trailing_whitespace_collapses_blank_lines_and_normalizes_tabs() {
        let source = "fn main(): Void {\t}\t  \n\n\n";
        let formatted = format("test.zrk", source).unwrap();
        assert_eq!(formatted, "fn main(): Void { }\n\n");
        assert!(!formatted.lines().any(|line| line.ends_with(' ')));
    }

    #[test]
    fn preserves_the_form_that_forwards_every_argument() {
        let source = "fn dec Pass() { function(target) { match target.transform { Wrap(wrapper) => { match target.wrap { Around(next) => { return next(...); } _ => {} } } _ => {} } } }\n";
        let formatted = format("pass.zrk", source).unwrap();
        assert!(formatted.contains("return next(...);"), "{formatted}");
        assert_eq!(format("pass.zrk", &formatted).unwrap(), formatted);
    }

    #[test]
    fn preserves_constructor_sugar_without_synthesizing_members() {
        let source = "class User { construct(public name: String) { } }\nclass Marker { }\nfn main(): Void { }\n";
        let formatted = format("oop.zrk", source).unwrap();
        assert_eq!(formatted, source);
        assert!(formatted.contains("construct(public name: String)"));
        assert!(formatted.contains("class Marker { }"));
    }

    #[test]
    fn rejects_bidirectional_controls_and_keeps_their_escapes() {
        for source in [
            "// \u{202E}\nfn main(): Void { }\n",
            "// zirk-compiler: fmt off\n// \u{2066}\n",
        ] {
            let error = format("test.zrk", source).unwrap_err();
            assert!(error.contains("E0214"), "{error}");
        }
        let source = "fn main(): Void { mut s = \"\\u{202E} {1}\"; mut c = '\\u{41}'; }\n";
        let formatted = format("test.zrk", source).unwrap();
        assert!(formatted.contains(r#""\u{202E} {1}""#), "{formatted}");
        assert!(formatted.contains(r"'\u{41}'"), "{formatted}");
        assert_eq!(format("test.zrk", &formatted).unwrap(), formatted);
    }

    #[test]
    fn directives_preserve_disabled_bytes_and_warn_for_orphan_on() {
        let source = "// zirk-compiler: fmt off\nfn main(): Void {\t}\n// zirk-compiler: fmt on\n";
        let result = format_with_warnings("directives.zrk", source).unwrap();
        assert_eq!(result.source, source);
        assert!(result.warnings.is_empty());

        let orphan = format_with_warnings(
            "directives.zrk",
            "// zirk-compiler: fmt on\nfn main(): Void { }\n",
        )
        .unwrap();
        assert_eq!(orphan.warnings.len(), 1);
    }

    #[test]
    fn directives_resume_formatting_outside_the_disabled_region() {
        let source = "fn main(): Void {\n// zirk-compiler: fmt off\n\tmut   x=1;\n// zirk-compiler: fmt on\n}\t\n\n\n";
        let result = format_with_warnings("directives.zrk", source).unwrap();
        assert!(result.source.starts_with("fn main(): Void {\n"));
        assert!(result.source.contains("\tmut   x=1;\n"));
        assert!(!result.source.ends_with("\n\n\n"));
    }

    #[test]
    fn unclosed_and_nested_off_directives_are_verbatim_without_nesting() {
        let unclosed = "fn main(): Void {\n// zirk-compiler: fmt off\n\tmut x=1;\n}\n";
        assert_eq!(
            format_with_warnings("directives.zrk", unclosed)
                .unwrap()
                .source,
            unclosed
        );
        let nested = "fn main(): Void {\n// zirk-compiler: fmt off\n// zirk-compiler: fmt off\n\tmut x=1;\n// zirk-compiler: fmt on\n}\n";
        assert_eq!(
            format_with_warnings("directives.zrk", nested)
                .unwrap()
                .source,
            nested
        );
    }

    #[test]
    fn valid_cli_corpus_is_idempotent_and_reparseable() {
        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../zirk-cli/tests/corpus/valid");
        let mut entries = std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "zrk"))
            .collect::<Vec<_>>();
        entries.sort();
        for path in entries {
            let input = std::fs::read_to_string(&path).unwrap();
            let once = format(&path.display().to_string(), &input).unwrap();
            let twice = format(&path.display().to_string(), &once)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            assert_eq!(twice, once, "{}", path.display());
            assert_program_shape_is_stable(&path.display().to_string(), &input, &once);
        }
    }

    /// Every `.zrk` document the repository ships — the valid and invalid CLI
    /// corpus, the top-level examples, and the ````zirk` fences embedded in
    /// `docs/` — plus the curated playground sources in the companion site
    /// checkout. Parseable documents are formatted, re-formatted, and
    /// re-parsed; handbook fragments that only parse inside a synthetic
    /// `fn main` are verified under the same wrap the playground applies.
    /// Sources that cannot parse under either form are documentation
    /// fragments or pseudocode: they are reported, not formatted.
    #[test]
    fn corpus_docs_and_site_examples_are_idempotent_and_reparseable() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let mut documents = Vec::new();
        collect_zrk_files(&root.join("crates/zirk-cli/tests/corpus"), &mut documents);
        collect_zrk_files(&root.join("examples"), &mut documents);
        collect_markdown_fences(&root.join("docs"), &mut documents);
        collect_site_examples(&root, &mut documents);

        let mut verified = 0usize;
        let mut wrapped = 0usize;
        let mut fragments = Vec::new();
        let mut violations = Vec::new();
        for document in &documents {
            let name = &document.name;
            match check_document(name, &document.source) {
                DocumentCheck::Verified => verified += 1,
                DocumentCheck::Unparseable(error) => {
                    match wrap_top_level_statements(&document.source)
                        .map(|wrap| check_document(name, &wrap))
                    {
                        Some(DocumentCheck::Verified) => wrapped += 1,
                        Some(DocumentCheck::Violation(error)) => {
                            violations.push(format!("{name}: {error}"))
                        }
                        Some(DocumentCheck::Unparseable(_)) | None => {
                            // The first diagnostic line tells doc readers why a
                            // fence was skipped — pseudocode looks different
                            // from a snippet that simply stopped parsing.
                            let reason = error.lines().next().unwrap_or("does not parse");
                            fragments.push(format!("{name} — {reason}"));
                        }
                    }
                }
                DocumentCheck::Violation(error) => violations.push(format!("{name}: {error}")),
            }
        }
        eprintln!(
            "formatter harness: {verified} documents verified ({wrapped} via playground wrap),              {} fragments skipped",
            fragments.len()
        );
        for fragment in &fragments {
            eprintln!("  fragment: {fragment}");
        }
        assert!(verified > 0, "no documents were verified");
        assert!(violations.is_empty(), "{}", violations.join("\n"));
    }

    enum DocumentCheck {
        /// Formatted, re-formatted to identical bytes, and re-parsed to the
        /// same program shape.
        Verified,
        /// `format` reported diagnostics; the source may be a fragment.
        Unparseable(String),
        /// The source parses but the formatter broke idempotence or changed
        /// the program shape — a formatter bug, never skippable.
        Violation(String),
    }

    /// One document must format to a fixed point that re-parses into the
    /// same program shape.
    fn check_document(name: &str, input: &str) -> DocumentCheck {
        let once = match format(name, input) {
            Ok(once) => once,
            Err(error) => return DocumentCheck::Unparseable(error),
        };
        let twice = match format(name, &once) {
            Ok(twice) => twice,
            Err(error) => return DocumentCheck::Violation(format!("reformat failed: {error}")),
        };
        if twice != once {
            return DocumentCheck::Violation("not idempotent".to_owned());
        }
        match (program_shape(name, input), program_shape(name, &once)) {
            (Ok(before), Ok(after)) if before == after => DocumentCheck::Verified,
            (Ok(_), Ok(_)) => {
                DocumentCheck::Violation("formatted output changed the program shape".to_owned())
            }
            (_, Err(error)) => {
                DocumentCheck::Violation(format!("formatted output does not re-parse: {error}"))
            }
            (Err(_), _) => DocumentCheck::Unparseable("input does not parse".to_owned()),
        }
    }

    fn program_shape(name: &str, text: &str) -> Result<String, String> {
        let source = SourceFile::new(name.to_owned(), text.to_owned());
        let mut sink = DiagnosticSink::new();
        let tokens = zirk_lexer::tokenize(&source, &mut sink);
        let program = zirk_parser::parse(&source, &tokens, &mut sink);
        if sink.has_errors() {
            return Err(render_diagnostics(&sink));
        }
        let rendered = format!("{program:?}");
        let mut output = String::with_capacity(rendered.len());
        let mut remaining = rendered.as_str();
        while let Some(start) = remaining.find("Span {") {
            output.push_str(&remaining[..start]);
            let span = &remaining[start..];
            let end = span.find('}').expect("debug span closes");
            remaining = &span[end + 1..];
        }
        output.push_str(remaining);
        Ok(output)
    }

    struct Document {
        name: String,
        source: String,
    }

    fn collect_zrk_files(dir: &std::path::Path, documents: &mut Vec<Document>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries = entries
            .flatten()
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                collect_zrk_files(&path, documents);
            } else if path.extension().is_some_and(|extension| extension == "zrk") {
                let Ok(source) = std::fs::read_to_string(&path) else {
                    continue;
                };
                documents.push(Document {
                    name: path.display().to_string(),
                    source,
                });
            }
        }
    }

    fn collect_markdown_fences(dir: &std::path::Path, documents: &mut Vec<Document>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries = entries
            .flatten()
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                collect_markdown_fences(&path, documents);
                continue;
            }
            if path.extension().is_none_or(|extension| extension != "md") {
                continue;
            }
            let Ok(markdown) = std::fs::read_to_string(&path) else {
                continue;
            };
            for (line, fence) in zirk_fences(&markdown) {
                documents.push(Document {
                    name: format!("{}:{line}", path.display()),
                    source: fence,
                });
            }
        }
    }

    /// The companion site checkout contributes its curated playground
    /// sources. When the checkout is absent the harness still covers the
    /// handbook fences those examples cite as their `sourcePath`.
    fn collect_site_examples(root: &std::path::Path, documents: &mut Vec<Document>) {
        let site = std::env::var("ZIRK_LANG_SITE_PATH")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| root.join("../zirk-lang-site"));
        let Ok(generator) = std::fs::read_to_string(site.join("tools/playground/generate.ts"))
        else {
            return;
        };
        let mut rest = generator.as_str();
        let mut index = 0usize;
        while let Some(marker) = rest.find("source:") {
            let after_marker = rest[marker + "source:".len()..].trim_start();
            let Some((literal, consumed)) = read_ts_string_literal(after_marker) else {
                rest = &rest[marker + "source:".len()..];
                continue;
            };
            index += 1;
            documents.push(Document {
                name: format!("zirk-lang-site playground example #{index}"),
                source: literal,
            });
            rest = &after_marker[consumed..];
        }
    }

    /// Reads one `'...'` or `` `...` `` TypeScript literal at the start of
    /// `text`, returning the unescaped contents and the number of bytes the
    /// literal occupied. `String.raw` templates and concatenations are not
    /// `source:` shapes, so they are left out.
    fn read_ts_string_literal(text: &str) -> Option<(String, usize)> {
        let quote = *text.as_bytes().first()?;
        if quote != b'\'' && quote != b'`' {
            return None;
        }
        let mut output = String::new();
        let mut escaped = false;
        for (offset, character) in text[1..].char_indices() {
            if escaped {
                output.push(match character {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    other => other,
                });
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == quote as char {
                return Some((output, offset + 2));
            } else {
                output.push(character);
            }
        }
        None
    }

    /// ` ```zirk ` fenced blocks, returned as (line of the opening fence,
    /// code). Four-backtick outer blocks are not used in this repository's
    /// docs, so a bare ` ``` ` always closes.
    fn zirk_fences(markdown: &str) -> Vec<(usize, String)> {
        let mut fences = Vec::new();
        let mut open = None;
        let mut buffer = String::new();
        for (index, line) in markdown.lines().enumerate() {
            let trimmed = line.trim();
            match &mut open {
                None if trimmed.starts_with("```zirk") => {
                    open = Some(index + 1);
                    buffer.clear();
                }
                Some(start) if trimmed == "```" => {
                    fences.push((*start, std::mem::take(&mut buffer)));
                    open = None;
                }
                Some(_) => {
                    buffer.push_str(line);
                    buffer.push('\n');
                }
                None => {}
            }
        }
        fences
    }

    /// Mirror of the playground's `wrapTopLevelStatements`: declarations and
    /// imports stay at the top level; bare statements move into a synthetic
    /// `fn main` appended after them. Returns `None` when the source already
    /// declares `fn main` or holds no statements to wrap.
    fn wrap_top_level_statements(source: &str) -> Option<String> {
        if source.contains("fn main") || source.trim().is_empty() {
            return None;
        }
        fn starts_declaration(line: &str) -> bool {
            let head = line.split_whitespace().next().unwrap_or("");
            matches!(
                head,
                "import"
                    | "use"
                    | "class"
                    | "enum"
                    | "interface"
                    | "trait"
                    | "record"
                    | "contract"
                    | "type"
                    | "extern"
                    | "share"
                    | "fn"
            ) || line.starts_with('#')
                || line.starts_with('@')
        }
        let mut declarations = Vec::new();
        let mut statements = Vec::new();
        let mut in_declaration = false;
        for line in source.lines() {
            if starts_declaration(line) {
                in_declaration = true;
                declarations.push(line.to_owned());
                continue;
            }
            if in_declaration
                && (line.trim().is_empty()
                    || line.starts_with([' ', '\t'])
                    || line.starts_with('}'))
            {
                declarations.push(line.to_owned());
                continue;
            }
            in_declaration = false;
            statements.push(if line.trim().is_empty() {
                String::new()
            } else {
                format!("{}{line}", " ".repeat(INDENT_WIDTH))
            });
        }
        if statements.iter().all(|line| line.trim().is_empty()) {
            return None;
        }
        let mut wrapped = declarations.join("\n");
        if !wrapped.is_empty() {
            wrapped.push('\n');
        }
        wrapped.push_str("fn main(): Void {\n");
        wrapped.push_str(&statements.join("\n"));
        wrapped.push_str("\n}\n");
        Some(wrapped)
    }

    fn assert_program_shape_is_stable(name: &str, input: &str, formatted: &str) {
        assert_eq!(
            program_shape(name, input).unwrap_or_else(|error| panic!("{name}: {error}")),
            program_shape(name, formatted).unwrap_or_else(|error| panic!("{name}: {error}")),
            "{name}"
        );
    }

    #[test]
    fn breaking_a_long_call_keeps_every_token() {
        let long = "a_rather_long_name_that_fills_the_line_up_to_its_very_limit";
        for call in [
            format!("check({long}, (a.position((n: Int32): Boolean => n == 8) ?? (99)) == (2));"),
            format!("check(({long}), ((1 + 2) * (3 + 4)), (5), {long});"),
            format!("Parser.parse<Map<String, Int32>>({long}, {long});"),
            format!("(pick({long}))({long}, ({long}));"),
            format!("check({long}, // why\n        {long}, {long}, {long});"),
        ] {
            let source = format!("fn main(): Void {{\n    {call}\n}}\n");
            let once = format("call.zrk", &source).expect(&call);
            assert!(same_tokens(&source, &once), "{once}");
            assert_eq!(format("call.zrk", &once).unwrap(), once);
        }
    }

    #[test]
    fn function_signatures_stay_flat_or_break_all_parameters() {
        assert_eq!(
            format("f.zrk", "fn f(a: Int32, b: String): Void { }\n").unwrap(),
            "fn f(a: Int32, b: String): Void { }\n"
        );
        let params = (0..12)
            .map(|index| format!("parameter{index}: VeryLongTypeName"))
            .collect::<Vec<_>>()
            .join(", ");
        let formatted = format("f.zrk", &format!("fn f({params}): Void {{ }}\n")).unwrap();
        assert!(formatted.contains("\n    parameter0: VeryLongTypeName,"));
        assert!(formatted.contains("\n) : Void") || formatted.contains("\n): Void"));
    }

    #[test]
    fn declaration_header_replacements_preserve_function_syntax() {
        let source = "share unsafe fn identity<T>(value: T): T throws Error { return value; }\n";
        assert_eq!(format("f.zrk", source).unwrap(), source);
    }

    #[test]
    fn class_members_and_declaration_headers_are_canonicalized() {
        let source = "class User implements One,Two {\nprivate   inmut age : Int32 =  42;\nconstruct( public name :String) { }\ngreet( value :Int32): String { return \"ok\"; }\n}\n";
        let formatted = format("class.zrk", source).unwrap();
        assert!(formatted.contains("class User implements One, Two {"));
        assert!(formatted.contains("private inmut age: Int32 = 42;"));
        assert!(formatted.contains("construct(public name: String) { }"));
        assert!(formatted.contains("greet(value: Int32): String { return \"ok\"; }"));
        assert_eq!(format("class.zrk", &formatted).unwrap(), formatted);
    }

    #[test]
    fn contract_headers_ignore_delimiters_inside_literal_types() {
        let source = r#"contract Watched<T> {
    on<K from String & keyof T>(
        event: "{K}Ch;ang@d",
    ): Void;
    next(event: "a(;b"): Void;
}
"#;
        let formatted = format("contract.zrk", source).unwrap();
        assert!(same_tokens(source, &formatted));
        assert_eq!(format("contract.zrk", &formatted).unwrap(), formatted);
    }

    #[test]
    fn enum_and_contract_members_keep_their_declared_shapes() {
        let source = "share enum Outcome { Ok( value : String),Fail }\ncontract Display { show( prefix :String): String; }\n";
        let formatted = format("members.zrk", source).unwrap();
        assert!(
            formatted.contains("share enum Outcome { Ok(value: String), Fail }"),
            "{formatted}"
        );
        assert!(
            formatted.contains("contract Display { show(prefix: String): String; }"),
            "{formatted}"
        );
        assert_eq!(format("members.zrk", &formatted).unwrap(), formatted);
    }

    #[test]
    fn comments_follow_constructs_and_keep_trailing_spacing() {
        let source = "fn main(): Void {\n  // leading\n    mut x: Int32 = 1;    // trailing\n}\nfn empty(): Void {\n// empty block comment\n}\n";
        let formatted = format("comments.zrk", source).unwrap();
        assert!(formatted.contains("    // leading\n    mut x: Int32 = 1; // trailing"));
        assert!(formatted.contains("fn empty(): Void {\n    // empty block comment\n}"));
    }

    #[test]
    fn comments_in_lists_and_at_eof_are_preserved() {
        let source = "fn main(): Void {\n    stdout.println(\n// list interior\n        1\n    );\n}\n  // file trailing\n";
        let formatted = format("comments.zrk", source).unwrap();
        assert!(
            formatted.contains("stdout.println(\n        // list interior\n        1"),
            "{formatted}"
        );
        assert!(formatted.ends_with("// file trailing\n"));
        assert_eq!(format("comments.zrk", &formatted).unwrap(), formatted);
    }

    #[test]
    fn nested_control_flow_blocks_use_four_space_indentation() {
        let source =
            "fn main(): Void {\nif true {\nmut x: Int32 = 0;\nwhile x < 2 {\nx = x + 1;\n}\n}\n}\n";
        let formatted = format("blocks.zrk", source).unwrap();
        assert_eq!(
            formatted,
            "fn main(): Void {\n    if true {\n        mut x: Int32 = 0;\n        while x < 2 {\n            x = x + 1;\n        }\n    }\n}\n"
        );
        assert_eq!(format("blocks.zrk", &formatted).unwrap(), formatted);
    }

    #[test]
    fn long_calls_break_every_argument_while_short_calls_stay_inline() {
        let arguments = (0..8)
            .map(|index| format!("namedArgument{index}: \"a sufficiently long value\""))
            .collect::<Vec<_>>()
            .join(", ");
        let source = format!(
            "fn main(): Void {{\n    very_long_function_name({arguments});\n    short_call(1, 2);\n}}\n"
        );
        let formatted = format("calls.zrk", &source).unwrap();
        assert!(formatted.contains("very_long_function_name(\n        namedArgument0:"));
        assert!(
            formatted.contains("        namedArgument7: \"a sufficiently long value\",\n    );")
        );
        assert!(formatted.contains("short_call(1, 2);"));
        assert_eq!(format("calls.zrk", &formatted).unwrap(), formatted);
    }

    #[test]
    fn expressions_and_long_collections_use_canonical_spacing_and_breaking() {
        let values = (0..12)
            .map(|index| format!("veryLongCollectionValue{index}"))
            .collect::<Vec<_>>()
            .join(",");
        let source = format!(
            "fn main(): Void {{\nmut answer: Int32=-value+other*2;\nmut mapper=(a: Int32,b: Int32): Int32=>a+b;\nmut message=\"value {{answer}}\";\nmut values=[{values}];\n}}\n"
        );
        let formatted = format("expressions.zrk", &source).unwrap();
        assert!(
            formatted.contains("mut answer: Int32 = -value + other * 2;"),
            "{formatted}"
        );
        assert!(formatted.contains("(a: Int32, b: Int32): Int32 => a + b"));
        assert!(formatted.contains("mut message = \"value {answer}\";"));
        assert!(
            formatted.contains("mut values = [\n        veryLongCollectionValue0,"),
            "{formatted}"
        );
        assert!(formatted.contains("        veryLongCollectionValue11,\n    ];"));
        assert_eq!(format("expressions.zrk", &formatted).unwrap(), formatted);
    }

    #[test]
    fn decorators_go_above_what_they_decorate_except_for_parameters() {
        for (source, expected) in [
            (
                "@A(1) @B share class C {\n    @D mut x: Int32;\n    // why\n    @E(\"/:id\") @F read(@P(\"id\") id: Int32, @Q q: String): Void {}\n    construct(@P id: Int32) {}\n}\n",
                "@A(1)\n@B\nshare class C {\n    @D\n    mut x: Int32;\n    // why\n    @E(\"/:id\")\n    @F\n    read(@P(\"id\") id: Int32, @Q q: String): Void { }\n    construct(@P id: Int32) { }\n}\n",
            ),
            (
                "fn dec G( ...g:Class<Guard> ) implements  Family { method(target) {} }\nclass C { @G( Login,Admin ) read(): Void {} }\n",
                "fn dec G(...g: Class<Guard>) implements Family { method(target) { } }\nclass C {\n    @G(Login, Admin)\n    read(): Void { }\n}\n",
            ),
            (
                "@A fn f(@P x: Int32): Void {}\n",
                "@A\nfn f(@P x: Int32): Void { }\n",
            ),
            (
                "class C { @A x: Int32; y: Int32; @B read(): Void {} }\n",
                "class C {\n    @A\n    x: Int32;\n    y: Int32;\n    @B\n    read(): Void { }\n}\n",
            ),
            (
                "class C {\n    #override @A read(): Void {}\n    @A #override write(): Void {}\n}\n",
                "class C {\n    #override\n    @A\n    read(): Void { }\n    @A\n    #override write(): Void { }\n}\n",
            ),
            (
                "@A // first\n@B class C {\n    @D // why\n    read(): Void {}\n}\n",
                "@A // first\n@B\nclass C {\n    @D // why\n    read(): Void { }\n}\n",
            ),
        ] {
            let formatted = format("placed.zrk", source).unwrap();
            assert_eq!(formatted, expected);
            assert_eq!(format("placed.zrk", &formatted).unwrap(), formatted);
        }
    }

    #[test]
    fn a_decorated_method_breaks_its_parameters_only_for_its_own_width() {
        let source = std::format!(
            "class C {{\n    @Route(\"{}\") read(first: Int32, second: Int32): Void {{}}\n}}\n",
            "a".repeat(70)
        );
        let formatted = super::format("wide.zrk", &source).unwrap();
        assert!(
            formatted.contains("\n    read(first: Int32, second: Int32): Void { }\n"),
            "{formatted}"
        );
    }

    #[test]
    fn decorators_in_a_disabled_region_stay_where_they_are() {
        let source = "// zirk-compiler: fmt off\n@A fn f(): Void {}\n// zirk-compiler: fmt on\n@B fn g(): Void {}\n";
        assert_eq!(
            format("off.zrk", source).unwrap(),
            "// zirk-compiler: fmt off\n@A fn f(): Void {}\n// zirk-compiler: fmt on\n@B\nfn g(): Void {}\n"
        );
    }

    #[test]
    fn a_range_moves_the_decorators_of_its_declaration() {
        let source = "class C {\n    @A read(): Void {}\n    @B write(): Void {}\n}\n";
        assert_eq!(
            ranged(source, "write", "write"),
            "class C {\n    @A read(): Void {}\n    @B\n    write(): Void { }\n}\n"
        );
    }

    #[test]
    fn decorator_declarations_and_applications_round_trip_without_reordering() {
        let source = "fn dec Observe(label: String)\n\
            requires decorators [Route]\n\
            implements RouteDecorator, InputDecorator\n\
            before decorators [Cache]\n\
            after decorators [Audit] {\n\
                class(target) {}\n\
                attribute(target) {}\n\
                function(target) {\n\
                    match target.transform {\n\
                        Inspect(context) => {},\n\
                        Augment(builder) => {},\n\
                        Wrap(wrapper) => {\n\
                            match target.wrap {\n\
                                Before() => {},\n\
                                After(result, _) => {},\n\
                                Catch(error) => {},\n\
                                Around(next) => {}\n\
                            }\n\
                        }\n\
                    }\n\
                }\n\
                method(target) {}\n\
                parameter(target) {}\n\
            }\n\
            repeatable fn dec Middleware(name: String) { function(target) {} }\n\
            @First(1) @Second\n\
            class User {\n\
                @Audit mut name: String;\n\
                @Audit read(@Parameter index: Int32): Void {}\n\
                construct(@Parameter id: Int32) {}\n\
            }\n\
            @First(1) @Second\n\
            fn run(@Parameter value: Int32): Void {}\n";
        let formatted = format("decorators.zrk", source).unwrap();
        assert!(
            formatted.contains("@First(1)\n@Second\nfn run(@Parameter value: Int32): Void"),
            "{formatted}"
        );
        assert!(
            formatted.contains("fn dec Observe(label: String)"),
            "{formatted}"
        );
        assert!(
            formatted.contains("before decorators [Cache]"),
            "{formatted}"
        );
        assert_eq!(format("decorators.zrk", &formatted).unwrap(), formatted);

        let parsed_source = SourceFile::new("decorators.zrk", formatted.clone());
        let mut sink = DiagnosticSink::new();
        let tokens = zirk_lexer::tokenize(&parsed_source, &mut sink);
        let parsed = zirk_parser::parse(&parsed_source, &tokens, &mut sink);
        assert!(!sink.has_errors(), "{}", render_diagnostics(&sink));
        assert_eq!(
            parsed.decorator_declarations[0]
                .targets
                .iter()
                .map(|target| target.kind)
                .collect::<Vec<_>>(),
            [
                zirk_ast::DecoratorTargetKind::Class,
                zirk_ast::DecoratorTargetKind::Attribute,
                zirk_ast::DecoratorTargetKind::Function,
                zirk_ast::DecoratorTargetKind::Method,
                zirk_ast::DecoratorTargetKind::Parameter,
            ]
        );
        assert_eq!(parsed.decorator_declarations[0].dependencies.len(), 3);
        assert_eq!(parsed.decorator_declarations[0].families.len(), 2);
        assert!(parsed.decorator_declarations[1].repeatable);
        let function_target = &parsed.decorator_declarations[0].targets[2];
        let Stmt::Expr(statement) = &function_target.body.statements[0] else {
            panic!("phase match is preserved by formatting");
        };
        let Expr::Match(transform) = &statement.expr else {
            panic!("transform phase is preserved by formatting");
        };
        assert!(matches!(
            &transform.arms[0].pattern,
            zirk_ast::Pattern::Variant(pattern)
                if pattern.enum_name.name == "DecoratorTransform"
                    && pattern.variant.name == "Inspect"
        ));
        assert_eq!(
            parsed.functions[0]
                .decorators
                .iter()
                .map(|application| application.name.name.as_str())
                .collect::<Vec<_>>(),
            ["First", "Second"]
        );
        assert_eq!(
            parsed.functions[0].params[0].decorators[0].name.name,
            "Parameter"
        );
        let class = &parsed.classes[0];
        assert_eq!(
            class
                .decorators
                .iter()
                .map(|application| application.name.name.as_str())
                .collect::<Vec<_>>(),
            ["First", "Second"]
        );
        assert_eq!(class.fields[0].decorators[0].name.name, "Audit");
        assert_eq!(class.methods[0].decorators[0].name.name, "Audit");
        assert_eq!(
            class.methods[0].params[0].decorators[0].name.name,
            "Parameter"
        );
        assert_eq!(
            class.constructors[0].params[0].decorators[0].name.name,
            "Parameter"
        );
    }
}
