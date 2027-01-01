//! Changes the body of a function in a program that is already checked.
//!
//! Loading the files of a program and running its decorators takes longer than
//! checking it, and gives the same as before when only the inside of a
//! function changed. A process that stays open can then put the new body in
//! the program it has.
//!
//! The file is parsed again, whole, and has to be what it was in everything
//! but one body. What a decorator, the loader or an inferred signature may
//! take from that body is ruled out one by one. Every doubt means building
//! from the start: a change that is refused here only costs time.

use std::path::Path;

use zirk_ast::{Block, ClassDecl, Program};
use zirk_diagnostics::{DiagnosticSink, SourceFile, Span};
use zirk_lexer::{StrPart, Token, TokenKind};
use zirk_sema::ProjectGlobalSpec;

use crate::frontend::{FrontendResult, NAMES_LOOKED_UP_IN_TEXT, ReadBodies};
use crate::modules::{Unit, parse_file};

/// The text of a file grows with every change. Past this it is time to start
/// again.
const MOST_TEXT: usize = 4 * 1024 * 1024;

/// What the program was made from.
pub(crate) struct Origin {
    units: Vec<Unit>,
    globals: Vec<ProjectGlobalSpec>,
    reads_places: bool,
    read_bodies: ReadBodies,
    /// The files the program has. Checking it may add others.
    files: usize,
}

impl Origin {
    pub(crate) fn new(
        units: Vec<Unit>,
        globals: Vec<ProjectGlobalSpec>,
        read_bodies: ReadBodies,
        sources: &zirk_diagnostics::SourceMap,
    ) -> Self {
        // A decorator that asks where its target is depends on every change
        // before it.
        let reads_places = sources.files().any(|(_, file)| {
            ["source_start", "source_end"]
                .iter()
                .any(|name| file.text().contains(name))
        });
        Self {
            units,
            globals,
            reads_places,
            read_bodies,
            files: sources.files().count(),
        }
    }
}

/// A body and the declaration it belongs to.
struct Declared {
    span: Span,
    /// Nothing outside the body depends on what is in it.
    contained: bool,
}

/// Calls `visit` with every body that a declaration of `program` has.
fn each_body(program: &mut Program, visit: &mut dyn FnMut(Declared, &mut Block)) {
    fn class(decl: &mut ClassDecl, visit: &mut dyn FnMut(Declared, &mut Block)) {
        for constructor in &mut decl.constructors {
            let declared = Declared {
                span: constructor.span,
                contained: true,
            };
            visit(declared, &mut constructor.body);
        }
        methods(&mut decl.methods, visit);
        for nested in &mut decl.nested {
            class(nested, visit);
        }
    }
    fn methods(methods: &mut [zirk_ast::MethodDecl], visit: &mut dyn FnMut(Declared, &mut Block)) {
        for method in methods {
            if let Some(body) = &mut method.body {
                let declared = Declared {
                    span: method.span,
                    // Otherwise its type is the one of what it returns.
                    contained: method.return_type.is_some(),
                };
                visit(declared, body);
            }
        }
    }
    for function in &mut program.functions {
        let declared = Declared {
            span: function.span,
            // A generator already running keeps the shape its body had.
            contained: function.return_type.is_some()
                && !function.is_const
                && !function.is_generator,
        };
        visit(declared, &mut function.body);
    }
    for decl in &mut program.classes {
        class(decl, visit);
    }
    for contract in &mut program.contracts {
        methods(&mut contract.methods, visit);
    }
    for module in &mut program.modules {
        each_body(&mut module.body, visit);
    }
}

