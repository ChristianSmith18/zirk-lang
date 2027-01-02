//! `code { .. $(value) .. }`: code that a decorator writes.
//!
//! The block is not parsed here, because what it means depends on the values
//! put in it. It becomes an ordinary call to `Code` of `std.decorators` that
//! has its text, and the program is checked with the code once it is complete.

use zirk_ast::{Arg, CallExpr, Expr, FieldAccess, FieldExpr, Ident, IntLit, StrLit, TypeRef};
use zirk_diagnostics::{DiagnosticSink, SourceFile, Span};
use zirk_lexer::{StrPart, Token, TokenKind, tokenize_fragment};

use super::{Parser, Renames, rename_identifiers};
use crate::{OF_CODE_BLOCKS, WRITTEN_CODE, WRITTEN_DOLLAR, WRITTEN_FILE, codes};

impl Parser<'_> {
    /// Whether a `code { .. }` starts here. `code` is an ordinary name in any
    /// other place.
    pub(super) fn code_block_ahead(&self) -> bool {
        self.block_follows == 0
            && self.is_contextual_word("code")
            && matches!(self.peek_at(1), TokenKind::LBrace)
    }

    #[inline(never)] // Its variables would make every nested expression take more stack.
    pub(super) fn parse_code_block(&mut self) -> Option<Expr> {
        let word = self.peek_span();
        self.pos += 1;
        let open = self.peek_span();
        self.pos += 1;
        let mut texts = Vec::new();
        let mut values = Vec::new();
        let mut text_start = self.pos;
        let mut depth = 1usize;
        loop {
            match self.peek() {
                TokenKind::Eof => {
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        open,
                        "this `code` block is not closed",
                        "the file ends before its `}`",
                        Some("close every `{` that the block opens".into()),
                    );
                    return None;
                }
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                TokenKind::Dollar => {
                    texts.push(self.written_text(text_start, self.pos));
                    let dollar = self.peek_span();
                    self.pos += 2;
                    let value = self.parse_expr()?;
                    let close = self.peek_span();
                    self.expect(&TokenKind::RParen, "to close `$(`");
                    values.push(static_call(
                        "of",
                        dollar,
                        Span::in_file(dollar.file, dollar.start, dollar.end + 1),
                        vec![value],
                        dollar.to(close),
                    ));
                    text_start = self.pos;
                    continue;
                }
                _ => {}
            }
            self.pos += 1;
        }
        texts.push(self.written_text(text_start, self.pos));
        let close = self.peek_span();
        self.pos += 1;
        self.code_blocks.push(word);

        // Each part has a place of its own, which is what later phases know an
        // expression by.
        let within = |from: u32, end: u32| Span::in_file(word.file, word.start + from, end);
        let texts = texts
            .into_iter()
            .map(|(value, span)| Expr::Str(StrLit { value, span }))
            .collect();
        let file = Expr::Int(IntLit {
            value: WRITTEN_FILE,
            span: within(3, word.end),
        });
        Some(static_call(
            WRITTEN_CODE,
            word,
            within(0, open.end),
            vec![
                file,
                list("String", texts, within(1, word.end), within(1, close.end)),
                list("Code", values, within(2, word.end), within(2, close.end)),
            ],
            word.to(close),
        ))
    }

    /// Reports the names that only the compiler can write. With them, a program
    /// could pass its code for the one of another file.
    pub(super) fn refuse_names_of_code_blocks(&mut self) {
        let own =
            (self.source.identity()).is_some_and(|identity| identity.package == "std.decorators");
        if own {
            return;
        }
        let wrong = (self.tokens.iter())
            .filter(|token| {
                match &token.kind {
                TokenKind::Identifier(name) => name.contains(OF_CODE_BLOCKS),
                TokenKind::InterpolatedStr(parts) => parts.iter().any(|part| {
                    matches!(part, StrPart::Expr { text, .. } if text.contains(OF_CODE_BLOCKS))
                }),
                _ => false,
            }
            })
            .map(|token| token.span)
            .collect::<Vec<_>>();
        for span in wrong {
            self.error(
                codes::UNEXPECTED_TOKEN,
                span,
                "this name is reserved for the compiler",
                "the names with `__zirk_code_` are the ones that `code` blocks use inside",
                Some("use another name".into()),
            );
        }
    }

    /// The source of the tokens from `start` to `end`, with the names that
    /// this file reads as others.
    fn written_text(&self, start: usize, end: usize) -> (String, Span) {
        let Some(first) = self.tokens[start..end].first() else {
            return (
                String::new(),
                Span::empty_in(self.peek_span().file, self.tokens[start].span.start),
            );
        };
        let span = first.span.to(self.tokens[end - 1].span);
        (
            rewritten(
                self.source.text(),
                &self.tokens[start..end],
                span,
                self.renames,
            ),
            span,
        )
    }
}

/// The text of `span` with each of its tokens as it is read.
fn rewritten(text: &str, tokens: &[Token], span: Span, renames: Option<&Renames>) -> String {
    let mut written = String::new();
    let mut from = span.start as usize;
    let renames = renames.filter(|renames| !renames.is_empty());
    for token in tokens {
        let (start, end) = (token.span.start as usize, token.span.end as usize);
        match &token.kind {
            TokenKind::Identifier(name) if name.contains('$') => {
                written.push_str(&text[from..start]);
                written.push_str(&name.replace('$', WRITTEN_DOLLAR));
                from = end;
            }
            TokenKind::InterpolatedStr(parts) if renames.is_some() => {
                for part in parts {
                    let StrPart::Expr { text: inner, span } = part else {
                        continue;
                    };
                    let source = SourceFile::new("<interpolation>", inner.clone());
                    let mut tokens = tokenize_fragment(&source, &mut DiagnosticSink::new());
                    rename_identifiers(&mut tokens, renames.expect("checked above"));
                    let whole = Span::in_file(span.file, 0, inner.len() as u32);
                    written.push_str(&text[from..span.start as usize]);
                    written.push_str(&rewritten(inner, &tokens, whole, renames));
                    from = span.end as usize;
                }
            }
            _ => {}
        }
    }
    written.push_str(&text[from..span.end as usize]);
    written
}

/// `Code.method(arguments)`.
fn static_call(method: &str, class: Span, callee: Span, arguments: Vec<Expr>, span: Span) -> Expr {
    Expr::Call(CallExpr {
        callee: Box::new(Expr::Field(FieldExpr {
            object: Box::new(Expr::Path(Ident::new("Code", class))),
            name: Ident::new(method, class),
            safe: false,
            access: FieldAccess::Dot,
            span: callee,
        })),
        type_args: Vec::new(),
        args: arguments.into_iter().map(Arg::positional).collect(),
        span,
    })
}

/// `List<element>(values)`.
fn list(element: &str, values: Vec<Expr>, name: Span, span: Span) -> Expr {
    Expr::Call(CallExpr {
        callee: Box::new(Expr::Path(Ident::new("List", name))),
        type_args: vec![TypeRef::new(element, name)],
        args: values.into_iter().map(Arg::positional).collect(),
        span,
    })
}
