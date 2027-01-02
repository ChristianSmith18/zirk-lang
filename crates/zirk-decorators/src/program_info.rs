//! What `std.decorators` says about the declarations of a program.
//!
//! Every function here gives the fields of a class of that package, in the
//! order in which it declares them.

use std::collections::{HashMap, HashSet};

use zirk_ast::*;
use zirk_diagnostics::{FileId, Places, SourceMap, Span};
use zirk_interpreter::{CompileTimeInput, Value};

use crate::{PARAMETER_RULES, decorator_target_name, parameter_rules_name, type_ref_display};

/// What a `Code` is when its first field is not a file.
pub(crate) mod code_kind {
    pub const TEXT: i128 = -1;
    pub const LITERAL: i128 = -2;
    pub const TOGETHER: i128 = -3;
    pub const WITH_COMMAS: i128 = -4;
    pub const NAME: i128 = -5;
    /// Added to the file of a default value, whose texts are the value and its
    /// type. Who declared it chose what it does, so that file also answers for
    /// it, and not the decorator.
    pub const DEFAULT: i128 = 1 << 30;
    /// Added to the file whose names a reference of the compiler uses, such as
    /// the one of a class. No program chose its text, so the decorator that
    /// uses it answers for what it does.
    pub const REFERENCE: i128 = 1 << 29;
}

pub(crate) fn text(value: impl Into<String>) -> CompileTimeInput {
    CompileTimeInput::String(value.into())
}

fn boolean(value: bool) -> CompileTimeInput {
    CompileTimeInput::Value(Value::Boolean(value))
}

fn int32(value: i128) -> CompileTimeInput {
    CompileTimeInput::Value(
        Value::integer(value, zirk_ir::IntWidth::I32).expect("positions and files fit in Int32"),
    )
}

fn null() -> CompileTimeInput {
    CompileTimeInput::Value(Value::Nullable(None))
}

fn code(kind: i128, written: String) -> CompileTimeInput {
    code_with(kind, [written])
}

fn code_with<const N: usize>(kind: i128, written: [String; N]) -> CompileTimeInput {
    let texts = written.iter().map(|written| text(as_written(written)));
    CompileTimeInput::Record(vec![
        int32(kind),
        CompileTimeInput::Sequence(texts.collect()),
        CompileTimeInput::Sequence(Vec::new()),
    ])
}

/// A piece of the program as the text of a `Code` has it.
pub(crate) fn as_written(text: &str) -> String {
    text.replace('$', zirk_parser::WRITTEN_DOLLAR)
}

/// The default value of a parameter, from its `=` to the end of the parameter:
/// the span of a value leaves out the parentheses around it.
pub(crate) fn default_text<'a>(sources: &'a SourceMap, parameter: &Param, value: Span) -> &'a str {
    let whole = Span::in_file(value.file, parameter.ty.span.end, parameter.span.end);
    (sources.slice(whole).split_once('='))
        .map_or_else(|| sources.slice(value), |(_, text)| text.trim())
}

/// What names a declaration, with the names that `file` has.
fn code_of(file: FileId, written: String) -> CompileTimeInput {
    code(code_kind::REFERENCE + i128::from(file.0), written)
}

fn nothing() -> CompileTimeInput {
    code(code_kind::TOGETHER, String::new())
}

/// The types that `A | B` names, one by one.
fn alternatives(ty: &TypeRef) -> Vec<TypeRef> {
    let mut first = ty.clone();
    let others = std::mem::take(&mut first.union_with);
    std::iter::once(first).chain(others).collect()
}

