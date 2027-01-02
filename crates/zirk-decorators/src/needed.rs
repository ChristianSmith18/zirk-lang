//! Leaves out of a program what some of its declarations cannot reach.
//!
//! Running a decorator needs its own body and what that body uses, which is a
//! small part of the program. Checking, lowering and verifying the rest was
//! most of the time a round took.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use serde::{Serialize, Serializer, ser};
use zirk_ast::{ClassDecl, FnDecl, ModuleDecl, Program};
use zirk_diagnostics::{FileId, SourceMap, Span};

use crate::cache::KeyOf;

/// The part of `program` that `functions` use, for the `program` block whose
/// body is at `body`. It has no details of the rest of the program, so that it
/// is the same after a change somewhere else.
pub(crate) fn of_block(program: &Program, functions: Vec<FnDecl>, body: Span) -> Program {
    let mut part = declarations_for(program, Vec::new(), functions);
    let mut places = vec![body];
    places.extend(self::places(&part));
    let files = places.iter().map(|span| span.file).collect::<HashSet<_>>();
    places.sort_unstable_by_key(|span| (span.file.0, span.start));
    let kept = |span: Span| {
        let after = places
            .partition_point(|place| (place.file.0, place.start) <= (span.file.0, span.start));
        // A function inside of another starts later and can end before.
        (places[..after].iter().rev())
            .take_while(|place| place.file == span.file)
            .any(|place| span.end <= place.end)
    };
    part.json_requests = copy_if(&program.json_requests, |name| kept(name.span));
    part.named_calls = copy_if(&program.named_calls, |name| kept(name.span));
    part.data_options = copy_if(&program.data_options, |option| kept(option.target));
    part.imports = copy_if(&program.imports, |item| files.contains(&item.span.file));
    part.uses = copy_if(&program.uses, |item| files.contains(&item.span.file));
    // A module that a kept import names says what that import brings.
    let imported = (part.imports.iter())
        .flat_map(|import| {
            let names = import.names.iter().map(|name| name.name.name.as_str());
            names.chain(import.source.path().rsplit("::").next())
        })
        .collect::<HashSet<_>>();
    part.modules = copy_if(&program.modules, |item| {
        files.contains(&item.span.file) || imported.contains(item.name.name.as_str())
    });
    for module in &mut part.modules {
        crate::erase_program_decorators(&mut module.body);
    }
    part.span = body;
    part
}

fn copy_if<T: Clone>(values: &[T], is_kept: impl Fn(&T) -> bool) -> Vec<T> {
    (values.iter())
        .filter(|value| is_kept(value))
        .cloned()
        .collect()
}

/// Where each declaration of `part` is.
pub(crate) fn places(part: &Program) -> impl Iterator<Item = Span> + '_ {
    (part.enums.iter().map(|item| item.span))
        .chain(part.classes.iter().map(|item| item.span))
        .chain(part.contracts.iter().map(|item| item.span))
        .chain(part.functions.iter().map(|item| item.span))
        .chain(part.type_aliases.iter().map(|item| item.span))
}