/// Puts what the file at `path` contains now, `text`, in the program, if only
/// the inside of one function changed. Otherwise the program is left as it
/// was and the answer is `None`.
pub(crate) fn replace_body(program: &mut FrontendResult, path: &Path, text: &str) -> Option<()> {
    let origin = program.origin.as_mut()?;
    if origin.reads_places {
        return None;
    }
    let named = (program.sources.files())
        .filter(|(_, source)| Path::new(source.name()) == path)
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    // The body of a decorator has its own copy of the file for each use.
    let [id] = named[..] else {
        return None;
    };
    let file = program.sources.file(id);
    if file.identity()?.package != "local" || file.text().len() + text.len() > MOST_TEXT {
        return None;
    }
    let before = file.written();
    // What the loader and the compiler look for in the text itself.
    let same = |finds: &dyn Fn(&str) -> bool| finds(before) == finds(text);
    if !same(&zirk_sema::stdlib::uses_collection_pipeline)
        || !same(&zirk_sema::stdlib::uses_reflect)
        || !NAMES_LOOKED_UP_IN_TEXT
            .iter()
            .all(|name| same(&|text| text.contains(name)))
    {
        return None;
    }
    let unit = (origin.units.iter_mut()).find(|unit| unit.program.span.file == id)?;
    // A name is read as another when nothing in the whole package uses it for
    // something else.
    let own = zirk_sema::isolation::qualified_name("local", "");
    if !unit.program.module_reexports.is_empty()
        || unit.renames.values().any(|name| name.starts_with(&own))
    {
        return None;
    }

    let place = changed_body(file, &mut unit.program, text)?;
    if !place.contained
        || (origin.read_bodies.used.iter()).any(|used| encloses(*used, place.declaration))
    {
        return None;
    }
    let opens = file.position_in_written(place.body.start);
    let after = before.len() as u32 - file.position_in_written(place.body.end - 1);
    let inside = opens..text.len() as u32 - after;
    let file = file.edited(text, place.body.start + 1, place.body.end - 1)?;
    let mut sink = DiagnosticSink::new();
    let read = SourceFile::new(file.name(), text);
    let tokens = zirk_lexer::tokenize(&read, &mut sink);
    // A rule is put where its field is written. A body that wrote one is not
    // as it was written, which is found below.
    let body = (tokens.iter()).filter(|token| inside.contains(&token.span.start));
    let body = body.map(|token| &token.kind).collect::<Vec<_>>();
    if writes_any(&body, &origin.read_bodies.writing) {
        return None;
    }
    let tokens = tokens.into_iter().map(|token| placed(&file, token));
    let renames = unit.renames.clone();
    let mut now = parse_file(&file, tokens.collect(), |_| renames, &mut sink);
    if !sink.is_empty() {
        return None;
    }

    // A class gets a function to read it, or a constructor by name, when
    // something asks for it. The program has the ones it was built with.
    let names = |asked: &[zirk_ast::Ident]| {
        (asked.iter().map(|name| name.name.clone())).collect::<std::collections::BTreeSet<_>>()
    };
    if names(&unit.program.json_requests) != names(&now.program.json_requests)
        || names(&unit.program.named_calls) != names(&now.program.named_calls)
    {
        return None;
    }
    // Their places go with the body, so they are no difference.
    let mut requests = unit.program.json_requests.clone();
    std::mem::swap(&mut requests, &mut now.program.json_requests);
    let mut calls = unit.program.named_calls.clone();
    std::mem::swap(&mut calls, &mut now.program.named_calls);

    let nothing = || Block {
        statements: Vec::new(),
        span: place.body,
    };
    // Both programs trade that body, so they are the same when nothing else
    // changed.
    let old = trade(&mut unit.program, &place, nothing())?;
    let Some(new) = trade(&mut now.program, &place, nothing()) else {
        trade(&mut unit.program, &place, old);
        return None;
    };
    // The rules of its parameters are before what was written, and they do
    // not depend on it. Without statements, one that a decorator put there
    // could not be told from a rule.
    let rules = (origin.read_bodies.rules_of_parameters.iter())
        .filter(|rule| encloses(place.declaration, **rule) && rule.end <= place.body.start)
        .count();
    let mut found = 0;
    let mut as_written = rules == 0 || !old.statements.is_empty();
    each_body(&mut program.program, &mut |declared, body| {
        if declared.span == place.declaration {
            found += 1;
            as_written &= body.span == old.span
                && (body.statements.get(rules..)).is_some_and(|own| own == old.statements);
        }
    });
    // A decorator may have changed the body, or put it somewhere else.
    if now.program != unit.program || found == 0 || !as_written {
        trade(&mut unit.program, &place, old);
        return None;
    }
    each_body(&mut program.program, &mut |declared, body| {
        if declared.span == place.declaration {
            body.statements.truncate(rules);
            (body.statements).extend(new.statements.iter().cloned());
            body.span = new.span;
        }
    });
    trade(&mut unit.program, &place, new);
    for (names, now) in [
        (&mut program.program.json_requests, &requests),
        (&mut program.program.named_calls, &calls),
    ] {
        names.retain(|name| name.span.file != id);
        names.extend(now.iter().cloned());
    }
    unit.program.json_requests = requests;
    unit.program.named_calls = calls;
    program.sources.replace(id, file);
    Some(())
}

/// Checks the program again. Returns whether it has no errors.
pub(crate) fn check(program: &mut FrontendResult, sink: &mut DiagnosticSink) -> bool {
    let Some(origin) = &program.origin else {
        return false;
    };
    program.sources.truncate(origin.files);
    let checked = zirk_sema::check_to_lower(
        &mut program.sources,
        &program.program,
        &origin.globals,
        sink,
    );
    if sink.has_errors() {
        return false;
    }
    program.checked = checked;
    true
}

fn encloses(outer: Span, inner: Span) -> bool {
    outer.file == inner.file && outer.start <= inner.start && inner.end <= outer.end
}

struct Place {
    declaration: Span,
    body: Span,
    contained: bool,
}

/// The smallest body of `program` that has every difference between what
/// `file` contained and `now`.
fn changed_body(file: &SourceFile, program: &mut Program, now: &str) -> Option<Place> {
    let before = file.written().as_bytes();
    let now = now.as_bytes();
    let shortest = before.len().min(now.len());
    let same_start = (0..shortest)
        .take_while(|&at| before[at] == now[at])
        .count();
    let same_end = (0..shortest - same_start)
        .take_while(|&at| before[before.len() - 1 - at] == now[now.len() - 1 - at])
        .count();
    let changed = same_start as u32..(before.len() - same_end) as u32;

    let mut place: Option<Place> = None;
    each_body(program, &mut |declared, body| {
        let span = body.span;
        if span.file != file.id() || span.len() < 2 {
            return;
        }
        let open = file.position_in_written(span.start);
        let close = file.position_in_written(span.end - 1);
        if before.get(open as usize) == Some(&b'{')
            && before.get(close as usize) == Some(&b'}')
            && open < changed.start
            && changed.end <= close
            && place
                .as_ref()
                .is_none_or(|place| encloses(place.body, span))
        {
            place = Some(Place {
                declaration: declared.span,
                body: span,
                contained: declared.contained,
            });
        }
    });
    place
}