#[derive(Clone, Copy)]
enum Member<'a> {
    Field(Field<'a>),
    Method(&'a MethodDecl),
    Constructor(&'a ConstructDecl),
}

/// A field, which a class can also declare in its constructor.
#[derive(Clone, Copy)]
struct Field<'a> {
    name: &'a str,
    ty: &'a TypeRef,
    visibility: Visibility,
    mutability: Mutability,
    is_static: bool,
    has_default: bool,
    span: Span,
}

#[derive(Clone, Copy)]
enum Callable<'a> {
    Function(&'a FnDecl),
    Method(&'a ClassDecl, &'a MethodDecl),
    Constructor(&'a ClassDecl, &'a ConstructDecl),
    /// A method that a contract asks for or gives.
    Contract(&'a ContractDecl, &'a MethodDecl),
}

impl<'a> Callable<'a> {
    fn params(self) -> &'a [Param] {
        match self {
            Callable::Function(function) => &function.params,
            Callable::Method(_, method) | Callable::Contract(_, method) => &method.params,
            Callable::Constructor(_, constructor) => &constructor.params,
        }
    }

    fn class(self) -> Option<&'a ClassDecl> {
        match self {
            Callable::Function(_) | Callable::Contract(..) => None,
            Callable::Method(class, _) | Callable::Constructor(class, _) => Some(class),
        }
    }
}