/// Takes out of `program` those of the declarations at `places` that nothing
/// else in it names.
///
/// For what a package only has to write code with `program` blocks: once they
/// ran, the program does not use it, and it was checked with them.
pub fn leave_out_unused(program: &mut Program, places: &[Span]) {
    let place = |span: Span| (span.file, span.start, span.end);
    let places = (places.iter().map(|span| place(*span))).collect::<HashSet<_>>();
    if places.is_empty() {
        return;
    }
    let mut words = Words::default();
    macro_rules! read {
        ($($declarations:ident),*) => {$(
            for item in &program.$declarations {
                if !places.contains(&place(item.span)) {
                    collect_words(item, &mut words);
                }
            }
        )*};
    }
    read!(enums, classes, contracts, functions, type_aliases);
    collect_words(&program.body, &mut words);
    collect_words(&program.uses, &mut words);
    let kept = reachable(program, words);
    let (mut left_out, mut left) = (HashSet::new(), HashSet::new());
    macro_rules! leave_out {
        ($($declarations:ident => $declaration:expr),*) => {$(
            let mut index = 0;
            program.$declarations.retain(|item| {
                let stays = !places.contains(&place(item.span))
                    || kept.contains(&$declaration(index));
                index += 1;
                let names = if stays { &mut left } else { &mut left_out };
                names.insert(item.name.name.clone());
                stays
            });
        )*};
    }
    leave_out!(
        enums => Declaration::Enum,
        classes => Declaration::Class,
        contracts => Declaration::Contract,
        functions => Declaration::Function,
        type_aliases => Declaration::Alias
    );
    for import in &mut program.imports {
        (import.names)
            .retain(|name| left.contains(&name.name.name) || !left_out.contains(&name.name.name));
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Declaration {
    Class(usize),
    Contract(usize),
    Enum(usize),
    Alias(usize),
    Function(usize),
}

/// The part of `program` that `classes` and `functions` name, which it does not
/// have, directly or through what they name. They are in the part too.
///
/// Every word of a declaration counts as a use, so this keeps too much rather
/// than too little. What it returns can still lack something the compiler
/// looks up by itself: the caller checks it, and falls back to the whole
/// program when that reports an error.
pub(crate) fn reachable_from(
    program: &Program,
    classes: Vec<ClassDecl>,
    functions: Vec<FnDecl>,
) -> Program {
    let mut part = declarations_for(program, classes, functions);
    part.imports.clone_from(&program.imports);
    part.modules.clone_from(&program.modules);
    part.uses.clone_from(&program.uses);
    part.json_requests.clone_from(&program.json_requests);
    part.named_calls.clone_from(&program.named_calls);
    part.data_options.clone_from(&program.data_options);
    part.body.clone_from(&program.body);
    for module in &mut part.modules {
        crate::erase_program_decorators(&mut module.body);
    }
    part.body.iter_mut().for_each(crate::erase_statement);
    part
}

fn empty(program: &Program) -> Program {
    Program {
        package: program.package.clone(),
        imports: Vec::new(),
        modules: Vec::new(),
        module_reexports: Vec::new(),
        uses: Vec::new(),
        enums: Vec::new(),
        classes: Vec::new(),
        contracts: Vec::new(),
        functions: Vec::new(),
        decorator_declarations: Vec::new(),
        decorator_syntax_spans: Vec::new(),
        json_requests: Vec::new(),
        named_calls: Vec::new(),
        data_options: Vec::new(),
        type_aliases: Vec::new(),
        externs: Vec::new(),
        body: Vec::new(),
        span: program.span,
    }
}

/// Only what is declared in that part, without its decorators. Copying the
/// whole program first took longer than everything else here.
fn declarations_for(
    program: &Program,
    mut classes: Vec<ClassDecl>,
    mut functions: Vec<FnDecl>,
) -> Program {
    let mut words = Words::default();
    collect_words(&classes, &mut words);
    collect_words(&functions, &mut words);
    let mut kept = BTreeMap::new();
    Names::new(program).each_reachable(words, |declaration, words| {
        // One of each kind, as a program that only has it.
        let mut alone = empty(program);
        macro_rules! copy {
            ($declarations:ident, $index:expr) => {{
                let copy = program.$declarations[$index].clone();
                alone.$declarations.push(copy);
                crate::erase_program_decorators(&mut alone);
                collect_words(&alone.$declarations, words);
            }};
        }
        match declaration {
            Declaration::Class(index) => copy!(classes, index),
            Declaration::Contract(index) => copy!(contracts, index),
            Declaration::Enum(index) => copy!(enums, index),
            Declaration::Alias(index) => copy!(type_aliases, index),
            Declaration::Function(index) => copy!(functions, index),
        }
        kept.insert(declaration, alone);
    });
    let mut part = Program {
        module_reexports: program.module_reexports.clone(),
        externs: program.externs.clone(),
        ..empty(program)
    };
    for (_, mut alone) in kept {
        part.enums.append(&mut alone.enums);
        part.classes.append(&mut alone.classes);
        part.contracts.append(&mut alone.contracts);
        part.functions.append(&mut alone.functions);
        part.type_aliases.append(&mut alone.type_aliases);
    }
    part.classes.append(&mut classes);
    part.functions.append(&mut functions);
    part
}

/// Where the functions and classes are that a decorator applied in `program`
/// can use.
pub(crate) fn used_by_decorators(program: &Program) -> Vec<Span> {
    used_by(program, &program.decorator_declarations)
}

/// The same, without what only a `program` block uses. What one of those runs
/// is checked with the block itself.
pub(crate) fn used_by_applications(program: &Program) -> Vec<Span> {
    let mut declarations = program.decorator_declarations.clone();
    for declaration in &mut declarations {
        declaration.program = None;
    }
    used_by(program, &declarations)
}

fn used_by(program: &Program, declarations: &[zirk_ast::DecoratorDecl]) -> Vec<Span> {
    let mut words = Words::default();
    collect_words(declarations, &mut words);
    let kept = reachable(program, words);
    kept.iter()
        .filter_map(|declaration| match declaration {
            Declaration::Class(index) => Some(program.classes[*index].span),
            Declaration::Function(index) => Some(program.functions[*index].span),
            _ => None,
        })
        .collect()
}

const PIPELINE: &str = "__zirk_";
/// The function whose presence tells the compiler that the library is there.
const PIPELINE_MAP: &str = "__zirk_iter_map";

/// What a program writes to use a function of the collection library, which
/// the compiler finds as `__zirk_<collection>_<method>`, and for some with the
/// collection of the argument after it.
fn methods_of_pipeline(function: &str) -> Vec<&str> {
    let Some(name) = function.strip_prefix(PIPELINE) else {
        return Vec::new();
    };
    if name.contains("iterable") {
        return vec!["Iterable", "Iterator"];
    }
    let mut methods = Vec::new();
    for (at, _) in name.match_indices('_') {
        let method = &name[at + 1..];
        methods.push(method);
        for collection in ["_list", "_array", "_range"] {
            methods.extend(method.strip_suffix(collection));
        }
    }
    methods
}

/// The declarations that `words` name, directly or through what they name.
fn reachable(program: &Program, words: Words) -> HashSet<Declaration> {
    Names::new(program).reachable(words)
}

/// What each name of a program can be.
struct Names<'a> {
    program: &'a Program,
    declared: HashMap<&'a str, Vec<Declaration>>,
    original_names: HashMap<&'a str, Vec<&'a str>>,
    /// The file of the collection library, when the program has it.
    pipeline: Option<FileId>,
}

impl<'a> Names<'a> {
    fn new(program: &'a Program) -> Self {
        let mut declared = HashMap::<&str, Vec<Declaration>>::new();
        let mut declare = |name, declaration| {
            declared.entry(name).or_default().push(declaration);
        };
        for (index, class) in program.classes.iter().enumerate() {
            declare(class.name.name.as_str(), Declaration::Class(index));
        }
        for (index, contract) in program.contracts.iter().enumerate() {
            declare(contract.name.name.as_str(), Declaration::Contract(index));
        }
        for (index, declaration) in program.enums.iter().enumerate() {
            declare(declaration.name.name.as_str(), Declaration::Enum(index));
        }
        for (index, alias) in program.type_aliases.iter().enumerate() {
            declare(alias.name.name.as_str(), Declaration::Alias(index));
        }
        for (index, function) in program.functions.iter().enumerate() {
            declare(function.name.name.as_str(), Declaration::Function(index));
            for method in methods_of_pipeline(&function.name.name) {
                declare(method, Declaration::Function(index));
            }
        }
        let mut original_names = HashMap::<&str, Vec<&str>>::new();
        for name in program.imports.iter().flat_map(|import| &import.names) {
            if let Some(alias) = &name.alias {
                original_names
                    .entry(alias.name.as_str())
                    .or_default()
                    .push(&name.name.name);
            }
        }

        let pipeline = (program.functions.iter())
            .find(|function| function.name.name == PIPELINE_MAP)
            .map(|function| function.span.file);
        Self {
            program,
            declared,
            original_names,
            pipeline,
        }
    }

    fn file_of(&self, declaration: Declaration) -> FileId {
        let program = self.program;
        match declaration {
            Declaration::Class(index) => program.classes[index].span,
            Declaration::Contract(index) => program.contracts[index].span,
            Declaration::Enum(index) => program.enums[index].span,
            Declaration::Alias(index) => program.type_aliases[index].span,
            Declaration::Function(index) => program.functions[index].span,
        }
        .file
    }

    /// Whether the collection library declares `word`. It uses nothing else.
    fn is_of_pipeline(&self, word: &str) -> bool {
        (self.declared.get(word).into_iter().flatten())
            .any(|declaration| Some(self.file_of(*declaration)) == self.pipeline)
    }

    fn reachable(&self, words: Words) -> HashSet<Declaration> {
        let program = self.program;
        self.each_reachable(words, |declaration, words| match declaration {
            Declaration::Class(index) => collect_words(&program.classes[index], words),
            Declaration::Contract(index) => collect_words(&program.contracts[index], words),
            Declaration::Enum(index) => collect_words(&program.enums[index], words),
            Declaration::Alias(index) => collect_words(&program.type_aliases[index], words),
            Declaration::Function(index) => collect_words(&program.functions[index], words),
        })
    }

    /// Calls `visit` once with each declaration that `words` reach, to add the
    /// words that it has.
    fn each_reachable(
        &self,
        mut words: Words,
        mut visit: impl FnMut(Declaration, &mut Words),
    ) -> HashSet<Declaration> {
        // Module bodies are not checked: only the names they share are read.
        collect_words(&self.program.externs, &mut words);
        let mut kept = HashSet::new();
        while let Some(word) = words.waiting.pop() {
            for original in self.original_names.get(word.as_str()).into_iter().flatten() {
                words.add(original);
            }
            for &declaration in self.declared.get(word.as_str()).into_iter().flatten() {
                if kept.insert(declaration) {
                    if let Declaration::Function(index) = declaration
                        && (self.program.functions[index].name.name).starts_with(PIPELINE)
                    {
                        // The compiler looks for it to know that the pipeline
                        // is there.
                        words.add(PIPELINE_MAP);
                    }
                    if Some(self.file_of(declaration)) == self.pipeline {
                        // What it calls `Item` is not the class of a program.
                        let mut own = Words::default();
                        visit(declaration, &mut own);
                        (own.waiting.iter())
                            .filter(|word| self.is_of_pipeline(word))
                            .for_each(|word| words.add(word));
                    } else {
                        visit(declaration, &mut words);
                    }
                }
            }
        }
        kept
    }
}

/// Tells whether what a decorator does is the same as another time, without
/// preparing it.
pub(crate) struct Dependencies<'a> {
    names: Names<'a>,
    /// What says what every name means, the same for the whole program.
    scope: String,
    /// The digest of each declaration, and that of all those that some names
    /// reach. Most decorators are applied many times with the same ones.
    declarations: HashMap<Declaration, String>,
    reached: HashMap<Vec<String>, String>,
}

