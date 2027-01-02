//! Recursive-descent parser with precedence climbing.
//!
//! Precedence is implemented with a loop over levels rather than one function
//! per level: the `precedence()` table is the readable definition of what
//! `ZIRK_LANGUAGE_SPEC.md` section 4 fixes, and adding an operator means adding
//! a row rather than a function.

use std::collections::{HashMap, HashSet};

mod code_block;

use crate::codes;
use zirk_ast::*;
use zirk_diagnostics::{Code, Diagnostic, DiagnosticSink, SourceFile, Span};
use zirk_lexer::{DurationUnit, Keyword, StrPart, Token, TokenKind, tokenize_fragment};

/// Parses a sequence of tokens into a program.
///
/// Returns the tree even when there are errors: the caller decides whether to
/// continue by consulting `sink.has_errors()`.
pub fn parse(source: &SourceFile, tokens: &[Token], sink: &mut DiagnosticSink) -> Program {
    // `inner` is contextual: it is a modifier only in `inner class`, and an
    // ordinary identifier everywhere else — `o.inner` must keep working.
    parse_renaming(source, tokens, sink, &Renames::new())
}

/// Parses like [`parse`], reading every identifier that names a key of
/// `renames` as its replacement, including inside string interpolations.
///
/// The loader uses it to keep a library's declarations apart from a program's
/// declarations of the same name. Member names (after `.`) are never renamed.
pub fn parse_renaming(
    source: &SourceFile,
    tokens: &[Token],
    sink: &mut DiagnosticSink,
    renames: &Renames,
) -> Program {
    let mut tokens = tokens.to_vec();
    rename_identifiers(&mut tokens, renames);
    for i in 0..tokens.len() {
        if tokens[i].kind == TokenKind::Keyword(Keyword::Inner)
            && tokens
                .get(i + 1)
                .is_none_or(|t| t.kind != TokenKind::Keyword(Keyword::Class))
        {
            tokens[i].kind = TokenKind::Identifier("inner".to_string());
        }
    }
    let mut parser = Parser::new(source, &tokens, sink);
    parser.renames = Some(renames);
    parser.refuse_names_of_code_blocks();
    parser.parse_program()
}

/// The replacement for each renamed identifier.
pub type Renames = HashMap<String, String>;

fn rename_identifiers(tokens: &mut [Token], renames: &Renames) {
    let mut member = false;
    for token in tokens {
        if !member
            && let TokenKind::Identifier(name) = &token.kind
            && let Some(to) = renames.get(name)
        {
            token.kind = TokenKind::Identifier(to.clone());
        }
        member = matches!(token.kind, TokenKind::Dot | TokenKind::QuestionDot);
    }
}

/// How deeply expressions and blocks may nest.
///
/// The parser is recursive descent, so nesting costs stack, and running out of
/// it aborts the process with no diagnostic at all — the worst possible way to
/// fail. The limit turns that into an error that says what happened.
///
/// The number is set by the smallest stack the parser can be called on, not by
/// the language. The expanded type-reference representation increases the size of
/// parser frames; 96 levels overflowed the standard 2 MB test-thread stack
/// before the guard could unwind. 48 leaves room for the diagnostic and
/// recovery frames while remaining well above ordinary source nesting.
///
/// Raising it means giving the compiler a stack of its own to run on, the way
/// `rustc` spawns a thread for the job. That belongs with the compilation
/// driver, not here.
const MAX_NESTING: u32 = 48;

/// What a file calls `std.data::transform`, whose functions read the class they
/// name: `transform.from_json<User>(text)` is `User.__from_json(text)`.
#[derive(Debug, Clone, Default)]
struct Readers {
    modules: Vec<String>,
    functions: Vec<(String, &'static str)>,
}

const READERS: [(&str, &str); 3] = [
    ("from_json", "__from_json"),
    ("list_from_json", "__list_from_json"),
    ("from_object", "__from_object"),
];

impl Readers {
    fn named(name: &str) -> Option<&'static str> {
        READERS
            .iter()
            .find(|(reader, _)| *reader == name)
            .map(|(_, method)| *method)
    }

    fn add(&mut self, import: &ImportDecl) {
        let ImportSource::Package { path, .. } = &import.source else {
            return;
        };
        for name in &import.names {
            let declared = zirk_ast::declared_name(&name.name.name);
            let bound = name.bound_name().name.clone();
            match path.as_str() {
                "std.data" if declared == "transform" => self.modules.push(bound),
                "std.data::transform" => {
                    if let Some(method) = Self::named(declared) {
                        self.functions.push((bound, method));
                    }
                }
                _ => {}
            }
        }
    }

    /// The function of the class that a call reads with, and the class.
    fn of(&self, callee: &Expr, type_args: &[TypeRef]) -> Option<(Expr, Ident)> {
        let (method, at) = match callee {
            Expr::Path(name) => {
                let function = self.functions.iter().find(|(bound, _)| *bound == name.name);
                (function?.1, name.span)
            }
            Expr::Field(field) => match field.object.as_ref() {
                Expr::Path(module) if self.modules.contains(&module.name) => {
                    (Self::named(&field.name.name)?, field.name.span)
                }
                _ => return None,
            },
            _ => return None,
        };
        let [class] = type_args else {
            return None;
        };
        if class.nullable || !class.arguments.is_empty() || !class.union_with.is_empty() {
            return None;
        }
        let class = Ident::new(class.name.clone(), class.span);
        let reader = Expr::Field(FieldExpr {
            span: callee.span(),
            object: Box::new(Expr::Path(class.clone())),
            name: Ident::new(method, at),
            safe: false,
            access: FieldAccess::Dot,
        });
        Some((reader, class))
    }
}

struct Parser<'a> {
    source: &'a SourceFile,
    tokens: &'a [Token],
    sink: &'a mut DiagnosticSink,
    pos: usize,
    renames: Option<&'a Renames>,
    decorator_syntax_spans: Vec<Span>,
    json_requests: Vec<Ident>,
    named_calls: Vec<Ident>,
    /// Where the word of each `code` block is.
    code_blocks: Vec<Span>,
    /// The names that this file gives to `std.data::transform` and to the
    /// functions of it that read a class.
    readers: Readers,
    /// How many expressions and blocks enclose the one being parsed.
    depth: u32,
    /// What is left of a `>>`, `>>=` or `>=` token after [`Self::eat_gt`] has
    /// taken its first `>` to close one level of `Box<Box<T>>`.
    ///
    /// The lexer emits those as one token (`token.rs` explains why), so
    /// closing nested generics means handing back the rest without moving
    /// `pos`, which still points at the original token until this is spent.
    pending_gt: Option<TokenKind>,
    /// Nonzero while parsing an expression whose grammar is followed by a
    /// block — `if`/`while`/`for ... in`/`match` headers — where `expr {`
    /// is the body's brace, not an anonymous-class tail.
    block_follows: u32,
    /// Nonzero while parsing the true-branch of a ternary, where a trailing
    /// `:` closes that branch and must not be read as a range `:step`
    /// (`range-syntax-and-collection-expansion`). Reset to `0` inside a
    /// parenthesis, bracket, or braced range operand so an explicit group
    /// can still write a stepped range there.
    range_step_suppressed: u32,
    /// Nonzero while parsing the constraint before a conditional type's `?`.
    conditional_constraint: u32,
    /// Target bindings are compile-time-only and give phase patterns their
    /// dedicated syntax only inside decorator target blocks.
    decorator_scope: Option<DecoratorScope>,
    decorator_match: Option<DecoratorMatchKind>,
    /// Names bound by the enclosing `Around(next)` arms.
    around_bindings: Vec<String>,
}

#[derive(Debug, Clone)]
struct DecoratorScope {
    binding: String,
    repeatable: bool,
    wrapper_allowed: bool,
}

#[derive(Debug, Clone, Copy)]
enum DecoratorMatchKind {
    Transform { repeatable: bool },
    Wrapper,
}

impl<'a> Parser<'a> {
    fn new(source: &'a SourceFile, tokens: &'a [Token], sink: &'a mut DiagnosticSink) -> Self {
        Self {
            source,
            tokens,
            sink,
            pos: 0,
            renames: None,
            decorator_syntax_spans: Vec::new(),
            json_requests: Vec::new(),
            named_calls: Vec::new(),
            code_blocks: Vec::new(),
            readers: Readers::default(),
            depth: 0,
            pending_gt: None,
            block_follows: 0,
            range_step_suppressed: 0,
            conditional_constraint: 0,
            decorator_scope: None,
            decorator_match: None,
            around_bindings: Vec::new(),
        }
    }

    /// Parses an expression that the grammar follows with a `{` block —
    /// conditions and `for ... in` iterables — so a capitalized call at its
    /// end does not misread the block's brace as an anonymous-class tail.
    fn parse_expr_before_block(&mut self) -> Option<Expr> {
        self.block_follows += 1;
        let expr = self.parse_expr();
        self.block_follows -= 1;
        expr
    }

    /// Enters one nesting level, reporting when the limit is reached.
    ///
    /// Returns `false` when the caller must give up rather than recurse.
    fn enter(&mut self) -> bool {
        self.depth += 1;
        if self.depth <= MAX_NESTING {
            return true;
        }

        // Only the first one is worth reporting: every enclosing level would
        // otherwise repeat it on the way out.
        if self.depth == MAX_NESTING + 1 {
            let span = self.peek_span();
            self.error(
                codes::NESTING_TOO_DEEP,
                span,
                "the code nests too deeply",
                format!("the parser stops at {MAX_NESTING} levels of nesting"),
                Some("split the expression into named parts".into()),
            );
        }
        false
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    // --- Navigation -------------------------------------------------------

    fn peek(&self) -> &TokenKind {
        self.tokens
            .get(self.pos)
            .map(|t| &t.kind)
            .unwrap_or(&TokenKind::Eof)
    }

    /// The token `offset` positions ahead of [`Self::peek`], without
    /// consuming anything — needed to disambiguate `Fn(name: T, ...)`'s
    /// optional `name:`/`name?:` label from a bare `T` (`Fn(String) =>
    /// Void`), which the single-token [`Self::peek`] cannot tell apart.
    fn peek_at(&self, offset: usize) -> &TokenKind {
        self.tokens
            .get(self.pos + offset)
            .map(|t| &t.kind)
            .unwrap_or(&TokenKind::Eof)
    }

    fn peek_span(&self) -> Span {
        self.tokens
            .get(self.pos)
            .map(|t| t.span)
            .unwrap_or_else(|| {
                let end = self.source.text().len() as u32;
                self.source.span(end, end)
            })
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek(), TokenKind::Eof)
    }

    /// Consumes the token if it matches the expected kind.
    fn eat(&mut self, expected: &TokenKind) -> bool {
        if self.peek() == expected {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn eat_keyword(&mut self, k: Keyword) -> bool {
        self.eat(&TokenKind::Keyword(k))
    }

    fn check_keyword(&self, k: Keyword) -> bool {
        self.peek() == &TokenKind::Keyword(k)
    }

    /// Splits a `>`-starting token into its first `>` and what remains.
    fn split_gt(kind: &TokenKind) -> Option<(TokenKind, Option<TokenKind>)> {
        match kind {
            TokenKind::Gt => Some((TokenKind::Gt, None)),
            TokenKind::Shr => Some((TokenKind::Gt, Some(TokenKind::Gt))),
            TokenKind::ShrEq => Some((TokenKind::Gt, Some(TokenKind::GtEq))),
            TokenKind::GtEq => Some((TokenKind::Gt, Some(TokenKind::Assign))),
            _ => None,
        }
    }

    /// Whether the next `>` a generic parameter or argument list needs is
    /// available, possibly as the head of a `>>`, `>>=` or `>=` token.
    fn check_gt(&self) -> bool {
        match &self.pending_gt {
            Some(kind) => Self::split_gt(kind).is_some(),
            None => Self::split_gt(self.peek()).is_some(),
        }
    }

    /// Consumes one `>`, splitting `>>`, `>>=` or `>=` when that is what is
    /// there. See [`Self::pending_gt`].
    fn eat_gt(&mut self) -> bool {
        let source = match self.pending_gt.take() {
            Some(kind) => kind,
            None => self.peek().clone(),
        };
        let Some((_, rest)) = Self::split_gt(&source) else {
            self.pending_gt = Some(source);
            return false;
        };
        match rest {
            Some(rest) => self.pending_gt = Some(rest),
            None => self.pos += 1,
        }
        true
    }

    // --- Diagnostics ------------------------------------------------------

    fn build(&mut self, code: Code, span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic::error(code, message)
            .at(self.source.location(span))
            .with_snippet(self.source.snippet(span))
    }

    fn error(
        &mut self,
        code: Code,
        span: Span,
        message: impl Into<String>,
        cause: impl Into<String>,
        help: Option<String>,
    ) {
        let mut d = self.build(code, span, message).with_cause(cause);
        if let Some(help) = help {
            d = d.with_help(help);
        }
        self.sink.emit(d);
    }

    /// A non-fatal migration notice: the program still parses, but the form
    /// it used is deprecated.
    fn warn(
        &mut self,
        code: Code,
        span: Span,
        message: impl Into<String>,
        cause: impl Into<String>,
        help: Option<String>,
    ) {
        let mut d = Diagnostic::warning(code, message)
            .at(self.source.location(span))
            .with_snippet(self.source.snippet(span))
            .with_cause(cause);
        if let Some(help) = help {
            d = d.with_help(help);
        }
        self.sink.emit(d);
    }

    /// If the current tokens spell a construct that was removed from the
    /// language, returns its name and the one-line replacement hint.
    ///
    /// Only the construct-shaped form matches: `task <expression>` /
    /// `await <expression>` / `select {` / `cancellation shield`. A bare word
    /// or an ordinary assignment to `task` or `select` does not match.
    fn removed_construct_here(&self) -> Option<(&'static str, &'static str)> {
        let TokenKind::Identifier(name) = self.peek() else {
            return None;
        };
        let next_starts_expression = matches!(
            self.peek_at(1),
            TokenKind::LBrace
                | TokenKind::Identifier(_)
                | TokenKind::Integer(_)
                | TokenKind::Float(_)
                | TokenKind::Duration(_, _)
                | TokenKind::Str(_)
                | TokenKind::InterpolatedStr(_)
                | TokenKind::Char(_)
                | TokenKind::Regex(_)
                | TokenKind::LParen
                | TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Not
                | TokenKind::Keyword(
                    Keyword::True
                        | Keyword::False
                        | Keyword::Null
                        | Keyword::This
                        | Keyword::Super
                        | Keyword::Transfer
                        | Keyword::Unsafe
                        | Keyword::Commit
                )
        );
        match name.as_str() {
            "task" if next_starts_expression => Some((
                "task",
                "use a `concurrent { }` block, or `spawn` inside one",
            )),
            "await" if next_starts_expression => Some((
                "await",
                "a `concurrent { }` block joins its branches; `job.wait()` collects a `Job<T>`",
            )),
            "select" if matches!(self.peek_at(1), TokenKind::LBrace) => Some((
                "select",
                "wait on several operations with `Concurrent.of(...).first()`",
            )),
            "cancellation" if matches!(self.peek_at(1), TokenKind::Identifier(next) if next == "shield") => {
                Some(("cancellation shield", "use `Concurrent.protect(fn)`"))
            }
            _ => None,
        }
    }

    /// Emits the not-implemented diagnostic when it applies.
    ///
    /// Returns `true` when the current token is a construct from a later phase,
    /// so the caller abandons that branch instead of trying to parse it.
    fn report_if_from_another_phase(&mut self) -> bool {
        let span = self.peek_span();

        // `task` / `await` / `select` / `cancellation shield` were removed from
        // the language by `remove-task-await-model`. They are ordinary
        // identifiers now; only their construct-shaped form is diagnosed, so
        // `mut task = 1;` and `mut select = 2;` stay valid.
        if let Some((construct, replacement)) = self.removed_construct_here() {
            self.error(
                codes::REMOVED_CONSTRUCT,
                span,
                format!("`{construct}` was removed from the language"),
                "the concurrency surface is `concurrent {{ }}` / `parallel {{ }}` / `spawn` plus the `Concurrent` / `Timer` / `Channel` methods",
                Some(replacement.into()),
            );
            self.synchronize();
            return true;
        }

        // Declarations belong at the top level, and reaching here means one
        // appeared inside a function body.
        if self.check_keyword(Keyword::Import)
            || self.check_keyword(Keyword::Share)
            || self.check_keyword(Keyword::Use)
            || self.check_keyword(Keyword::Enum)
        {
            let word = match self.peek() {
                TokenKind::Keyword(k) => k.as_str(),
                _ => unreachable!("checked above"),
            };
            self.error(
                codes::MODULES_UNAVAILABLE,
                span,
                format!("`{word}` cannot appear inside a function"),
                "imports, `use`, `share` and `enum` are declarations of the file",
                Some("move it to the top level, outside every function".into()),
            );
            self.synchronize();
            return true;
        }

        let pending = match self.peek() {
            TokenKind::Keyword(k) => k.phase().map(|p| (k.as_str().to_string(), p)),
            other => other.phase().map(|p| (other.symbol().to_string(), p)),
        };

        let Some((text, phase)) = pending else {
            return false;
        };

        self.error(
            codes::NOT_IMPLEMENTED,
            span,
            format!("`{text}` is not implemented yet"),
            format!("the construct exists in the language but arrives in Phase {phase}"),
            Some("see docs/init/ZIRK_ROADMAP.md for the scope of each phase".into()),
        );
        self.synchronize();
        true
    }

    /// Advances to a point where resuming the parse makes sense.
    ///
    /// Without this, one error produces a cascade of derived errors that hides
    /// the real problem.
    fn synchronize(&mut self) {
        // Whole balanced blocks are skipped. Without this, reporting `class`
        // left the `}` of its body dangling, and that `}` produced a second
        // diagnostic —"expected a function declaration"— matching no error the
        // user actually made.
        let mut depth = 0usize;

        while !self.at_eof() {
            match self.peek() {
                TokenKind::LBrace => {
                    depth += 1;
                    self.pos += 1;
                }
                TokenKind::RBrace => {
                    if depth == 0 {
                        // It closes a block our caller opened: it belongs to them.
                        return;
                    }
                    depth -= 1;
                    self.pos += 1;
                    if depth == 0 {
                        return;
                    }
                }
                TokenKind::Semicolon if depth == 0 => {
                    self.pos += 1;
                    return;
                }
                TokenKind::Keyword(Keyword::Fn) if depth == 0 => return,
                _ => self.pos += 1,
            }
        }
    }

    /// Consumes the expected token or emits a diagnostic.
    fn expect(&mut self, expected: &TokenKind, context: &str) -> bool {
        if self.eat(expected) {
            return true;
        }

        let span = self.peek_span();
        let found = self.peek().description();
        self.error(
            codes::UNEXPECTED_TOKEN,
            span,
            format!("expected `{}` {context}", expected.symbol()),
            format!("found {found}"),
            None,
        );
        false
    }

    /// Reads the `;` that may end what was just read, and returns the last span
    /// that is part of it.
    fn end_of_statement(&mut self) -> Span {
        self.eat(&TokenKind::Semicolon);
        self.tokens[self.pos.saturating_sub(1)].span
    }

    /// Like [`Self::expect`], but for keywords.
    ///
    /// It exists because `TokenKind::symbol` is empty for a keyword, so the
    /// generic message would read "expected `` after ...".
    fn expect_keyword(&mut self, expected: Keyword, context: &str) -> bool {
        if self.eat_keyword(expected) {
            return true;
        }

        let span = self.peek_span();
        let found = self.peek().description();
        self.error(
            codes::UNEXPECTED_TOKEN,
            span,
            format!("expected `{}` {context}", expected.as_str()),
            format!("found {found}"),
            None,
        );
        false
    }

    fn expect_identifier(&mut self, context: &str) -> Option<Ident> {
        let span = self.peek_span();
        if let TokenKind::Identifier(name) = self.peek().clone() {
            self.pos += 1;
            return Some(Ident::new(name, span));
        }

        let found = self.peek().description();
        self.error(
            codes::UNEXPECTED_TOKEN,
            span,
            format!("expected an identifier {context}"),
            format!("found {found}"),
            None,
        );
        None
    }

    // --- Program ----------------------------------------------------------

    fn parse_program(mut self) -> Program {
        let start = self.peek_span();
        let mut package = None;
        let mut imports = Vec::new();
        let mut modules = Vec::new();
        let mut module_reexports = Vec::new();
        let mut uses = Vec::new();
        let mut enums = Vec::new();
        let mut classes = Vec::new();
        let mut contracts = Vec::new();
        let mut functions = Vec::new();
        let mut decorator_declarations = Vec::new();
        let mut type_aliases = Vec::new();
        let mut externs = Vec::new();
        let mut body = Vec::new();
        let mut executable_started = false;

        while !self.at_eof() {
            if self.check_keyword(Keyword::Package) {
                package = self.parse_package();
                continue;
            }
            if self.check_keyword(Keyword::Import) {
                if executable_started {
                    let span = self.peek_span();
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        span,
                        "static imports must precede file-scope statements",
                        "this file has already begun executing statements",
                        Some("move the import above the first executable statement".into()),
                    );
                }
                if let Some(i) = self.parse_import() {
                    self.readers.add(&i);
                    imports.push(i);
                }
                continue;
            }

            if self.check_keyword(Keyword::Use) {
                if executable_started {
                    let span = self.peek_span();
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        span,
                        "static imports must precede file-scope statements",
                        "this file has already begun executing statements",
                        Some(
                            "move the use declaration above the first executable statement".into(),
                        ),
                    );
                }
                if let Some(u) = self.parse_use() {
                    uses.push(u);
                }
                continue;
            }

            // Decorator applications form a prefix on the declaration that
            // follows. Keep the parsed applications until that declaration's
            // target kind is known.
            let decorators = if matches!(self.peek(), TokenKind::At) {
                self.parse_decorator_applications()
            } else {
                Vec::new()
            };

            // `share` follows the same declaration-level visibility rule as
            // ordinary functions. Its accepted decorator form is
            // `share [repeatable] fn dec ...`.
            let shared_at = self.check_keyword(Keyword::Share).then(|| {
                let span = self.peek_span();
                self.pos += 1;
                span
            });

            if self.check_keyword(Keyword::Repeatable)
                && matches!(self.peek_at(1), TokenKind::Keyword(Keyword::Fn))
                && matches!(self.peek_at(2), TokenKind::Keyword(Keyword::Dec))
            {
                if !decorators.is_empty() {
                    self.invalid_decorator_target(
                        decorators[0].span,
                        "decorator declarations cannot themselves be decorated",
                    );
                }
                let start = self.peek_span();
                self.pos += 1;
                if let Some(declaration) =
                    self.parse_decorator_decl(start, true, shared_at.is_some())
                {
                    decorator_declarations.push(declaration);
                }
                continue;
            }

            if self.check_keyword(Keyword::Fn)
                && matches!(self.peek_at(1), TokenKind::Keyword(Keyword::Dec))
            {
                if !decorators.is_empty() {
                    self.invalid_decorator_target(
                        decorators[0].span,
                        "decorator declarations cannot themselves be decorated",
                    );
                }
                let start = self.peek_span();
                if let Some(declaration) =
                    self.parse_decorator_decl(start, false, shared_at.is_some())
                {
                    decorator_declarations.push(declaration);
                }
                continue;
            }

            if self.check_keyword(Keyword::Mod) {
                self.reject_decorators(&decorators, "modules are not decorator targets");
                if let Some(shared_at) = shared_at
                    && matches!(self.peek_at(2), TokenKind::Keyword(Keyword::From))
                {
                    if let Some(reexport) = self.parse_module_reexport(shared_at) {
                        module_reexports.push(reexport);
                    }
                } else if let Some(module) = self.parse_module(shared_at.is_some()) {
                    modules.push(module);
                }
                continue;
            }

            if self.check_keyword(Keyword::Extern) {
                self.reject_decorators(
                    &decorators,
                    "extern declarations are not decorator targets",
                );
                if let Some(e) = self.parse_extern_fn() {
                    externs.push(e);
                }
                continue;
            }

            // `unsafe fn`: the modifier that makes the whole body run as if
            // wrapped in `unsafe {}` (roadmap Phase 4e). Only meaningful in
            // front of `fn` at the top level — `unsafe {}` blocks live in
            // statement/expression position instead.
            let unsafe_at = self.check_keyword(Keyword::Unsafe).then(|| {
                let span = self.peek_span();
                self.pos += 1;
                span
            });

            // `const` remains an ordinary identifier elsewhere. In this
            // declaration position, `const fn` marks a pure compile-time
            // function and is unambiguous from an expression.
            let is_const = matches!(self.peek(), TokenKind::Identifier(name) if name == "const")
                && matches!(self.peek_at(1), TokenKind::Keyword(Keyword::Fn));
            if is_const {
                self.pos += 1;
            }

            if self.check_keyword(Keyword::Fn) {
                if let Some(f) = self.parse_fn(shared_at.is_some(), unsafe_at.is_some(), is_const) {
                    let mut f = f;
                    f.decorators = decorators;
                    functions.push(f);
                }
                continue;
            }

            if let Some(span) = unsafe_at {
                let found = self.peek().description();
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    span,
                    "expected `fn` after `unsafe`",
                    format!("found {found} after `unsafe`"),
                    Some("`unsafe` modifies a top-level `fn` declaration".into()),
                );
                self.synchronize();
                continue;
            }

            if self.check_keyword(Keyword::Enum) {
                self.reject_decorators(&decorators, "enum declarations are not decorator targets");
                if let Some(e) = self.parse_enum(shared_at.is_some()) {
                    enums.push(e);
                }
                continue;
            }

            // `final` may lead a class declaration (`final class`,
            // `final abstract class` — the combination is contradictory
            // and rejected below). `abstract final class` is accepted too.
            let is_final = self.eat_keyword(Keyword::Final);

            if self.check_keyword(Keyword::Class) {
                if let Some(mut c) = self.parse_class(shared_at.is_some(), ClassKind::Class) {
                    c.decorators = decorators;
                    c.is_final = is_final;
                    classes.push(c);
                }
                continue;
            }

            // `abstract class`: a requirement set, adopted with `implements`
            // rather than extended. Only meaningful directly in front of
            // `class` — elsewhere `abstract` still names a later phase.
            if self.check_keyword(Keyword::Abstract)
                && (self.tokens.get(self.pos + 1).map(|t| &t.kind)
                    == Some(&TokenKind::Keyword(Keyword::Class))
                    || (self.tokens.get(self.pos + 1).map(|t| &t.kind)
                        == Some(&TokenKind::Keyword(Keyword::Final))
                        && self.tokens.get(self.pos + 2).map(|t| &t.kind)
                            == Some(&TokenKind::Keyword(Keyword::Class))))
            {
                let abstract_span = self.peek_span();
                self.pos += 1; // `abstract`
                let abstract_then_final = self.eat_keyword(Keyword::Final);
                if is_final || abstract_then_final {
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        abstract_span,
                        "`abstract` and `final` cannot modify the same class",
                        "an abstract class exists to be adopted; a final class cannot be",
                        Some("keep exactly one of the two modifiers".into()),
                    );
                }
                if let Some(mut c) = self.parse_class(shared_at.is_some(), ClassKind::Abstract) {
                    c.decorators = decorators;
                    classes.push(c);
                }
                continue;
            }