#[derive(Clone, Copy)]
enum Place<'a> {
    Class(&'a ClassDecl),
    Field(&'a ClassDecl, Field<'a>),
    Callable(Callable<'a>),
    Parameter(Callable<'a>, usize),
}

fn fields(class: &ClassDecl) -> impl Iterator<Item = Field<'_>> {
    let written = class.fields.iter().map(|field| Field {
        name: &field.name.name,
        ty: &field.ty,
        visibility: field.visibility,
        mutability: field.mutability,
        is_static: field.is_static,
        has_default: field.default.is_some(),
        span: field.span,
    });
    let parameters = class.constructors.iter().flat_map(|item| &item.params);
    written.chain(parameters.filter_map(|parameter| {
        let promoted = parameter.promoted?;
        Some(Field {
            name: &parameter.name.name,
            ty: &parameter.ty,
            visibility: promoted.visibility,
            mutability: promoted.mutability,
            is_static: false,
            has_default: parameter.default.is_some(),
            span: parameter.span,
        })
    }))
}

/// Looks up the declarations of a program. Building it walks the program
/// once, so a round makes one for all its decorators.
pub(crate) struct ProgramInfo<'a> {
    sources: &'a SourceMap,
    program: &'a Program,
    classes: HashMap<&'a str, &'a ClassDecl>,
    contracts: HashMap<&'a str, &'a ContractDecl>,
    enums: HashMap<&'a str, &'a EnumDecl>,
    /// The same program once its decorators said what documents have.
    documents: &'a Program,
    moved: Places,
    places: HashMap<Span, Place<'a>>,
    /// The names that the imports of each file change.
    aliases: HashMap<(FileId, &'a str), &'a str>,
    /// The functions that only run the rules of the parameters of another one,
    /// with the class that has each.
    rules: HashSet<(Option<&'a str>, &'a str)>,
}

impl<'a> ProgramInfo<'a> {
    pub(crate) fn new(sources: &'a SourceMap, program: &'a Program) -> Self {
        let mut info = Self {
            sources,
            program,
            classes: HashMap::new(),
            contracts: (program.contracts.iter())
                .map(|contract| (contract.name.name.as_str(), contract))
                .collect(),
            enums: (program.enums.iter())
                .map(|item| (item.name.name.as_str(), item))
                .collect(),
            documents: program,
            moved: sources.places(),
            places: HashMap::new(),
            aliases: HashMap::new(),
            rules: HashSet::new(),
        };
        for class in &program.classes {
            info.add_class(class);
        }
        for function in &program.functions {
            info.add_callable(function.span, Callable::Function(function));
        }
        for import in &program.imports {
            for name in &import.names {
                if let Some(alias) = &name.alias {
                    info.aliases
                        .insert((name.span.file, &alias.name), &name.name.name);
                }
            }
        }
        info
    }

    pub(crate) fn with_documents(self, documents: &'a Program) -> Self {
        let of_functions = (documents.functions.iter()).map(|function| (None, &function.name));
        let of_methods = documents.classes.iter().flat_map(|class| {
            let methods = class.methods.iter();
            methods.map(|method| (Some(class.name.name.as_str()), &method.name))
        });
        let rules = (of_functions.chain(of_methods))
            .map(|(class, name)| (class, name.name.as_str()))
            .filter(|(_, name)| name.starts_with(PARAMETER_RULES))
            .collect();
        Self {
            documents,
            rules,
            ..self
        }
    }

    /// Whether some function can only run the rules of the parameters of another
    /// one, which is known once the rules are in the program.
    pub(crate) fn has_rules(&self) -> bool {
        !self.rules.is_empty()
    }

    /// What names the function that only runs the rules of the parameters of
    /// `callable`.
    fn rules(&self, callable: Callable<'a>) -> CompileTimeInput {
        if self.rules.is_empty() {
            return null();
        }
        let found = match callable {
            Callable::Function(function) => {
                let all = self.program.functions.iter();
                let all = all.map(|item| (item.name.name.as_str(), item.span));
                let name = parameter_rules_name(&function.name.name, function.span, all);
                let known = self.rules.contains(&(None, &name));
                known.then(|| code_of(function.span.file, name))
            }
            Callable::Method(class, method) => {
                let all = class.methods.iter();
                let all = all.map(|item| (item.name.name.as_str(), item.span));
                let name = parameter_rules_name(&method.name.name, method.span, all);
                let known = self.rules.contains(&(Some(&class.name.name), &name));
                known.then(|| code(code_kind::NAME, name))
            }
            Callable::Constructor(..) | Callable::Contract(..) => None,
        };
        found.unwrap_or_else(null)
    }

    fn add_class(&mut self, class: &'a ClassDecl) {
        self.classes.insert(&class.name.name, class);
        for member in members(class) {
            match member {
                Member::Field(field) => {
                    self.places.insert(field.span, Place::Field(class, field));
                }
                Member::Method(method) => {
                    self.add_callable(method.span, Callable::Method(class, method));
                }
                Member::Constructor(constructor) => {
                    self.add_callable(constructor.span, Callable::Constructor(class, constructor));
                }
            }
        }
        self.places.insert(class.span, Place::Class(class));
        for nested in &class.nested {
            self.add_class(nested);
        }
    }

    fn add_callable(&mut self, span: Span, callable: Callable<'a>) {
        for (index, parameter) in callable.params().iter().enumerate() {
            // A parameter that is also a field is a parameter here: its
            // decorators say which of the two they are for.
            self.places
                .entry(parameter.span)
                .or_insert(Place::Parameter(callable, index));
        }
        self.places.insert(span, Place::Callable(callable));
    }

    fn identity(&self, name: &str, span: Span) -> String {
        zirk_sema::class_identity(name, self.sources.file(span.file))
    }

    fn package(&self, span: Span) -> String {
        let identity = self.sources.file(span.file).identity();
        identity.map_or_else(|| "local".into(), |identity| identity.package.clone())
    }

    fn class_id(&self, class: &ClassDecl) -> String {
        self.identity(declared_name(&class.name.name), class.span)
    }

    fn callable_id(&self, callable: Callable<'_>) -> String {
        match callable {
            Callable::Function(function) => {
                let name = declared_name(&function.name.name);
                self.identity(&format!("{name}()"), function.span)
            }
            Callable::Method(class, method) => {
                format!("{}.{}()", self.class_id(class), method.name.name)
            }
            Callable::Contract(contract, method) => {
                let contract = self.contract_id(contract);
                format!("{contract}.{}()", method.name.name)
            }
            Callable::Constructor(class, constructor) => {
                let position = (class.constructors.iter())
                    .position(|item| item.span == constructor.span)
                    .unwrap_or_default();
                let class = self.class_id(class);
                match position {
                    0 => format!("{class}.construct()"),
                    other => format!("{class}.construct({other})"),
                }
            }
        }
    }

    fn field_id(&self, class: &ClassDecl, field: Field<'_>) -> String {
        format!("{}.{}", self.class_id(class), field.name)
    }

    fn parameter_id(&self, callable: Callable<'_>, name: &str) -> String {
        format!("{}:{name}", self.callable_id(callable))
    }

    /// The name in the whole program of what `name` is in the file of `span`.
    fn declared<'n>(&self, name: &'n str, span: Span) -> &'n str
    where
        'a: 'n,
    {
        (self.aliases.get(&(span.file, name)))
            .copied()
            .unwrap_or(name)
    }

    fn parent(&self, class: &ClassDecl) -> Option<&'a ClassDecl> {
        let parent = class.extends.as_ref()?;
        (self.classes.get(self.declared(&parent.name, parent.span))).copied()
    }

    /// Every contract of a class, each once.
    fn contracts_of(&self, class: &ClassDecl) -> CompileTimeInput {
        let mut pending = class
            .implements
            .iter()
            .collect::<std::collections::VecDeque<_>>();
        let mut classes = vec![class.span];
        let mut parent = self.parent(class);
        while let Some(class) = parent.filter(|class| !classes.contains(&class.span)) {
            classes.push(class.span);
            pending.extend(&class.implements);
            parent = self.parent(class);
        }
        let mut found = Vec::<(Option<&'a ContractDecl>, &TypeRef)>::new();
        while let Some(named) = pending.pop_front() {
            let contract = (self.contracts.get(self.declared(&named.name, named.span))).copied();
            let is_known = (found.iter()).any(|(known, other)| match (known, contract) {
                (Some(known), Some(contract)) => known.span == contract.span,
                (None, None) => other.name == named.name,
                _ => false,
            });
            if !is_known {
                found.push((contract, named));
                pending.extend(contract.iter().flat_map(|contract| &contract.implements));
            }
        }
        CompileTimeInput::Sequence(
            (found.iter())
                .map(|(contract, named)| {
                    // One of the language itself, such as `Resource`, has no
                    // declaration.
                    let name = contract.map_or(&*named.name, |item| declared_name(&item.name.name));
                    let methods = contract.iter().flat_map(|contract| {
                        let methods = contract.methods.iter();
                        methods.map(|method| self.callable(Callable::Contract(contract, method)))
                    });
                    CompileTimeInput::Record(vec![
                        text(contract.map_or_else(String::new, |item| self.contract_id(item))),
                        text(name),
                        text(
                            contract
                                .map_or_else(|| "std.core".into(), |item| self.package(item.span)),
                        ),
                        self.type_arguments(named),
                        CompileTimeInput::Sequence(methods.collect()),
                    ])
                })
                .collect(),
        )
    }

    /// The `id` of the class, the contract or the enum that a type names in the
    /// file where it is written.
    fn type_id(&self, ty: &TypeRef) -> String {
        if !ty.union_with.is_empty() || !ty.intersection_with.is_empty() || ty.function.is_some() {
            return String::new();
        }
        let name = self.declared(&ty.name, ty.span);
        if let Some(class) = self.classes.get(name) {
            return self.class_id(class);
        }
        if let Some(contract) = self.contracts.get(name) {
            return self.contract_id(contract);
        }
        (self.enums.get(name)).map_or_else(String::new, |item| self.enum_id(item))
    }

    fn contract_id(&self, contract: &ContractDecl) -> String {
        self.identity(declared_name(&contract.name.name), contract.span)
    }

    fn enum_id(&self, item: &EnumDecl) -> String {
        self.identity(declared_name(&item.name.name), item.span)
    }

    fn type_code(&self, ty: &TypeRef) -> CompileTimeInput {
        code_of(ty.span.file, type_ref_display(ty))
    }

    fn type_name(&self, ty: &TypeRef) -> CompileTimeInput {
        text(shown(&type_ref_display(ty)))
    }

    /// A `TypeInfo` of the library.
    fn type_info(&self, ty: &TypeRef) -> CompileTimeInput {
        CompileTimeInput::Record(vec![
            text(self.type_id(ty)),
            self.type_name(ty),
            self.type_code(ty),
            self.type_arguments(ty),
        ])
    }

    /// The types between `<` and `>`, such as the one of the items of a list.
    fn type_arguments(&self, ty: &TypeRef) -> CompileTimeInput {
        CompileTimeInput::Sequence(ty.arguments.iter().map(|ty| self.type_info(ty)).collect())
    }

    fn parameter(&self, callable: Callable<'_>, index: usize) -> CompileTimeInput {
        let parameter = &callable.params()[index];
        CompileTimeInput::Record(vec![
            text(self.parameter_id(callable, &parameter.name.name)),
            text(&parameter.name.name),
            self.type_code(&parameter.ty),
            self.type_name(&parameter.ty),
            text(self.type_id(&parameter.ty)),
            self.type_arguments(&parameter.ty),
            int32(index as i128),
            boolean(parameter.ty.nullable || parameter.optional),
            boolean(parameter.optional || parameter.default.is_some()),
            boolean(parameter.variadic),
            parameter.default.as_ref().map_or_else(null, |value| {
                let span = value.span();
                let written = [
                    default_text(self.sources, parameter, span).to_owned(),
                    type_ref_display(&parameter.ty),
                ];
                code_with(code_kind::DEFAULT + i128::from(span.file.0), written)
            }),
        ])
    }

    fn callable(&self, callable: Callable<'_>) -> CompileTimeInput {
        let (name, returns, throws, is_static, visibility, is_abstract, generic) = match callable {
            Callable::Function(function) => (
                declared_name(&function.name.name),
                function.return_type.as_ref(),
                function.throws.as_ref(),
                false,
                if function.shared {
                    Visibility::Public
                } else {
                    Visibility::Private
                },
                false,
                !function.type_params.is_empty(),
            ),
            Callable::Method(_, method) | Callable::Contract(_, method) => (
                method.name.name.as_str(),
                method.return_type.as_ref(),
                method.throws.as_ref(),
                method.is_static,
                method.visibility,
                method.is_abstract || method.body.is_none(),
                !method.type_params.is_empty(),
            ),
            Callable::Constructor(_, constructor) => (
                "construct",
                None,
                constructor.throws.as_ref(),
                false,
                constructor.visibility,
                false,
                false,
            ),
        };
        let parameters = (0..callable.params().len())
            .map(|index| self.parameter(callable, index))
            .collect();
        let void = || code(code_kind::LITERAL, "Void".into());
        let reference = match callable {
            Callable::Function(function) => code_of(function.span.file, function.name.name.clone()),
            // It is named after an object, or is the class itself.
            Callable::Method(..) | Callable::Contract(..) => code(code_kind::NAME, name.to_owned()),
            Callable::Constructor(class, _) => self.reference(class),
        };
        CompileTimeInput::Record(vec![
            text(self.callable_id(callable)),
            text(name),
            reference,
            CompileTimeInput::Sequence(parameters),
            returns.map_or_else(void, |ty| self.type_code(ty)),
            returns.map_or_else(|| text("Void"), |ty| self.type_name(ty)),
            text(returns.map_or_else(String::new, |ty| self.type_id(ty))),
            returns.map_or_else(
                || CompileTimeInput::Sequence(Vec::new()),
                |ty| self.type_arguments(ty),
            ),
            CompileTimeInput::Sequence(
                throws
                    .map(alternatives)
                    .unwrap_or_default()
                    .iter()
                    .map(|ty| self.type_info(ty))
                    .collect(),
            ),
            boolean(is_static),
            boolean(visibility != Visibility::Public),
            boolean(is_abstract),
            boolean(generic),
            self.rules(callable),
        ])
    }

    fn field(
        &self,
        class: &ClassDecl,
        field: Field<'_>,
        documents: &zirk_sema::DocumentFields,
    ) -> CompileTimeInput {
        let document = (documents.fields.iter()).find(|known| known.field == field.name);
        CompileTimeInput::Record(vec![
            text(self.field_id(class, field)),
            text(field.name),
            self.type_code(field.ty),
            self.type_name(field.ty),
            text(self.type_id(field.ty)),
            self.type_arguments(field.ty),
            boolean(field.ty.nullable),
            boolean(field.is_static),
            boolean(field.visibility != Visibility::Public),
            boolean(field.mutability == Mutability::Mutable),
            boolean(field.has_default),
            CompileTimeInput::Record(vec![
                text(document.map_or(field.name, |known| &known.name)),
                boolean(document.is_none_or(|known| known.read)),
                boolean(document.is_none_or(|known| known.written)),
            ]),
        ])
    }

    fn reference(&self, class: &ClassDecl) -> CompileTimeInput {
        code_of(class.span.file, class.name.name.clone())
    }

    fn class(&self, class: &ClassDecl) -> CompileTimeInput {
        let parent = self.parent(class);
        let documents = zirk_sema::document_fields(self.documents, class);
        let mut constructors = Vec::new();
        let mut all_fields = Vec::new();
        let mut methods = Vec::new();
        for member in members(class) {
            match member {
                Member::Field(item) => {
                    all_fields.push(self.field(class, item, &documents));
                }
                Member::Method(item) => {
                    methods.push(self.callable(Callable::Method(class, item)));
                }
                Member::Constructor(item) => {
                    constructors.push(self.callable(Callable::Constructor(class, item)));
                }
            }
        }
        CompileTimeInput::Record(vec![
            text(self.class_id(class)),
            text(declared_name(&class.name.name)),
            text(self.package(class.span)),
            self.reference(class),
            text(parent.map_or_else(String::new, |parent| self.class_id(parent))),
            self.contracts_of(class),
            CompileTimeInput::Sequence(constructors),
            CompileTimeInput::Sequence(all_fields),
            CompileTimeInput::Sequence(methods),
            boolean(class.kind == ClassKind::Abstract),
            boolean(!class.type_params.is_empty()),
            boolean(zirk_sema::is_data_class(class, &self.moved)),
            boolean(documents.is_strict),
            CompileTimeInput::Sequence(
                (documents.methods.iter())
                    .map(|(name, method)| CompileTimeInput::Record(vec![text(name), text(method)]))
                    .collect(),
            ),
        ])
    }

    /// The enums of the program and of its packages, as [`Self::classes`].
    pub(crate) fn enums(&self) -> CompileTimeInput {
        CompileTimeInput::Sequence(
            (self.program.enums.iter())
                .filter(|item| !self.package(item.span).starts_with("std."))
                .map(|item| {
                    let cases = item.variants.iter();
                    CompileTimeInput::Record(vec![
                        text(self.enum_id(item)),
                        text(declared_name(&item.name.name)),
                        text(self.package(item.span)),
                        code_of(item.span.file, item.name.name.clone()),
                        CompileTimeInput::Sequence(
                            cases.map(|case| text(&case.name.name)).collect(),
                        ),
                        boolean((item.variants.iter()).any(|case| !case.associated.is_empty())),
                    ])
                })
                .collect(),
        )
    }

    /// The classes of the program and of its packages, but not those of the
    /// standard library.
    pub(crate) fn classes(&self) -> CompileTimeInput {
        CompileTimeInput::Sequence(
            (self.program.classes.iter())
                .filter(|class| !self.package(class.span).starts_with("std."))
                .map(|class| self.class(class))
                .collect(),
        )
    }

    /// What `program.error` can name in this program, and where it is.
    pub(crate) fn declared_ids(&self) -> HashMap<String, Span> {
        let mut ids = HashMap::new();
        for (span, place) in &self.places {
            ids.insert(self.place_id(*place), *span);
            // A parameter that is also a field has the place of the field.
            if let Place::Callable(callable @ Callable::Constructor(..)) = place {
                for parameter in callable.params() {
                    ids.insert(
                        self.parameter_id(*callable, &parameter.name.name),
                        parameter.span,
                    );
                }
            }
        }
        ids
    }

    fn place_id(&self, place: Place<'_>) -> String {
        match place {
            Place::Class(class) => self.class_id(class),
            Place::Field(class, field) => self.field_id(class, field),
            Place::Callable(callable) => self.callable_id(callable),
            Place::Parameter(callable, index) => {
                self.parameter_id(callable, &callable.params()[index].name.name)
            }
        }
    }

    /// The `id` and the fields of a `Target`, or nothing when the decorator is
    /// on something that no name can reach, such as a parameter of a lambda.
    pub(crate) fn target(
        &self,
        kind: DecoratorTargetKind,
        span: Span,
    ) -> Option<(String, CompileTimeInput)> {
        let place = match (*self.places.get(&span)?, kind) {
            // A parameter that is also a field is known as a field.
            (Place::Field(class, field), DecoratorTargetKind::Parameter) => class
                .constructors
                .iter()
                .find_map(|constructor| {
                    let index = (constructor.params.iter()).position(|item| item.span == span)?;
                    Some(Place::Parameter(
                        Callable::Constructor(class, constructor),
                        index,
                    ))
                })
                .unwrap_or(Place::Field(class, field)),
            (place, _) => place,
        };
        let callable = match place {
            Place::Callable(callable) | Place::Parameter(callable, _) => Some(callable),
            Place::Class(_) | Place::Field(..) => None,
        };
        let class = match place {
            Place::Class(class) | Place::Field(class, _) => Some(class),
            _ => callable.and_then(Callable::class),
        };
        let name = match place {
            Place::Class(class) => declared_name(&class.name.name),
            Place::Field(_, field) => field.name,
            Place::Callable(Callable::Function(function)) => declared_name(&function.name.name),
            Place::Callable(Callable::Method(_, method) | Callable::Contract(_, method)) => {
                &method.name.name
            }
            Place::Callable(Callable::Constructor(..)) => "construct",
            Place::Parameter(callable, index) => &callable.params()[index].name.name,
        };
        let reference = match place {
            Place::Class(class) => self.reference(class),
            Place::Callable(Callable::Function(function)) => {
                code_of(function.span.file, function.name.name.clone())
            }
            _ => code(code_kind::NAME, name.to_owned()),
        };
        let id = self.place_id(place);
        let fields = CompileTimeInput::Record(vec![
            text(&id),
            text(decorator_target_name(kind)),
            text(name),
            text(self.package(span)),
            text(class.map_or_else(String::new, |class| self.class_id(class))),
            class.map_or_else(nothing, |class| self.reference(class)),
            text(callable.map_or_else(String::new, |callable| self.callable_id(callable))),
            reference,
            match place {
                Place::Callable(callable) => self.callable(callable),
                _ => null(),
            },
            match place {
                Place::Field(class, field) => {
                    let documents = zirk_sema::document_fields(self.documents, class);
                    self.field(class, field, &documents)
                }
                _ => null(),
            },
            match place {
                Place::Parameter(callable, index) => self.parameter(callable, index),
                _ => null(),
            },
        ]);
        Some((id, fields))
    }
}

/// The ones that only run the rules of another are of the compiler.
fn is_written(method: &&MethodDecl) -> bool {
    !method.name.name.starts_with(PARAMETER_RULES)
}

fn members(class: &ClassDecl) -> impl Iterator<Item = Member<'_>> {
    (fields(class).map(Member::Field))
        .chain(class.methods.iter().filter(is_written).map(Member::Method))
        .chain(class.constructors.iter().map(Member::Constructor))
}

/// A type as its author wrote it, without what keeps two packages apart.
fn shown(written: &str) -> String {
    if !written.contains('$') {
        return written.to_owned();
    }
    written
        .split_inclusive(|character: char| {
            !(character.is_alphanumeric() || "_$".contains(character))
        })
        .map(|word| {
            let end = word
                .find(|character: char| !(character.is_alphanumeric() || "_$".contains(character)))
                .unwrap_or(word.len());
            format!("{}{}", declared_name(&word[..end]), &word[end..])
        })
        .collect()
}