impl<'a> Dependencies<'a> {
    /// `None` when something cannot be written down.
    pub(crate) fn new(
        sources: &SourceMap,
        program: &'a Program,
        globals: &[zirk_sema::ProjectGlobalSpec],
    ) -> Option<Self> {
        let mut scope = KeyOf::default();
        scope.add(&env!("CARGO_PKG_VERSION"))?;
        for (_, file) in sources.files() {
            scope.add(&(file.name(), file.authority()))?;
        }
        scope.add(&format!("{globals:?}"))?;
        scope.add(&(&program.imports, &program.uses, &program.externs))?;
        scope.add(&program.module_reexports)?;
        for module in &program.modules {
            add_outline(&mut scope, module)?;
        }
        Some(Self {
            names: Names::new(program),
            scope: scope.finish(),
            declarations: HashMap::new(),
            reached: HashMap::new(),
        })
    }

    /// The key of what `own` does, which are declarations that the program
    /// does not have, with `input`.
    pub(crate) fn key_of(&mut self, own: &impl serde::Serialize, input: &str) -> Option<String> {
        let mut words = Words::default();
        collect_words(own, &mut words);
        let mut known = words.waiting;
        known.retain(|word| {
            self.names.declared.contains_key(word.as_str())
                || self.names.original_names.contains_key(word.as_str())
        });
        known.sort_unstable();
        let reached = match self.reached.get(&known) {
            Some(reached) => reached.clone(),
            None => {
                let reached = self.digest_of(&known)?;
                self.reached.insert(known, reached.clone());
                reached
            }
        };
        let mut key = KeyOf::default();
        key.add(&(&self.scope, reached, own, input))?;
        Some(key.finish())
    }