/// Puts `block` in the place of the body at `place`, which it returns.
fn trade(program: &mut Program, place: &Place, block: Block) -> Option<Block> {
    let mut block = Some(block);
    let mut old = None;
    each_body(program, &mut |declared, body| {
        if declared.span == place.declaration
            && body.span == place.body
            && let Some(block) = block.take()
        {
            old = Some(std::mem::replace(body, block));
        }
    });
    old
}

/// Whether `body` may write a field with one of `names`. It may say so of one
/// that only reads it.
fn writes_any(body: &[&TokenKind], names: &[String]) -> bool {
    let counts = |kind: &TokenKind| matches!(kind, TokenKind::PlusPlus | TokenKind::MinusMinus);
    let changes_by_one = body.iter().any(|kind| counts(kind));
    body.iter().enumerate().any(|(at, kind)| match kind {
        TokenKind::InterpolatedStr(parts) => parts.iter().any(|part| {
            matches!(part, StrPart::Expr { text, .. }
                if names.iter().any(|name| text.contains(name.as_str()))
                    && ["=", "++", "--"].iter().any(|sign| text.contains(sign)))
        }),
        TokenKind::Dot | TokenKind::QuestionDot => {
            let named = match body.get(at + 1) {
                Some(TokenKind::Identifier(name)) => names.contains(name),
                Some(TokenKind::Keyword(word)) => names.iter().any(|name| name == word.as_str()),
                _ => false,
            };
            // `a.x, a.y = 1, 2;` writes both.
            let mut rest = (body.iter().skip(at + 2)).take_while(|kind| {
                !matches!(
                    kind,
                    TokenKind::Semicolon | TokenKind::LBrace | TokenKind::RBrace
                )
            });
            named && (changes_by_one || rest.any(|kind| assigns(kind)))
        }
        _ => false,
    })
}

fn assigns(kind: &TokenKind) -> bool {
    let symbol = kind.symbol();
    symbol.ends_with('=')
        && !matches!(
            kind,
            TokenKind::Eq
                | TokenKind::NotEq
                | TokenKind::LtEq
                | TokenKind::GtEq
                | TokenKind::DotDotEq
        )
}