            if is_final {
                let span = self.peek_span();
                let found = self.peek().description();
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    span,
                    "expected `class` after `final`",
                    format!("found {found}"),
                    Some("`final` applies to classes and methods only".into()),
                );
                self.synchronize();
                continue;
            }

            if self.check_keyword(Keyword::Record) {
                self.reject_decorators(
                    &decorators,
                    "legacy record declarations are not decorator targets",
                );
                let start = self.peek_span();
                self.error(
                    codes::LEGACY_RECORD,
                    start,
                    "`record` declarations have been removed in favor of `contract` and reference objects",
                    "records previously combined named data shape with implicit value-copy semantics",
                    Some("use `contract` plus an `Object` literal for a structural data shape; use a class, tuple, or enum when its identity or value semantics are intended".into()),
                );
                self.eat_keyword(Keyword::Record);
                if let Some(c) = self.parse_class_body(shared_at.is_some(), ClassKind::Class) {
                    classes.push(c);
                }
                continue;
            }

            if self.check_keyword(Keyword::Type) {
                self.reject_decorators(&decorators, "type aliases are not decorator targets");
                if let Some(a) = self.parse_type_alias(shared_at.is_some()) {
                    type_aliases.push(a);
                }
                continue;
            }

            if self.check_keyword(Keyword::Contract)
                || self.check_keyword(Keyword::Interface)
                || self.check_keyword(Keyword::Trait)
            {
                self.reject_decorators(
                    &decorators,
                    "contracts and traits are not decorator targets",
                );
                if let Some(c) = self.parse_contract(shared_at.is_some()) {
                    contracts.push(c);
                }
                continue;
            }

            // A `parallel` block is a file-scope statement like any other,
            // though its keyword is still listed under a later phase.
            if !self.check_keyword(Keyword::Parallel) && self.report_if_from_another_phase() {
                continue;
            }

            self.reject_decorators(
                &decorators,
                "decorators must precede a supported declaration",
            );

            if let Some(statement) = self.parse_stmt() {
                if matches!(statement, Stmt::Return(_)) {
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        statement.span(),
                        "`return` is not allowed at file scope",
                        "a project entry runs the file body to completion",
                        Some("use a function return inside a declared function".into()),
                    );
                }
                executable_started = true;
                body.push(statement);
                continue;
            }

            let span = shared_at.unwrap_or_else(|| self.peek_span());
            let found = self.peek().description();
            let (cause, help) = if shared_at.is_some() {
                (
                    format!("found {found} after `share`"),
                    "`share` applies to a `fn`, an `enum`, a `class` or a contract",
                )
            } else {
                (
                    format!("found {found} at the top level of the file"),
                    "a file contains static declarations followed by executable statements",
                )
            };
            self.error(
                codes::UNEXPECTED_TOKEN,
                span,
                "expected a declaration",
                cause,
                Some(help.into()),
            );
            self.synchronize();
            if !self.check_keyword(Keyword::Fn) && !self.at_eof() {
                self.pos += 1;
            }
        }

        // The body of an inline module has no imports of its own to look at.
        if let (Some(&block), Some(_)) = (self.code_blocks.first(), self.renames)
            && !imports
                .iter()
                .flat_map(|import| &import.names)
                .any(|name| name.bound_name().name == "Code")
            && !classes.iter().any(|class| class.name.name == "Code")
        {
            self.error(
                codes::CODE_WITHOUT_IMPORT,
                block,
                "a `code` block needs `Code`",
                "the block gives a `Code`, and this file does not import it",
                Some("write `import { Code } from std.decorators;`".into()),
            );
        }
        let end = self.peek_span();
        Program {
            package,
            imports,
            modules,
            module_reexports,
            uses,
            enums,
            classes,
            contracts,
            functions,
            decorator_declarations,
            decorator_syntax_spans: self.decorator_syntax_spans,
            json_requests: self.json_requests,
            named_calls: self.named_calls,
            data_options: Vec::new(),
            type_aliases,
            externs,
            body,
            span: start.to(end),
        }
    }

    fn reject_decorators(&mut self, decorators: &[DecoratorApplication], reason: &str) {
        for application in decorators {
            self.invalid_decorator_target(application.span, reason);
        }
    }

    fn invalid_decorator_target(&mut self, span: Span, reason: &str) {
        self.error(
            codes::INVALID_DECORATOR_TARGET,
            span,
            "decorator application is attached to an unsupported declaration",
            reason,
            Some("apply it to a class, class attribute, function, method, or parameter".into()),
        );
    }

    /// Parses ordered `@Name` and `@Name(arguments)` prefixes.
    fn parse_decorator_applications(&mut self) -> Vec<DecoratorApplication> {
        let mut applications = Vec::new();
        while matches!(self.peek(), TokenKind::At) {
            let start = self.peek_span();
            self.pos += 1;
            let Some(name) = self.expect_identifier("after `@`") else {
                self.error(
                    codes::MALFORMED_DECORATOR,
                    start,
                    "expected a decorator name after `@`",
                    format!("found {}", self.peek().description()),
                    Some("write `@Name` or `@Name(arguments)`".into()),
                );
                continue;
            };
            let arguments = if matches!(self.peek(), TokenKind::LParen) {
                let parsed = self.parse_args(None);
                if self.eat(&TokenKind::RParen) {
                    parsed.unwrap_or_default()
                } else {
                    self.error(
                        codes::MALFORMED_DECORATOR,
                        start.to(self.peek_span()),
                        "malformed decorator argument list",
                        "expected `)` to close the decorator arguments",
                        Some("close the argument list before the decorated declaration".into()),
                    );
                    while !self.at_eof()
                        && !matches!(
                            self.peek(),
                            TokenKind::RParen
                                | TokenKind::RBrace
                                | TokenKind::At
                                | TokenKind::Keyword(
                                    Keyword::Fn | Keyword::Class | Keyword::Repeatable
                                )
                        )
                    {
                        self.pos += 1;
                    }
                    self.eat(&TokenKind::RParen);
                    parsed.unwrap_or_default()
                }
            } else {
                Vec::new()
            };
            let end = self
                .tokens
                .get(self.pos.saturating_sub(1))
                .map_or(name.span, |token| token.span);
            applications.push(DecoratorApplication {
                name,
                arguments,
                span: start.to(end),
            });
            self.decorator_syntax_spans.push(start.to(end));
        }
        applications
    }

    fn is_contextual_word(&self, word: &str) -> bool {
        matches!(self.peek(), TokenKind::Identifier(name) if name == word)
    }

    fn consume_contextual_word(&mut self, word: &str) -> bool {
        if self.is_contextual_word(word) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_decorator_decl(
        &mut self,
        start: Span,
        repeatable: bool,
        shared: bool,
    ) -> Option<DecoratorDecl> {
        self.eat_keyword(Keyword::Fn);
        self.eat_keyword(Keyword::Dec);
        let name = self.expect_identifier("after `fn dec`")?;
        self.expect(&TokenKind::LParen, "after the decorator name");
        let parameters = self.parse_decorator_params();
        self.expect(&TokenKind::RParen, "to close the decorator parameter list");

        let mut dependencies = Vec::new();
        let mut families = Vec::new();
        loop {
            if self.eat_keyword(Keyword::Implements) {
                while let Some(family) = self.parse_type_atom() {
                    families.push(family);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                continue;
            }
            let (kind, word) = if self.is_contextual_word("requires") {
                (DecoratorDependencyKind::Requires, "requires")
            } else if self.is_contextual_word("before") {
                (DecoratorDependencyKind::Before, "before")
            } else if self.is_contextual_word("after") {
                (DecoratorDependencyKind::After, "after")
            } else {
                break;
            };
            if let Some(dependency) = self.parse_decorator_dependency(kind, word) {
                dependencies.push(dependency);
            }
        }

        self.expect(&TokenKind::LBrace, "before decorator target blocks");
        let mut targets = Vec::new();
        let mut program = None;
        while !matches!(self.peek(), TokenKind::RBrace) && !self.at_eof() {
            let target_start = self.peek_span();
            let target_name = match self.peek() {
                TokenKind::Keyword(Keyword::Class) => "class".to_string(),
                TokenKind::Keyword(Keyword::Construct) => "construct".to_string(),
                TokenKind::Keyword(Keyword::Enum) => "enum".to_string(),
                TokenKind::Identifier(name) => name.clone(),
                _ => {
                    self.error(
                        codes::MALFORMED_DECORATOR,
                        target_start,
                        "expected a decorator target block",
                        format!("found {}", self.peek().description()),
                        Some(
                            "use `class`, `attribute`, `function`, `method`, `parameter`, or `program`".into(),
                        ),
                    );
                    self.synchronize_decorator_target();
                    continue;
                }
            };
            self.pos += 1;
            self.expect(&TokenKind::LParen, "after the decorator target kind");
            let binding = self.expect_identifier("as the decorator target binding");
            self.expect(&TokenKind::RParen, "to close the decorator target binding");
            let previous_scope = self.decorator_scope.clone();
            if let Some(binding) = &binding
                && target_name != "program"
            {
                self.decorator_scope = Some(DecoratorScope {
                    binding: binding.name.clone(),
                    repeatable,
                    wrapper_allowed: matches!(target_name.as_str(), "function" | "method"),
                });
            }
            let body = self.parse_block();
            self.decorator_scope = previous_scope;
            let Some(body) = body else {
                self.synchronize_decorator_target();
                continue;
            };
            let end = self
                .tokens
                .get(self.pos.saturating_sub(1))
                .map_or(body.span, |token| token.span);
            if target_name == "program" {
                if program.is_some() {
                    self.invalid_decorator_target(
                        target_start.to(end),
                        "a decorator has one `program` block at most",
                    );
                }
                program = binding.map(|binding| DecoratorProgramBlock {
                    binding,
                    body,
                    span: target_start.to(end),
                });
                continue;
            }
            let kind = match target_name.as_str() {
                "class" => Some(DecoratorTargetKind::Class),
                "attribute" => Some(DecoratorTargetKind::Attribute),
                "function" => Some(DecoratorTargetKind::Function),
                "method" => Some(DecoratorTargetKind::Method),
                "parameter" => Some(DecoratorTargetKind::Parameter),
                _ => None,
            };
            if let Some(kind) = kind {
                if let Some(binding) = binding {
                    targets.push(DecoratorTargetBlock {
                        kind,
                        binding,
                        body,
                        span: target_start.to(end),
                    });
                }
            } else {
                self.invalid_decorator_target(
                    target_start.to(end),
                    &format!("`{target_name}` is not one of the five supported decorator targets"),
                );
            }
        }
        let end = self.peek_span();
        self.expect(&TokenKind::RBrace, "to close the decorator declaration");
        let full_end = self
            .tokens
            .get(self.pos.saturating_sub(1))
            .map_or(end, |token| token.span);
        self.decorator_syntax_spans.push(start.to(full_end));
        Some(DecoratorDecl {
            name,
            parameters,
            shared,
            repeatable,
            dependencies,
            families,
            targets,
            program,
            span: start.to(full_end),
        })
    }

    fn parse_decorator_dependency(
        &mut self,
        kind: DecoratorDependencyKind,
        keyword: &str,
    ) -> Option<DecoratorDependency> {
        let start = self.peek_span();
        self.consume_contextual_word(keyword);
        if !self.consume_contextual_word("decorators") {
            self.error(
                codes::MALFORMED_DECORATOR,
                self.peek_span(),
                "expected `decorators` in a dependency clause",
                format!("`{keyword}` must be followed by `decorators [Name, ...]`"),
                None,
            );
        }
        if !self.eat(&TokenKind::LBracket) {
            self.error(
                codes::MALFORMED_DECORATOR,
                self.peek_span(),
                "expected `[` before decorator dependency names",
                "dependency names must use the form `decorators [Name, ...]`",
                None,
            );
            while !self.at_eof()
                && !matches!(
                    self.peek(),
                    TokenKind::LBracket | TokenKind::LBrace | TokenKind::RBrace
                )
            {
                self.pos += 1;
            }
            if !self.eat(&TokenKind::LBracket) {
                return None;
            }
        }
        let mut names = Vec::new();
        while !matches!(self.peek(), TokenKind::RBracket | TokenKind::Eof) {
            if let Some(name) = self.expect_identifier("as a dependency decorator name") {
                names.push(name);
            } else {
                self.error(
                    codes::MALFORMED_DECORATOR,
                    self.peek_span(),
                    "expected a decorator name in the dependency list",
                    format!("found {}", self.peek().description()),
                    None,
                );
                while !matches!(
                    self.peek(),
                    TokenKind::Comma | TokenKind::RBracket | TokenKind::Eof
                ) {
                    self.pos += 1;
                }
            }
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        let close = self.peek_span();
        let has_close = self.eat(&TokenKind::RBracket);
        if !has_close {
            self.error(
                codes::MALFORMED_DECORATOR,
                start.to(close),
                "unclosed decorator dependency list",
                "expected `]` before the decorator body",
                None,
            );
        }
        let end = if has_close {
            self.tokens
                .get(self.pos.saturating_sub(1))
                .map_or(close, |token| token.span)
        } else {
            close
        };
        if names.is_empty() {
            self.error(
                codes::MALFORMED_DECORATOR,
                start.to(end),
                "decorator dependency list cannot be empty",
                "at least one decorator name is required",
                None,
            );
        }
        Some(DecoratorDependency {
            kind,
            names,
            span: start.to(end),
        })
    }

    fn synchronize_decorator_target(&mut self) {
        while !self.at_eof() && !matches!(self.peek(), TokenKind::RBrace) {
            if matches!(self.peek_at(1), TokenKind::LParen)
                && matches!(self.peek(), TokenKind::Identifier(_))
            {
                return;
            }
            self.pos += 1;
        }
    }

    fn parse_package(&mut self) -> Option<PackageDecl> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Package);
        let path = self.parse_dotted_path("in the package declaration")?;
        let end = self.end_of_statement();
        Some(PackageDecl {
            path,
            span: start.to(end),
        })
    }

    fn parse_module(&mut self, shared: bool) -> Option<ModuleDecl> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Mod);
        let name = self.expect_identifier("after `mod`")?;
        self.expect(&TokenKind::LBrace, "after the module name");
        let mut body_tokens = Vec::new();
        let mut depth = 1usize;
        while depth > 0 && !self.at_eof() {
            let token = self.tokens[self.pos].clone();
            self.pos += 1;
            match token.kind {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => depth -= 1,
                _ => {}
            }
            if depth > 0 {
                body_tokens.push(token);
            }
        }
        let end = self.peek_span();
        let eof_span = Span::empty_in(start.file, end.start);
        body_tokens.push(Token::new(TokenKind::Eof, eof_span));
        let mut body = Parser::new(self.source, &body_tokens, self.sink);
        body.readers.clone_from(&self.readers);
        let body = body.parse_program();
        self.decorator_syntax_spans
            .extend(body.decorator_syntax_spans.iter().copied());
        self.json_requests
            .extend(body.json_requests.iter().cloned());
        self.named_calls.extend(body.named_calls.iter().cloned());
        Some(ModuleDecl {
            name,
            shared,
            body: Box::new(body),
            span: start.to(end),
        })
    }

    fn parse_module_reexport(&mut self, start: Span) -> Option<ModuleReexport> {
        self.eat_keyword(Keyword::Mod);
        let name = self.expect_identifier("after `share mod`")?;
        self.expect(&TokenKind::Keyword(Keyword::From), "after the module name");
        let span = self.peek_span();
        let TokenKind::Str(source_path) = self.peek().clone() else {
            self.error(
                codes::INVALID_IMPORT_SOURCE,
                span,
                "expected a quoted local path",
                "package-root reexports use a relative quoted path",
                Some("write `share mod name from \"./name\";`".into()),
            );
            return None;
        };
        self.pos += 1;
        self.eat(&TokenKind::Semicolon);
        Some(ModuleReexport {
            name,
            source_path,
            span: start.to(span),
        })
    }

    /// `import { A, B -> C } from "./path";` or `... from acme.web;`
    fn parse_import(&mut self) -> Option<ImportDecl> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Import);

        self.expect(&TokenKind::LBrace, "after `import`");

        let mut names = Vec::new();
        while !matches!(self.peek(), TokenKind::RBrace) && !self.at_eof() {
            let name = self.expect_identifier("as an imported name")?;

            // `name -> alias` renames it in the importing file.
            let alias = if self.eat(&TokenKind::Arrow) {
                Some(self.expect_identifier("after `->`")?)
            } else {
                None
            };

            let span = name.span.to(alias.as_ref().map_or(name.span, |a| a.span));
            names.push(ImportName { name, alias, span });

            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RBrace, "to close the import list");

        if !self.expect(&TokenKind::Keyword(Keyword::From), "after the import list") {
            self.synchronize();
            return None;
        }

        let source = self.parse_import_source()?;
        let end = self.end_of_statement();

        Some(ImportDecl {
            names,
            source,
            span: start.to(end),
        })
    }

    /// The quotes are what tell the two forms apart, per
    /// `ZIRK_LANGUAGE_SPEC.md` section 10.
    fn parse_import_source(&mut self) -> Option<ImportSource> {
        let span = self.peek_span();

        if let TokenKind::Str(path) = self.peek().clone() {
            self.pos += 1;
            return Some(ImportSource::Local { path, span });
        }

        // Packages are unquoted dotted names: `std.io` or `acme.web`.
        if matches!(self.peek(), TokenKind::Identifier(_)) {
            let path = self.parse_dotted_path("in the package name")?;
            let mut full_path = path;
            let mut end = self.peek_span();
            if self.eat(&TokenKind::ColonColon) {
                let member = self.expect_identifier("after `::` in an import source")?;
                full_path.push_str("::");
                full_path.push_str(&member.name);
                end = member.span;
            }
            return Some(ImportSource::Package {
                path: full_path,
                span: span.to(end),
            });
        }

        let found = self.peek().description();
        self.error(
            codes::INVALID_IMPORT_SOURCE,
            span,
            "expected the source of the import",
            format!("found {found}"),
            Some(
                "a local path goes in quotes (`\"./user\"`); a package does not (`std.io`)".into(),
            ),
        );
        self.synchronize();
        None
    }

    fn parse_dotted_path(&mut self, context: &str) -> Option<String> {
        let mut path = String::new();
        loop {
            // A package segment may coincide with a reserved word (`demo.package`, `std.sync`),
            // because package paths are logical names rather than declarations.
            let segment = match self.peek().clone() {
                TokenKind::Identifier(name) => {
                    let span = self.peek_span();
                    self.pos += 1;
                    Ident::new(name, span)
                }
                TokenKind::Keyword(Keyword::Package | Keyword::Mod | Keyword::Sync) => {
                    let span = self.peek_span();
                    let name = match self.peek() {
                        TokenKind::Keyword(keyword) => keyword.as_str(),
                        _ => unreachable!(),
                    };
                    self.pos += 1;
                    Ident::new(name, span)
                }
                _ => self.expect_identifier(context)?,
            };
            if !path.is_empty() {
                path.push('.');
            }
            path.push_str(&segment.name);
            if !self.eat(&TokenKind::Dot) {
                break;
            }
        }
        Some(path)
    }

    /// `use stdout;`
    fn parse_use(&mut self) -> Option<UseDecl> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Use);

        let name = self.expect_identifier("after `use`")?;
        let end = self.end_of_statement();

        Some(UseDecl {
            name,
            span: start.to(end),
        })
    }

    /// `enum Direction { North, South }`
    ///
    /// Without associated data: that is Phase 3, per decision D1.
    /// `class User { fields, constructs and methods }`
    ///
    /// The three kinds of member are told apart by what starts them: the
    /// `construct` keyword, a `fn`, or anything else — which is a field.
    fn parse_class(&mut self, shared: bool, kind: ClassKind) -> Option<ClassDecl> {
        self.eat_keyword(Keyword::Class);
        self.parse_class_body(shared, kind)
    }

    /// Parses a class declaration after its keyword has already been consumed.
    /// Legacy `record` declarations use this only to recover the rest of the
    /// source after emitting their migration diagnostic; semantically they are
    /// never represented as a distinct type kind.
    fn parse_class_body(&mut self, shared: bool, kind: ClassKind) -> Option<ClassDecl> {
        let start = self.peek_span();
        let context = "after `class`";
        let name = self.expect_identifier(context)?;
        let type_params = self.parse_type_params();

        // A class extends at most one class. Several bases would need a rule
        // for which one a repeated member comes from, and the spec has none.
        let extends = if self.eat_keyword(Keyword::Extends) {
            let base = self.expect_identifier("after `extends`")?;
            if matches!(self.peek(), TokenKind::Comma) {
                let span = self.peek_span();
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    span,
                    "a class extends a single class",
                    "multiple inheritance is not part of the language",
                    Some("combine contracts with `implements` instead".into()),
                );
                return None;
            }
            Some(base)
        } else {
            None
        };

        // Several contracts, at most one base class: the spec allows combining
        // any number of contracts precisely because they carry no state.
        let mut implements = Vec::new();
        if self.eat_keyword(Keyword::Implements) {
            while let Some(contract) = self.parse_type_atom() {
                implements.push(contract);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
        }

        self.expect(&TokenKind::LBrace, "after the class name");

        let mut fields = Vec::new();
        let mut constructors = Vec::new();
        let mut methods = Vec::new();
        let mut nested = Vec::new();

        while !matches!(self.peek(), TokenKind::RBrace) && !self.at_eof() {
            let Some(member) = self.parse_class_member(kind) else {
                self.synchronize_member();
                continue;
            };
            match member {
                ClassMember::Field(f) => fields.push(f),
                ClassMember::Construct(c) => constructors.push(c),
                ClassMember::Method(m) => methods.push(m),
                ClassMember::Class(c) => nested.push(c),
            }
        }

        let end = self.peek_span();
        self.expect(&TokenKind::RBrace, "to close the class body");

        Some(ClassDecl {
            name,
            decorators: Vec::new(),
            kind,
            type_params,
            implements,
            extends,
            fields,
            constructors,
            methods,
            nested,
            is_final: false,
            is_inner: false,
            shared,
            span: start.to(end),
        })
    }

    /// `record Name(field: Type, field: Type, ...);`
    /// `contract Name { ... }` or `trait Name { ... }`. The old `interface`
    /// spelling is parsed only far enough to give a migration diagnostic.
    fn parse_contract(&mut self, shared: bool) -> Option<ContractDecl> {
        let start = self.peek_span();
        let kind = if self.eat_keyword(Keyword::Contract) {
            ContractKind::Contract
        } else if self.eat_keyword(Keyword::Interface) {
            self.error(
                codes::UNEXPECTED_TOKEN,
                start,
                "`interface` has been replaced by `contract`",
                "contracts now describe both required properties and operations",
                Some("replace `interface` with `contract`".into()),
            );
            ContractKind::Contract
        } else {
            self.eat_keyword(Keyword::Trait);
            ContractKind::Trait
        };

        let name = self.expect_identifier(&format!("after `{}`", kind.as_str()))?;
        let type_params = self.parse_type_params();

        let mut implements = Vec::new();
        if self.eat_keyword(Keyword::Implements) {
            while let Some(contract) = self.parse_type_atom() {
                implements.push(contract);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
        }

        self.expect(&TokenKind::LBrace, "after the contract name");

        let mut properties = Vec::new();
        let mut methods = Vec::new();
        while !matches!(self.peek(), TokenKind::RBrace) && !self.at_eof() {
            let decorators = if matches!(self.peek(), TokenKind::At) {
                self.parse_decorator_applications()
            } else {
                Vec::new()
            };
            let member_start = decorators
                .first()
                .map_or_else(|| self.peek_span(), |application| application.span);
            let visibility = self.parse_visibility();
            let is_static = self.eat_keyword(Keyword::Static);

            // A name followed by `:` is a required property; a name followed
            // by `(` is an operation. Both use the ordinary field type and
            // mutability syntax so contracts describe the same shape objects
            // expose at runtime.
            let is_property = matches!(
                self.peek(),
                TokenKind::Keyword(Keyword::Mut | Keyword::Inmut)
            ) || (matches!(self.peek(), TokenKind::Identifier(_))
                && matches!(
                    self.tokens.get(self.pos + 1).map(|t| &t.kind),
                    Some(TokenKind::Colon)
                ));
            if is_property {
                self.reject_decorators(
                    &decorators,
                    "contract properties are signatures, not stored class attributes",
                );
                if is_static {
                    let span = self.peek_span();
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        span,
                        "contract properties are instance properties",
                        "a property requirement describes each object implementing the contract",
                        None,
                    );
                }
                if let Some(property) = self.parse_field(visibility, false, member_start) {
                    if property.default.is_some() {
                        self.error(
                            codes::UNEXPECTED_TOKEN,
                            property.span,
                            "a contract property cannot have a default value",
                            "contracts describe required shape and do not provide storage",
                            None,
                        );
                    }
                    properties.push(property);
                } else {
                    self.synchronize_member();
                }
                continue;
            }

            // Contract methods carry no `fn` either. The old form still
            // parses so the diagnostic can name the migration instead of
            // guessing.
            if self.check_keyword(Keyword::Fn) {
                let span = self.peek_span();
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    span,
                    format!("{} methods no longer use `fn`", kind.as_str()),
                    "a contract method is written `name(params): Return`",
                    Some("remove the `fn` keyword".into()),
                );
                self.pos += 1;
            } else if !matches!(self.peek(), TokenKind::Identifier(_)) {
                let span = self.peek_span();
                let found = self.peek().description();
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    span,
                    format!("a {} declares methods", kind.as_str()),
                    format!("found {found}"),
                    Some(
                        "write a property as `name: Type` or an operation as `name(...): Type`"
                            .into(),
                    ),
                );
                self.synchronize_member();
                continue;
            }

            let Some(mut method) = self.parse_contract_method(
                kind,
                visibility.unwrap_or(Visibility::Public),
                is_static,
                member_start,
            ) else {
                self.synchronize_member();
                continue;
            };
            method.decorators = decorators;
            methods.push(method);
        }

        let end = self.peek_span();
        self.expect(&TokenKind::RBrace, "to close the contract body");

        Some(ContractDecl {
            name,
            kind,
            type_params,
            implements,
            properties,
            methods,
            shared,
            span: start.to(end),
        })
    }

    /// One method of a contract: a signature, and a body only in a `trait`.
    fn parse_contract_method(
        &mut self,
        kind: ContractKind,
        visibility: Visibility,
        is_static: bool,
        start: Span,
    ) -> Option<MethodDecl> {
        let name = self.expect_identifier("as the name of a method")?;
        let type_params = self.parse_type_params();
        self.expect(&TokenKind::LParen, "after the method name");
        let params = self.parse_params(false, false);
        self.expect(&TokenKind::RParen, "to close the parameter list");
        // A contract method's annotation is optional only when a body follows:
        // a `trait` default may infer its return; a signature-only member of
        // either contract kind has nothing to infer from
        // (`return-type-inference`).
        let had_colon = matches!(self.peek(), TokenKind::Colon);
        let return_type = self.parse_optional_return_type();
        let throws = self.parse_throws_clause();

        let has_body = matches!(self.peek(), TokenKind::LBrace);

        if is_static && has_body {
            let span = self.peek_span();
            self.error(
                codes::UNEXPECTED_TOKEN,
                span,
                "a static contract method declares a requirement, not a body",
                "static contract requirements are implemented by a class-level method",
                Some("remove the body and keep the return type declaration".into()),
            );
            return None;
        }

        if !has_body && return_type.is_none() && !had_colon {
            let span = self.peek_span();
            self.error(
                codes::MISSING_RETURN_TYPE,
                span,
                "missing return type on signature",
                "a signature without a body must declare its return type",
                Some(format!(
                    "write `{}(...): Void` if the method returns nothing",
                    name.name
                )),
            );
            self.synchronize();
            return None;
        }

        if has_body && kind == ContractKind::Contract {
            let span = self.peek_span();
            self.error(
                codes::UNEXPECTED_TOKEN,
                span,
                "a `contract` operation has no body",
                "a contract declares required signatures; a `trait` is the one that may carry reusable implementation",
                Some("write `trait` instead, or remove the body".into()),
            );
            return None;
        }

        let body = if has_body {
            Some(self.parse_block()?)
        } else {
            self.eat(&TokenKind::Semicolon);
            None
        };
        let end = body.as_ref().map(|b| b.span).unwrap_or(name.span);

        Some(MethodDecl {
            name,
            decorators: Vec::new(),
            type_params,
            is_override: false,
            is_final: false,
            is_static,
            params,
            return_type,
            throws,
            body,
            visibility,
            is_abstract: false,
            span: start.to(end),
        })
    }

    /// One member of a class body.
    ///
    /// Grammar: `#`-markers first, then modifiers
    /// (`visibility`/`static`/`abstract`/`final`/`inner`/`mut`), then the
    /// member itself — told apart by its first tokens: `construct`, `class`,
    /// or an identifier followed by `(` or `<` (method) or `:` (field).
    fn parse_class_member(&mut self, enclosing: ClassKind) -> Option<ClassMember> {
        let allow_abstract = enclosing == ClassKind::Abstract;
        let start = self.peek_span();

        let mut decorators = Vec::new();
        let mut is_override = false;
        loop {
            if matches!(self.peek(), TokenKind::At) {
                decorators.extend(self.parse_decorator_applications());
                continue;
            }
            // `#` markers and `@` applications occupy separate tokens and
            // remain separately represented even when both precede a method.
            if !matches!(self.peek(), TokenKind::Hash) {
                break;
            }
            let hash_span = self.peek_span();
            self.pos += 1;
            if self.eat_keyword(Keyword::Override) {
                is_override = true;
                continue;
            }
            let found = self.peek().description();
            self.error(
                codes::UNEXPECTED_TOKEN,
                hash_span.to(self.peek_span()),
                "unknown member marker",
                format!("found {found} after `#`"),
                Some("`#override` is the only member marker of the language".into()),
            );
            return None;
        }

        // The modifiers come first and apply to whatever follows.
        let visibility = self.parse_visibility();

        // `static` members live at class level, not in each instance, and
        // are reached through the type name.
        let is_static = self.eat_keyword(Keyword::Static);

        // Only meaningful inside an `abstract class`: every member there is
        // a signature, never a body, so the keyword itself does not carry
        // that on its own — it is written for each member all the same.
        let is_abstract = if allow_abstract {
            self.eat_keyword(Keyword::Abstract)
        } else if self.check_keyword(Keyword::Abstract) {
            let span = self.peek_span();
            self.error(
                codes::ABSTRACT_OUTSIDE_ABSTRACT_CLASS,
                span,
                "`abstract` is only valid inside an `abstract class`",
                "an ordinary class cannot declare abstract members",
                Some("mark the class itself `abstract class` to declare abstract methods".into()),
            );
            self.pos += 1;
            self.synchronize();
            return None;
        } else {
            false
        };
        // Legacy `override`: it is now the `#override` member marker.
        // Recognizing the old position lets the diagnostic name the
        // migration instead of reading as a stray keyword.
        if self.check_keyword(Keyword::Override) {
            let span = self.peek_span();
            self.error(
                codes::UNEXPECTED_TOKEN,
                span,
                "`override` is now written `#override`",
                "the marker goes on its own line above the method, without `fn`",
                Some("write `#override` above the method instead".into()),
            );
            self.pos += 1;
            is_override = true;
        }

        let is_final = self.eat_keyword(Keyword::Final);
        let is_inner = self.eat_keyword(Keyword::Inner);

        if is_abstract && is_final {
            self.error(
                codes::UNEXPECTED_TOKEN,
                start,
                "`abstract` and `final` cannot be combined",
                "an abstract member requires an implementation; `final` forbids it",
                Some("drop one of the two".into()),
            );
        }

        // `mut` before a method no longer exists: whether a method mutates
        // its receiver is inferred for the `inmut::strict` check. `mut`
        // still introduces a field, so only the method shape is rejected.
        if self.check_keyword(Keyword::Mut)
            && matches!(self.peek_at(1), TokenKind::Identifier(_))
            && matches!(self.peek_at(2), TokenKind::LParen | TokenKind::Lt)
        {
            let span = self.peek_span();
            self.error(
                codes::UNEXPECTED_TOKEN,
                span,
                "`mut` no longer applies to methods",
                "whether a method mutates its receiver is inferred from its body",
                Some("remove `mut`; the `inmut::strict` check still applies".into()),
            );
            self.pos += 1;
        }

        if self.check_keyword(Keyword::Construct) {
            self.reject_decorators(
                &decorators,
                "constructors are not decorator targets; decorate their parameters instead",
            );
            if is_override {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    start,
                    "`#override` applies only to instance methods",
                    "constructors are not inherited, so there is nothing to override",
                    None,
                );
            }
            if is_final {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    start,
                    "`final` does not apply to constructors",
                    "constructors are not inherited",
                    None,
                );
            }
            if is_inner {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    start,
                    "`inner` applies only to a nested `class`",
                    "a constructor already belongs to its class's instance",
                    None,
                );
            }
            return self
                .parse_construct(visibility.unwrap_or(Visibility::Public), start)
                .map(ClassMember::Construct);
        }

        // Nested class: `class` (static nested by default), `inner class`,
        // or `abstract class` when the enclosing class is abstract.
        if self.check_keyword(Keyword::Class) {
            if is_override {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    start,
                    "`#override` applies only to instance methods",
                    "a nested class is not an inherited implementation",
                    None,
                );
            }
            let kind = if is_abstract {
                ClassKind::Abstract
            } else {
                ClassKind::Class
            };
            return self.parse_class(false, kind).map(|mut c| {
                c.decorators = decorators;
                c.is_final = is_final;
                c.is_inner = is_inner;
                ClassMember::Class(c)
            });
        }

        if is_inner {
            self.error(
                codes::UNEXPECTED_TOKEN,
                start,
                "`inner` applies only to a nested `class`",
                "only a class member can capture the enclosing instance",
                None,
            );
            return None;
        }

        // `fn` inside a type body is the old method form; it still parses
        // so the diagnostic can name the migration.
        if self.check_keyword(Keyword::Fn) {
            let span = self.peek_span();
            self.error(
                codes::UNEXPECTED_TOKEN,
                span,
                "methods no longer use `fn`",
                "a method is written `name(params): Return`",
                Some("remove the `fn` keyword".into()),
            );
            self.pos += 1;
        }

        // A method is `ident (` or `ident <`; a field is `ident :`. `spawn` can
        // name a method: a declaration is never a `spawn` expression.
        if (matches!(self.peek(), TokenKind::Identifier(_)) || self.keyword_method_name().is_some())
            && matches!(self.peek_at(1), TokenKind::LParen | TokenKind::Lt)
        {
            if is_override && is_static {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    start,
                    "`#override` applies only to instance methods",
                    "a `static` member has no inherited implementation to replace",
                    None,
                );
            }
            return self
                .parse_method(
                    visibility.unwrap_or(Visibility::Public),
                    is_abstract,
                    is_override,
                    is_final,
                    is_static,
                    start,
                )
                .map(|mut method| {
                    method.decorators = decorators;
                    ClassMember::Method(method)
                });
        }

        if is_override {
            self.error(
                codes::UNEXPECTED_TOKEN,
                start,
                "`#override` applies only to instance methods",
                "a field is not an inherited implementation",
                None,
            );
        }
        if is_final {
            self.error(
                codes::UNEXPECTED_TOKEN,
                start,
                "`final` does not apply to fields",
                "attribute mutability is expressed with `inmut`",
                Some("write `inmut` instead".into()),
            );
        }

        self.parse_field(visibility, is_static, start)
            .map(|mut field| {
                field.decorators = decorators;
                ClassMember::Field(field)
            })
    }

    /// `public`, `private` or `protected`, if one is written.
    fn parse_visibility(&mut self) -> Option<Visibility> {
        let visibility = match self.peek() {
            TokenKind::Keyword(Keyword::Public) => Visibility::Public,
            TokenKind::Keyword(Keyword::Private) => Visibility::Private,
            TokenKind::Keyword(Keyword::Protected) => Visibility::Protected,
            _ => return None,
        };
        self.pos += 1;
        Some(visibility)
    }

    /// A field: `[visibility] [static] [mut|inmut|inmut::strict] name: Type [= expr];`
    ///
    /// Writing neither modifier means `public mut`
    /// (`ZIRK_LANGUAGE_SPEC.md` section 7). Both spellings produce the same
    /// member; only the flag remembers which was written.
    fn parse_field(
        &mut self,
        visibility: Option<Visibility>,
        is_static: bool,
        start: Span,
    ) -> Option<FieldDecl> {
        let mutability = if self.eat_keyword(Keyword::Mut) {
            Some(Mutability::Mutable)
        } else if self.eat_keyword(Keyword::Inmut) {
            // `strict` is contextual, recognized right after `inmut::`, the
            // same way `parse_let` handles it for local declarations.
            if self.eat(&TokenKind::ColonColon) {
                let is_strict =
                    matches!(self.peek(), TokenKind::Identifier(name) if name == "strict");
                if is_strict {
                    self.pos += 1;
                    Some(Mutability::Strict)
                } else {
                    let span = self.peek_span();
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        span,
                        "expected `strict` after `inmut::`",
                        "`inmut::strict` is the only qualified form of `inmut`",
                        None,
                    );
                    self.synchronize();
                    return None;
                }
            } else {
                Some(Mutability::Immutable)
            }
        } else {
            None
        };

        let name = self.expect_identifier("as the name of a field")?;
        self.expect(&TokenKind::Colon, "after the field name");
        let ty = self.parse_type()?;
        let default = if self.eat(&TokenKind::Assign) {
            Some(self.parse_expr()?)
        } else {
            None
        };
        let end = self.end_of_statement();

        Some(FieldDecl {
            name,
            decorators: Vec::new(),
            ty,
            visibility: visibility.unwrap_or(Visibility::Public),
            mutability: mutability.unwrap_or(Mutability::Mutable),
            explicit_modifiers: visibility.is_some() || mutability.is_some(),
            default,
            is_static,
            span: start.to(end),
        })
    }

    fn parse_construct(&mut self, visibility: Visibility, start: Span) -> Option<ConstructDecl> {
        self.eat_keyword(Keyword::Construct);

        self.expect(&TokenKind::LParen, "after `construct`");
        let params = self.parse_params(true, false);
        self.expect(&TokenKind::RParen, "to close the parameter list");
        let throws = self.parse_throws_clause();
        let body = self.parse_block()?;
        let span = start.to(body.span);

        Some(ConstructDecl {
            params,
            throws,
            body,
            visibility,
            span,
        })
    }

    /// A keyword that a method may still be called: a declaration is never
    /// read as the construct the keyword introduces.
    fn keyword_method_name(&self) -> Option<Keyword> {
        match self.peek() {
            TokenKind::Keyword(
                keyword @ (Keyword::Spawn | Keyword::Is | Keyword::Extends | Keyword::Implements),
            ) => Some(*keyword),
            _ => None,
        }
    }

    fn parse_method(
        &mut self,
        visibility: Visibility,
        is_abstract: bool,
        is_override: bool,
        is_final: bool,
        is_static: bool,
        start: Span,
    ) -> Option<MethodDecl> {
        let name = if let Some(keyword) = self.keyword_method_name() {
            let span = self.peek_span();
            self.pos += 1;
            Ident::new(keyword.as_str().to_string(), span)
        } else {
            self.expect_identifier("as the name of a method")?
        };
        let type_params = self.parse_type_params();
        self.expect(&TokenKind::LParen, "after the method name");
        let params = self.parse_params(false, false);
        self.expect(&TokenKind::RParen, "to close the parameter list");
        // An `abstract` method has no body to infer a return type from; a
        // concrete one may omit it (`return-type-inference`).
        let return_type = if is_abstract {
            Some(self.require_return_type(&name)?)
        } else {
            self.parse_optional_return_type()
        };
        let throws = self.parse_throws_clause();

        // An `abstract` method declares a signature and stops there.
        let body = if is_abstract {
            let end = self.peek_span();
            if matches!(self.peek(), TokenKind::LBrace) {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    end,
                    "an `abstract` method has no body",
                    "it declares the signature its subclasses must implement",
                    Some("remove the body, or remove `abstract`".into()),
                );
                return None;
            }
            self.eat(&TokenKind::Semicolon);
            None
        } else {
            Some(self.parse_block()?)
        };

        let end = body.as_ref().map(|b| b.span).unwrap_or(name.span);

        Some(MethodDecl {
            name,
            decorators: Vec::new(),
            type_params,
            is_override,
            is_final,
            is_static,
            params,
            return_type,
            throws,
            body,
            visibility,
            is_abstract,
            span: start.to(end),
        })
    }

    /// Skips to the end of a class member after an error inside one.
    fn synchronize_member(&mut self) {
        let mut depth = 0usize;
        while !self.at_eof() {
            match self.peek() {
                TokenKind::LBrace => {
                    depth += 1;
                    self.pos += 1;
                }
                TokenKind::RBrace => {
                    if depth == 0 {
                        // It closes the class body, which the caller consumes.
                        return;
                    }
                    depth -= 1;
                    self.pos += 1;
                    if depth == 0 {
                        return;
                    }
                }
                TokenKind::Semicolon if depth == 0 => {
                    self.pos += 1;
                    return;
                }
                _ => self.pos += 1,
            }
        }
    }

    fn parse_enum(&mut self, shared: bool) -> Option<EnumDecl> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Enum);

        let name = self.expect_identifier("after `enum`")?;
        let type_params = self.parse_type_params();
        self.expect(&TokenKind::LBrace, "after the enum name");

        let mut variants = Vec::new();
        while !matches!(self.peek(), TokenKind::RBrace) && !self.at_eof() {
            let Some(variant) = self.parse_enum_variant() else {
                break;
            };
            variants.push(variant);

            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }

        let end = self.peek_span();
        self.expect(&TokenKind::RBrace, "to close the enum body");

        Some(EnumDecl {
            name,
            type_params,
            variants,
            shared,
            span: start.to(end),
        })
    }

    /// One `enum` variant: a bare name, `Name(Type, ...)` with associated
    /// data, or `Name -> value` with an explicit mapping. Never more than one
    /// of those at once.
    fn parse_enum_variant(&mut self) -> Option<EnumVariant> {
        let start = self.peek_span();
        let mut name = self.expect_identifier("as an enum variant")?;
        // A variant is a member of its enum, not the declaration that a clash
        // between packages renames.
        name.name = zirk_ast::declared_name(&name.name).to_owned();

        if self.eat(&TokenKind::LParen) {
            let mut associated = Vec::new();
            if !matches!(self.peek(), TokenKind::RParen) {
                loop {
                    let field_start = self.peek_span();
                    let field_name = self.expect_identifier("as an associated field's name")?;
                    self.expect(&TokenKind::Colon, "after the associated field's name");
                    let ty = self.parse_type()?;
                    let field_end = ty.span;
                    associated.push(AssociatedField {
                        name: field_name,
                        ty,
                        span: field_start.to(field_end),
                    });
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            let end = self.peek_span();
            self.expect(&TokenKind::RParen, "to close the variant's associated data");
            return Some(EnumVariant {
                name,
                associated,
                mapping: None,
                span: start.to(end),
            });
        }

        if self.eat(&TokenKind::Arrow) {
            let mapping = self.parse_expr()?;
            let end = mapping.span();
            return Some(EnumVariant {
                name,
                associated: Vec::new(),
                mapping: Some(mapping),
                span: start.to(end),
            });
        }

        Some(EnumVariant {
            span: name.span,
            name,
            associated: Vec::new(),
            mapping: None,
        })
    }

    /// `type UserLookup = Result<User, LookupError>;`
    fn parse_type_alias(&mut self, shared: bool) -> Option<TypeAliasDecl> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Type);

        let name = self.expect_identifier("after `type`")?;
        let type_params = self.parse_type_params();
        self.expect(&TokenKind::Assign, "after the alias name");
        let target = self.parse_type()?;
        if matches!(self.peek(), TokenKind::LParen) {
            let span = self.peek_span();
            self.error(
                codes::UNEXPECTED_TOKEN,
                span,
                "function and constructor calls are not type atoms",
                "found a call after a type name or literal",
                Some("use a type name or write the supported literal directly".into()),
            );
            return None;
        }
        let end = self.end_of_statement();

        Some(TypeAliasDecl {
            name,
            type_params,
            target,
            shared,
            span: start.to(end),
        })
    }

    fn parse_fn(&mut self, shared: bool, is_unsafe: bool, is_const: bool) -> Option<FnDecl> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Fn);
        let is_generator = self.eat_keyword(Keyword::Gen);

        let name = self.expect_identifier(if is_generator {
            "after `fn gen`"
        } else {
            "after `fn`"
        })?;
        let type_params = self.parse_type_params();

        self.expect(&TokenKind::LParen, "after the function name");
        let params = self.parse_params(false, false);
        self.expect(&TokenKind::RParen, "to close the parameter list");

        let return_type = self.parse_optional_return_type();
        let throws = self.parse_throws_clause();

        let body = self.parse_block()?;
        let span = start.to(body.span);

        Some(FnDecl {
            name,
            decorators: Vec::new(),
            type_params,
            params,
            return_type,
            throws,
            body,
            shared,
            is_unsafe,
            is_const,
            is_generator,
            span,
        })
    }

    /// `extern "C" fn name(params): ReturnType;` — a bodyless native
    /// declaration (roadmap Phase 4e, `ADR-015-declaracion-extern.md`).
    fn parse_extern_fn(&mut self) -> Option<ExternFnDecl> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Extern);

        let convention_span = self.peek_span();
        let convention = if let TokenKind::Str(value) = self.peek().clone() {
            self.pos += 1;
            StrLit {
                value,
                span: convention_span,
            }
        } else {
            self.error(
                codes::UNEXPECTED_TOKEN,
                convention_span,
                "expected a calling-convention literal",
                format!("found {} after `extern`", self.peek().description()),
                Some("write `extern \"C\" fn ...`".into()),
            );
            self.synchronize();
            return None;
        };

        if convention.value != "C" {
            self.error(
                codes::EXTERN_BAD_CONVENTION,
                convention.span,
                "unsupported calling convention",
                format!("found `\"{}\"`", convention.value),
                Some("only `\"C\"` is accepted as an extern calling convention".into()),
            );
        }

        self.expect(
            &TokenKind::Keyword(Keyword::Fn),
            "after the convention literal",
        );
        let name = self.expect_identifier("after `fn`")?;

        self.expect(&TokenKind::LParen, "after the function name");
        let params = self.parse_params(false, false);
        self.expect(&TokenKind::RParen, "to close the parameter list");

        let return_type = self.require_return_type(&name)?;

        let span = if matches!(self.peek(), TokenKind::LBrace) {
            let body_span = self.peek_span();
            // A body IS parsed (not omitted from the grammar) so the
            // diagnostic can point at it precisely, per tasks.md 3.4.
            let body = self.parse_block();
            self.error(
                codes::EXTERN_HAS_BODY,
                body.map(|b| b.span).unwrap_or(body_span),
                "an `extern` declaration cannot have a body",
                "found a block after the extern signature",
                Some("end the declaration with `;` instead".into()),
            );
            start.to(body_span)
        } else {
            let semi_span = self.peek_span();
            self.expect(&TokenKind::Semicolon, "after an extern declaration");
            start.to(semi_span)
        };

        Some(ExternFnDecl {
            name,
            convention,
            params,
            return_type,
            span,
        })
    }

    /// The return type of a `fn` or method with a body, which may omit it
    /// (`return-type-inference`): `None` marks the signature for inference
    /// by the checker. When a `:` is written the type parses as usual —
    /// an explicit annotation stays the contract the body must satisfy.
    fn parse_optional_return_type(&mut self) -> Option<TypeRef> {
        if self.eat(&TokenKind::Colon) {
            return self.parse_type();
        }
        None
    }

    /// The mandatory return type of a signature with no body to infer from:
    /// `contract` members, `abstract` methods, `extern` declarations and
    /// `fn dec`.
    fn require_return_type(&mut self, name: &Ident) -> Option<TypeRef> {
        if self.eat(&TokenKind::Colon) {
            return self.parse_type();
        }

        let span = self.peek_span();
        self.error(
            codes::MISSING_RETURN_TYPE,
            span,
            "missing return type on signature",
            "a signature without a body must declare its return type",
            Some(format!(
                "write `fn {}(...): Void` if the function returns nothing",
                name.name
            )),
        );
        self.synchronize();
        None
    }

    /// `throws Type (| Type)*`, if present (roadmap Phase 4b) — absent for an
    /// ordinary function/method, which declares no exception effect.
    fn parse_throws_clause(&mut self) -> Option<TypeRef> {
        if !self.eat_keyword(Keyword::Throws) {
            return None;
        }
        self.parse_type()
    }

    /// Parameters, with the optional, default and variadic forms of
    /// `ZIRK_LANGUAGE_SPEC.md` section 6.
    fn parse_params(&mut self, allow_promotion: bool, allow_inference: bool) -> Vec<Param> {
        self.parse_param_list(allow_promotion, allow_inference, false)
    }

    /// Those of a decorator, which may have parameters with a default after the
    /// variadic one. An application gives them by name.
    fn parse_decorator_params(&mut self) -> Vec<Param> {
        self.parse_param_list(false, false, true)
    }

    fn parse_param_list(
        &mut self,
        allow_promotion: bool,
        allow_inference: bool,
        named_after_variadic: bool,
    ) -> Vec<Param> {
        let mut params: Vec<Param> = Vec::new();
        let mut variadic_at: Option<Span> = None;

        while !matches!(self.peek(), TokenKind::RParen) && !self.at_eof() {
            let decorators = if matches!(self.peek(), TokenKind::At) {
                self.parse_decorator_applications()
            } else {
                Vec::new()
            };
            let start = decorators
                .first()
                .map_or_else(|| self.peek_span(), |application| application.span);

            // A variadic that is not last would make the remaining parameters
            // unreachable by position.
            let by_name = named_after_variadic
                && params
                    .last()
                    .is_some_and(|last| last.variadic || last.default.is_some());
            if let Some(previous) = variadic_at.filter(|_| !by_name) {
                self.error(
                    codes::VARIADIC_NOT_LAST,
                    previous,
                    "the variadic parameter must be the last one",
                    "the parameters after it could never receive an argument",
                    Some("move `...` to the end of the list".into()),
                );
                break;
            }

            let visibility = self.parse_visibility();
            let mutability = if self.eat_keyword(Keyword::Mut) {
                Some(Mutability::Mutable)
            } else if self.eat_keyword(Keyword::Inmut) {
                if self.eat(&TokenKind::ColonColon) {
                    if matches!(self.peek(), TokenKind::Identifier(name) if name == "strict") {
                        self.pos += 1;
                        Some(Mutability::Strict)
                    } else {
                        self.error(
                            codes::UNEXPECTED_TOKEN,
                            self.peek_span(),
                            "expected `strict` after `inmut::`",
                            "`inmut::strict` is the only qualified form of `inmut`",
                            None,
                        );
                        return params;
                    }
                } else {
                    Some(Mutability::Immutable)
                }
            } else {
                None
            };
            let promoted = visibility.is_some() || mutability.is_some();
            if promoted && !allow_promotion {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    start,
                    "member modifiers apply only to `construct` parameters",
                    "this parameter is not in a class constructor",
                    Some(
                        "move the modifier to a class field, or use it on a `construct` parameter"
                            .into(),
                    ),
                );
            }

            let variadic = self.eat(&TokenKind::DotDotDot);

            let Some(name) = self.expect_identifier("as a parameter name") else {
                break;
            };

            // `name?: T` marks the parameter optional.
            let optional = self.eat(&TokenKind::Question);

            let ty = if self.eat(&TokenKind::Colon) {
                let Some(ty) = self.parse_type() else { break };
                ty
            } else if allow_inference {
                TypeRef::omitted(name.span)
            } else {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    self.peek_span(),
                    "expected `:` after the parameter name",
                    "function parameters require an explicit type",
                    None,
                );
                break;
            };

            let default = if self.eat(&TokenKind::Assign) {
                let Some(expr) = self.parse_expr() else { break };
                Some(expr)
            } else {
                None
            };

            // The last token, because the span of a value in parentheses does
            // not have them.
            let end = (default.as_ref()).map_or(ty.span, |_| self.tokens[self.pos - 1].span);
            if let Some(previous) = variadic_at.filter(|_| variadic || default.is_none()) {
                self.error(
                    codes::VARIADIC_NOT_LAST,
                    previous,
                    "only parameters with a default can follow the variadic one",
                    "an application gives them by name, and the positional values go to the variadic",
                    Some(format!("give `{}` a default, or move `...` to the end", name.name)),
                );
            }
            if variadic {
                variadic_at = Some(start.to(end));
            }

            params.push(Param {
                name,
                decorators,
                ty,
                promoted: promoted.then_some(PromotedParam {
                    visibility: visibility.unwrap_or(Visibility::Public),
                    mutability: mutability.unwrap_or(Mutability::Mutable),
                }),
                optional,
                default,
                variadic,
                span: start.to(end),
            });

            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }

        params
    }

    /// A type expression, admitting `A & B | C` with intersection precedence.
    ///
    /// One alternative is [`Self::parse_type_atom`]; this only adds the `|`
    /// loop around it, so a caller that never wants a union in its position
    /// (a generic argument, a `from` constraint) calls the atom directly
    /// instead.
    fn parse_type(&mut self) -> Option<TypeRef> {
        let start = self.peek_span();
        let first = self.parse_type_intersection()?;
        let mut check = first;
        if matches!(self.peek(), TokenKind::Pipe) {
            let mut union_with = Vec::new();
            while self.eat(&TokenKind::Pipe) {
                union_with.push(self.parse_type_intersection()?);
            }
            let end = union_with.last().map(|t| t.span).unwrap_or(check.span);
            let mut members = vec![check.to_type_expr()];
            members.extend(union_with.iter().map(TypeRef::to_type_expr));
            check.expression = Some(Box::new(TypeExpr::Union {
                members,
                span: start.to(end),
            }));
            check.union_with = union_with;
            check.span = start.to(end);
        }
        if self.eat_keyword(Keyword::Extends) {
            self.conditional_constraint += 1;
            let constraint = self.parse_type()?;
            self.conditional_constraint -= 1;
            let question = self.peek_span();
            if !self.eat(&TokenKind::Question) {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    question,
                    "expected `?` in conditional type",
                    format!("found {}", self.peek().description()),
                    None,
                );
                return None;
            }
            let yes = self.parse_type()?;
            let colon = self.peek_span();
            if !self.eat(&TokenKind::Colon) {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    colon,
                    "expected `:` in conditional type",
                    format!("found {}", self.peek().description()),
                    None,
                );
                return None;
            }
            let no = self.parse_type()?;
            let mut conditional = TypeRef::new(
                if check.grouped {
                    "conditional"
                } else {
                    "conditional-distributive"
                },
                start.to(no.span),
            );
            conditional.arguments = vec![check, constraint, yes, no];
            return Some(conditional);
        }
        Some(check)
    }

    /// Intersections bind more tightly than unions, matching the type grammar
    /// contract.
    fn parse_type_intersection(&mut self) -> Option<TypeRef> {
        let start = self.peek_span();
        let first = self.parse_type_atom()?;
        if !matches!(self.peek(), TokenKind::Amp) {
            return Some(first);
        }

        let mut intersection_with = Vec::new();
        while self.eat(&TokenKind::Amp) {
            intersection_with.push(self.parse_type_atom()?);
        }
        let end = intersection_with
            .last()
            .map(|ty| ty.span)
            .unwrap_or(first.span);
        let mut ty = first;
        let mut members = vec![ty.to_type_expr()];
        members.extend(intersection_with.iter().map(TypeRef::to_type_expr));
        ty.expression = Some(Box::new(TypeExpr::Intersection {
            members,
            span: start.to(end),
        }));
        ty.intersection_with = intersection_with;
        ty.span = start.to(end);
        Some(ty)
    }

    /// One alternative of a type: a name, its `<...>` arguments if generic,
    /// and a trailing `?`. Never a union on its own — see [`Self::parse_type`].
    fn parse_type_atom(&mut self) -> Option<TypeRef> {
        let span = self.peek_span();
        if let TokenKind::InterpolatedStr(parts) = self.peek().clone() {
            self.pos += 1;
            let mut encoded = String::from("template:");
            let mut arguments = Vec::new();
            let mut template_parts = Vec::new();
            for part in parts {
                match part {
                    StrPart::Literal(text) => {
                        encoded.push_str(&format!("L{}:{text}", text.len()));
                        template_parts.push(TemplateTypePart::Literal {
                            text,
                            // The lexer currently gives source spans to
                            // interpolation expressions. Fixed fragments use
                            // the containing interpolated type span.
                            span,
                        });
                    }
                    StrPart::Expr { text, span } => {
                        let type_name = text.trim();
                        if type_name.is_empty()
                            || !type_name
                                .chars()
                                .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '.')
                        {
                            self.error(
                                codes::UNEXPECTED_TOKEN,
                                span,
                                "template type interpolation must name a type",
                                format!("found `{type_name}`"),
                                Some("interpolate a type alias or type parameter".into()),
                            );
                            return None;
                        }
                        encoded.push_str(&format!("P{};", arguments.len()));
                        let interpolation = TypeRef::new(type_name, span);
                        arguments.push(interpolation.clone());
                        template_parts.push(TemplateTypePart::Interpolation {
                            ty: Box::new(interpolation),
                            span,
                        });
                    }
                }
            }
            let mut template = TypeRef::new(encoded, span);
            template.arguments = arguments;
            template.template = Some(Box::new(TemplateLiteralType {
                parts: template_parts,
                span,
            }));
            return Some(template);
        }
        if matches!(self.peek(), TokenKind::Identifier(name) if name == "keyof") {
            self.pos += 1;
            let argument = self.parse_type_atom()?;
            let mut operator = TypeRef::new("keyof", span.to(argument.span));
            operator.arguments.push(argument);
            return Some(operator);
        }
        if matches!(self.peek(), TokenKind::Identifier(name) if name == "infer") {
            self.pos += 1;
            let binding_span = self.peek_span();
            let TokenKind::Identifier(binding) = self.peek().clone() else {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    binding_span,
                    "expected an inferred type variable after `infer`",
                    format!("found {}", self.peek().description()),
                    None,
                );
                return None;
            };
            self.pos += 1;
            let mut inferred = TypeRef::new("infer", span.to(binding_span));
            inferred.arguments.push(TypeRef::new(binding, binding_span));
            if self.eat_keyword(Keyword::From) {
                let constraint = self.parse_type_atom()?;
                inferred.span = inferred.span.to(constraint.span);
                inferred.arguments.push(constraint);
            }
            return Some(inferred);
        }
        if matches!(self.peek(), TokenKind::LBrace) {
            return self.parse_object_type_shape();
        }
        if matches!(
            self.peek(),
            TokenKind::Identifier(name) if matches!(name.as_str(), "Date" | "Time" | "DateTime")
        ) && matches!(self.peek_at(1), TokenKind::LParen)
        {
            return self.parse_temporal_constructor_type();
        }
        if self.starts_temporal_type_literal() {
            let temporal = self.parse_temporal_type_literal()?;
            self.error(
                codes::UNEXPECTED_TOKEN,
                temporal.span,
                "temporal singleton types require their owning constructor",
                "found a bare ISO temporal value in type position",
                Some("use `Date(...)`, `Time(...)`, or `DateTime(Date(...), Time(...))`".into()),
            );
            return None;
        }
        if matches!(self.peek(), TokenKind::Identifier(name) if name == "const")
            && matches!(self.peek_at(1), TokenKind::LParen)
        {
            let span = self.peek_span();
            self.error(
                codes::UNEXPECTED_TOKEN,
                span,
                "singleton type values must be written as direct literals",
                "found call-shaped `const(...)` type syntax",
                Some(
                    "write the literal directly, for example `200` or `true`; use `Date(...)`, `Time(...)`, or `DateTime(...)` for temporal singleton values".into(),
                ),
            );
            return None;
        }
        if self.eat(&TokenKind::LParen) {
            if !self.enter() {
                self.leave();
                return None;
            }
            let Some(mut grouped) = self.parse_type() else {
                self.leave();
                return None;
            };
            let end = self.peek_span();
            if !self.eat(&TokenKind::RParen) {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    end,
                    "expected `)` to close grouped type",
                    format!("found {}", self.peek().description()),
                    matches!(self.peek(), TokenKind::Comma)
                        .then(|| "write the type of a tuple as `Tuple<A, B>`".into()),
                );
                self.leave();
                return None;
            }
            grouped.span = span.to(end);
            grouped.grouped = true;
            grouped.expression = Some(Box::new(TypeExpr::Group {
                expression: Box::new(grouped.to_type_expr()),
                span: span.to(end),
            }));
            self.leave();
            return Some(grouped);
        }
        match self.peek().clone() {
            TokenKind::Integer(value) => {
                self.pos += 1;
                return Some(TypeRef::literal(
                    TypeValue::Int(IntLit { value, span }),
                    span,
                ));
            }
            TokenKind::Minus if matches!(self.peek_at(1), TokenKind::Integer(_)) => {
                self.pos += 1;
                let TokenKind::Integer(value) = self.peek().clone() else {
                    unreachable!("lookahead established a signed integer type literal")
                };
                self.pos += 1;
                let Some(value) = value.checked_neg() else {
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        span,
                        "negative integer type literal is out of range",
                        "the value cannot be represented by the compiler's exact integer literal model",
                        None,
                    );
                    return None;
                };
                let end = self.tokens[self.pos - 1].span;
                return Some(TypeRef::literal(
                    TypeValue::Int(IntLit {
                        value,
                        span: span.to(end),
                    }),
                    span.to(end),
                ));
            }
            TokenKind::Float(literal) => {
                self.pos += 1;
                return Some(TypeRef::literal(
                    TypeValue::Float(FloatLit {
                        text: literal.text,
                        width: literal.width,
                        span,
                    }),
                    span,
                ));
            }
            TokenKind::Duration(literal, unit) => {
                self.pos += 1;
                return Some(TypeRef::literal(
                    TypeValue::Duration(DurationLit {
                        nanos: duration_nanos(&literal.text, unit),
                        span,
                    }),
                    span,
                ));
            }
            TokenKind::Str(value) => {
                self.pos += 1;
                return Some(TypeRef::literal(
                    TypeValue::String(StrLit { value, span }),
                    span,
                ));
            }
            TokenKind::Char(value) => {
                self.pos += 1;
                return Some(TypeRef::literal(
                    TypeValue::Char(CharLit { value, span }),
                    span,
                ));
            }
            TokenKind::Keyword(Keyword::True | Keyword::False) => {
                let value = matches!(self.peek(), TokenKind::Keyword(Keyword::True));
                self.pos += 1;
                return Some(TypeRef::literal(
                    TypeValue::Boolean(BoolLit { value, span }),
                    span,
                ));
            }
            TokenKind::Keyword(Keyword::Null) => {
                self.pos += 1;
                return Some(TypeRef::literal(TypeValue::Null(NullLit { span }), span));
            }
            _ => {}
        }
        let name = match self.peek().clone() {
            TokenKind::Identifier(name) => {
                self.pos += 1;
                name
            }
            // `Pin<T>` is a Phase 4e built-in generic type. The name is a
            // keyword, but it is still valid in type position.
            TokenKind::Keyword(Keyword::Pin) => {
                self.pos += 1;
                "Pin".to_string()
            }
            _ => {
                let found = self.peek().description();
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    span,
                    "expected a type",
                    format!("found {found}"),
                    Some("the available types are Void, Int32, Boolean and String".into()),
                );
                return None;
            }
        };

        // `Fn(P...) => R` / `Function(P...) => R` (roadmap Phase 4d):
        // a real callable type in every position a type may appear.
        if (name == "Fn" || name == "Function") && matches!(self.peek(), TokenKind::LParen) {
            return self.parse_function_type(name, span);
        }

        // `Outer.Nested` — a nested class is named through its enclosing
        // one, each `.` segment an identifier.
        let mut name = name;
        while matches!(self.peek(), TokenKind::Dot)
            && matches!(self.peek_at(1), TokenKind::Identifier(_))
        {
            self.pos += 1;
            if let TokenKind::Identifier(segment) = self.peek().clone() {
                self.pos += 1;
                name.push('.');
                name.push_str(&segment);
            }
        }

        let arguments = if matches!(self.peek(), TokenKind::Lt) {
            self.parse_type_args()?
        } else {
            Vec::new()
        };

        // `T[n]` — an allocation-only fixed-size array declaration
        // (`range-syntax-and-collection-expansion`). Rewritten into
        // `Array<T>` carrying the constant length.
        if matches!(self.peek(), TokenKind::LBracket)
            && matches!(self.peek_at(1), TokenKind::Integer(_))
        {
            self.pos += 1; // `[`
            let size_span = self.peek_span();
            let value = match self.peek().clone() {
                TokenKind::Integer(value) => {
                    self.pos += 1;
                    value
                }
                _ => unreachable!("guarded by the match above"),
            };
            let end = self.peek_span();
            if !self.expect(&TokenKind::RBracket, "to close the fixed-array size") {
                return None;
            }
            let mut element = TypeRef::new(name, span);
            element.arguments = arguments;
            let mut array = TypeRef::new("Array", span.to(end));
            array.fixed_size = Some(IntLit {
                value,
                span: size_span,
            });
            array.arguments = vec![element];
            // `T[n]?` is `T[n] | Null`.
            if self.conditional_constraint == 0 && matches!(self.peek(), TokenKind::Question) {
                array.span = span.to(self.peek_span());
                array.nullable = true;
                self.pos += 1;
            }
            return Some(array);
        }

        if self.eat(&TokenKind::LBracket) {
            let key = self.parse_type()?;
            let end = self.peek_span();
            if !self.expect(&TokenKind::RBracket, "to close indexed access") {
                return None;
            }
            let mut receiver = TypeRef::new(name, span);
            receiver.arguments = arguments;
            let mut indexed = TypeRef::new("indexed", span.to(end));
            indexed.arguments = vec![receiver, key];
            return Some(indexed);
        }

        // `T?` is `T | Null`, per `ZIRK_LANGUAGE_SPEC.md` section 4.
        if self.conditional_constraint == 0 && matches!(self.peek(), TokenKind::Question) {
            let end = self.peek_span();
            self.pos += 1;
            let mut ty = TypeRef::nullable(name, span.to(end));
            ty.arguments = arguments;
            return Some(ty);
        }

        let mut ty = TypeRef::new(name, span);
        ty.arguments = arguments;
        Some(ty)
    }

    fn starts_temporal_type_literal(&self) -> bool {
        let start = self.peek_span().start as usize;
        let bytes = self.source.text().as_bytes();
        let Some(rest) = bytes.get(start..) else {
            return false;
        };
        (rest.len() >= 5 && rest[..4].iter().all(u8::is_ascii_digit) && rest[4] == b'-')
            || (rest.len() >= 3 && rest[..2].iter().all(u8::is_ascii_digit) && rest[2] == b':')
    }

    fn parse_temporal_type_literal(&mut self) -> Option<TypeRef> {
        let start_span = self.peek_span();
        let start = start_span.start as usize;
        let bytes = self.source.text().as_bytes();
        let mut end = start;
        while let Some(byte) = bytes.get(end)
            && (byte.is_ascii_digit() || matches!(byte, b'-' | b':' | b'.' | b'T'))
        {
            end += 1;
        }
        if end >= start + 10 && bytes.get(start + 4) == Some(&b'-') {
            let mut time_start = end;
            if bytes.get(time_start) == Some(&b' ') {
                time_start += 1;
                while bytes.get(time_start) == Some(&b' ') {
                    time_start += 1;
                }
            }
            if bytes
                .get(time_start..time_start + 3)
                .is_some_and(|time| time[..2].iter().all(u8::is_ascii_digit) && time[2] == b':')
            {
                end = time_start + 3;
                while let Some(byte) = bytes.get(end)
                    && (byte.is_ascii_digit() || matches!(byte, b':' | b'.'))
                {
                    end += 1;
                }
            }
        }
        let text = self.source.text().get(start..end)?.to_string();
        let kind = if text.as_bytes().get(4) == Some(&b'-') && text.len() > 10 {
            TemporalType::DateTime
        } else if text.as_bytes().get(4) == Some(&b'-') {
            TemporalType::Date
        } else {
            TemporalType::Time
        };
        let mut last_span = start_span;
        while self.pos < self.tokens.len()
            && (self.peek_span().start as usize) < end
            && (self.peek_span().end as usize) <= end
        {
            last_span = self.peek_span();
            self.pos += 1;
        }
        let span = start_span.to(last_span);
        let mut reference = TypeRef::literal(TypeValue::Temporal { kind, text }, span);
        reference.expression = Some(Box::new(TypeExpr::Value {
            value: reference
                .value
                .clone()
                .expect("literal value was just assigned"),
            span,
        }));
        Some(reference)
    }

    fn parse_temporal_constructor_type(&mut self) -> Option<TypeRef> {
        let (kind, text, span) = self.parse_temporal_constructor_value()?;
        let mut reference = TypeRef::literal(TypeValue::Temporal { kind, text }, span);
        reference.expression = Some(Box::new(TypeExpr::Value {
            value: reference
                .value
                .clone()
                .expect("literal value was just assigned"),
            span,
        }));
        Some(reference)
    }

    fn parse_temporal_constructor_value(&mut self) -> Option<(TemporalType, String, Span)> {
        let start = self.peek_span();
        let TokenKind::Identifier(name) = self.peek().clone() else {
            return None;
        };
        self.pos += 1;
        if !self.eat(&TokenKind::LParen) {
            self.error(
                codes::UNEXPECTED_TOKEN,
                self.peek_span(),
                "expected `(` after temporal constructor",
                format!("found {}", self.peek().description()),
                None,
            );
            return None;
        }

        let (kind, text) = match name.as_str() {
            "Date" => {
                let values = self.parse_temporal_integer_arguments(3, 3)?;
                let [year, month, day] = values.as_slice() else {
                    unreachable!("Date requires exactly three components")
                };
                if !(0..=9999).contains(year)
                    || !(1..=12).contains(month)
                    || !(1..=31).contains(day)
                {
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        start,
                        "temporal constructor components are out of range",
                        "Date type values require a four-digit year, month 1–12, and day 1–31",
                        Some("use a valid `Date(year, month, day)` constructor".into()),
                    );
                    return None;
                }
                (TemporalType::Date, format!("{year:04}-{month:02}-{day:02}"))
            }
            "Time" => {
                let values = self.parse_temporal_integer_arguments(2, 4)?;
                let hour = values[0];
                let minute = values[1];
                let second = values.get(2).copied().unwrap_or(0);
                let nanos = values.get(3).copied().unwrap_or(0);
                if !(0..=23).contains(&hour)
                    || !(0..=59).contains(&minute)
                    || !(0..=59).contains(&second)
                    || !(0..=999_999_999).contains(&nanos)
                {
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        start,
                        "temporal constructor components are out of range",
                        "Time type values require hour 0–23, minute/second 0–59, and nanoseconds 0–999999999",
                        Some("use a valid `Time(hour, minute, second?, nanosecond?)` constructor".into()),
                    );
                    return None;
                }
                let mut text = format!("{hour:02}:{minute:02}");
                if values.len() >= 3 || nanos != 0 {
                    text.push_str(&format!(":{second:02}"));
                }
                if nanos != 0 {
                    let fraction = format!("{nanos:09}");
                    text.push('.');
                    text.push_str(fraction.trim_end_matches('0'));
                }
                (TemporalType::Time, text)
            }
            "DateTime" => {
                let (date_kind, date, _) = self.parse_temporal_constructor_value()?;
                if date_kind != TemporalType::Date || !self.eat(&TokenKind::Comma) {
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        self.peek_span(),
                        "DateTime type values require a Date and a Time constructor",
                        "expected `DateTime(Date(...), Time(...))`",
                        Some("pass direct `Date(...)` and `Time(...)` constructor values".into()),
                    );
                    return None;
                }
                let (time_kind, time, _) = self.parse_temporal_constructor_value()?;
                if time_kind != TemporalType::Time {
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        self.peek_span(),
                        "DateTime type values require a Date and a Time constructor",
                        "the second argument must be `Time(...)`",
                        Some("pass `DateTime(Date(...), Time(...))`".into()),
                    );
                    return None;
                }
                (TemporalType::DateTime, format!("{date} {time}"))
            }
            _ => {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    start,
                    "DateTime type values accept only direct Date and Time constructors",
                    format!("found `{name}(...)`"),
                    Some(
                        "write `DateTime(Date(...), Time(...))` with integer literal components"
                            .into(),
                    ),
                );
                return None;
            }
        };

        let close = self.peek_span();
        if !self.eat(&TokenKind::RParen) {
            self.error(
                codes::UNEXPECTED_TOKEN,
                close,
                "expected `)` to close temporal constructor",
                format!("found {}", self.peek().description()),
                None,
            );
            return None;
        }
        let end = self.tokens[self.pos - 1].span;
        Some((kind, text, start.to(end)))
    }

    fn parse_temporal_integer_arguments(&mut self, min: usize, max: usize) -> Option<Vec<i128>> {
        let mut values = Vec::new();
        loop {
            let span = self.peek_span();
            let sign = if self.eat(&TokenKind::Minus) { -1 } else { 1 };
            let TokenKind::Integer(value) = self.peek().clone() else {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    span,
                    "temporal constructors in type position accept integer literals only",
                    format!("found {}", self.peek().description()),
                    Some("write fixed numeric components in `Date(...)` or `Time(...)`".into()),
                );
                return None;
            };
            self.pos += 1;
            let Some(value) = (if sign < 0 {
                value.checked_neg()
            } else {
                Some(value)
            }) else {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    span,
                    "temporal constructor component is out of range",
                    "the integer literal cannot be represented as a signed temporal component",
                    None,
                );
                return None;
            };
            values.push(value);
            if values.len() > max {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    span,
                    "too many temporal constructor components",
                    format!("this constructor accepts at most {max} integer literals"),
                    None,
                );
                return None;
            }
            if !self.eat(&TokenKind::Comma) || matches!(self.peek(), TokenKind::RParen) {
                break;
            }
        }
        if values.len() < min {
            self.error(
                codes::UNEXPECTED_TOKEN,
                self.peek_span(),
                "too few temporal constructor components",
                format!("this constructor requires at least {min} integer literals"),
                None,
            );
            return None;
        }
        Some(values)
    }

    fn parse_object_type_shape(&mut self) -> Option<TypeRef> {
        if !self.enter() {
            self.leave();
            return None;
        }
        let result = self.parse_object_type_shape_inner();
        self.leave();
        result
    }

    fn parse_object_type_shape_inner(&mut self) -> Option<TypeRef> {
        let start = self.peek_span();
        self.pos += 1; // `{`
        let mapped_readonly = if matches!(self.peek(), TokenKind::Keyword(Keyword::Inmut))
            && matches!(self.peek_at(1), TokenKind::LBracket)
        {
            self.pos += 1;
            1
        } else if matches!(self.peek(), TokenKind::Keyword(Keyword::Mut))
            && matches!(self.peek_at(1), TokenKind::LBracket)
        {
            self.pos += 1;
            2
        } else {
            0
        };
        if matches!(self.peek(), TokenKind::LBracket) {
            self.pos += 1;
            let key_span = self.peek_span();
            let TokenKind::Identifier(key_name) = self.peek().clone() else {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    key_span,
                    "expected mapped type key variable",
                    format!("found {}", self.peek().description()),
                    None,
                );
                return None;
            };
            self.pos += 1;
            if !self.eat_keyword(Keyword::In) {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    self.peek_span(),
                    "expected `in` in mapped type",
                    format!("found {}", self.peek().description()),
                    None,
                );
                return None;
            }
            let keys = self.parse_type()?;
            let remap = if self.eat_keyword(Keyword::As) {
                Some(self.parse_type()?)
            } else {
                None
            };
            if !self.expect(&TokenKind::RBracket, "to close mapped type key") {
                return None;
            }
            let optional = if self.eat(&TokenKind::Question) {
                1
            } else if self.eat(&TokenKind::Not) {
                2
            } else {
                0
            };
            if !self.expect(&TokenKind::Colon, "before mapped type value") {
                return None;
            }
            let value = self.parse_type()?;
            let end = self.peek_span();
            if !self.expect(&TokenKind::RBrace, "to close mapped type") {
                return None;
            }
            let mut mapped = TypeRef::new(
                format!("mapped:{key_name}:{mapped_readonly}:{optional}"),
                start.to(end),
            );
            mapped.arguments.push(keys);
            mapped
                .arguments
                .push(remap.unwrap_or_else(|| TypeRef::new("<same-key>", key_span)));
            mapped.arguments.push(value);
            return Some(mapped);
        }
        if mapped_readonly != 0 {
            self.error(
                codes::UNEXPECTED_TOKEN,
                start,
                "`inmut`/`mut` modifiers in a type shape require a mapped member",
                "expected `[Key in Keys]`",
                None,
            );
            return None;
        }
        let mut properties = Vec::new();
        let mut names = HashSet::new();
        while !matches!(self.peek(), TokenKind::RBrace) && !self.at_eof() {
            let property_start = self.peek_span();
            let readonly = if self.eat_keyword(Keyword::Inmut) {
                if self.eat(&TokenKind::ColonColon) {
                    if matches!(self.peek(), TokenKind::Identifier(name) if name == "strict") {
                        self.pos += 1;
                    } else {
                        self.error(
                            codes::UNEXPECTED_TOKEN,
                            self.peek_span(),
                            "expected `strict` after `inmut::` in a type shape",
                            "`inmut::strict` is the only qualified immutable property modifier",
                            None,
                        );
                        return None;
                    }
                }
                true
            } else {
                self.eat_keyword(Keyword::Mut);
                false
            };
            let name = self.expect_identifier("as a structural type property")?;
            if !names.insert(name.name.clone()) {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    name.span,
                    format!("duplicate structural property `{}`", name.name),
                    "each property name can appear only once in a type shape",
                    None,
                );
            }
            let optional = self.eat(&TokenKind::Question);
            if !self.expect(&TokenKind::Colon, "after a structural property name") {
                return None;
            }
            let ty = self.parse_type()?;
            let property_span = property_start.to(ty.span);
            properties.push(TypeShapeProperty {
                name,
                optional,
                readonly,
                ty,
                span: property_span,
            });
            if !self.eat(&TokenKind::Comma)
                && !self.eat(&TokenKind::Semicolon)
                && !matches!(self.peek(), TokenKind::RBrace)
            {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    self.peek_span(),
                    "expected `,`, `;`, or `}` after a structural property",
                    format!("found {}", self.peek().description()),
                    None,
                );
                return None;
            }
        }
        let end = self.peek_span();
        if !self.eat(&TokenKind::RBrace) {
            self.error(
                codes::UNEXPECTED_TOKEN,
                end,
                "expected `}` to close structural type",
                format!("found {}", self.peek().description()),
                None,
            );
            return None;
        }
        let span = start.to(end);
        let mut reference = TypeRef::new("<object>", span);
        reference.expression = Some(Box::new(TypeExpr::Object { properties, span }));
        Some(reference)
    }

    /// `Fn(P...) => R` or `Function(P...) => R` in type position (roadmap
    /// Phase 4d) — `name` is already consumed, `(` is next.
    fn parse_function_type(&mut self, name: String, start: Span) -> Option<TypeRef> {
        if !self.enter() {
            self.leave();
            return None;
        }
        let result = self.parse_function_type_inner(name, start);
        self.leave();
        result
    }

    fn parse_function_type_inner(&mut self, name: String, start: Span) -> Option<TypeRef> {
        self.pos += 1; // `(`

        let mut params = Vec::new();
        if !matches!(self.peek(), TokenKind::RParen) {
            while let Some(param) = self.parse_fn_type_param() {
                params.push(param);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
        }

        if !self.expect(
            &TokenKind::RParen,
            "to close the callable type's parameters",
        ) {
            return None;
        }

        if !self.expect(&TokenKind::FatArrow, "after a callable type's parameters") {
            return None;
        }

        let returns = self.parse_type()?;
        let end = returns.span;

        Some(TypeRef::function(
            name,
            FnTypeRef {
                params,
                returns: Box::new(returns),
            },
            start.to(end),
        ))
    }

    /// One parameter of a written `Fn(...)` type: `T`, `name: T`, `name?: T`,
    /// or `...name: T`. A label needs two tokens of lookahead
    /// ([`Self::peek_at`]) to tell apart from a bare type: `String` alone is
    /// a type, `name: String` is a labeled one, and only the token after the
    /// identifier (`:`, or `?` then `:`) says which.
    fn parse_fn_type_param(&mut self) -> Option<FnTypeParamRef> {
        let start = self.peek_span();
        let variadic = self.eat(&TokenKind::DotDotDot);

        let labeled = matches!(self.peek(), TokenKind::Identifier(_))
            && (matches!(self.peek_at(1), TokenKind::Colon)
                || (matches!(self.peek_at(1), TokenKind::Question)
                    && matches!(self.peek_at(2), TokenKind::Colon)));

        let (label, optional) = if labeled {
            let name = self.expect_identifier("as a callable type's parameter label")?;
            let optional = self.eat(&TokenKind::Question);
            self.pos += 1; // `:`
            (Some(name), optional)
        } else {
            (None, false)
        };

        let ty = self.parse_type()?;
        let end = ty.span;

        Some(FnTypeParamRef {
            label,
            optional,
            variadic,
            ty,
            span: start.to(end),
        })
    }

    /// `<Int32, String>` in `Map<Int32, String>`, the `<` already consumed by
    /// the caller having peeked it.
    fn parse_type_args(&mut self) -> Option<Vec<TypeRef>> {
        let arguments = if self.enter() {
            self.parse_type_arg_list()
        } else {
            self.skip_type_tokens();
            None
        };
        self.leave();
        arguments
    }

    /// Drops the rest of a type that nests too deeply, so that the levels
    /// already open end without reading it again.
    fn skip_type_tokens(&mut self) {
        self.pending_gt = None;
        while matches!(
            self.peek(),
            TokenKind::Identifier(_)
                | TokenKind::Lt
                | TokenKind::Gt
                | TokenKind::Shr
                | TokenKind::Comma
                | TokenKind::Dot
                | TokenKind::Question
                | TokenKind::Pipe
                | TokenKind::Amp
        ) {
            self.pos += 1;
        }
    }

    fn parse_type_arg_list(&mut self) -> Option<Vec<TypeRef>> {
        self.pos += 1; // `<`

        let mut arguments = Vec::new();
        if !self.check_gt() {
            loop {
                // Type arguments admit full expressions (`Box<A | B>` and
                // `Box<A & B>`); `check_gt` still handles nested `>>`.
                arguments.push(self.parse_type()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
        }

        if !self.eat_gt() {
            let span = self.peek_span();
            let found = self.peek().description();
            self.error(
                codes::UNEXPECTED_TOKEN,
                span,
                "expected `>` to close the type arguments",
                format!("found {found}"),
                None,
            );
            return None;
        }

        Some(arguments)
    }

    /// `<T from A & B, U>` on a class, function or method, absent when the
    /// declaration is not generic.
    fn parse_type_params(&mut self) -> Vec<TypeParam> {
        if !matches!(self.peek(), TokenKind::Lt) {
            return Vec::new();
        }
        self.pos += 1; // `<`

        let mut params = Vec::new();
        loop {
            let start = self.peek_span();
            let variance = if self.eat_keyword(Keyword::In) {
                Variance::In
            } else if self.eat_keyword(Keyword::Out) {
                Variance::Out
            } else {
                Variance::Invariant
            };
            let Some(name) = self.expect_identifier("as a type parameter") else {
                break;
            };

            let mut constraints = Vec::new();
            if self.eat_keyword(Keyword::From) {
                while let Some(constraint) = self.parse_type_atom() {
                    constraints.push(constraint);
                    if !self.eat(&TokenKind::Amp) {
                        break;
                    }
                }
            }

            let default = if self.eat(&TokenKind::Assign) {
                let Some(ty) = self.parse_type() else {
                    break;
                };
                Some(ty)
            } else {
                None
            };

            let end = default
                .as_ref()
                .or_else(|| constraints.last())
                .map(|c| c.span)
                .unwrap_or(name.span);
            params.push(TypeParam {
                name,
                variance,
                constraints,
                default,
                span: start.to(end),
            });

            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }

        if !self.eat_gt() {
            let span = self.peek_span();
            let found = self.peek().description();
            self.error(
                codes::UNEXPECTED_TOKEN,
                span,
                "expected `>` to close the type parameters",
                format!("found {found}"),
                None,
            );
        }

        params
    }

    // --- Statements -------------------------------------------------------

    fn parse_block(&mut self) -> Option<Block> {
        if !self.enter() {
            self.leave();
            return None;
        }
        let parsed = self.parse_block_nested();
        self.leave();
        parsed
    }

    fn parse_block_nested(&mut self) -> Option<Block> {
        let start = self.peek_span();

        if !self.eat(&TokenKind::LBrace) {
            let found = self.peek().description();
            self.error(
                codes::MISSING_BRACES,
                start,
                "expected a block enclosed in braces",
                format!("found {found}"),
                Some("bodies always go between `{` and `}`".into()),
            );
            return None;
        }

        let mut statements = Vec::new();
        while !matches!(self.peek(), TokenKind::RBrace) && !self.at_eof() {
            let before = self.pos;

            if let Some(stmt) = self.parse_stmt() {
                statements.push(stmt);
            }

            // Progress guarantee: if an error branch consumed nothing,
            // advancing prevents an infinite loop.
            if self.pos == before {
                self.pos += 1;
            }
        }

        let end = self.peek_span();
        self.expect(&TokenKind::RBrace, "to close the block");

        Some(Block {
            statements,
            span: start.to(end),
        })
    }

    fn parse_stmt(&mut self) -> Option<Stmt> {
        if self.check_keyword(Keyword::Mut) || self.check_keyword(Keyword::Inmut) {
            return self.parse_let();
        }
        if self.check_keyword(Keyword::If) {
            return self.parse_if().map(Stmt::If);
        }
        if self.check_keyword(Keyword::While) {
            return self.parse_while();
        }
        if self.check_keyword(Keyword::Loop) {
            return self.parse_loop();
        }
        if self.check_keyword(Keyword::Do) {
            return self.parse_do_while();
        }
        if self.check_keyword(Keyword::For) {
            return self.parse_for();
        }
        if self.check_keyword(Keyword::Break) || self.check_keyword(Keyword::Continue) {
            return self.parse_jump();
        }
        if self.check_keyword(Keyword::Return) {
            return self.parse_return();
        }
        if self.check_keyword(Keyword::Yield) {
            return self.parse_yield();
        }
        if self.check_keyword(Keyword::Throw) {
            return self.parse_throw();
        }
        if self.check_keyword(Keyword::Try) {
            return self.parse_try();
        }
        if self.check_keyword(Keyword::Unsafe) {
            return self.parse_unsafe_block().map(Stmt::Unsafe);
        }
        if self.check_keyword(Keyword::Commit) {
            return self.parse_commit_block().map(Stmt::Commit);
        }
        if self.check_keyword(Keyword::Concurrent) {
            return self.parse_concurrent().map(Stmt::Concurrent);
        }
        if self.check_keyword(Keyword::Parallel) {
            return self.parse_parallel_block().map(Stmt::Parallel);
        }
        // A local class: `class` / `final class` / `abstract class` inside a
        // body, scoped to its block.
        if self.check_keyword(Keyword::Class)
            || (self.check_keyword(Keyword::Final)
                && self.peek_at(1) == &TokenKind::Keyword(Keyword::Class))
            || (self.check_keyword(Keyword::Abstract)
                && self.peek_at(1) == &TokenKind::Keyword(Keyword::Class))
        {
            let is_final = self.eat_keyword(Keyword::Final);
            let kind = if self.eat_keyword(Keyword::Abstract) {
                ClassKind::Abstract
            } else {
                ClassKind::Class
            };
            return self.parse_class(false, kind).map(|mut c| {
                c.is_final = is_final;
                Stmt::LocalClass(c)
            });
        }
        if matches!(self.peek(), TokenKind::LBrace) {
            return self.parse_block().map(Stmt::Block);
        }
        if self.report_if_from_another_phase() {
            return None;
        }

        self.parse_expr_or_assign()
    }

    /// `concurrent { ... }`. Direct single bindings become the branch list;
    /// nested declarations stay ordinary body statements and are not inferred
    /// later by the checker.
    fn parse_concurrent(&mut self) -> Option<ConcurrentBlock> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Concurrent);
        let body = self.parse_block()?;
        let bindings = body
            .statements
            .iter()
            .enumerate()
            .filter_map(|(statement_index, statement)| match statement {
                // Without an initializer there is nothing to run.
                Stmt::Let(let_stmt) if let_stmt.init.is_some() => match &let_stmt.pattern {
                    Pattern::Binding(name) => Some(ConcurrentBinding {
                        name: name.clone(),
                        statement_index,
                        span: let_stmt.span,
                    }),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        Some(ConcurrentBlock {
            span: start.to(body.span),
            body,
            bindings,
        })
    }

    /// `parallel { ... }` / `parallel; name: expr; ... { ... }` (design D3).
    /// `parallel` is a leading token in a block position, so once it is seen
    /// the parser switches to option-header mode until `{`: an optional `;`
    /// begins a `name: expr` header, and further options are each preceded by
    /// another `;`. Parses in both statement and expression position — see
    /// [`Stmt::Parallel`]/[`Expr::Parallel`].
    fn parse_parallel_block(&mut self) -> Option<ParallelBlock> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Parallel);

        let mut options = Vec::new();
        while self.eat(&TokenKind::Semicolon) {
            let name = self.expect_identifier("in a `parallel` region option")?;
            self.expect(&TokenKind::Colon, "after the `parallel` region option name");
            let value = self.parse_expr_before_block()?;
            options.push((name, value));
        }

        let body = self.parse_block()?;
        Some(ParallelBlock {
            span: start.to(body.span),
            options,
            body,
        })
    }

    /// `while cond { }`
    fn parse_while(&mut self) -> Option<Stmt> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::While);

        let condition = self.parse_expr_before_block()?;
        let body = self.parse_block()?;
        let span = start.to(body.span);

        Some(Stmt::Loop(LoopStmt {
            kind: LoopKind::While,
            init: None,
            condition: Some(condition),
            step: None,
            body,
            span,
        }))
    }

    /// `loop { }`
    fn parse_loop(&mut self) -> Option<Stmt> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Loop);

        let body = self.parse_block()?;
        let span = start.to(body.span);

        Some(Stmt::Loop(LoopStmt {
            kind: LoopKind::Loop,
            init: None,
            condition: None,
            step: None,
            body,
            span,
        }))
    }

    /// `for init; cond; step { }` and `for x in iterable { }`, each with
    /// optional parentheses around the header.
    ///
    /// Both start with `for`, and which one it is only becomes clear after the
    /// binding.
    ///
    /// Without parentheses, what closes the header is the `{` of the body.
    /// That works because Zirk has no brace-delimited literal in expression
    /// position — records are built as `Type(...)` — so the ambiguity that
    /// forces other languages to require the parentheses never arises.
    fn parse_for(&mut self) -> Option<Stmt> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::For);

        // The parenthesis is optional, so it cannot be used to tell the two
        // forms apart: both are probed after consuming it.
        let parenthesized = self.eat(&TokenKind::LParen);

        // `for x in ...`: an identifier followed by `in`.
        if let TokenKind::Identifier(name) = self.peek().clone() {
            let binding_span = self.peek_span();
            if self.tokens.get(self.pos + 1).map(|t| &t.kind)
                == Some(&TokenKind::Keyword(Keyword::In))
            {
                self.pos += 2;
                let binding = Ident::new(name, binding_span);
                let iterable = self.parse_expr_before_block()?;
                if parenthesized {
                    self.expect(&TokenKind::RParen, "to close the `for` header");
                }
                let body = self.parse_block()?;
                let span = start.to(body.span);

                return Some(Stmt::ForIn(ForInStmt {
                    binding,
                    iterable,
                    body,
                    span,
                }));
            }
        }

        let init = if matches!(self.peek(), TokenKind::Semicolon) {
            self.pos += 1;
            None
        } else {
            let stmt = self.parse_stmt()?;
            Some(Box::new(stmt))
        };

        let condition = if matches!(self.peek(), TokenKind::Semicolon) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        self.expect(&TokenKind::Semicolon, "after the loop condition");

        // The step ends at the `{` of the body, or at the `)` when the header
        // was written with parentheses.
        let step = if self.header_ended(parenthesized) {
            None
        } else {
            self.block_follows += 1;
            let stmt = self.parse_simple_stmt();
            self.block_follows -= 1;
            Some(Box::new(stmt?))
        };
        if parenthesized {
            self.expect(&TokenKind::RParen, "to close the `for` header");
        }

        let body = self.parse_block()?;
        let span = start.to(body.span);

        Some(Stmt::Loop(LoopStmt {
            kind: LoopKind::For,
            init,
            condition,
            step,
            body,
            span,
        }))
    }

    /// Whether the `for` header is over, which depends on how it was opened.
    fn header_ended(&self, parenthesized: bool) -> bool {
        if parenthesized {
            matches!(self.peek(), TokenKind::RParen)
        } else {
            matches!(self.peek(), TokenKind::LBrace)
        }
    }

    /// `do { } while cond;`
    ///
    /// The body always runs once: the condition is checked after it, which is
    /// the only difference from `while` and is one edge in the lowering.
    fn parse_do_while(&mut self) -> Option<Stmt> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Do);

        let body = self.parse_block()?;
        self.expect_keyword(Keyword::While, "after the body of a `do`");
        let condition = self.parse_expr()?;
        let end = self.end_of_statement();

        Some(Stmt::Loop(LoopStmt {
            kind: LoopKind::DoWhile,
            init: None,
            condition: Some(condition),
            step: None,
            body,
            span: start.to(end),
        }))
    }

    /// A statement without a trailing semicolon, as used by the `for` step.
    fn parse_simple_stmt(&mut self) -> Option<Stmt> {
        self.parse_expr_or_assign()
    }

    fn parse_jump(&mut self) -> Option<Stmt> {
        let span = self.peek_span();
        let is_break = self.check_keyword(Keyword::Break);
        self.pos += 1;
        self.eat(&TokenKind::Semicolon);

        let jump = JumpStmt { span };
        Some(if is_break {
            Stmt::Break(jump)
        } else {
            Stmt::Continue(jump)
        })
    }

    fn parse_let(&mut self) -> Option<Stmt> {
        let start = self.peek_span();
        let mutability = if self.eat_keyword(Keyword::Mut) {
            Mutability::Mutable
        } else {
            self.eat_keyword(Keyword::Inmut);
            // `strict` is contextual, recognized by position right after
            // `inmut::`, the same way `value` is only special right before
            // `class`.
            if self.eat(&TokenKind::ColonColon) {
                let is_strict =
                    matches!(self.peek(), TokenKind::Identifier(name) if name == "strict");
                if is_strict {
                    self.pos += 1;
                    Mutability::Strict
                } else {
                    let span = self.peek_span();
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        span,
                        "expected `strict` after `inmut::`",
                        "`inmut::strict` is the only qualified form of `inmut`",
                        None,
                    );
                    self.synchronize();
                    return None;
                }
            } else {
                Mutability::Immutable
            }
        };

        let pattern = self.parse_pattern()?;

        // A comma-grouped declaration (roadmap Phase 4d): `mut first, second:
        // String;`. Kept as its own node (design D1/D2) rather than folding
        // this into `LetStmt` — the single-name path below is left untouched.
        // Only a bare binding pattern can start a comma-grouped list.
        if let Pattern::Binding(first) = &pattern
            && matches!(self.peek(), TokenKind::Comma)
        {
            return self.parse_multi_let(start, mutability, first.clone());
        }

        let mut ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        if let Some(ty) = &mut ty {
            self.parse_parenthesized_array_size(ty);
        }

        let init = if self.eat(&TokenKind::Assign) {
            Some(self.parse_expr()?)
        } else {
            None
        };

        // With neither a type nor an initializer there is no way to know it.
        if ty.is_none() && init.is_none() {
            let span = pattern.span();
            let name = pattern
                .binding_name()
                .map(|n| n.to_string())
                .unwrap_or_else(|| "_".to_string());
            self.error(
                codes::UNTYPED_DECLARATION,
                span,
                format!("cannot determine the type of `{}`", name),
                "the declaration has neither a type annotation nor an initial value",
                Some(format!(
                    "write `{}: Int32` or give it an initial value",
                    name
                )),
            );
        }

        let end = self.end_of_statement();

        Some(Stmt::Let(LetStmt {
            mutability,
            pattern,
            ty,
            init,
            span: start.to(end),
        }))
    }

    /// `Array<T>(n)` in a declaration: the same allocation as `T[n]`. Without
    /// this, `(n)` would be read as a statement of its own.
    fn parse_parenthesized_array_size(&mut self, ty: &mut TypeRef) {
        if ty.name != "Array"
            || ty.arguments.len() != 1
            || ty.fixed_size.is_some()
            || !matches!(self.peek(), TokenKind::LParen)
            || !matches!(self.peek_at(2), TokenKind::RParen)
        {
            return;
        }
        let &TokenKind::Integer(value) = self.peek_at(1) else {
            return;
        };
        self.pos += 1; // `(`
        let span = self.peek_span();
        self.pos += 2; // the size and `)`
        ty.fixed_size = Some(IntLit { value, span });
    }

    /// `mut first, second: String = a, b;` — the comma-grouped form of
    /// `Self::parse_let`, entered once a comma is seen after the first name.
    ///
    /// The initializer list's arity is preserved exactly as written, even
    /// when it does not match `names.len()`: the checker emits the targeted
    /// diagnostic (design D1/D5), not the parser.
    fn parse_multi_let(
        &mut self,
        start: Span,
        mutability: Mutability,
        first: Ident,
    ) -> Option<Stmt> {
        let mut names = vec![first];
        while self.eat(&TokenKind::Comma) {
            let name = self.expect_identifier("in a comma-separated declaration list")?;
            names.push(name);
        }

        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };

        let inits = if self.eat(&TokenKind::Assign) {
            let mut list = vec![self.parse_expr()?];
            while self.eat(&TokenKind::Comma) {
                list.push(self.parse_expr()?);
            }
            list
        } else {
            Vec::new()
        };

        if ty.is_none() && inits.is_empty() {
            let span = start.to(names.last().expect("at least one name").span);
            self.error(
                codes::UNTYPED_DECLARATION,
                span,
                "cannot determine the type of this declaration",
                "the declaration has neither a type annotation nor an initial value",
                Some("write a shared `: Type` or give every name an initial value".into()),
            );
        }

        let end = self.end_of_statement();

        Some(Stmt::MultiLet(MultiLetStmt {
            mutability,
            names,
            ty,
            inits,
            span: start.to(end),
        }))
    }

    fn parse_if(&mut self) -> Option<IfStmt> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::If);

        let condition = self.parse_expr_before_block()?;

        // The effect-only form of `LANGUAGE_SPEC` section 5: `if closed
        // return;` governs exactly one statement.
        let braceless = !matches!(self.peek(), TokenKind::LBrace);
        let then_branch = if braceless {
            self.parse_governed_statement()?
        } else {
            self.parse_block()?
        };

        // `else` over the braceless form would bring back the dangling-else
        // ambiguity, and the norm presents that form as an effect rather than
        // as a complete conditional.
        if braceless && self.check_keyword(Keyword::Else) {
            let span = self.peek_span();
            self.error(
                codes::UNEXPECTED_TOKEN,
                span,
                "an `if` without braces cannot have an `else`",
                "the form without braces governs one statement and nothing more",
                Some("wrap both branches in `{ }`".into()),
            );
            return None;
        }

        let else_branch = if self.eat_keyword(Keyword::Else) {
            if self.check_keyword(Keyword::If) {
                Some(ElseBranch::If(Box::new(self.parse_if()?)))
            } else {
                Some(ElseBranch::Block(self.parse_block()?))
            }
        } else {
            None
        };

        let end = match &else_branch {
            Some(ElseBranch::Block(b)) => b.span,
            Some(ElseBranch::If(i)) => i.span,
            None => then_branch.span,
        };

        Some(IfStmt {
            condition,
            then_branch,
            else_branch,
            span: start.to(end),
        })
    }

    /// The single statement an `if` without braces governs.
    ///
    /// It is wrapped in a block so nothing downstream has to know the form
    /// exists: scoping, flow analysis and lowering see the same shape they see
    /// for `if closed { return; }`, which is what it means.
    fn parse_governed_statement(&mut self) -> Option<Block> {
        let stmt = self.parse_stmt()?;
        let span = stmt.span();

        Some(Block {
            statements: vec![stmt],
            span,
        })
    }

    fn parse_return(&mut self) -> Option<Stmt> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Return);

        let value = if matches!(self.peek(), TokenKind::Semicolon | TokenKind::RBrace) {
            None
        } else {
            Some(self.parse_expr()?)
        };

        let end = self.end_of_statement();

        Some(Stmt::Return(ReturnStmt {
            value,
            span: start.to(end),
        }))
    }

    /// `yield expr;`. Whether it is inside a `fn gen` is the checker's
    /// question, as it is for `break` outside a loop.
    fn parse_yield(&mut self) -> Option<Stmt> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Yield);
        let value = self.parse_expr()?;
        let end = self.end_of_statement();
        Some(Stmt::Yield(YieldStmt {
            value,
            span: start.to(end),
        }))
    }

    /// `unsafe { ... }` (roadmap Phase 4e). Parses in both statement and
    /// expression position — see [`Stmt::Unsafe`]/[`Expr::Unsafe`].
    fn parse_unsafe_block(&mut self) -> Option<UnsafeBlock> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Unsafe);
        let body = self.parse_block()?;
        Some(UnsafeBlock {
            span: start.to(body.span),
            body,
        })
    }

    /// `commit { ... }` (roadmap Phase 4e). Parses anywhere `unsafe {}` does
    /// — whether it is nested inside an enclosing `unsafe` is the checker's
    /// job (design D3, tasks.md 3.3), not the grammar's.
    fn parse_commit_block(&mut self) -> Option<CommitBlock> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Commit);
        let body = self.parse_block()?;
        Some(CommitBlock {
            span: start.to(body.span),
            body,
        })
    }

    /// `throw expr;` / `throw;` (roadmap Phase 4b).
    ///
    /// Whether a bare `throw;` is legal (only directly inside a `catch`) is
    /// not a syntactic question — the checker decides it, the same way
    /// `break`/`continue` outside a loop parse fine and are rejected later.
    fn parse_throw(&mut self) -> Option<Stmt> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Throw);

        let value = if matches!(self.peek(), TokenKind::Semicolon | TokenKind::RBrace) {
            None
        } else {
            Some(self.parse_expr()?)
        };

        let end = self.end_of_statement();

        Some(Stmt::Throw(ThrowStmt {
            value,
            span: start.to(end),
        }))
    }

    /// `try { } catch Type(name) { } ... finally { }` (roadmap Phase 4b).
    fn parse_try(&mut self) -> Option<Stmt> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Try);

        let body = self.parse_block()?;

        let mut catches = Vec::new();
        while self.check_keyword(Keyword::Catch) {
            let catch_start = self.peek_span();
            self.eat_keyword(Keyword::Catch);

            let ty = self.parse_type()?;
            self.expect(&TokenKind::LParen, "after the caught type");
            let binding = self.expect_identifier("naming the caught value")?;
            self.expect(&TokenKind::RParen, "after the catch binding");
            let catch_body = self.parse_block()?;
            let catch_end = catch_body.span;

            catches.push(CatchClause {
                ty,
                binding,
                body: catch_body,
                span: catch_start.to(catch_end),
            });
        }

        let finally = if self.eat_keyword(Keyword::Finally) {
            Some(self.parse_block()?)
        } else {
            None
        };

        let end = finally
            .as_ref()
            .map(|b| b.span)
            .or_else(|| catches.last().map(|c| c.span))
            .unwrap_or(body.span);

        if catches.is_empty() && finally.is_none() {
            self.error(
                codes::EMPTY_TRY,
                end,
                "a `try` needs at least one `catch` or a `finally`",
                "with neither, it does nothing a plain block would not",
                Some("add a `catch Type(name) { }`, or a `finally { }`".into()),
            );
        }

        Some(Stmt::Try(TryStmt {
            body,
            catches,
            finally,
            span: start.to(end),
        }))
    }

    /// A statement starting with an expression: an assignment or a call.
    ///
    /// Compound assignment and increment are desugared here: `i += 1`, `i++`
    /// and `++i` all produce the tree of `i = i + 1`, so nothing downstream
    /// needs to know they exist.
    ///
    /// The two increment forms only differ in the value they produce, and a
    /// statement discards it. Desugaring both to the same assignment is what
    /// keeps that distinction out of every layer that does not need it.
    fn parse_expr_or_assign(&mut self) -> Option<Stmt> {
        let start = self.peek_span();

        let expr = self.parse_expr_inner()?;

        // Simultaneous assignment (roadmap Phase 4d): `left, right = right,
        // left;`. A comma here can only start a comma-separated list of
        // assignment targets — there is no other statement shape that puts a
        // bare top-level comma after a leading expression.
        if matches!(self.peek(), TokenKind::Comma) {
            return self.parse_multi_assign(start, expr);
        }

        // An increment that *is* the whole statement: its value goes nowhere.
        if let Expr::Increment(inc) = &expr {
            let end = self.end_of_statement();
            let one = one(inc.op_span);
            return Some(self.desugar_compound(
                inc.target.clone(),
                inc.op.as_binary(),
                one,
                inc.op_span,
                start.to(end),
            ));
        }

        // `a **= b` desugars to `a = a.pow(b)` (`exponentiation-operator`).
        // Handled apart from `compound_op` because `**` has no `BinaryOp`
        // variant — it is a method call, not a native binary operator.
        if matches!(self.peek(), TokenKind::StarStarEq) {
            let op_span = self.peek_span();
            self.pos += 1;
            let value = self.parse_expr()?;
            let end = self.end_of_statement();

            let Some(target) = as_assignable(&expr) else {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    expr.span(),
                    "the left-hand side of a compound assignment must be a variable",
                    "only a name can be assigned to",
                    None,
                );
                return None;
            };
            let read = match &target {
                AssignTarget::Name(ident) => Expr::Path(ident.clone()),
                AssignTarget::Field(field) => Expr::Field(field.clone()),
                AssignTarget::Index(index) => Expr::Index(index.clone()),
                AssignTarget::Slice(slice) => Expr::Slice(slice.clone()),
            };
            return Some(Stmt::Assign(AssignStmt {
                target,
                value: pow_call(read, value, op_span),
                span: start.to(end),
            }));
        }

        // Compound assignment: `i += 1`.
        if let Some(op) = compound_op(self.peek()) {
            let op_span = self.peek_span();
            self.pos += 1;
            let value = self.parse_expr()?;
            let end = self.end_of_statement();

            let Some(target) = as_assignable(&expr) else {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    expr.span(),
                    "the left-hand side of a compound assignment must be a variable",
                    "only a name can be assigned to",
                    None,
                );
                return None;
            };
            return Some(self.desugar_compound(target, op, value, op_span, start.to(end)));
        }

        if matches!(self.peek(), TokenKind::Assign) {
            self.pos += 1;
            let value = self.parse_expr()?;
            let end = self.end_of_statement();

            let Some(target) = as_assignable(&expr) else {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    start,
                    "the left-hand side of an assignment must be a place",
                    "only a name or a field names storage that can be written",
                    None,
                );
                return None;
            };

            return Some(Stmt::Assign(AssignStmt {
                target,
                value,
                span: start.to(end),
            }));
        }

        let end = self.end_of_statement();

        Some(Stmt::Expr(ExprStmt {
            span: start.to(end),
            expr,
        }))
    }

    /// `left, right = right, left;` — the comma-grouped form of assignment,
    /// entered once a comma is seen after the first parsed expression.
    ///
    /// Both lists' arities are preserved exactly as parsed, even when they
    /// differ (design D1/D5's "Assignment arity mismatch" scenario) — the
    /// checker reports the mismatch, not the parser.
    fn parse_multi_assign(&mut self, start: Span, first_expr: Expr) -> Option<Stmt> {
        let mut targets = Vec::new();

        let Some(first_target) = as_assignable(&first_expr) else {
            self.error(
                codes::UNEXPECTED_TOKEN,
                first_expr.span(),
                "the left-hand side of an assignment must be a place",
                "only a name or a field names storage that can be written",
                None,
            );
            return None;
        };
        targets.push(first_target);

        while self.eat(&TokenKind::Comma) {
            let expr = self.parse_expr_inner()?;
            let Some(target) = as_assignable(&expr) else {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    expr.span(),
                    "the left-hand side of an assignment must be a place",
                    "only a name or a field names storage that can be written",
                    None,
                );
                return None;
            };
            targets.push(target);
        }

        self.expect(
            &TokenKind::Assign,
            "after a comma-separated list of assignment targets",
        );

        let mut values = vec![self.parse_expr()?];
        while self.eat(&TokenKind::Comma) {
            values.push(self.parse_expr()?);
        }

        let end = self.end_of_statement();

        Some(Stmt::MultiAssign(MultiAssignStmt {
            targets,
            values,
            span: start.to(end),
        }))
    }

    /// Builds the `target = target <op> value` that a compound form stands for.
    fn desugar_compound(
        &mut self,
        target: AssignTarget,
        op: BinaryOp,
        value: Expr,
        op_span: Span,
        span: Span,
    ) -> Stmt {
        // The place is read and written once each, in that order, which is
        // what the compound form means.
        let read = match &target {
            AssignTarget::Name(ident) => Expr::Path(ident.clone()),
            AssignTarget::Field(field) => Expr::Field(field.clone()),
            AssignTarget::Index(index) => Expr::Index(index.clone()),
            AssignTarget::Slice(slice) => Expr::Slice(slice.clone()),
        };
        let combined = Expr::Binary(BinaryExpr {
            op,
            span: read.span().to(value.span()),
            left: Box::new(read),
            right: Box::new(value),
            op_span,
        });

        Stmt::Assign(AssignStmt {
            target,
            value: combined,
            span,
        })
    }

    // --- Expressions ------------------------------------------------------

    /// An expression in value position.
    fn parse_expr(&mut self) -> Option<Expr> {
        self.parse_expr_inner()
    }

    fn parse_expr_inner(&mut self) -> Option<Expr> {
        if !self.enter() {
            self.leave();
            return None;
        }
        // A fresh expression context (a call argument, a parenthesized or
        // bracketed group, a braced range operand) starts a new range-step
        // scope: the ternary `:` that suppresses a range step does not reach
        // across it. Ternary branches recurse through `parse_ternary`, not
        // here, so their suppression is preserved.
        let saved_step = std::mem::take(&mut self.range_step_suppressed);
        let parsed = self.parse_expr_nested();
        self.range_step_suppressed = saved_step;
        self.leave();
        parsed
    }

    fn parse_expr_nested(&mut self) -> Option<Expr> {
        // A lambda is recognized before anything else: `(` would otherwise be
        // read as a parenthesized expression.
        if self.at_lambda() {
            return self.parse_lambda();
        }
        if self.check_keyword(Keyword::If) {
            return self.parse_if().map(|i| Expr::If(Box::new(i)));
        }
        if self.check_keyword(Keyword::Match) {
            return self.parse_match();
        }
        if self.check_keyword(Keyword::Unsafe) {
            return self.parse_unsafe_block().map(|b| Expr::Unsafe(Box::new(b)));
        }
        if self.check_keyword(Keyword::Commit) {
            return self.parse_commit_block().map(|b| Expr::Commit(Box::new(b)));
        }
        if self.check_keyword(Keyword::Parallel) {
            return self
                .parse_parallel_block()
                .map(|b| Expr::Parallel(Box::new(b)));
        }
        if self.check_keyword(Keyword::Spawn) {
            return self.parse_spawn();
        }

        let first = self.parse_ternary()?;
        self.parse_pipe_steps(first)
    }

    /// `value |> step`, left-associative and looser than every operator except
    /// assignment. A step is an ordinary call, which receives the value as its
    /// first argument, or a callable, which is called with it: nothing after
    /// the parser knows a pipe was written.
    fn parse_pipe_steps(&mut self, mut value: Expr) -> Option<Expr> {
        let mut links = 0;
        while self.peek() == &TokenKind::PipeGt {
            let pipe = self.peek_span();
            self.pos += 1;
            links += 1;
            if self.chain_is_too_long(links, pipe) {
                // Read on without building, so that one error is reported.
                self.parse_ternary()?;
                continue;
            }
            if self.at_lambda() {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    self.peek_span(),
                    "a lambda written as a step of `|>` needs parentheses",
                    "its body would otherwise take the steps that follow",
                    Some("write `value |> (lambda)`".into()),
                );
                self.parse_lambda()?;
                continue;
            }
            let grouped = self.peek() == &TokenKind::LParen;
            let step = self.parse_ternary()?;
            let end = self.tokens[self.pos - 1].span.end;
            value = self.pipe_into(value, step, grouped, end, pipe)?;
        }
        Some(value)
    }

    /// Every operator of a chain nests the tree one level, and what walks it
    /// afterwards is recursive. Reports the first link past the limit, and
    /// says whether this one is past it.
    fn chain_is_too_long(&mut self, links: usize, at: Span) -> bool {
        if links == MAX_CHAIN_LINKS + 1 {
            self.error(
                codes::UNEXPECTED_TOKEN,
                at,
                format!("this expression chains more than {MAX_CHAIN_LINKS} operators"),
                "each operator of a chain nests the expression one level deeper",
                Some("bind part of the chain to a name and continue from it".into()),
            );
        }
        links > MAX_CHAIN_LINKS
    }

    fn pipe_into(
        &mut self,
        value: Expr,
        step: Expr,
        grouped: bool,
        end: u32,
        pipe: Span,
    ) -> Option<Expr> {
        let span = value.span();
        let argument = Arg {
            name: None,
            span,
            value,
            is_spread: false,
        };
        // A step that ends before the last token read is inside parentheses.
        let parenthesized = grouped && step.span().end < end;
        let (callee, type_args, mut args, last) = match step {
            Expr::Call(call) if !parenthesized => {
                (call.callee, call.type_args, call.args, call.span)
            }
            Expr::Println(mut print) if !parenthesized => {
                print.args.insert(0, argument.value);
                print.span = span.to(print.span);
                return Some(Expr::Println(print));
            }
            Expr::Path(name) if matches!(name.name.as_str(), "print" | "println") => {
                return Some(Expr::Println(PrintlnExpr {
                    args: vec![argument.value],
                    newline: name.name == "println",
                    requires_import: true,
                    stream: None,
                    span: span.to(name.span),
                }));
            }
            callable @ (Expr::Path(_) | Expr::Field(_) | Expr::Index(_)) => {
                let last = callable.span();
                (Box::new(callable), Vec::new(), Vec::new(), last)
            }
            callable if parenthesized => {
                let last = callable.span();
                (Box::new(callable), Vec::new(), Vec::new(), last)
            }
            other => {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    other.span(),
                    "the right side of `|>` must be a call or a callable",
                    "`|>` binds looser than every operator except assignment",
                    Some("write `(value |> step)` to use the result of a step".into()),
                );
                return Some(argument.value);
            }
        };
        if skips_on_null(&callee) {
            self.error(
                codes::UNEXPECTED_TOKEN,
                pipe,
                "a step of `|>` cannot be reached through `?.`",
                "the value on the left is always evaluated, and `?.` would drop it",
                Some("narrow the receiver before the pipe".into()),
            );
            return Some(argument.value);
        }
        args.insert(0, argument);
        Some(Expr::Call(CallExpr {
            callee,
            type_args,
            args,
            span: span.to(last),
        }))
    }

    /// `spawn expr` or `spawn { ... }`.
    fn parse_spawn(&mut self) -> Option<Expr> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Spawn);
        let body = if matches!(self.peek(), TokenKind::LBrace) {
            SpawnBody::Block(self.parse_block()?)
        } else {
            SpawnBody::Expr(Box::new(self.parse_expr()?))
        };
        let end = match &body {
            SpawnBody::Expr(expr) => expr.span(),
            SpawnBody::Block(block) => block.span,
        };
        Some(Expr::Spawn(SpawnExpr {
            body,
            span: start.to(end),
        }))
    }

    /// Whether the tokens ahead start a lambda rather than a parenthesized
    /// expression.
    ///
    /// Both begin with `(`, and only the matching `)` followed by `:` or `=>`
    /// tells them apart, which a scan decides without backtracking. Neither
    /// follows a parenthesized expression: the arms of a `match` are read as
    /// patterns, not expressions.
    fn at_lambda(&self) -> bool {
        if !matches!(self.peek(), TokenKind::LParen) {
            return false;
        }

        let mut depth = 0usize;
        let mut i = self.pos;

        while let Some(token) = self.tokens.get(i) {
            match token.kind {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(
                            self.tokens.get(i + 1).map(|t| &t.kind),
                            Some(TokenKind::Colon | TokenKind::FatArrow)
                        );
                    }
                }
                TokenKind::Eof => return false,
                _ => {}
            }
            i += 1;
        }

        false
    }

    fn parse_lambda(&mut self) -> Option<Expr> {
        let start = self.peek_span();

        self.expect(&TokenKind::LParen, "to open the lambda parameters");
        let params = self.parse_params(false, true);
        self.expect(&TokenKind::RParen, "to close the lambda parameters");

        let return_type = if self.eat(&TokenKind::Colon) {
            self.parse_type()?
        } else {
            TypeRef::omitted(self.tokens[self.pos - 1].span)
        };

        self.expect(&TokenKind::FatArrow, "before the lambda body");

        let body = if matches!(self.peek(), TokenKind::LBrace) {
            LambdaBody::Block(self.parse_block()?)
        } else {
            LambdaBody::Expr(self.parse_expr()?)
        };

        let end = match &body {
            LambdaBody::Block(b) => b.span,
            LambdaBody::Expr(e) => e.span(),
        };

        Some(Expr::Lambda(LambdaExpr {
            params,
            return_type,
            body: Box::new(body),
            span: start.to(end),
        }))
    }

    fn parse_match(&mut self) -> Option<Expr> {
        let start = self.peek_span();
        self.eat_keyword(Keyword::Match);

        self.block_follows += 1;
        let first_expr = self
            .parse_range()
            .and_then(|first| self.parse_pipe_steps(first));
        self.block_follows -= 1;
        let first_expr = first_expr?;

        let phase_match = self.decorator_scope.clone().and_then(|scope| {
            let Expr::Field(field) = &first_expr else {
                return None;
            };
            let Expr::Path(receiver) = field.object.as_ref() else {
                return None;
            };
            if receiver.name != scope.binding || field.safe {
                return None;
            }
            match field.name.name.as_str() {
                "transform" => Some(DecoratorMatchKind::Transform {
                    repeatable: scope.repeatable,
                }),
                "wrap" => {
                    if !scope.wrapper_allowed {
                        self.error(
                            codes::MALFORMED_DECORATOR,
                            field.span,
                            "`target.wrap` is available only for function and method targets",
                            "classes, attributes, and parameters are not executable callables",
                            None,
                        );
                    }
                    Some(DecoratorMatchKind::Wrapper)
                }
                _ => None,
            }
        });
        let previous_decorator_match = self.decorator_match;
        self.decorator_match = phase_match;

        // `match scrutinee with binding { ... }` (roadmap Phase 4c) scopes a
        // `Resource<E>`: `binding` names whichever arm's pattern acquires
        // one, closed automatically on every exit from that arm.
        if !self.eat_keyword(Keyword::With) {
            self.expect(&TokenKind::LBrace, "before the match arms");

            let mut arms = Vec::new();
            while !matches!(self.peek(), TokenKind::RBrace) && !self.at_eof() {
                let before = self.pos;

                if let Some(arm) = self.parse_match_arm() {
                    arms.push(arm);
                }

                // Arms may be separated by `,` or `;`, or by nothing at all when
                // the body is a block.
                self.eat(&TokenKind::Comma);
                self.eat(&TokenKind::Semicolon);

                if self.pos == before {
                    self.pos += 1;
                }
            }

            let end = self.peek_span();
            self.expect(&TokenKind::RBrace, "to close the match arms");

            if arms.is_empty() {
                self.error(
                    codes::EMPTY_MATCH,
                    start.to(end),
                    "a `match` needs at least one arm",
                    "a match with no arms could never produce a result",
                    Some("add an arm, or `_ => { }` to ignore every case".into()),
                );
                self.decorator_match = previous_decorator_match;
                return None;
            }

            self.decorator_match = previous_decorator_match;
            return Some(Expr::Match(MatchExpr {
                scrutinee: Box::new(first_expr),
                with_binding: None,
                arms,
                acquisitions: Vec::new(),
                body: None,
                error: None,
                span: start.to(end),
            }));
        }

        let first_binding = self.expect_identifier("after `with`")?;

        // A comma after the first `with` starts a grouped acquisition list.
        // Otherwise the single `match ... with` form falls back to match arms.
        if !matches!(self.peek(), TokenKind::Comma) {
            self.expect(&TokenKind::LBrace, "before the match arms");

            let mut arms = Vec::new();
            while !matches!(self.peek(), TokenKind::RBrace) && !self.at_eof() {
                let before = self.pos;

                if let Some(arm) = self.parse_match_arm() {
                    arms.push(arm);
                }

                // Arms may be separated by `,` or `;`, or by nothing at all when
                // the body is a block.
                self.eat(&TokenKind::Comma);
                self.eat(&TokenKind::Semicolon);

                if self.pos == before {
                    self.pos += 1;
                }
            }

            let end = self.peek_span();
            self.expect(&TokenKind::RBrace, "to close the match arms");

            if arms.is_empty() {
                self.error(
                    codes::EMPTY_MATCH,
                    start.to(end),
                    "a `match` needs at least one arm",
                    "a match with no arms could never produce a result",
                    Some("add an arm, or `_ => { }` to ignore every case".into()),
                );
                self.decorator_match = previous_decorator_match;
                return None;
            }

            self.decorator_match = previous_decorator_match;
            return Some(Expr::Match(MatchExpr {
                scrutinee: Box::new(first_expr),
                with_binding: Some(first_binding),
                arms,
                acquisitions: Vec::new(),
                body: None,
                error: None,
                span: start.to(end),
            }));
        }

        self.decorator_match = previous_decorator_match;
        let mut acquisitions = vec![MatchAcquisition {
            expr: Box::new(first_expr),
            binding: first_binding,
        }];

        while self.eat(&TokenKind::Comma) {
            let expr = self.parse_range()?;
            let expr = self.parse_pipe_steps(expr)?;
            self.expect(
                &TokenKind::Keyword(Keyword::With),
                "between the expression and its binding in a grouped `match with`",
            );
            let binding = self.expect_identifier("after `with`")?;
            acquisitions.push(MatchAcquisition {
                expr: Box::new(expr),
                binding,
            });
        }

        let body_block = self.parse_block()?;
        let body = ArmBody::Block(body_block);
        let mut end = body.span();

        let error = if let TokenKind::Identifier(name) = self.peek().clone() {
            if name == "error" {
                self.pos += 1;
                self.expect(&TokenKind::LBrace, "before the error branch");
                let arm = self.parse_match_arm()?;
                self.expect(&TokenKind::RBrace, "to close the error branch");
                end = arm.span;
                Some(Box::new(arm))
            } else {
                None
            }
        } else {
            None
        };

        Some(Expr::Match(MatchExpr {
            scrutinee: acquisitions[0].expr.clone(),
            with_binding: Some(acquisitions[0].binding.clone()),
            arms: Vec::new(),
            acquisitions,
            body: Some(Box::new(body)),
            error,
            span: start.to(end),
        }))
    }

    fn parse_match_arm(&mut self) -> Option<MatchArm> {
        let start = self.peek_span();
        let pattern = self.parse_pattern()?;

        self.expect(&TokenKind::FatArrow, "after the pattern");

        let around = match &pattern {
            Pattern::Variant(variant)
                if variant.enum_name.name == "DecoratorWrapper"
                    && variant.variant.name == "Around" =>
            {
                match variant.bindings.first() {
                    Some(Pattern::Binding(next)) => Some(next.name.clone()),
                    _ => None,
                }
            }
            _ => None,
        };
        let outer_bindings = self.around_bindings.len();
        self.around_bindings.extend(around);
        let body = if matches!(self.peek(), TokenKind::LBrace) {
            self.parse_block().map(ArmBody::Block)
        } else {
            self.parse_expr().map(ArmBody::Expr)
        };
        self.around_bindings.truncate(outer_bindings);
        let body = body?;

        Some(MatchArm {
            span: start.to(body.span()),
            pattern,
            body,
        })
    }

    fn parse_pattern(&mut self) -> Option<Pattern> {
        let span = self.peek_span();

        match self.peek().clone() {
            TokenKind::Integer(value) => {
                self.pos += 1;
                Some(Pattern::Int(IntLit { value, span }))
            }
            TokenKind::Float(literal) => {
                self.pos += 1;
                Some(Pattern::Float(FloatLit {
                    text: literal.text,
                    width: literal.width,
                    span,
                }))
            }
            TokenKind::Duration(literal, unit) => {
                self.pos += 1;
                Some(Pattern::Duration(DurationLit {
                    nanos: duration_nanos(&literal.text, unit),
                    span,
                }))
            }
            // A negative literal is one pattern, not a unary operator applied
            // to one: patterns have no operators.
            TokenKind::Minus => {
                self.pos += 1;
                let next = self.peek().clone();
                if let TokenKind::Float(mut literal) = next {
                    let end = self.peek_span();
                    self.pos += 1;
                    literal.text.insert(0, '-');
                    return Some(Pattern::Float(FloatLit {
                        text: literal.text,
                        width: literal.width,
                        span: span.to(end),
                    }));
                }
                if let TokenKind::Duration(literal, unit) = next {
                    let end = self.peek_span();
                    self.pos += 1;
                    let Some(nanos) = duration_nanos(&literal.text, unit).checked_neg() else {
                        self.error(
                            codes::UNEXPECTED_TOKEN,
                            span.to(end),
                            "negative duration pattern is out of range",
                            "its magnitude exceeds the Duration representation",
                            None,
                        );
                        return None;
                    };
                    return Some(Pattern::Duration(DurationLit {
                        nanos,
                        span: span.to(end),
                    }));
                }
                let TokenKind::Integer(value) = next else {
                    let found = self.peek().description();
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        self.peek_span(),
                        "expected an integer literal after `-`",
                        format!("found {found}"),
                        None,
                    );
                    return None;
                };
                let end = self.peek_span();
                self.pos += 1;
                Some(Pattern::Int(IntLit {
                    value: -value,
                    span: span.to(end),
                }))
            }
            TokenKind::Str(value) => {
                self.pos += 1;
                Some(Pattern::Str(StrLit { value, span }))
            }
            TokenKind::Char(value) => {
                self.pos += 1;
                Some(Pattern::Char(CharLit { value, span }))
            }
            // `re'pattern' name?` — the optional trailing identifier binds
            // the `Regex.Match` inside the arm.
            TokenKind::Regex(pattern) => {
                self.pos += 1;
                let mut end = span;
                let binding = if let TokenKind::Identifier(name) = self.peek().clone() {
                    let binding_span = self.peek_span();
                    self.pos += 1;
                    end = binding_span;
                    Some(Ident::new(name, binding_span))
                } else {
                    None
                };
                Some(Pattern::Regex(RegexPattern {
                    pattern,
                    binding,
                    span: span.to(end),
                }))
            }
            TokenKind::Keyword(Keyword::True) => {
                self.pos += 1;
                Some(Pattern::Bool(BoolLit { value: true, span }))
            }
            TokenKind::Keyword(Keyword::False) => {
                self.pos += 1;
                Some(Pattern::Bool(BoolLit { value: false, span }))
            }
            TokenKind::Keyword(Keyword::Null) => {
                self.pos += 1;
                Some(Pattern::Null(NullLit { span }))
            }
            TokenKind::LParen => {
                self.pos += 1;
                let mut elements = Vec::new();
                if !matches!(self.peek(), TokenKind::RParen) {
                    loop {
                        elements.push(self.parse_pattern()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                }
                let end = self.peek_span();
                self.expect(&TokenKind::RParen, "to close the tuple pattern");
                Some(Pattern::Tuple(TuplePattern {
                    elements,
                    span: span.to(end),
                }))
            }
            TokenKind::LBracket => {
                self.pos += 1;
                let mut elements = Vec::new();
                let mut rest = None;
                if !matches!(self.peek(), TokenKind::RBracket) {
                    loop {
                        if self.eat(&TokenKind::DotDotDot) {
                            rest = Some(
                                self.expect_identifier("after `...` in a collection pattern")?,
                            );
                            break;
                        }
                        elements.push(self.parse_pattern()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                        if matches!(self.peek(), TokenKind::RBracket) {
                            break;
                        }
                    }
                }
                let end = self.peek_span();
                self.expect(&TokenKind::RBracket, "to close the collection pattern");
                Some(Pattern::Collection(CollectionPattern {
                    elements,
                    rest,
                    span: span.to(end),
                }))
            }
            TokenKind::LBrace => {
                self.pos += 1;
                let mut fields = Vec::new();
                let mut rest = None;
                if !matches!(self.peek(), TokenKind::RBrace) {
                    loop {
                        if self.eat(&TokenKind::DotDotDot) {
                            rest = Some(self.expect_identifier("after `...` in a record pattern")?);
                            break;
                        }
                        let name = self.expect_identifier("as a record pattern field")?;
                        let binding = if self.eat(&TokenKind::Colon) {
                            Some(self.expect_identifier("after `:` in a record pattern")?)
                        } else {
                            None
                        };
                        let end = binding.as_ref().map(|b| b.span).unwrap_or(name.span);
                        fields.push(ObjectPatternField {
                            name: name.clone(),
                            binding,
                            span: name.span.to(end),
                        });
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                        if matches!(self.peek(), TokenKind::RBrace) {
                            break;
                        }
                    }
                }
                let end = self.peek_span();
                self.expect(&TokenKind::RBrace, "to close the record pattern");
                Some(Pattern::Object(ObjectPattern {
                    fields,
                    rest,
                    span: span.to(end),
                }))
            }
            TokenKind::Identifier(name) => {
                if let Some(pattern) = self.parse_decorator_phase_pattern(&name, span) {
                    return Some(pattern);
                }
                if self
                    .tokens
                    .get(self.pos + 1)
                    .is_some_and(|token| matches!(token.kind, TokenKind::LParen))
                    && name != "Ok"
                    && name != "Error"
                {
                    let expression = self.parse_expr()?;
                    if matches!(expression, Expr::Call(_)) {
                        return Some(Pattern::Constant(expression));
                    }
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        expression.span(),
                        "expected a constant constructor pattern",
                        "constructor-call patterns must be compile-time constants",
                        None,
                    );
                    return None;
                }
                self.pos += 1;

                // `Direction.North` names a variant; a bare name binds.
                if matches!(self.peek(), TokenKind::Dot) {
                    self.pos += 1;
                    let mut variant = self.expect_identifier("after the enum name")?;

                    // `Net.TLSError.Closed`, as written: compilation expands
                    // the namespace first, but the formatter parses the source.
                    let mut enum_name = Ident::new(name.clone(), span);
                    if matches!(self.peek(), TokenKind::Dot)
                        && crate::net_namespace::namespace_qualifier(self.tokens)
                            .is_some_and(|qualifier| qualifier == name)
                    {
                        while self.eat(&TokenKind::Dot) {
                            let next = self.expect_identifier("after `.`")?;
                            enum_name.name = format!("{}.{}", enum_name.name, variant.name);
                            enum_name.span = span.to(variant.span);
                            variant = next;
                        }
                    }

                    let mut end = variant.span;
                    let mut bindings = Vec::new();
                    if self.eat(&TokenKind::LParen) {
                        if !matches!(self.peek(), TokenKind::RParen) {
                            loop {
                                bindings.push(self.parse_pattern()?);
                                if !self.eat(&TokenKind::Comma) {
                                    break;
                                }
                            }
                        }
                        end = self.peek_span();
                        self.expect(&TokenKind::RParen, "to close the variant's bindings");
                    }

                    return Some(Pattern::Variant(VariantPattern {
                        span: span.to(end),
                        enum_name,
                        variant,
                        bindings,
                    }));
                }

                // `Ok(file)` and `Error(error)` are the unqualified forms of
                // the built-in `Result<T,E>` variants; the parser resolves them
                // to `Result` synthetically so the rest of the pipeline treats
                // them like any other qualified variant.
                if (name == "Ok" || name == "Error") && matches!(self.peek(), TokenKind::LParen) {
                    let mut bindings = Vec::new();
                    self.pos += 1;
                    if !matches!(self.peek(), TokenKind::RParen) {
                        loop {
                            bindings.push(self.parse_pattern()?);
                            if !self.eat(&TokenKind::Comma) {
                                break;
                            }
                        }
                    }
                    let end = self.peek_span();
                    self.expect(&TokenKind::RParen, "to close the variant's bindings");
                    let variant = Ident::new(name, span);
                    return Some(Pattern::Variant(VariantPattern {
                        span: span.to(end),
                        enum_name: Ident::new("Result", span),
                        variant,
                        bindings,
                    }));
                }

                if name == "_" {
                    return Some(Pattern::Wildcard(span));
                }
                Some(Pattern::Binding(Ident::new(name, span)))
            }
            _ => {
                let found = self.peek().description();
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    span,
                    "expected a pattern",
                    format!("found {found}"),
                    Some("a pattern is a literal, an enum variant, a name, or `_`".into()),
                );
                None
            }
        }
    }

    /// Parses the compiler-provided phase and wrapper variants. The synthetic
    /// enum identities are represented with ordinary variant patterns so the
    /// formatter and downstream AST consumers retain exact payload patterns,
    /// including `_`, without making these values available in runtime code.
    fn parse_decorator_phase_pattern(&mut self, name: &str, start: Span) -> Option<Pattern> {
        let context = self.decorator_match?;
        let family = match name {
            "Inspect" | "Augment" | "Wrap" => Some(("DecoratorTransform", true)),
            "Before" | "After" | "Catch" | "Around" => Some(("DecoratorWrapper", false)),
            _ => None,
        }?;
        if !matches!(self.peek_at(1), TokenKind::LParen) {
            return None;
        }

        let valid_family = matches!(
            (context, family.1),
            (DecoratorMatchKind::Transform { .. }, true) | (DecoratorMatchKind::Wrapper, false)
        );
        if !valid_family {
            self.error(
                codes::MALFORMED_DECORATOR,
                start,
                format!("`{name}` is not a variant of this decorator phase"),
                "transform phases use Inspect/Augment/Wrap and wrapper phases use Before/After/Catch/Around",
                None,
            );
        }

        self.pos += 1;
        self.expect(&TokenKind::LParen, "after the decorator phase variant");
        let mut bindings = Vec::new();
        if !matches!(self.peek(), TokenKind::RParen) {
            while let Some(pattern) = self.parse_pattern() {
                bindings.push(pattern);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
        }
        let end = self.peek_span();
        self.expect(&TokenKind::RParen, "to close the decorator phase payload");
        let arity_valid = match (context, name) {
            (DecoratorMatchKind::Transform { repeatable }, "Inspect" | "Augment" | "Wrap") => {
                bindings.len() == 1 + usize::from(repeatable)
            }
            (DecoratorMatchKind::Wrapper, "Before") => bindings.is_empty(),
            (DecoratorMatchKind::Wrapper, "After") => bindings.len() <= 2,
            (DecoratorMatchKind::Wrapper, "Catch" | "Around") => bindings.len() == 1,
            _ => true,
        };
        if !arity_valid {
            self.error(
                codes::MALFORMED_DECORATOR,
                start.to(end),
                format!("`{name}` has the wrong decorator phase payload arity"),
                match context {
                    DecoratorMatchKind::Transform { repeatable: true } => {
                        "repeatable phase variants bind the phase value and `applications`"
                    }
                    DecoratorMatchKind::Transform { repeatable: false } => {
                        "non-repeatable phase variants bind exactly one phase value"
                    }
                    DecoratorMatchKind::Wrapper => {
                        "Before() has no payload, After accepts zero to two, and Catch/Around accept one"
                    }
                },
                None,
            );
        }
        let enum_name = Ident::new(family.0, start);
        Some(Pattern::Variant(VariantPattern {
            enum_name,
            variant: Ident::new(name, start),
            bindings,
            span: start.to(end),
        }))
    }

    /// `cond ? a : b`, which binds looser than everything else here.
    ///
    /// Right-associative, per level 16 of the operator table: `a ? b : c ? d :
    /// e` groups as `a ? b : (c ? d : e)`, which is the only reading in which
    /// the trailing branches mean anything.
    ///
    /// A `?` after an expression is unambiguously this operator: `??` and `?.`
    /// are their own tokens, and the `?` of `T?` only appears in type position.
    fn parse_ternary(&mut self) -> Option<Expr> {
        let mut condition = self.parse_range()?;

        // Contextual operator: `satisfies` remains usable as an identifier
        // unless it follows an expression in this type-checking position.
        if matches!(self.peek(), TokenKind::Identifier(name) if name == "satisfies") {
            self.pos += 1;
            let target = self.parse_type()?;
            let span = condition.span().to(target.span);
            condition = Expr::Satisfies(SatisfiesExpr {
                expr: Box::new(condition),
                target,
                span,
            });
        }

        if !matches!(self.peek(), TokenKind::Question) {
            return Some(condition);
        }
        let op_span = self.peek_span();
        self.pos += 1;

        // Until this ternary's own `:` is consumed, a `:` inside its
        // true-branch closes the branch and is not a range `:step`. A `None`
        // here abandons the whole parse, so the counter is not restored on
        // that path on purpose.
        self.range_step_suppressed += 1;
        let when_true = self.parse_ternary()?;
        self.range_step_suppressed -= 1;
        self.expect(&TokenKind::Colon, "to separate the branches of the ternary");
        let when_false = self.parse_ternary()?;

        Some(Expr::Ternary(TernaryExpr {
            span: condition.span().to(when_false.span()),
            condition: Box::new(condition),
            when_true: Box::new(when_true),
            when_false: Box::new(when_false),
            op_span,
        }))
    }

    /// `a..b`, `a..=b`, `a..b:step` and `a..=b:step`, which bind looser than
    /// every binary operator (`range-syntax-and-collection-expansion`).
    ///
    /// Every non-literal bound or step must be written as a braced `{ expr }`
    /// operand. The braces are consumed here — a bare `{` in expression
    /// position is only ever a range bound. The legacy `a..b..step` spelling
    /// still parses, with a migration warning.
    fn parse_range(&mut self) -> Option<Expr> {
        // A leading `{` is either an object literal or a braced range bound.
        // Object keys can be bare identifiers, quoted strings, or ordinary
        // interpolated strings.
        if self.is_record_literal() {
            return self.parse_record_literal(self.peek_span());
        }
        if matches!(self.peek(), TokenKind::LBrace) {
            return self.parse_range_tail(true);
        }
        let start = self.parse_binary(0)?;
        if matches!(self.peek(), TokenKind::DotDot | TokenKind::DotDotEq) {
            return self.parse_range_from(start, false);
        }
        Some(start)
    }

    /// Whether the `{` at the cursor starts a record/object literal.
    fn is_record_literal(&self) -> bool {
        if !matches!(self.peek(), TokenKind::LBrace) {
            return false;
        }
        match self.peek_at(1) {
            TokenKind::DotDotDot => true,
            TokenKind::Identifier(_) => {
                matches!(self.peek_at(2), TokenKind::Colon | TokenKind::Comma)
            }
            TokenKind::Str(_) | TokenKind::InterpolatedStr(_) => {
                matches!(self.peek_at(2), TokenKind::Colon)
            }
            _ => false,
        }
    }

    /// The range grammar past its start operand. `start_braced` says the
    /// start was a braced `{ expr }`; the start itself is re-parsed here so
    /// this cold path, not `parse_range`, carries the `Expr`-sized locals.
    #[inline(never)]
    fn parse_range_tail(&mut self, start_braced: bool) -> Option<Expr> {
        let start = if start_braced {
            self.parse_braced_operand("the start of the range")?
        } else {
            self.parse_binary(0)?
        };
        if !matches!(self.peek(), TokenKind::DotDot | TokenKind::DotDotEq) {
            if start_braced {
                self.braced_operand_outside_range(start.span());
            }
            return Some(start);
        }
        self.parse_range_from(start, start_braced)
    }

    #[inline(never)]
    fn parse_range_from(&mut self, start: Expr, start_braced: bool) -> Option<Expr> {
        let inclusive = matches!(self.peek(), TokenKind::DotDotEq);
        self.pos += 1;

        let end_braced = matches!(self.peek(), TokenKind::LBrace);
        let end = if end_braced {
            self.parse_braced_operand("the end of the range")?
        } else {
            self.parse_binary(0)?
        };

        // `start..end:step` — the colon step. A trailing `:` that closes a
        // ternary branch, or one not followed by a plausible step, is left
        // for the caller. The legacy `start..end..step` still parses, with a
        // migration warning.
        let mut step_braced = false;
        let step = if matches!(self.peek(), TokenKind::Colon)
            && self.range_step_suppressed == 0
            && self.colon_introduces_step()
        {
            self.pos += 1; // `:`
            step_braced = matches!(self.peek(), TokenKind::LBrace);
            let expr = if step_braced {
                self.parse_braced_operand("the step of the range")?
            } else {
                self.parse_binary(0)?
            };
            Some(Box::new(expr))
        } else if matches!(self.peek(), TokenKind::DotDot) {
            let dotdot = self.peek_span();
            self.pos += 1;
            self.warn(
                codes::LEGACY_RANGE_STEP,
                dotdot,
                "the `start..end..step` range spelling is deprecated",
                "the step now follows a single colon",
                Some("write `start..end:step` (or `start..=end:step`)".into()),
            );
            step_braced = matches!(self.peek(), TokenKind::LBrace);
            let expr = if step_braced {
                self.parse_braced_operand("the step of the range")?
            } else {
                self.parse_binary(0)?
            };
            Some(Box::new(expr))
        } else {
            None
        };

        let span = step
            .as_ref()
            .map(|s| start.span().to(s.span()))
            .unwrap_or_else(|| start.span().to(end.span()));

        Some(Expr::Range(RangeExpr {
            span,
            start: Box::new(start),
            end: Box::new(end),
            step,
            inclusive,
            start_braced,
            end_braced,
            step_braced,
        }))
    }

    /// A braced `{ ... }` operand written where no range follows.
    #[cold]
    #[inline(never)]
    fn braced_operand_outside_range(&mut self, span: Span) {
        let found = self.peek().description();
        self.error(
            codes::BRACED_OPERAND_OUTSIDE_RANGE,
            span,
            "a braced `{ ... }` operand is only valid as a range bound",
            format!("found {found} after it"),
            Some("write it as `start..end`, or drop the braces".into()),
        );
    }

    /// `{ expr }` as a range operand. The `{` is at the cursor. Braces are
    /// balanced by the expression parser; a step suppression is lifted inside
    /// so `{ a..b:c }` may still be written.
    fn parse_braced_operand(&mut self, what: &str) -> Option<Expr> {
        self.pos += 1; // `{`
        let saved_block = std::mem::take(&mut self.block_follows);
        let inner = self.parse_expr();
        self.block_follows = saved_block;
        let inner = inner?;
        if !self.expect(
            &TokenKind::RBrace,
            &format!("to close the braces around {what}"),
        ) {
            return None;
        }
        Some(inner)
    }

    /// Whether the `:` at the cursor introduces a range step rather than
    /// closing a ternary branch or a type annotation. A step is a literal or
    /// a braced operand, so one or two tokens of lookahead settle it.
    fn colon_introduces_step(&self) -> bool {
        matches!(
            self.peek_at(1),
            TokenKind::Integer(_)
                | TokenKind::Float(_)
                | TokenKind::Duration(_, _)
                | TokenKind::LBrace
        ) || (matches!(self.peek_at(1), TokenKind::Minus | TokenKind::Plus)
            && matches!(
                self.peek_at(2),
                TokenKind::Integer(_) | TokenKind::Float(_) | TokenKind::Duration(_, _)
            ))
    }

    /// `[e0, e1, ...]` — a collection literal
    /// (`range-syntax-and-collection-expansion`). `[` is at the cursor;
    /// `open` is its span. An empty literal `[]` is valid; a trailing comma
    /// is allowed. A range element is kept as an [`Expr::Range`] and expanded
    /// later by the checker and lowering. An explicit spread element
    /// (`...expr`) is kept as a [`CollectionElement::Spread`].
    fn parse_collection_literal(&mut self, open: Span) -> Option<Expr> {
        self.pos += 1; // `[`
        let saved_block = std::mem::take(&mut self.block_follows);

        let mut elements = Vec::new();
        let mut ok = true;
        if !matches!(self.peek(), TokenKind::RBracket) {
            loop {
                let element_start = self.peek_span();
                let is_spread = self.eat(&TokenKind::DotDotDot);
                match self.parse_expr() {
                    Some(expr) => {
                        let span = element_start.to(expr.span());
                        if is_spread {
                            elements.push(CollectionElement::Spread(SpreadElement { expr, span }));
                        } else {
                            elements.push(CollectionElement::Scalar(expr));
                        }
                    }
                    None => {
                        ok = false;
                        break;
                    }
                }
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
                if matches!(self.peek(), TokenKind::RBracket) {
                    break;
                }
            }
        }

        self.block_follows = saved_block;
        if !ok {
            return None;
        }

        let end = self.peek_span();
        if !self.expect(&TokenKind::RBracket, "to close the collection literal") {
            return None;
        }
        Some(Expr::Collection(CollectionLiteralExpr {
            elements,
            span: open.to(end),
        }))
    }

    /// `{ ...source, field: value, ... }` — a record/object literal.
    ///
    /// The opening `{` is at the cursor; `open` is its span. An empty record
    /// literal (`{}`) is not accepted here because the parser only reaches this
    /// function when the leading tokens disambiguate a record/object shape.
    fn parse_record_literal(&mut self, open: Span) -> Option<Expr> {
        self.pos += 1; // `{`
        let saved_block = std::mem::take(&mut self.block_follows);

        let mut elements = Vec::new();
        let mut ok = true;
        if !matches!(self.peek(), TokenKind::RBrace) {
            loop {
                let element_start = self.peek_span();
                if self.eat(&TokenKind::DotDotDot) {
                    match self.parse_expr() {
                        Some(expr) => {
                            let span = element_start.to(expr.span());
                            elements
                                .push(ObjectLiteralElement::Spread(SpreadElement { expr, span }));
                        }
                        None => {
                            ok = false;
                            break;
                        }
                    }
                } else {
                    let key_span = self.peek_span();
                    let (name, dynamic_key) = match self.peek().clone() {
                        TokenKind::Identifier(name) => {
                            self.pos += 1;
                            (Ident::new(name, key_span), None)
                        }
                        TokenKind::Str(name) => {
                            self.pos += 1;
                            (Ident::new(name, key_span), None)
                        }
                        TokenKind::InterpolatedStr(_) => {
                            let Some(key) = self.parse_primary() else {
                                ok = false;
                                break;
                            };
                            (Ident::new(String::new(), key_span), Some(key))
                        }
                        _ => {
                            self.error(
                                codes::UNEXPECTED_TOKEN,
                                key_span,
                                "expected an identifier or string object key",
                                format!("found {}", self.peek().description()),
                                None,
                            );
                            ok = false;
                            break;
                        }
                    };
                    let (value, value_span) = if self.eat(&TokenKind::Colon) {
                        let value = match self.parse_expr() {
                            Some(v) => v,
                            None => {
                                ok = false;
                                break;
                            }
                        };
                        let span = value.span();
                        (value, span)
                    } else if dynamic_key.is_none() {
                        // Shorthand `name` means `name: name`.
                        let value = Expr::Path(name.clone());
                        (value, name.span)
                    } else {
                        self.error(
                            codes::UNEXPECTED_TOKEN,
                            name.span,
                            "an interpolated object key needs a value",
                            "write `\"{key}\": value`",
                            None,
                        );
                        ok = false;
                        break;
                    };
                    let span = key_span.to(value_span);
                    elements.push(ObjectLiteralElement::Field(ObjectLiteralField {
                        name,
                        dynamic_key,
                        value,
                        span,
                    }));
                }
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
                if matches!(self.peek(), TokenKind::RBrace) {
                    break;
                }
            }
        }

        self.block_follows = saved_block;
        if !ok {
            return None;
        }

        let end = self.peek_span();
        if !self.expect(&TokenKind::RBrace, "to close the record literal") {
            return None;
        }
        Some(Expr::Object(ObjectLiteralExpr {
            elements,
            span: open.to(end),
        }))
    }

    /// Precedence climbing.
    ///
    /// Every operator in the subset is left-associative, so the level of the
    /// right-hand side is always `level + 1`.
    fn parse_binary(&mut self, min_level: u8) -> Option<Expr> {
        let mut left = self.parse_unary()?;
        let mut links = 0;

        while let Some((op, level)) = precedence(self.peek()) {
            if level < min_level {
                break;
            }

            let op_span = self.peek_span();
            self.pos += 1;

            let right = self.parse_binary(level + 1)?;
            links += 1;
            if self.chain_is_too_long(links, op_span) {
                continue;
            }
            let span = left.span().to(right.span());

            left = Expr::Binary(BinaryExpr {
                op,
                left: Box::new(left),
                right: Box::new(right),
                op_span,
                span,
            });
        }

        Some(left)
    }

    fn parse_unary(&mut self) -> Option<Expr> {
        let start = self.peek_span();

        // `task` / `await` were removed from the language; diagnose their
        // construct-shaped form here (they are identifiers now).
        if let Some((construct, replacement)) = self.removed_construct_here() {
            self.error(
                codes::REMOVED_CONSTRUCT,
                start,
                format!("`{construct}` was removed from the language"),
                "the concurrency surface is `concurrent {{ }}` / `parallel {{ }}` / `spawn` plus the `Concurrent` / `Timer` / `Channel` methods",
                Some(replacement.into()),
            );
            self.synchronize();
            return None;
        }

        // `++i` and `--i` in value position: the operand is updated first and
        // the expression is the new value (`LANGUAGE_SPEC` section 4).
        if let Some(op) = increment_op(self.peek()) {
            let op_span = self.peek_span();
            self.pos += 1;
            let name = self.expect_identifier("after the increment operator")?;
            let span = start.to(name.span);
            let target = AssignTarget::Name(name);
            return Some(Expr::Increment(IncrementExpr {
                target,
                op,
                fix: IncrementFix::Prefix,
                op_span,
                span,
            }));
        }

        let op = match self.peek() {
            TokenKind::Minus => Some(UnaryOp::Neg),
            TokenKind::Not => Some(UnaryOp::Not),
            TokenKind::Tilde => Some(UnaryOp::BitNot),
            _ => None,
        };

        if let Some(op) = op {
            self.pos += 1;

            // `-<integer>` is one literal, not a negation applied to one.
            // Without folding it here, `-2147483648` would be rejected: its
            // magnitude does not fit in `Int32` even though the value does.
            if op == UnaryOp::Neg
                && let TokenKind::Integer(value) = self.peek().clone()
                // `-2 ** 2` is `-(2 ** 2)`: when the literal is the base of a
                // power, do not fold the sign into it — let the unary wrap the
                // whole power expression, consistent with `-x ** 2`.
                && !matches!(self.peek_at(1), TokenKind::StarStar)
            {
                let end = self.peek_span();
                self.pos += 1;
                return Some(Expr::Int(IntLit {
                    value: -value,
                    span: start.to(end),
                }));
            }

            let operand = self.parse_unary()?;
            let span = start.to(operand.span());
            return Some(Expr::Unary(UnaryExpr {
                op,
                operand: Box::new(operand),
                span,
            }));
        }

        // Member access binds tighter than everything else (level 1 of the
        // operator table), so it is applied to the primary before anything.
        let primary = self.parse_primary()?;
        let expr = self.parse_member_chain(primary)?;

        // `**` binds tighter than unary and multiplicative and is
        // right-associative (`exponentiation-operator`). Applied here, to the
        // postfix-complete operand, so a leading unary `-`/`!` wraps the whole
        // power expression.
        if matches!(self.peek(), TokenKind::StarStar) {
            return self.parse_power_tail(expr);
        }

        // `i++` and `i--` in value position: the expression is the previous
        // value and the operand is updated afterwards.
        if let Some(op) = increment_op(self.peek()) {
            let op_span = self.peek_span();

            let Some(target) = as_assignable(&expr) else {
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    expr.span(),
                    "only a variable can be incremented",
                    format!("the operand of `{}` must be a name", op.as_str()),
                    None,
                );
                return None;
            };
            self.pos += 1;

            return Some(Expr::Increment(IncrementExpr {
                span: expr.span().to(op_span),
                target,
                op,
                fix: IncrementFix::Postfix,
                op_span,
            }));
        }

        Some(expr)
    }

    /// `base ** exponent` (`exponentiation-operator`): consumes the `**` and
    /// its right operand and returns the desugared tree `base.pow(exponent)`.
    ///
    /// The exponent is parsed with [`Self::parse_unary`], which recurses
    /// through this same tail — that is what makes `**` right-associative
    /// (`2 ** 3 ** 2` is `2 ** (3 ** 2)`) and lets the exponent be a unary
    /// expression (`2 ** -1`).
    fn parse_power_tail(&mut self, base: Expr) -> Option<Expr> {
        let op_span = self.peek_span();
        self.pos += 1; // the `**`
        let exponent = self.parse_unary()?;
        Some(pow_call(base, exponent, op_span))
    }

    /// Parses `"text {expr} text"` into its literal and expression parts
    /// (roadmap Phase 3b).
    ///
    /// Each `{expr}` was kept as raw source text by the lexer rather than
    /// tokenized inline (see `StrPart::Expr`'s own doc comment): it is
    /// tokenized here, on its own, and every resulting span is shifted by
    /// the offset the interpolation started at — so a diagnostic inside
    /// `{expr}` points at its real place in the file, not at offset 0 of a
    /// text nobody wrote as its own file.
    fn parse_interpolated(&mut self, parts: Vec<StrPart>, span: Span) -> Option<Expr> {
        let mut result = Vec::with_capacity(parts.len());

        for part in parts {
            match part {
                StrPart::Literal(text) => result.push(InterpolatedPart::Literal(text)),
                StrPart::Expr {
                    text,
                    span: inner_span,
                } => {
                    let sub_source = SourceFile::new("<interpolation>", text);
                    let mut sub_tokens: Vec<Token> = tokenize_fragment(&sub_source, self.sink)
                        .into_iter()
                        .map(|t| Token {
                            kind: t.kind,
                            span: Span::in_file(
                                inner_span.file,
                                inner_span.start + t.span.start,
                                inner_span.start + t.span.end,
                            ),
                        })
                        .collect();
                    if let Some(renames) = self.renames {
                        rename_identifiers(&mut sub_tokens, renames);
                    }

                    let mut sub = Parser::new(self.source, &sub_tokens, self.sink);
                    sub.renames = self.renames;
                    sub.readers.clone_from(&self.readers);
                    let expr = sub.parse_expr()?;
                    self.json_requests.append(&mut sub.json_requests);
                    self.named_calls.append(&mut sub.named_calls);
                    self.code_blocks.append(&mut sub.code_blocks);
                    if !sub.at_eof() {
                        let extra = sub.peek_span();
                        self.error(
                            codes::UNEXPECTED_TOKEN,
                            extra,
                            "unexpected token after the interpolated expression",
                            "an interpolation holds exactly one expression",
                            None,
                        );
                        return None;
                    }
                    result.push(InterpolatedPart::Expr(expr));
                }
            }
        }

        Some(Expr::Interpolated(InterpolatedStrExpr {
            parts: result,
            span,
        }))
    }

    fn parse_primary(&mut self) -> Option<Expr> {
        let span = self.peek_span();

        match self.peek().clone() {
            TokenKind::Integer(value) => {
                self.pos += 1;
                Some(Expr::Int(IntLit { value, span }))
            }
            TokenKind::Str(value) => {
                self.pos += 1;
                // Only the first would be kept, so the rest is an error.
                while matches!(self.peek(), TokenKind::Str(_)) {
                    self.error(
                        codes::UNEXPECTED_TOKEN,
                        self.peek_span(),
                        "two string literals in a row",
                        "nothing joins them",
                        Some("join them with `+` or write one literal".into()),
                    );
                    self.pos += 1;
                }
                Some(Expr::Str(StrLit { value, span }))
            }
            TokenKind::Float(lit) => {
                self.pos += 1;
                Some(Expr::Float(FloatLit {
                    text: lit.text,
                    width: lit.width,
                    span,
                }))
            }
            TokenKind::Char(value) => {
                self.pos += 1;
                Some(Expr::Char(CharLit { value, span }))
            }
            // Literals the norm defines and this phase does not implement.
            // They are recognized so the diagnostic can name them and their
            // phase; without the lexeme there would be nothing to name.
            TokenKind::InterpolatedStr(parts) => {
                self.pos += 1;
                self.parse_interpolated(parts, span)
            }
            TokenKind::Duration(lit, unit) => {
                self.pos += 1;
                Some(Expr::Duration(DurationLit {
                    nanos: duration_nanos(&lit.text, unit),
                    span,
                }))
            }
            TokenKind::Regex(pattern) => {
                self.pos += 1;
                Some(Expr::Regex(RegexLit { pattern, span }))
            }
            TokenKind::Keyword(Keyword::True) => {
                self.pos += 1;
                Some(Expr::Bool(BoolLit { value: true, span }))
            }
            TokenKind::Keyword(Keyword::False) => {
                self.pos += 1;
                Some(Expr::Bool(BoolLit { value: false, span }))
            }
            TokenKind::Keyword(Keyword::Null) => {
                self.pos += 1;
                Some(Expr::Null(NullLit { span }))
            }
            TokenKind::Keyword(Keyword::This) => {
                self.pos += 1;
                Some(Expr::This(ThisExpr { span }))
            }
            TokenKind::Keyword(Keyword::Super) => {
                self.pos += 1;
                Some(Expr::Super(SuperExpr {
                    trait_name: None,
                    span,
                }))
            }
            // `Pin<T>` and `Pin(obj)` are built-in generic surface syntax; the
            // name is a keyword, but in expression position it acts like the
            // identifier `Pin` so `Pin(c)` parses as a call.
            TokenKind::Keyword(Keyword::Pin) => {
                self.pos += 1;
                self.parse_after_ident(Ident::new("Pin", span))
            }
            // Kept out of this arm's body on purpose: `parse_primary` runs
            // once per level of a deeply nested expression, and every arm's
            // locals count against that one shared frame.
            TokenKind::Keyword(Keyword::Transfer) => self.parse_transfer(span),
            // `<Type>expr`, the prefix spelling of a cast. Unambiguous: `<`
            // never starts a primary expression otherwise — comparison needs
            // a left operand, which nothing precedes here.
            //
            // Kept out of this match arm's own body on purpose: `parse_primary`
            // runs once per level of a deeply nested expression (parentheses
            // recurse through it), and in a debug build every arm's locals
            // count against that one shared frame — this one's locals ran the
            // 128-deep nesting guard test out of a 2 MB stack before it could
            // even report the diagnostic.
            TokenKind::Lt => self.parse_prefix_cast(span),
            // `[e0, e1, ...]` — a collection literal
            // (`range-syntax-and-collection-expansion`). A leading `[` never
            // starts a primary expression otherwise: postfix indexing and
            // slicing need a receiver, which nothing precedes here.
            TokenKind::LBracket => self.parse_collection_literal(span),
            TokenKind::LParen => {
                self.pos += 1;
                // A parenthesized expression has one value; a comma makes it
                // a tuple literal `(a, b, ...)` (roadmap Phase 3b).
                let first = self.parse_expr()?;
                if !self.eat(&TokenKind::Comma) {
                    self.expect(&TokenKind::RParen, "to close the parenthesis");
                    return Some(first);
                }
                let mut elements = vec![first];
                if !matches!(self.peek(), TokenKind::RParen) {
                    loop {
                        elements.push(self.parse_expr()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                }
                let end = self.peek_span();
                self.expect(&TokenKind::RParen, "to close the tuple");
                Some(Expr::Tuple(TupleExpr {
                    elements,
                    span: span.to(end),
                }))
            }
            TokenKind::Identifier(_) if self.code_block_ahead() => self.parse_code_block(),
            TokenKind::Identifier(name) => {
                self.pos += 1;
                self.parse_after_ident(Ident::new(name, span))
            }
            _ => {
                if self.report_if_from_another_phase() {
                    return None;
                }
                let found = self.peek().description();
                self.error(
                    codes::UNEXPECTED_TOKEN,
                    span,
                    "expected an expression",
                    format!("found {found}"),
                    None,
                );

                // The token that cannot start an expression is consumed.
                // Leaving it makes the next turn of the block find it again and
                // emit the same error twice. Closers are respected: they belong
                // to our caller.
                if !matches!(
                    self.peek(),
                    TokenKind::RBrace | TokenKind::RParen | TokenKind::Eof
                ) {
                    self.pos += 1;
                }
                None
            }
        }
    }

    /// `<Type>expr`, the prefix spelling of a cast, once `parse_primary` has
    /// already consumed nothing but seen the leading `<`.
    fn parse_prefix_cast(&mut self, span: Span) -> Option<Expr> {
        self.pos += 1; // `<`
        let target = self.parse_type()?;
        if !self.eat_gt() {
            let found = self.peek().description();
            self.error(
                codes::UNEXPECTED_TOKEN,
                self.peek_span(),
                "expected `>` to close the cast's type",
                format!("found {found}"),
                None,
            );
            return None;
        }
        // Only the primary that follows, not its own member chain: `<T>(x).field`
        // casts `(x)` and then reads `.field` off the cast — the outer
        // `parse_member_chain` applies that once this returns, the same way
        // it would to any other primary.
        let operand = self.parse_primary()?;
        Some(Expr::Cast(CastExpr {
            span: span.to(operand.span()),
            expr: Box::new(operand),
            target,
            optional: false,
        }))
    }

    /// `transfer(<expr>)`, factored out of `parse_primary` to keep its
    /// stack frame small for deeply nested expressions.
    fn parse_transfer(&mut self, span: Span) -> Option<Expr> {
        self.pos += 1; // `transfer`
        self.expect(&TokenKind::LParen, "after `transfer`");
        let expr = self.parse_expr()?;
        let end = self.peek_span();
        self.expect(&TokenKind::RParen, "to close `transfer`");
        Some(Expr::Transfer(TransferExpr {
            expr: Box::new(expr),
            span: span.to(end),
        }))
    }

    /// What may follow an identifier: a call, a standard-stream print, or nothing.
    fn parse_after_ident(&mut self, ident: Ident) -> Option<Expr> {
        // Opened `print`/`println` retain a dedicated expression so values
        // can be rendered through `to_string()` before reaching the host
        // leaf. Qualified calls (`stdout.println(...)`) deliberately fall
        // through to ordinary module-member resolution below: this lets the
        // compiler execute the Zirk body published by that module.
        if matches!(ident.name.as_str(), "print" | "println")
            && matches!(self.peek(), TokenKind::LParen)
        {
            self.pos += 1;
            let mut args = Vec::new();
            if !matches!(self.peek(), TokenKind::RParen) {
                loop {
                    args.push(self.parse_expr()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            let end = self.peek_span();
            self.expect(&TokenKind::RParen, "to close the print argument list");
            return Some(Expr::Println(PrintlnExpr {
                args,
                newline: ident.name == "println",
                requires_import: true,
                stream: None,
                span: ident.span.to(end),
            }));
        }

        if matches!(self.peek(), TokenKind::LParen) {
            let args = self.parse_args(Some(&ident.name))?;
            if args.iter().any(|arg| arg.name.is_some()) {
                self.named_calls.push(ident.clone());
            }
            let end = self.peek_span();
            self.expect(&TokenKind::RParen, "to close the argument list");

            // `Type(...) { ... }` reads as an anonymous class. Only a
            // capitalized callee gets the targeted diagnostic: a `{` after
            // a lowercase call is far more likely an `if`/`while` body.
            let type_named = ident.name.chars().next().is_some_and(char::is_uppercase);
            let call = Expr::Call(CallExpr {
                span: ident.span.to(end),
                callee: Box::new(Expr::Path(ident)),
                type_args: Vec::new(),
                args,
            });
            if type_named {
                self.reject_anonymous_class_tail();
            }
            return Some(call);
        }

        Some(Expr::Path(ident))
    }

    /// `Type(...) { ... }` reads as an anonymous class, which the language
    /// does not have: a local class or a closure is the idiomatic form.
    /// The body is skipped so parsing can continue.
    fn reject_anonymous_class_tail(&mut self) {
        if self.block_follows > 0 || !matches!(self.peek(), TokenKind::LBrace) {
            return;
        }
        let span = self.peek_span();
        self.error(
            codes::UNEXPECTED_TOKEN,
            span,
            "anonymous classes are not part of the language",
            "a call cannot be followed by a class body",
            Some("declare a local `class` for a named implementation, or use a closure for a single-method contract".into()),
        );
        let _ = self.parse_block();
    }

    /// The postfix chain hanging off an already-parsed expression: `.name`,
    /// `?.name` and `(args)`, in any order and any number of times.
    ///
    /// `Direction.North` and `user.name` are the same shape, and telling them
    /// apart means knowing whether `Direction` is a type or a value — which is
    /// resolution, not parsing. Both produce a field access and the checker
    /// decides which one it is. The same goes for `u.greeting()`: it is a call
    /// whose callee happens to be an access.
    fn parse_member_chain(&mut self, mut object: Expr) -> Option<Expr> {
        loop {
            match self.peek() {
                TokenKind::Dot | TokenKind::QuestionDot => {
                    let safe = matches!(self.peek(), TokenKind::QuestionDot);
                    let access = FieldAccess::Dot;
                    self.pos += 1;

                    // `TraitName.super.method()` — the `super` itself is a
                    // keyword, and the leading trait name is the already-parsed
                    // primary it follows.
                    if let TokenKind::Keyword(Keyword::Super) = self.peek() {
                        let super_span = self.peek_span();
                        if let Expr::Path(ref ident) = object {
                            let trait_name = ident.clone();
                            self.pos += 1;
                            object = Expr::Super(SuperExpr {
                                trait_name: Some(trait_name),
                                span: object.span().to(super_span),
                            });
                            continue;
                        }
                    }

                    // `Pointer.from(place)` (roadmap Phase 4e, `ADR-015`):
                    // `from` is `Keyword::From` everywhere else (`implements
                    // X from Y`), but unambiguously a field name right after
                    // `.`/`?.` — nothing else can follow the access operator.
                    // The same applies to the universal `.type` member and to
                    // `collection.parallel` (design D2/D3 of
                    // `parallel-cpu-regions`), the adapter that runs one
                    // pipeline chain across cores, to `assert.throws` and to
                    // `Process.spawn`.
                    let name = if let TokenKind::Keyword(
                        Keyword::From
                        | Keyword::Implements
                        | Keyword::Type
                        | Keyword::Parallel
                        | Keyword::Spawn
                        | Keyword::Throws
                        | Keyword::Is
                        | Keyword::Extends
                        | Keyword::With,
                    ) = self.peek()
                    {
                        let span = self.peek_span();
                        let text = match self.peek() {
                            TokenKind::Keyword(k) => k.as_str().to_string(),
                            _ => unreachable!("matched above"),
                        };
                        self.pos += 1;
                        Ident::new(text, span)
                    } else {
                        self.expect_identifier("after the access operator")?
                    };
                    if let Expr::Path(class) = &object
                        && matches!(
                            name.name.as_str(),
                            "decode_json" | "encode_json" | "__decode_node" | "__encode_into"
                        )
                    {
                        self.json_requests.push(class.clone());
                    }
                    object = Expr::Field(FieldExpr {
                        span: object.span().to(name.span),
                        object: Box::new(object),
                        name,
                        safe,
                        access,
                    });
                }
                TokenKind::Lt if self.generic_call_ahead() => {
                    let type_args = self.parse_type_args()?;
                    // `List<Int32>.type()`: the arguments belong to the type
                    // the member is asked of.
                    if self.eat(&TokenKind::Dot) {
                        let span = self.peek_span();
                        self.pos += 1;
                        object = Expr::Field(FieldExpr {
                            span: object.span().to(span),
                            object: Box::new(object),
                            name: Ident::new(Keyword::Type.as_str().to_string(), span),
                            safe: false,
                            access: FieldAccess::Dot,
                        });
                    }
                    let args = self.parse_args(None)?;
                    let end = self.peek_span();
                    self.expect(&TokenKind::RParen, "to close the argument list");
                    if let Some((reader, class)) = self.readers.of(&object, &type_args) {
                        self.json_requests.push(class);
                        object = Expr::Call(CallExpr {
                            span: object.span().to(end),
                            callee: Box::new(reader),
                            type_args: Vec::new(),
                            args,
                        });
                        continue;
                    }

                    object = Expr::Call(CallExpr {
                        span: object.span().to(end),
                        callee: Box::new(object),
                        type_args,
                        args,
                    });
                }
                TokenKind::LParen => {
                    let args = self.parse_args(None)?;
                    let end = self.peek_span();
                    self.expect(&TokenKind::RParen, "to close the argument list");

                    object = Expr::Call(CallExpr {
                        span: object.span().to(end),
                        callee: Box::new(object),
                        type_args: Vec::new(),
                        args,
                    });
                }
                TokenKind::Keyword(Keyword::As) => {
                    self.pos += 1;
                    let optional = matches!(self.peek(), TokenKind::Question);
                    if optional {
                        self.pos += 1;
                    }
                    let target = self.parse_type()?;
                    object = Expr::Cast(CastExpr {
                        span: object.span().to(target.span),
                        expr: Box::new(object),
                        target,
                        optional,
                    });
                }
                // `receiver[index]` (roadmap Phase 4e, `fase-4e-native-slice`,
                // design D5): a new postfix expression, same precedence tier
                // as `.field`/`(args)`, left-associative and chainable
                // (`a[i][j]`, `a.field[i]`). The grammar accepts any
                // receiver — only the checker restricts which receiver types
                // actually support it.
                TokenKind::LBracket => {
                    self.pos += 1;
                    // `receiver[start:end:step]` (roadmap Phase 7, `String`
                    // slicing): a `:` (or the `::` the lexer fuses two of
                    // into, as in `s[::2]`) before or after the first
                    // expression makes this a slice rather than an index.
                    // Every part is optional — `s[:]`, `s[::2]`, `s[1:]`.
                    if self.eat(&TokenKind::ColonColon) {
                        // `s[::step]` — both bounds omitted.
                        let step = if matches!(self.peek(), TokenKind::RBracket) {
                            None
                        } else {
                            Some(self.parse_expr()?)
                        };
                        let end = self.peek_span();
                        self.expect(&TokenKind::RBracket, "to close the slice expression");
                        object = Expr::Slice(SliceExpr {
                            span: object.span().to(end),
                            receiver: Box::new(object),
                            start: None,
                            end: None,
                            step: step.map(Box::new),
                        });
                        continue;
                    }
                    if self.eat(&TokenKind::Colon) {
                        let (end_expr, step) = self.parse_slice_tail()?;
                        let end = self.peek_span();
                        self.expect(&TokenKind::RBracket, "to close the slice expression");
                        object = Expr::Slice(SliceExpr {
                            span: object.span().to(end),
                            receiver: Box::new(object),
                            start: None,
                            end: end_expr.map(Box::new),
                            step: step.map(Box::new),
                        });
                        continue;
                    }
                    let first = self.parse_expr()?;
                    if self.eat(&TokenKind::ColonColon) {
                        // `s[start::step]` — the end is omitted.
                        let step = if matches!(self.peek(), TokenKind::RBracket) {
                            None
                        } else {
                            Some(self.parse_expr()?)
                        };
                        let end_span = self.peek_span();
                        self.expect(&TokenKind::RBracket, "to close the slice expression");
                        object = Expr::Slice(SliceExpr {
                            span: object.span().to(end_span),
                            receiver: Box::new(object),
                            start: Some(Box::new(first)),
                            end: None,
                            step: step.map(Box::new),
                        });
                        continue;
                    }
                    if self.eat(&TokenKind::Colon) {
                        let (end, step) = self.parse_slice_tail()?;
                        let end_span = self.peek_span();
                        self.expect(&TokenKind::RBracket, "to close the slice expression");
                        object = Expr::Slice(SliceExpr {
                            span: object.span().to(end_span),
                            receiver: Box::new(object),
                            start: Some(Box::new(first)),
                            end: end.map(Box::new),
                            step: step.map(Box::new),
                        });
                        continue;
                    }
                    let end = self.peek_span();
                    self.expect(&TokenKind::RBracket, "to close the index expression");

                    object = Expr::Index(IndexExpr {
                        span: object.span().to(end),
                        receiver: Box::new(object),
                        index: Box::new(first),
                    });
                }
                _ => return Some(object),
            }
        }
    }

    /// A postfix `<...>(...)` is an explicit generic call only when what
    /// follows the `<` reads as a type-argument list and `(` comes right after
    /// it. Anything else, such as `a < b && c > (d)`, is left to the
    /// comparison operators.
    fn generic_call_ahead(&self) -> bool {
        if !matches!(self.peek(), TokenKind::Lt) || !self.angles_close_ahead() {
            return false;
        }
        // The list is read by the type grammar itself, on a copy of the parser
        // that reports to nobody.
        let mut ignored = DiagnosticSink::new();
        let mut probe = Parser {
            source: self.source,
            tokens: self.tokens,
            sink: &mut ignored,
            pos: self.pos,
            renames: self.renames,
            decorator_syntax_spans: Vec::new(),
            json_requests: Vec::new(),
            named_calls: Vec::new(),
            code_blocks: Vec::new(),
            readers: Readers::default(),
            depth: self.depth,
            pending_gt: None,
            block_follows: self.block_follows,
            range_step_suppressed: self.range_step_suppressed,
            conditional_constraint: self.conditional_constraint,
            decorator_scope: self.decorator_scope.clone(),
            decorator_match: self.decorator_match,
            around_bindings: Vec::new(),
        };
        let listed = probe.parse_type_args().is_some();
        // A list that nests too deeply is still a list: reading it for real
        // is what reports the limit.
        if probe
            .sink
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == codes::NESTING_TOO_DEEP)
        {
            return true;
        }
        listed
            && probe.pending_gt.is_none()
            && (matches!(probe.peek(), TokenKind::LParen)
                || (matches!(probe.peek(), TokenKind::Dot)
                    && matches!(probe.peek_at(1), TokenKind::Keyword(Keyword::Type))
                    && matches!(probe.peek_at(2), TokenKind::LParen)))
            && !probe.sink.has_errors()
    }

    /// Whether the `<` here has its `>` within reach. Without one there is
    /// no list to read, and finding that out stays linear in the length of the
    /// file even where every `<` is a comparison.
    fn angles_close_ahead(&self) -> bool {
        let (mut angles, mut groups) = (0_i32, 0_usize);
        // Nothing but `name <` so far: a run of those past the nesting limit
        // is reported as such, whether or not it ever closes.
        let mut only_openers = true;
        for offset in 0..LONGEST_TYPE_ARGUMENT_LIST {
            only_openers &= matches!(
                self.peek_at(offset),
                TokenKind::Lt | TokenKind::Identifier(_)
            );
            if only_openers && angles > MAX_NESTING as i32 {
                return true;
            }
            match self.peek_at(offset) {
                TokenKind::Lt => angles += 1,
                TokenKind::Gt => angles -= 1,
                TokenKind::Shr => angles -= 2,
                TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => groups += 1,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                    // A list cannot close what was opened before it.
                    let Some(open) = groups.checked_sub(1) else {
                        return false;
                    };
                    groups = open;
                }
                TokenKind::Semicolon if groups == 0 => return false,
                TokenKind::Eof => return false,
                _ => {}
            }
            if angles <= 0 {
                return true;
            }
        }
        false
    }

    /// The `end` and `step` of a slice after the first `:` was consumed:
    /// `:end:step` with either part optional (`:end`, `:end:`, `::step`, `:`).
    fn parse_slice_tail(&mut self) -> Option<(Option<Expr>, Option<Expr>)> {
        let end = if matches!(self.peek(), TokenKind::Colon | TokenKind::RBracket) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        let step = if self.eat(&TokenKind::Colon) && !matches!(self.peek(), TokenKind::RBracket) {
            Some(self.parse_expr()?)
        } else {
            None
        };
        Some((end, step))
    }

    /// The argument list of a call, positional or named.
    ///
    /// Leaves the closing `)` for the caller to consume, so it can include it
    /// in the span of the call.
    ///
    /// `callee` is the plain name being called, when there is one. It decides
    /// whether `...` may stand for every argument the target received.
    fn parse_args(&mut self, callee: Option<&str>) -> Option<Vec<Arg>> {
        self.expect(&TokenKind::LParen, "to open the argument list");
        let mut args = Vec::new();

        while !matches!(self.peek(), TokenKind::RParen) && !self.at_eof() {
            let start = self.peek_span();

            // `...expr` is an explicit spread argument and must be positional.
            let is_spread = self.eat(&TokenKind::DotDotDot);
            if is_spread && args.is_empty() && matches!(self.peek(), TokenKind::RParen) {
                if callee.is_none_or(|name| !self.around_bindings.iter().any(|next| next == name)) {
                    self.error(
                        codes::MALFORMED_DECORATOR,
                        start,
                        "`...` alone can only be passed to the binding of `Around`",
                        "it stands for the arguments a decorated target received, which exist only inside an `Around` wrapper",
                        Some("write `next(...)` in `Around(next)`, or spread a value with `...values`".into()),
                    );
                }
                args.push(Arg::forwarded(start));
                break;
            }

            // `name: value` matches by name. A bare identifier followed by `:`
            // is unambiguous here: a type annotation cannot appear in a call.
            // Spread arguments cannot be named.
            let (name, name_colon) = if is_spread {
                (None, None)
            } else {
                match self.peek().clone() {
                    TokenKind::Identifier(name)
                        if self.tokens.get(self.pos + 1).map(|t| &t.kind)
                            == Some(&TokenKind::Colon) =>
                    {
                        let span = self.peek_span();
                        let colon = self.tokens[self.pos + 1].span;
                        self.pos += 2;
                        (Some(Ident::new(name, span)), Some(colon))
                    }
                    _ => (None, None),
                }
            };

            // `name:` is shorthand for `name: name`. It is recognized only
            // after the unambiguous `identifier :` prefix above, so a member
            // expression such as `config.url:` still fails as ordinary call
            // syntax and cannot be mistaken for shorthand. The synthesized
            // path carries the name's span, so the argument's own span must
            // reach the `:` — tools slicing the written argument need it.
            let shorthand =
                name.is_some() && matches!(self.peek(), TokenKind::Comma | TokenKind::RParen);
            let value = if shorthand {
                Expr::Path(name.clone().expect("shorthand implies a name"))
            } else {
                self.parse_expr()?
            };
            let end = if shorthand {
                name_colon.expect("shorthand implies a colon")
            } else {
                value.span()
            };
            args.push(Arg {
                span: start.to(end),
                name,
                value,
                is_spread,
            });

            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }

        Some(args)
    }
}

/// The place an expression names, if it names one.
///
/// A safe access is not a place: `a?.b = 1` would have to mean something when
/// `a` is absent, and there is no answer that is not a silent no-op.
fn as_assignable(expr: &Expr) -> Option<AssignTarget> {
    match expr {
        Expr::Path(ident) => Some(AssignTarget::Name(ident.clone())),
        Expr::Field(field) if !field.safe => Some(AssignTarget::Field(field.clone())),
        Expr::Index(index) => Some(AssignTarget::Index(index.clone())),
        Expr::Slice(slice) => Some(AssignTarget::Slice(slice.clone())),
        _ => None,
    }
}

/// The operator a compound assignment stands for.
fn compound_op(kind: &TokenKind) -> Option<BinaryOp> {
    Some(match kind {
        TokenKind::PlusEq => BinaryOp::Add,
        TokenKind::MinusEq => BinaryOp::Sub,
        TokenKind::StarEq => BinaryOp::Mul,
        TokenKind::SlashEq => BinaryOp::Div,
        TokenKind::PercentEq => BinaryOp::Rem,
        TokenKind::AmpEq => BinaryOp::BitAnd,
        TokenKind::PipeEq => BinaryOp::BitOr,
        TokenKind::CaretEq => BinaryOp::BitXor,
        TokenKind::ShlEq => BinaryOp::Shl,
        TokenKind::ShrEq => BinaryOp::Shr,
        _ => return None,
    })
}

/// The operator an increment or decrement stands for.
fn increment_op(kind: &TokenKind) -> Option<IncrementOp> {
    Some(match kind {
        TokenKind::PlusPlus => IncrementOp::Increment,
        TokenKind::MinusMinus => IncrementOp::Decrement,
        _ => return None,
    })
}

/// The literal `1` that `++` and `--` add or subtract.
fn one(span: Span) -> Expr {
    Expr::Int(IntLit { value: 1, span })
}

/// Desugars `base ** exponent` (and `base **= exponent`) into the method call
/// `base.pow(exponent)` (`exponentiation-operator`). Downstream stages then
/// see an ordinary `pow` call, so `Decimal` and `Float` need no new code
/// and the integer surface only gains a `pow` method. `op_span` (the `**`) is
/// carried onto the synthetic member name so a diagnostic still points at the
/// operator.
fn pow_call(base: Expr, exponent: Expr, op_span: Span) -> Expr {
    let span = base.span().to(exponent.span());
    let arg_span = exponent.span();
    Expr::Call(CallExpr {
        callee: Box::new(Expr::Field(FieldExpr {
            object: Box::new(base),
            name: Ident {
                name: "pow".to_string(),
                span: op_span,
            },
            safe: false,
            access: FieldAccess::Dot,
            span,
        })),
        type_args: Vec::new(),
        args: vec![Arg {
            name: None,
            value: exponent,
            is_spread: false,
            span: arg_span,
        }],
        span,
    })
}

/// Converts a duration literal's magnitude and unit into nanoseconds.
fn duration_nanos(text: &str, unit: DurationUnit) -> i64 {
    use DurationUnit::*;
    let multiplier: i64 = match unit {
        Nanoseconds => 1,
        Microseconds => 1_000,
        Milliseconds => 1_000_000,
        Seconds => 1_000_000_000,
        Minutes => 60 * 1_000_000_000,
        Hours => 60 * 60 * 1_000_000_000,
        Days => 24 * 60 * 60 * 1_000_000_000,
        Weeks => 7 * 24 * 60 * 60 * 1_000_000_000,
    };

    // Try exact integer parsing first; fall back to `f64` for fractional
    // values. A literal beyond `i64` nanoseconds saturates — the same ceiling
    // `Duration`'s own arithmetic keeps.
    if !text.contains(['.', 'e', 'E'].as_slice())
        && let Ok(value) = text.parse::<i128>()
    {
        return value
            .saturating_mul(multiplier as i128)
            .clamp(i64::MIN as i128, i64::MAX as i128) as i64;
    }
    let value = text.parse::<f64>().unwrap_or(0.0);
    (value * multiplier as f64) as i64
}

/// One parsed member of a class body, before it is filed by kind.
///
/// It exists only inside the parser: the tree keeps the three kinds in
/// separate lists, because everything downstream looks up fields,
/// constructors and methods separately and never in declaration order.
enum ClassMember {
    Field(FieldDecl),
    Construct(ConstructDecl),
    Method(MethodDecl),
    /// A nested class: `class` (static) or `inner class`.
    Class(ClassDecl),
}

/// How many tokens a type argument list written in an expression may span.
const LONGEST_TYPE_ARGUMENT_LIST: usize = 4_096;

/// How many operators one chain may have. The tools that compile run with a
/// stack that holds this many levels.
pub const MAX_CHAIN_LINKS: usize = 1_000;

/// Whether calling `callee` is skipped when a receiver on the way is null.
fn skips_on_null(callee: &Expr) -> bool {
    match callee {
        Expr::Field(field) => field.safe || skips_on_null(&field.object),
        Expr::Call(call) => skips_on_null(&call.callee),
        Expr::Index(index) => skips_on_null(&index.receiver),
        _ => false,
    }
}

/// Binary operator and its precedence level.
///
/// A higher number binds tighter. This is the direct translation of the table
/// in `ZIRK_LANGUAGE_SPEC.md` section 4.
fn precedence(kind: &TokenKind) -> Option<(BinaryOp, u8)> {
    use BinaryOp::*;
    use TokenKind as T;

    Some(match kind {
        T::OrOr => (Or, 1),
        T::AndAnd => (And, 2),
        T::Eq => (BinaryOp::Eq, 3),
        T::NotEq => (NotEq, 3),
        // Same level as `==`: they answer neighbouring questions about the
        // same two values.
        T::Keyword(Keyword::Is) => (Is, 3),
        T::Keyword(Keyword::In) => (In, 3),
        T::Lt => (Lt, 4),
        T::LtEq => (LtEq, 4),
        T::Gt => (Gt, 4),
        T::GtEq => (GtEq, 4),
        // `??` sits between comparison and arithmetic: tighter than `==` so
        // `name ?? "x" == "x"` compares the resolved value rather than
        // coalescing against a boolean, and looser than `+` so the fallback
        // may be an expression. C# places it below `||` and that ordering is a
        // known source of surprise.
        T::QuestionQuestion => (Coalesce, 5),
        // Bitwise between comparison and additive, shift tighter than the
        // other three — the same relative order C, Rust and Swift share, so
        // `a & b == c` reads as `a & (b == c)` the way it does everywhere
        // else, not as `(a & b) == c`.
        T::Pipe => (BitOr, 6),
        T::Caret => (BitXor, 7),
        T::Amp => (BitAnd, 8),
        T::Shl => (Shl, 9),
        T::Shr => (Shr, 9),
        T::Plus => (Add, 10),
        T::Minus => (Sub, 10),
        T::Star => (Mul, 11),
        T::Slash => (Div, 11),
        T::Percent => (Rem, 11),
        _ => return None,
    })
}