    fn digest_of(&mut self, names: &[String]) -> Option<String> {
        let mut words = Words::default();
        names.iter().for_each(|name| words.add(name));
        let mut digests = Vec::new();
        for declaration in self.names.reachable(words) {
            if !self.declarations.contains_key(&declaration) {
                let digest = self.digest(declaration)?;
                self.declarations.insert(declaration, digest);
            }
            digests.push(self.declarations[&declaration].clone());
        }
        digests.sort_unstable();
        let mut key = KeyOf::default();
        key.add(&digests)?;
        Some(key.finish())
    }

    fn digest(&self, declaration: Declaration) -> Option<String> {
        let program = self.names.program;
        let mut key = KeyOf::default();
        let place = match declaration {
            Declaration::Class(index) => {
                key.add(&program.classes[index])?;
                program.classes[index].span
            }
            Declaration::Contract(index) => {
                key.add(&program.contracts[index])?;
                program.contracts[index].span
            }
            Declaration::Enum(index) => {
                key.add(&program.enums[index])?;
                program.enums[index].span
            }
            Declaration::Alias(index) => {
                key.add(&program.type_aliases[index])?;
                program.type_aliases[index].span
            }
            Declaration::Function(index) => {
                key.add(&program.functions[index])?;
                program.functions[index].span
            }
        };
        let inside = |span: Span| {
            span.file == place.file && span.start >= place.start && span.end <= place.end
        };
        let asked = (program.json_requests.iter()).chain(&program.named_calls);
        key.add(&asked.filter(|name| inside(name.span)).collect::<Vec<_>>())?;
        let options = program.data_options.iter();
        key.add(
            &options
                .filter(|option| inside(option.target))
                .collect::<Vec<_>>(),
        )?;
        Some(key.finish())
    }
}