/// `token`, read from what `file` contains, at the position that `file` gives
/// to it.
fn placed(file: &SourceFile, mut token: Token) -> Token {
    let place = |span: Span| file.span_of_written(span.start, span.end);
    token.span = place(token.span);
    if let TokenKind::InterpolatedStr(parts) = &mut token.kind {
        for part in parts {
            if let StrPart::Expr { span, .. } = part {
                *span = place(*span);
            }
        }
    }
    token
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use zirk_diagnostics::Severity;

    use super::*;

    /// As the compiler names it: without the `\\?\` that `canonicalize` puts on
    /// Windows.
    fn temporary_directory() -> PathBuf {
        let directory = (std::env::temp_dir().canonicalize())
            .expect("the directory for temporary files")
            .to_string_lossy()
            .into_owned();
        PathBuf::from(directory.strip_prefix(r"\\?\").unwrap_or(&directory))
    }

    /// A copy of a program of the repository, to change it.
    struct Copy {
        directory: PathBuf,
        entry: PathBuf,
    }

    fn checks(program: &mut FrontendResult) -> bool {
        check(program, &mut DiagnosticSink::new())
    }

    fn next_copy() -> usize {
        static COPIES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    impl Copy {
        fn new(name: &str) -> Self {
            let demos = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo");
            Self::of(&demos.join(name))
        }

        fn of(original: &Path) -> Self {
            let name = original.file_name().expect("a name");
            let directory = temporary_directory().join(format!(
                "zirk-patch-{}-{}",
                std::process::id(),
                next_copy()
            ));
            let _ = std::fs::remove_dir_all(&directory);
            let entry = directory.join(name);
            copy(original, &entry);
            Self { directory, entry }
        }

        fn written(name: &str, text: &str) -> Self {
            let directory =
                temporary_directory().join(format!("zirk-patch-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&directory);
            std::fs::create_dir_all(&directory).expect("create");
            let entry = directory.join("program.zrk");
            std::fs::write(&entry, text).expect("write");
            Self { directory, entry }
        }

        fn build(&self) -> Option<FrontendResult> {
            let mut sink = DiagnosticSink::new();
            let program =
                crate::frontend::run_frontend_to_build(&self.entry, &|_, _| {}, &mut sink);
            for diagnostic in sink.diagnostics() {
                println!("{}: {diagnostic:?}", self.entry.display());
            }
            program.filter(|_| sink.is_empty())
        }
    }

    impl Drop for Copy {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    fn copy(from: &Path, to: &Path) {
        if from.is_dir() {
            std::fs::create_dir_all(to).expect("create");
            for entry in std::fs::read_dir(from).expect("read") {
                let entry = entry.expect("read");
                if entry.file_name() != "build" {
                    copy(&entry.path(), &to.join(entry.file_name()));
                }
            }
        } else {
            std::fs::create_dir_all(to.parent().expect("a directory")).expect("create");
            std::fs::copy(from, to).expect("copy");
        }
    }

    /// The lowered program, with the places of its files as a build from the
    /// start gives them.
    fn lowered(program: &FrontendResult) -> String {
        let text = format!("{:?}", zirk_ir::lower(&program.program, &program.checked));
        let bytes = text.as_bytes();
        let mut out = String::with_capacity(text.len());
        let mut file = 0;
        let mut at = 0;
        let written = (program.sources.files())
            .find(|(_, file)| file.identity().is_some_and(|of| of.package == "local"))
            .map(|(_, file)| file);
        while at < bytes.len() {
            let start = at;
            while at < bytes.len() && !bytes[at].is_ascii_digit() {
                at += 1;
            }
            out.push_str(&text[start..at]);
            let digits = at;
            while at < bytes.len() && bytes[at].is_ascii_digit() {
                at += 1;
            }
            let Ok(number) = text[digits..at].parse::<u32>() else {
                out.push_str(&text[digits..at]);
                continue;
            };
            let known = program.sources.files().nth(file as usize);
            // What is generated can have places after the end of the file.
            let place = |offset| {
                known.map(|(_, file)| {
                    let end = file.written().len() as u32;
                    file.position_in_written(offset).min(end)
                })
            };
            let number = if out.ends_with("FileId(") {
                file = number;
                number
            } else if out.ends_with("start: ") {
                place(number).unwrap_or(number)
            } else if out.ends_with("end: ") && number > 0 {
                place(number - 1).map_or(number, |end| end + 1)
            } else if out.ends_with(&format!(".{file}.")) {
                place(number).unwrap_or(number)
            } else if out.ends_with('@') && bytes.get(at) == Some(&b'"') {
                // The name that the errors of a parameter have for it.
                written.map_or(number, |file| {
                    let end = file.written().len() as u32;
                    file.position_in_written(number).min(end)
                })
            } else if bytes.get(at) == Some(&b'.')
                && bytes.get(at + 1).is_some_and(u8::is_ascii_digit)
            {
                // `kind.file.position` is how what a place generates is named.
                file = number;
                number
            } else {
                number
            };
            out.push_str(&number.to_string());
        }
        out
    }

    /// Where two texts start to differ.
    fn difference(kept: &str, fresh: &str) -> String {
        let at = (kept.bytes().zip(fresh.bytes()))
            .take_while(|(a, b)| a == b)
            .count();
        let around = |text: &str| {
            let text = text.as_bytes();
            let shown = &text[at.saturating_sub(300)..(at + 200).min(text.len())];
            String::from_utf8_lossy(shown).into_owned()
        };
        format!("kept  {}\nfresh {}", around(kept), around(fresh))
    }

    /// The machine code of the program, by the name of each object, and how
    /// many objects had to be written.
    fn generated(
        program: &FrontendResult,
        parts: &mut zirk_codegen_llvm::Parts,
        directory: &Path,
    ) -> (Vec<(PathBuf, Vec<u8>)>, usize) {
        std::fs::create_dir_all(directory).expect("create");
        let mut ir = zirk_ir::lower(&program.program, &program.checked);
        ir.called_from_outside = Some(Default::default());
        let objects = parts
            .write(&ir, "program", &directory.join("program.o"))
            .expect("generate the code");
        let written = objects.iter().filter(|object| object.written).count();
        let read = |object: zirk_codegen_llvm::Object| {
            let name = object.path.file_name().expect("a name").into();
            (name, std::fs::read(object.path).expect("read"))
        };
        (objects.into_iter().map(read).collect(), written)
    }

    /// Writes something new in every function of the program, one after the
    /// other, and compares the result with a build from the start. Returns how
    /// many changes were made without one.
    fn change_everything(copy: &Copy) -> Option<usize> {
        let mut program = copy.build()?;
        let mut parts = zirk_codegen_llvm::Parts::default();
        let kept_code = copy.directory.join("kept");
        generated(&program, &mut parts, &kept_code);
        let mut declarations = Vec::new();
        let origin = program.origin.as_mut().expect("what it was made from");
        for unit in &mut origin.units {
            let constructors = (unit.program.classes.iter())
                .flat_map(|class| &class.constructors)
                .map(|constructor| constructor.span)
                .collect::<Vec<_>>();
            each_body(&mut unit.program, &mut |declared, body| {
                let first = !constructors.contains(&declared.span);
                declarations.push((declared.span, body.span, first));
            });
        }
        let mut changes = 0;
        for (index, (declaration, body, statement)) in declarations.into_iter().enumerate() {
            let source = program.sources.file(declaration.file);
            if source.identity().map(|identity| identity.package.as_str()) != Some("local") {
                continue;
            }
            let path = PathBuf::from(source.name());
            let mut text = source.written().to_owned();
            let inside = source.position_in_written(body.start) as usize + 1;
            let added = if statement {
                format!("\n    // é\n    inmut added_{index}: Int32 = {index};\n")
            } else {
                "\n    // é\n".to_owned()
            };
            text.insert_str(inside, &added);
            if replace_body(&mut program, &path, &text).is_some() {
                std::fs::write(&path, &text).expect("write");
                changes += 1;
            }
        }
        assert!(
            checks(&mut program),
            "the changed program has nothing wrong"
        );
        let (code, _) = generated(&program, &mut parts, &kept_code);
        let fresh_code = copy.directory.join("fresh");
        let (from_nothing, _) = generated(&program, &mut Default::default(), &fresh_code);
        assert!(code == from_nothing, "{}: the code", copy.entry.display());
        let fresh = copy.build().expect("a build from the start agrees");
        let (kept, fresh) = (lowered(&program), lowered(&fresh));
        assert!(
            kept == fresh,
            "{}:\n{}",
            copy.entry.display(),
            difference(&kept, &fresh)
        );
        Some(changes)
    }

    #[test]
    fn a_changed_program_is_the_one_a_build_from_the_start_gives() {
        std::thread::scope(|scope| {
            for name in [
                "09-clases-y-objetos.zrk",
                "12-genericos-y-contratos.zrk",
                "22-concurrencia-estructurada.zrk",
                "46-json-codecs-generados.zrk",
                "62-fastapi-service",
                "63-nestjs-modules",
            ] {
                scope.spawn(move || {
                    crate::on_compiler_stack(|| {
                        let changes = change_everything(&Copy::new(name));
                        assert!(
                            changes.is_some_and(|changes| changes > 0),
                            "{name}: {changes:?}"
                        );
                    });
                });
            }
        });
    }

    /// Numbers that follow from a seed, so a failure can be repeated.
    struct Chance(u64);

    impl Chance {
        fn below(&mut self, end: usize) -> usize {
            // splitmix64
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut mixed = self.0;
            mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((mixed ^ (mixed >> 31)) % end as u64) as usize
        }

        fn of<'a, T>(&mut self, from: &'a [T]) -> &'a T {
            &from[self.below(from.len())]
        }
    }

    /// `text` with one change that a person could make, or nearly.
    fn edited(text: &str, chance: &mut Chance) -> Option<String> {
        let source = SourceFile::new("edited.zrk", text);
        let tokens = zirk_lexer::tokenize(&source, &mut DiagnosticSink::new());
        let spans = (tokens.iter())
            .map(|token| token.span.start as usize..token.span.end as usize)
            .filter(|span| !span.is_empty() && text.get(span.clone()).is_some())
            .collect::<Vec<_>>();
        let lines = text.split_inclusive('\n').collect::<Vec<_>>();
        if spans.len() < 2 || lines.len() < 2 {
            return None;
        }
        let (at, line) = (chance.below(spans.len() - 1), chance.below(lines.len()));
        let (token, next) = (spans[at].clone(), spans[at + 1].clone());
        let like = |first: fn(char) -> bool| {
            let starts = |span: &std::ops::Range<usize>| text[span.clone()].starts_with(first);
            (spans.iter().filter(|span| starts(span)).cloned()).collect::<Vec<_>>()
        };
        let with = |range: std::ops::Range<usize>, new: &str| {
            format!("{}{new}{}", &text[..range.start], &text[range.end..])
        };
        let with_lines = |lines: Vec<&str>| lines.concat();
        let now = match chance.below(12) {
            0 | 1 => {
                let numbers = like(|first| first.is_ascii_digit());
                if numbers.is_empty() {
                    return None;
                }
                let number = chance.below(300).to_string();
                with(chance.of(&numbers).clone(), &number)
            }
            2 => with(token, ""),
            3 => {
                let twice = format!("{0} {0}", &text[token.clone()]);
                with(token, &twice)
            }
            4 => {
                let swapped = format!("{} {}", &text[next.clone()], &text[token.clone()]);
                with(token.start..next.end, &swapped)
            }
            5 | 6 => {
                let names = like(|first| first.is_alphabetic());
                if names.is_empty() {
                    return None;
                }
                let name = text[chance.of(&names).clone()].to_owned();
                with(chance.of(&names).clone(), &name)
            }
            7 => {
                let mut lines = lines;
                lines.remove(line);
                with_lines(lines)
            }
            8 | 9 => {
                let copied = *chance.of(&lines);
                let mut lines = lines;
                lines.insert(line, copied);
                with_lines(lines)
            }
            10 => {
                let mut lines = lines;
                lines.insert(line, "    // é\n\n");
                with_lines(lines)
            }
            _ => {
                let mut lines = lines;
                let other = chance.below(lines.len());
                lines.swap(line, other);
                with_lines(lines)
            }
        };
        (now != text).then_some(now)
    }

    /// Tells what was being tried when the compiler panics.
    struct Told(String);

    impl Drop for Told {
        fn drop(&mut self) {
            if std::thread::panicking() {
                println!("TRIED {}", self.0);
            }
        }
    }

    #[derive(Debug, Default)]
    struct Edits {
        /// Put in the program that was built, and right.
        right: usize,
        /// Put in the program that was built, and wrong.
        wrong: usize,
        from_the_start: usize,
    }

    /// Makes changes one after the other, as `zirk watch` receives them, and
    /// compares each program and what is told about it with a build from the
    /// start. A wrong change is undone.
    fn change_at_random(original: &Copy, seed: u64, changes: usize) -> Option<Edits> {
        let build = || {
            let mut sink = DiagnosticSink::new();
            let program =
                crate::frontend::run_frontend_to_build(&original.entry, &|_, _| {}, &mut sink);
            (program, sink)
        };
        // With an error, how many of the warnings are told depends on the step
        // that found it.
        let told = |sink: &DiagnosticSink| {
            (sink.diagnostics().iter())
                .filter(|one| !sink.has_errors() || one.severity == Severity::Error)
                .map(|one| one.render())
                .collect::<Vec<_>>()
        };
        // What is told when it is checked again has to be all there is to tell.
        let usable = |program: Option<FrontendResult>, sink: &DiagnosticSink| {
            let mut program = program?;
            let mut again = DiagnosticSink::new();
            let same = check(&mut program, &mut again) && told(&again) == told(sink);
            same.then_some(program)
        };
        let (program, sink) = build();
        let mut program = usable(program, &sink)?;
        let paths = (program.sources.files())
            .filter(|(_, file)| {
                file.identity()
                    .is_some_and(|identity| identity.package == "local")
            })
            .map(|(_, file)| PathBuf::from(file.name()))
            .filter(|path| path.is_file())
            .collect::<Vec<_>>();
        let mut parts = zirk_codegen_llvm::Parts::default();
        let kept_code = original.directory.join("kept");
        let fresh_code = original.directory.join("fresh");
        let mut chance = Chance(seed);
        let mut edits = Edits::default();
        for change in 0..changes {
            let path = chance.of(&paths);
            let before = std::fs::read_to_string(path).expect("read");
            let Some(text) = edited(&before, &mut chance) else {
                continue;
            };
            let about = || {
                let differs = (before.lines().zip(text.lines()))
                    .position(|(before, now)| before != now)
                    .unwrap_or(0);
                let shown = |text: &str| {
                    let lines = text.lines().skip(differs.saturating_sub(2)).take(6);
                    lines.collect::<Vec<_>>().join("\n")
                };
                format!(
                    "{} seed {seed} change {change}, line {}\n-- before\n{}\n-- now\n{}\n--",
                    path.display(),
                    differs + 1,
                    shown(&before),
                    shown(&text)
                )
            };
            let _told = Told(about());
            if let Some(keep) = std::env::var_os("ZIRK_KEEP") {
                // A stack overflow ends the process without a word.
                let name = format!("trying-{seed}");
                std::fs::write(Path::new(&keep).join(name), format!("{}\n{text}", _told.0))
                    .expect("write");
            }
            std::fs::write(path, &text).expect("write");
            let (fresh, fresh_sink) = build();
            if replace_body(&mut program, path, &text).is_none() {
                edits.from_the_start += 1;
                match usable(fresh, &fresh_sink) {
                    Some(fresh) => program = fresh,
                    None => std::fs::write(path, &before).expect("write"),
                }
                continue;
            }
            let mut sink = DiagnosticSink::new();
            let right = check(&mut program, &mut sink);
            // What is told of an error comes from a build from the start,
            // where the decorators can find some first.
            if !sink.has_errors() {
                assert_eq!(told(&sink), told(&fresh_sink), "{}", about());
            }
            assert_eq!(right, fresh.is_some(), "{}", about());
            let Some(fresh) = fresh else {
                edits.wrong += 1;
                std::fs::write(path, &before).expect("write");
                replace_body(&mut program, path, &before)
                    .unwrap_or_else(|| panic!("the change is undone: {}", about()));
                assert!(checks(&mut program), "{}", about());
                continue;
            };
            let (kept, now) = (lowered(&program), lowered(&fresh));
            assert!(kept == now, "{}\n{}", about(), difference(&kept, &now));
            edits.right += 1;
            if edits.right.is_multiple_of(4) {
                let (code, _) = generated(&program, &mut parts, &kept_code);
                let (whole, _) = generated(&program, &mut Default::default(), &fresh_code);
                if code != whole
                    && let Some(keep) = std::env::var_os("ZIRK_KEEP")
                {
                    copy(&kept_code, &Path::new(&keep).join("kept"));
                    copy(&fresh_code, &Path::new(&keep).join("fresh"));
                }
                assert!(code == whole, "the code: {}", about());
            }
        }
        Some(edits)
    }

    /// `ZIRK_EDITS` is how many changes each program gets, and `ZIRK_SEED` the
    /// first of their seeds. `ZIRK_PROGRAM` keeps the programs with that text
    /// in their path; it may have several, separated by commas.
    #[test]
    #[ignore = "takes minutes; run it after changing what is kept between builds"]
    fn programs_change_at_random() {
        let number = |name: &str, otherwise: u64| {
            std::env::var(name).map_or(otherwise, |value| value.parse().expect("a number"))
        };
        let (changes, seed) = (number("ZIRK_EDITS", 20) as usize, number("ZIRK_SEED", 1));
        let only = std::env::var("ZIRK_PROGRAM").unwrap_or_default();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut paths = Vec::new();
        for directory in ["../../demo", "../../demo/fixtures", "tests/corpus/valid"] {
            for entry in std::fs::read_dir(root.join(directory)).expect("read") {
                paths.push(entry.expect("read").path());
            }
        }
        paths.retain(|path| {
            (path.is_dir() || path.extension().is_some_and(|end| end == "zrk"))
                && !path.ends_with("fixtures")
        });
        paths.sort();
        let chosen = (seed..).zip(paths).filter(|(_, path)| {
            let path = path.to_string_lossy();
            only.split(',').any(|name| path.contains(name))
        });
        let next = std::sync::Mutex::new(chosen);
        let failed = std::sync::Mutex::new(Vec::new());
        let total = std::sync::Mutex::new(Edits::default());
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    loop {
                        let Some((seed, path)) = next.lock().expect("the list").next() else {
                            break;
                        };
                        println!("{} ...", path.display());
                        let result = std::panic::catch_unwind(|| {
                            crate::on_compiler_stack(|| {
                                change_at_random(&Copy::of(&path), seed, changes)
                            })
                        });
                        println!("{}: {:?}", path.display(), result.as_ref().ok());
                        match result {
                            Ok(Some(edits)) => {
                                let mut total = total.lock().expect("the total");
                                total.right += edits.right;
                                total.wrong += edits.wrong;
                                total.from_the_start += edits.from_the_start;
                            }
                            Ok(None) => {}
                            Err(_) => failed.lock().expect("the list").push(path),
                        }
                    }
                });
            }
        });
        println!("TOTAL {:?}", total.into_inner().expect("the total"));
        let failed = failed.into_inner().expect("the list");
        assert!(failed.is_empty(), "{failed:#?}");
    }

    #[test]
    #[ignore = "takes minutes; the test above has some of these programs"]
    fn every_demo_can_change() {
        let demos = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo");
        let mut paths = Vec::new();
        for directory in [demos.join("fixtures"), demos] {
            for entry in std::fs::read_dir(directory).expect("read") {
                paths.push(entry.expect("read").path());
            }
        }
        paths.retain(|path| path.is_dir() || path.extension().is_some_and(|end| end == "zrk"));
        paths.sort();
        let next = std::sync::Mutex::new(paths.into_iter());
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    loop {
                        let Some(path) = next.lock().expect("the list").next() else {
                            break;
                        };
                        if !path.ends_with("fixtures") {
                            crate::on_compiler_stack(|| {
                                println!(
                                    "{}: {:?}",
                                    path.display(),
                                    change_everything(&Copy::of(&path))
                                );
                            });
                        }
                    }
                });
            }
        });
    }

    const PROGRAM: &str = "import { stdout } from std.io;\n\
        const fn twice(value: Int32): Int32 { return value * 2; }\n\
        fn inferred(): Int32 { return 1; }\n\
        fn shown() { return 1; }\n\
        class Counter {\n\
            private mut count: Int32 = 0;\n\
            next(): Int32 { this.count += 1; return this.count; }\n\
        }\n\
        fn main(): Void { stdout.println(\"{Counter().next()} {inferred()} {shown()}\"); }\n\
        main();\n";

    #[test]
    fn only_a_change_inside_a_function_is_put_in_the_program() {
        crate::on_compiler_stack(|| {
            let copy = Copy::written("refused", PROGRAM);
            let mut program = copy.build().expect("the program");
            let mut change = |old: &str, new: &str| {
                assert_eq!(PROGRAM.matches(old).count(), 1, "{old}");
                replace_body(&mut program, &copy.entry, &PROGRAM.replace(old, new)).is_some()
            };
            for (old, new) in [
                ("inferred(): Int32 {", "inferred(): Int64 {"),
                ("count: Int32 = 0", "count: Int32 = 1"),
                ("main();\n", "main();\nmain();\n"),
                ("class Counter", "class Meter"),
                // What it returns is its type.
                ("shown() { return 1;", "shown() { return \"1\";"),
                // The compiler may run it.
                ("value * 2", "value * 3"),
                // The body ends before, or later.
                (
                    "Int32 { return 1; }",
                    "Int32 { return 1; } fn other(): Void { }",
                ),
                ("Int32 { return 1; }", "Int32 { return 1; // }"),
                ("Int32 { return 1; }", "Int32 { return \"; }"),
                ("this.count += 1;", "this.count += ;"),
                ("import { stdout }", "import { stderr, stdout }"),
                // The loader adds a library for this.
                ("this.count += 1;", "[1].map((x: Int32): Int32 => x);"),
            ] {
                assert!(!change(old, new), "{new}");
            }
            assert!(change("this.count += 1;", "this.count += 2;"));
            assert!(checks(&mut program), "the changed program");
        });
    }

    #[test]
    fn a_mistake_is_told_and_then_corrected() {
        crate::on_compiler_stack(|| {
            let copy = Copy::written("mistake", PROGRAM);
            let mut program = copy.build().expect("the program");
            let wrong = PROGRAM.replace("this.count += 1;", "\n\nthis.count += \"é\";");
            replace_body(&mut program, &copy.entry, &wrong).expect("a change inside");
            assert!(!checks(&mut program));
            let right = PROGRAM.replace("this.count += 1;", "\n\nthis.count += 3;");
            replace_body(&mut program, &copy.entry, &right).expect("a change inside");
            assert!(checks(&mut program), "the corrected program");
            let mut parts = Default::default();
            let code = copy.directory.join("code");
            let (before, _) = generated(&program, &mut parts, &code);
            assert_eq!(generated(&program, &mut parts, &code), (before, 0));
            let other = right.replace("+= 3;", "+= 4;");
            replace_body(&mut program, &copy.entry, &other).expect("a change inside");
            assert!(checks(&mut program), "the changed program");
            assert_eq!(generated(&program, &mut parts, &code).1, 1);
            replace_body(&mut program, &copy.entry, &right).expect("a change inside");
            assert!(checks(&mut program), "the corrected program");
            std::fs::write(&copy.entry, &right).expect("write");
            let fresh = copy.build().expect("a build from the start");
            assert_eq!(lowered(&program), lowered(&fresh));
        });
    }

    #[test]
    fn a_body_that_gives_fields_by_name_can_change() {
        crate::on_compiler_stack(|| {
            let without = format!("class Point {{ x: Int32 = 0; y: Int32 = 0; }}\n{PROGRAM}");
            let named = without.replace("this.count += 1;", "this.count += Point(x: 2).x;");
            let other = without.replace("this.count += 1;", "\nthis.count += Point(y: 2, x: 3).x;");
            let copy = Copy::written("by_name", &without);
            let mut program = copy.build().expect("the program");
            assert!(
                replace_body(&mut program, &copy.entry, &named).is_none(),
                "the class has no constructor by name"
            );
            std::fs::write(&copy.entry, &named).expect("write");
            let mut program = copy.build().expect("the program");
            replace_body(&mut program, &copy.entry, &other).expect("a change inside");
            assert!(checks(&mut program), "the changed program");
            std::fs::write(&copy.entry, &other).expect("write");
            let fresh = copy.build().expect("a build from the start");
            assert_eq!(lowered(&program), lowered(&fresh));
        });
    }

    #[test]
    fn a_body_with_rules_in_its_parameters_keeps_them() {
        const RULED: &str = "import { stdout } from std.io;
import { ValidationError } from std.data;
import { Max, Min } from std.data::validate;
fn plain(value: Int32): Int32 { return value; }
class Item {
    construct() { }
    twice(@Min(1) @Max(10) value: Int32, @Min(0) other: Int32): Int32 { return value * 2; }
    nothing(@Min(1) value: Int32): Void { }
}
fn main(): Void {
    try {
        stdout.println(Item().twice(4, 1) + plain(1));
        Item().nothing(1);
        stdout.println(Item().twice(11, 1));
    } catch ValidationError(error) { stdout.println(error.issues().length); }
}
main();
";
        crate::on_compiler_stack(|| {
            let copy = Copy::written("ruled-parameters", RULED);
            let mut program = copy.build().expect("the program");
            for body in [
                "return value * 3 + other;",
                "inmut more = (one: Int32): Int32 => one + value; return more(other);",
                "return 1;",
                "if value > 3 { return 2; } return plain(value);",
            ] {
                let now = RULED.replace("return value * 2;", body);
                replace_body(&mut program, &copy.entry, &now).expect(body);
                assert!(checks(&mut program), "{body}");
                std::fs::write(&copy.entry, &now).expect("write");
                let fresh = copy.build().expect("a build from the start");
                assert_eq!(lowered(&program), lowered(&fresh), "{body}");
            }
            let now = std::fs::read_to_string(&copy.entry).expect("read");
            let now = now.replace("Void { }", "Void { stdout.println(1); }");
            assert!(replace_body(&mut program, &copy.entry, &now).is_none());
        });
    }

    #[test]
    fn a_body_that_does_not_write_a_field_with_a_rule_can_change() {
        const RULED: &str = "import { stdout } from std.io;
import { ValidationError } from std.data;
import { Max } from std.data::validate;
class Item {
    @Max(10)
    public mut count: Int32;
    public mut other: Int32 = 0;
    construct(count: Int32) { this.count = count; }
    add(): Void { this.count += 1; }
    shown(): Int32 { return this.other; }
}
fn main(): Void {
    try {
        mut item = Item(1);
        item.other = 2;
        stdout.println(item.shown());
    } catch ValidationError(error) { stdout.println(error.issues().length); }
}
main();
";
        crate::on_compiler_stack(|| {
            let copy = Copy::written("ruled", RULED);
            let mut program = copy.build().expect("the program");
            for writes in [
                "this.count = 99; return 1;",
                "this.count += 1; return 1;",
                "this.count++; return 1;",
                "++this.count; return 1;",
                "(this.count) = 3; return 1;",
                "this.count, this.other = 99, 1; return 1;",
                "this.other, this.count = 1, 99; return 1;",
                "inmut set = (): Void => { this.count = 99; }; set(); return 1;",
                "stdout.println(\"{this.count++}\"); return 1;",
            ] {
                let now = RULED.replace("return this.other;", writes);
                assert!(
                    replace_body(&mut program, &copy.entry, &now).is_none(),
                    "{writes}"
                );
            }
            let now = RULED.replace("this.count += 1;", "this.other += 1;");
            assert!(
                replace_body(&mut program, &copy.entry, &now).is_none(),
                "it has the check of the rule"
            );
            for reads in [
                "return this.count + 1;",
                "if this.count <= 3 { return 1; } return this.count == 4 ? 2 : 3;",
                "this.other = this.count; return this.other;",
            ] {
                let now = RULED.replace("return this.other;", reads);
                replace_body(&mut program, &copy.entry, &now).expect(reads);
                assert!(checks(&mut program), "{reads}");
                std::fs::write(&copy.entry, &now).expect("write");
                let fresh = copy.build().expect("a build from the start");
                assert_eq!(lowered(&program), lowered(&fresh), "{reads}");
            }
        });
    }
}