/// Adds what a module shares: its names, and not what is in them.
fn add_outline(key: &mut KeyOf, module: &ModuleDecl) -> Option<()> {
    let body = &module.body;
    key.add(&(&module.name.name, module.shared, body.span.file))?;
    key.add(&(&body.imports, &body.uses, &body.module_reexports))?;
    macro_rules! names {
        ($($declarations:ident),*) => {$(
            key.add(&(body.$declarations.iter())
                .map(|item| (&item.name.name, item.shared))
                .collect::<Vec<_>>())?;
        )*};
    }
    names!(
        enums,
        classes,
        contracts,
        functions,
        type_aliases,
        decorator_declarations
    );
    (body.modules.iter()).try_for_each(|module| add_outline(key, module))
}

/// Words that are each looked at once. Most of those of a program are repeated,
/// so the ones that are known are not copied.
#[derive(Default)]
struct Words {
    known: HashSet<String>,
    waiting: Vec<String>,
}

impl Words {
    fn add(&mut self, word: &str) {
        if !self.known.contains(word) {
            self.known.insert(word.to_owned());
            self.waiting.push(word.to_owned());
        }
    }
}

/// Adds every text written in a declaration: its names, and also its literals,
/// which do no harm. A qualified name counts for each of its parts too.
fn collect_words(declaration: &(impl serde::Serialize + ?Sized), words: &mut Words) {
    declaration
        .serialize(WordReader(words))
        .expect("the syntax tree can be read");
}

/// Reads the texts of a value, and nothing else of it. The names of the fields
/// and of the variants of the syntax tree are not words.
struct WordReader<'a>(&'a mut Words);

impl WordReader<'_> {
    fn read<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), fmt::Error> {
        value.serialize(WordReader(self.0))
    }
}

macro_rules! no_words {
    ($($method:ident: $ty:ty),*) => {$(
        fn $method(self, _: $ty) -> Result<(), fmt::Error> {
            Ok(())
        }
    )*};
}

impl<'a> Serializer for WordReader<'a> {
    type Ok = ();
    type Error = fmt::Error;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    no_words!(
        serialize_bool: bool, serialize_char: char, serialize_bytes: &[u8],
        serialize_i8: i8, serialize_i16: i16, serialize_i32: i32, serialize_i64: i64,
        serialize_u8: u8, serialize_u16: u16, serialize_u32: u32, serialize_u64: u64,
        serialize_i128: i128, serialize_u128: u128, serialize_f32: f32, serialize_f64: f64,
        serialize_unit_struct: &'static str
    );

    fn serialize_str(self, text: &str) -> Result<(), fmt::Error> {
        if text.contains([':', '.']) {
            let parts = text.split([':', '.']);
            (parts.filter(|part| !part.is_empty())).for_each(|part| self.0.add(part));
        }
        self.0.add(text);
        Ok(())
    }

    fn serialize_none(self) -> Result<(), fmt::Error> {
        Ok(())
    }

    fn serialize_unit(self) -> Result<(), fmt::Error> {
        Ok(())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), fmt::Error> {
        value.serialize(self)
    }

    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<(), fmt::Error> {
        Ok(())
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<(), fmt::Error> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        value: &T,
    ) -> Result<(), fmt::Error> {
        value.serialize(self)
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Self, fmt::Error> {
        Ok(self)
    }

    fn serialize_tuple(self, _: usize) -> Result<Self, fmt::Error> {
        Ok(self)
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self, fmt::Error> {
        Ok(self)
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, fmt::Error> {
        Ok(self)
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Self, fmt::Error> {
        Ok(self)
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self, fmt::Error> {
        Ok(self)
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self, fmt::Error> {
        Ok(self)
    }
}

macro_rules! read_parts {
    ($($part:ident::$method:ident($($name:ty)?)),* $(,)?) => {$(
        impl ser::$part for WordReader<'_> {
            type Ok = ();
            type Error = fmt::Error;

            fn $method<T: Serialize + ?Sized>(
                &mut self,
                $(_: $name,)?
                value: &T,
            ) -> Result<(), fmt::Error> {
                self.read(value)
            }

            fn end(self) -> Result<(), fmt::Error> {
                Ok(())
            }
        }
    )*};
}

read_parts!(
    SerializeSeq::serialize_element(),
    SerializeTuple::serialize_element(),
    SerializeTupleStruct::serialize_field(),
    SerializeTupleVariant::serialize_field(),
    SerializeStruct::serialize_field(&'static str),
    SerializeStructVariant::serialize_field(&'static str),
);

impl ser::SerializeMap for WordReader<'_> {
    type Ok = ();
    type Error = fmt::Error;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, _: &T) -> Result<(), fmt::Error> {
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), fmt::Error> {
        self.read(value)
    }

    fn end(self) -> Result<(), fmt::Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use zirk_ast::Ident;
    use zirk_diagnostics::{DiagnosticSink, SourceFile, SourceMap};

    use super::*;

    #[test]
    fn what_only_wrote_code_is_left_out() {
        let source = "import { Writer, Both } from \"./other\";\n\
                      class Name { }\n\
                      class Writer { name(): Name { return Name(); } }\n\
                      class Both { }\n\
                      class Written { both(): Both { return Both(); } }\n";
        let mut sources = SourceMap::new();
        let file = sources.add(SourceFile::new("program.zrk", source));
        let mut sink = DiagnosticSink::new();
        let tokens = zirk_lexer::tokenize(sources.file(file), &mut sink);
        let mut program = zirk_parser::parse(sources.file(file), &tokens, &mut sink);
        assert!(!sink.has_errors(), "{:?}", sink.diagnostics());
        let used = (program.classes.iter())
            .filter(|class| class.name.name != "Written")
            .map(|class| class.span)
            .collect::<Vec<_>>();

        leave_out_unused(&mut program, &used);

        let names = |names: Vec<&Ident>| -> Vec<String> {
            names.into_iter().map(|name| name.name.clone()).collect()
        };
        let classes = names(program.classes.iter().map(|class| &class.name).collect());
        assert_eq!(classes, ["Both", "Written"]);
        let imported = program.imports.iter().flat_map(|import| &import.names);
        assert_eq!(names(imported.map(|name| &name.name).collect()), ["Both"]);
    }
}
