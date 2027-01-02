//! # zirk-ast
//!
//! **Responsibility:** define the nodes of the Zirk syntax tree and how they
//! map back to source locations.
//!
//! **Boundary:** this crate only defines the *shape* of the tree. It does not
//! build it (that is `zirk-parser`), nor interpret or validate it (that is
//! `zirk-sema`).
//!
//! Per `ZIRK_COMPILER_SPEC.md` section 3, the internal semantic AST is private
//! and may evolve with the compiler. External tooling does not consume it
//! directly: it uses the public Syntax API, which arrives in a later phase and
//! is a different contract from this crate.
//!
//! # Shape of the tree
//!
//! One type per construct is used instead of a homogeneous tree of generic
//! nodes. The decision and its alternative live in the `design.md` of
//! `fase-1-pipeline-minimo`, decision D1: a homogeneous CST-style tree would be
//! better for the Phase 9 LSP, but it imposes complexity across every layer
//! eight phases before it pays off. When it arrives it is introduced as an
//! extra layer beneath this AST, not in its place.
//!
//! **Every node carries its span, without exception.** A node without a
//! location cannot produce the diagnostic `ZIRK_COMPILER_SPEC.md` section 8
//! requires.

use zirk_diagnostics::Span;

/// Stable identity of a source module, independent from how it was reached on
/// disk. Package loading assigns it before semantic resolution.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ModuleIdentity {
    pub package: String,
    pub canonical_path: String,
    pub written_path: String,
    pub package_root: String,
}

impl ModuleIdentity {
    pub fn new(
        package: impl Into<String>,
        canonical_path: impl Into<String>,
        written_path: impl Into<String>,
        package_root: impl Into<String>,
    ) -> Self {
        Self {
            package: package.into(),
            canonical_path: canonical_path.into(),
            written_path: written_path.into(),
            package_root: package_root.into(),
        }
    }
}

#[cfg(test)]
mod module_identity_tests {
    use super::ModuleIdentity;

    #[test]
    fn identity_round_trips_every_path_form() {
        let identity = ModuleIdentity::new(
            "acme.web",
            "acme.web.http.client",
            "src/http/client.zrk",
            "src/package.zrk",
        );
        let restored = ModuleIdentity::new(
            identity.package.clone(),
            identity.canonical_path.clone(),
            identity.written_path.clone(),
            identity.package_root.clone(),
        );
        assert_eq!(restored, identity);
    }
}

/// A parsed source file.
///
/// A program is one file of a crate. Which files make up the crate, and how
/// their names resolve to each other, is decided by module resolution, not
/// here.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Program {
    /// Declares the package that owns this source file.
    pub package: Option<PackageDecl>,
    pub imports: Vec<ImportDecl>,
    /// Inline module namespaces declared by this file.
    pub modules: Vec<ModuleDecl>,
    /// Modules re-exported by a package root.
    pub module_reexports: Vec<ModuleReexport>,
    pub uses: Vec<UseDecl>,
    pub enums: Vec<EnumDecl>,
    pub classes: Vec<ClassDecl>,
    pub contracts: Vec<ContractDecl>,
    pub functions: Vec<FnDecl>,
    /// Compile-time decorator declarations; they are removed before runtime IR.
    pub decorator_declarations: Vec<DecoratorDecl>,
    /// Source spans of every decorator declaration and application parsed in
    /// this file tree. This index lets frontends fail closed before expansion,
    /// including applications on nested lambda parameters.
    pub decorator_syntax_spans: Vec<Span>,
    /// The names before `.decode_json` and `.encode_json`, such as `User` in
    /// `User.decode_json(value)`. A data class has those methods only when
    /// something asks for them.
    #[serde(default)]
    pub json_requests: Vec<Ident>,
    /// The names called with a named argument, such as `Item` in
    /// `Item(name: "lamp")`. A class without a constructor receives its fields
    /// that way only when something does.
    #[serde(default)]
    pub named_calls: Vec<Ident>,
    /// What decorators such as `@Name` of `std.data` said about how a class or
    /// a field is read and written. The decorators are gone by then.
    #[serde(default)]
    pub data_options: Vec<DataOption>,
    pub type_aliases: Vec<TypeAliasDecl>,
    /// `extern "C" fn name(...): T;` (roadmap Phase 4e, `ADR-015`).
    pub externs: Vec<ExternFnDecl>,
    /// Executable statements written at file scope, in source order. Project
    /// loading moves these into private file initializers after the complete
    /// static graph has been parsed.
    pub body: Vec<Stmt>,
    pub span: Span,
}

/// Starts the name of every generated file, default and entry function. The
/// lexer does not allow `$` in identifiers, so source code cannot write one.
pub const GENERATED_NAME_PREFIX: &str = "$zirk.";

/// The generated entry function of an application.
pub const GENERATED_ENTRYPOINT: &str = "$zirk.entry";

/// How the name of the function that runs one file's top-level statements
/// starts.
pub const MODULE_INITIALIZER_PREFIX: &str = "$zirk.module.";

/// The function that runs one file's top-level statements, and the statement
/// of the entry point that calls it.
pub fn module_initializer(statements: Vec<Stmt>, span: Span) -> (FnDecl, Stmt) {
    let name = format!("{MODULE_INITIALIZER_PREFIX}{}", span.file.0);
    let call = Stmt::Expr(ExprStmt {
        expr: Expr::Call(CallExpr {
            callee: Box::new(Expr::Path(Ident::new(name.clone(), span))),
            type_args: Vec::new(),
            args: Vec::new(),
            span,
        }),
        span,
    });
    (generated_function(name, statements, true, span), call)
}

/// Whether the function called `name` runs the top-level statements of the
/// application: the entry point, or the initializer of the entry file.
pub fn is_entry_body(name: &str) -> bool {
    name == GENERATED_ENTRYPOINT
        || name
            .strip_prefix(MODULE_INITIALIZER_PREFIX)
            .is_some_and(|file| file == zirk_diagnostics::FileId::ENTRY.0.to_string())
}

/// The entry point of an application, which runs `statements` in order.
pub fn entry_point(statements: Vec<Stmt>, span: Span) -> FnDecl {
    generated_function(GENERATED_ENTRYPOINT.to_owned(), statements, false, span)
}

fn generated_function(name: String, statements: Vec<Stmt>, shared: bool, span: Span) -> FnDecl {
    FnDecl {
        name: Ident::new(name, span),
        type_params: Vec::new(),
        params: Vec::new(),
        decorators: Vec::new(),
        return_type: Some(TypeRef::new("Void", span)),
        throws: None,
        body: Block { statements, span },
        shared,
        is_unsafe: false,
        is_const: false,
        is_generator: false,
        span,
    }
}

/// `package acme.web;` — the package identity of a source file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PackageDecl {
    pub path: String,
    pub span: Span,
}

/// `mod stdout { ... }` or `share mod stdout { ... }`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModuleDecl {
    pub name: Ident,
    pub shared: bool,
    pub body: Box<Program>,
    pub span: Span,
}

/// `share mod stdout from "./stdout";`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModuleReexport {
    pub name: Ident,
    pub source_path: String,
    pub span: Span,
}

/// `type UserLookup = Result<User, LookupError>;`
///
/// Transparent: the alias and its target are the same static type
/// (`ZIRK_LANGUAGE_SPEC.md` section 7), so it carries no representation of its
/// own — resolving a reference to it resolves `target` instead.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TypeAliasDecl {
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    pub target: TypeRef,
    /// Marked `share`, so other files of the crate may import it.
    pub shared: bool,
    pub span: Span,
}

/// How a class, a field or a method takes part in the JSON of its class.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DataOption {
    /// The declaration it is about.
    pub target: Span,
    /// The decorator that said it.
    pub application: Span,
    pub kind: DataOptionKind,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DataOptionKind {
    /// The name in the document.
    Name(String),
    InputOnly,
    OutputOnly,
    Ignore,
    /// Of a class: a field that it does not define is a failure.
    Strict,
    /// A method of `String` that changes the value that is read.
    Text(String),
    /// A class whose `transform` changes the value that is read.
    Class(String),
}

/// `import { A, B -> C } from "./path";`
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ImportDecl {
    pub names: Vec<ImportName>,
    pub source: ImportSource,
    pub span: Span,
}

/// One name inside an `import` list, with its optional alias.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ImportName {
    pub name: Ident,
    /// Present for `name -> alias`.
    pub alias: Option<Ident>,
    pub span: Span,
}

impl ImportName {
    /// The name this import binds in the importing file.
    pub fn bound_name(&self) -> &Ident {
        self.alias.as_ref().unwrap_or(&self.name)
    }
}

/// Where an `import` reads from.
///
/// The quotes are what distinguishes them, per `ZIRK_LANGUAGE_SPEC.md`
/// section 10: local paths are quoted, standard modules are not.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ImportSource {
    /// `"./domain/user"`, without the `.zrk` extension.
    Local { path: String, span: Span },
    /// An unquoted package/module path, such as `std.io` or `acme.web`.
    Package { path: String, span: Span },
}

impl ImportSource {
    pub fn span(&self) -> Span {
        match self {
            ImportSource::Local { span, .. } | ImportSource::Package { span, .. } => *span,
        }
    }

    pub fn path(&self) -> &str {
        match self {
            ImportSource::Local { path, .. } | ImportSource::Package { path, .. } => path,
        }
    }
}

/// `use stdout;`
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UseDecl {
    pub name: Ident,
    pub span: Span,
}

/// `enum Direction { North, South }`, or `enum Shape { Circle(Int32), Point }`
/// with associated data (`ZIRK_LANGUAGE_SPEC.md` section 7).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EnumDecl {
    pub name: Ident,
    pub type_params: Vec<TypeParam>,
    pub variants: Vec<EnumVariant>,
    /// Marked `share`, so other files of the crate may import it.
    pub shared: bool,
    pub span: Span,
}

/// One variant of an `enum`.
///
/// A traditional variant is a bare name, optionally mapped to a string or
/// numeric value with `-> value`; its default value is the name itself. An
/// algebraic variant instead carries zero or more associated types in
/// `(...)`, and is unpacked only by `match`. A variant is one shape or the
/// other, never both: `associated` and `mapping` are not simultaneously
/// non-empty/`Some`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EnumVariant {
    pub name: Ident,
    /// `(name: Type, name: Type, ...)`, empty for a traditional variant.
    pub associated: Vec<AssociatedField>,
    /// `-> value`, only ever on a variant with no associated data.
    pub mapping: Option<Expr>,
    pub span: Span,
}

/// One named, typed value an algebraic variant carries, as in `progress:
/// Float64` inside `Loading(progress: Float64)`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AssociatedField {
    pub name: Ident,
    pub ty: TypeRef,
    pub span: Span,
}

/// A nominal class declaration. Legacy `record` syntax is parsed only to
/// provide a migration diagnostic and is recovered as a class node.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClassDecl {
    pub name: Ident,
    /// Ordered compile-time decorator applications attached to this class.
    pub decorators: Vec<DecoratorApplication>,
    pub kind: ClassKind,
    pub type_params: Vec<TypeParam>,
    /// The contracts this class says it satisfies.
    pub implements: Vec<TypeRef>,
    /// The class this one extends, if any.
    ///
    /// At most one: `ZIRK_LANGUAGE_SPEC.md` section 7 admits a single base
    /// class and several contracts.
    pub extends: Option<Ident>,
    pub fields: Vec<FieldDecl>,
    /// Every `construct` the class declares. More than one is allowed when
    /// their effective signatures differ (`ZIRK_LANGUAGE_SPEC.md` section 7).
    pub constructors: Vec<ConstructDecl>,
    pub methods: Vec<MethodDecl>,
    /// Classes declared inside this one's body. They are static nested
    /// classes by default; `is_inner` marks the ones that capture the
    /// enclosing instance.
    pub nested: Vec<ClassDecl>,
    /// `final class` cannot be extended.
    pub is_final: bool,
    /// `inner class` captures a hidden `outer` reference to the enclosing
    /// instance. Only meaningful on a class inside `nested`.
    pub is_inner: bool,
    /// Marked `share`, so other files of the crate may import it.
    pub shared: bool,
    pub span: Span,
}

/// What kind of nominal type a [`ClassDecl`] declares, per
/// `ZIRK_LANGUAGE_SPEC.md` section 7's three-way split.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ClassKind {
    /// Identity, state, inheritance, a custom `construct`.
    Class,
    /// `abstract class Name { ... }`: a nominal set of required attributes
    /// and `abstract fn` signatures, with no constructor, method body,
    /// allocated state or layout contribution of its own. A concrete class
    /// adopts it with `implements`, the same as an interface or a trait.
    Abstract,
}

impl ClassKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ClassKind::Class => "class",
            ClassKind::Abstract => "abstract class",
        }
    }
}

/// `contract Serializable { ... }` or `trait Printable { ... }`.
///
/// Both share one node because traits add default operation bodies to the
/// property-and-operation shape declared by contracts. Properties are
/// requirements only; they never carry storage or initializers here.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ContractDecl {
    pub name: Ident,
    pub kind: ContractKind,
    pub type_params: Vec<TypeParam>,
    /// Contracts this contract extends or re-exports (`contract A implements B`).
    pub implements: Vec<TypeRef>,
    /// Required instance properties. Contracts specify their shape and
    /// mutability; they never provide storage or initial values.
    pub properties: Vec<FieldDecl>,
    pub methods: Vec<MethodDecl>,
    /// Marked `share`, so other files of the crate may name it.
    pub shared: bool,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ContractKind {
    /// Signatures only.
    Contract,
    /// Signatures, and bodies for the ones it chooses to supply.
    Trait,
}

impl ContractKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ContractKind::Contract => "contract",
            ContractKind::Trait => "trait",
        }
    }
}

/// A field of a class.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FieldDecl {
    pub name: Ident,
    /// Ordered compile-time decorator applications attached to this field.
    pub decorators: Vec<DecoratorApplication>,
    pub ty: TypeRef,
    pub visibility: Visibility,
    pub mutability: Mutability,
    /// Whether the source wrote either modifier.
    ///
    /// An unmodified field is `public mut`, and both spellings mean the same
    /// thing — but only one of them says it out loud, and a diagnostic about
    /// a redundant modifier needs to tell them apart.
    pub explicit_modifiers: bool,
    /// `field: Type = expr;`, evaluated per construction when the constructor
    /// does not assign the field.
    pub default: Option<Expr>,
    /// `static` places the field at class level rather than in each instance.
    pub is_static: bool,
    pub span: Span,
}

/// `construct(...) { ... }`
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ConstructDecl {
    pub params: Vec<Param>,
    /// Declared constructor failure contract, when present.
    pub throws: Option<TypeRef>,
    pub body: Block,
    pub visibility: Visibility,
    pub span: Span,
}

/// A method of a class.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MethodDecl {
    pub name: Ident,
    /// Ordered compile-time decorator applications attached to this method.
    pub decorators: Vec<DecoratorApplication>,
    pub type_params: Vec<TypeParam>,
    /// Written `#override` on its own marker line above the method, which
    /// replacing an inherited implementation requires
    /// (`ZIRK_LANGUAGE_SPEC.md` section 7).
    pub is_override: bool,
    /// `final` forbids overriding this method in a subclass.
    pub is_final: bool,
    /// `static` methods have no receiver and are not dispatched virtually.
    pub is_static: bool,
    pub params: Vec<Param>,
    /// Return type. Optional when a body is present: omitting it marks the
    /// signature for return-type inference by the checker
    /// (`return-type-inference`). Mandatory on `abstract` methods, which
    /// have no body to infer from.
    pub return_type: Option<TypeRef>,
    /// `throws Type (| Type)*` (roadmap Phase 4b) — reuses `TypeRef`'s own
    /// union syntax (`union_with`) rather than a `Vec<TypeRef>` of its own,
    /// since `A | B` after `throws` is exactly the same grammar `parse_type`
    /// already handles for an ordinary type.
    pub throws: Option<TypeRef>,
    /// Absent on an `abstract` method, which declares a signature and no body.
    pub body: Option<Block>,
    pub visibility: Visibility,
    pub is_abstract: bool,
    pub span: Span,
}

/// Access level of a class member, per `ZIRK_LANGUAGE_SPEC.md` section 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Visibility {
    Public,
    Private,
    Protected,
}

impl Visibility {
    pub const fn as_str(self) -> &'static str {
        match self {
            Visibility::Public => "public",
            Visibility::Private => "private",
            Visibility::Protected => "protected",
        }
    }
}

/// Function declaration.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FnDecl {
    pub name: Ident,
    /// Ordered compile-time decorator applications attached to this function.
    pub decorators: Vec<DecoratorApplication>,
    pub type_params: Vec<TypeParam>,
    pub params: Vec<Param>,
    /// Return type. Optional: omitting it marks the signature for
    /// return-type inference by the checker (`return-type-inference`).
    pub return_type: Option<TypeRef>,
    /// `throws Type (| Type)*` (roadmap Phase 4b) — see `MethodDecl::throws`.
    pub throws: Option<TypeRef>,
    pub body: Block,
    /// Marked `share`, so other files of the crate may import it.
    pub shared: bool,
    /// `unsafe fn`, whose whole body runs as if wrapped in `unsafe {}`
    /// (roadmap Phase 4e).
    pub is_unsafe: bool,
    /// Explicitly pure function eligible for bounded compile-time evaluation.
    pub is_const: bool,
    /// `fn gen`: a call answers a `Generator` of `return_type`, whose body
    /// runs up to the next `yield` each time a value is asked for.
    #[serde(default)]
    pub is_generator: bool,
    pub span: Span,
}

/// `extern "C" fn name(params): ReturnType;` — a bodyless native declaration
/// (roadmap Phase 4e, `ADR-015-declaracion-extern.md`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ExternFnDecl {
    pub name: Ident,
    /// The calling-convention literal as written, e.g. `"C"`. Kept even
    /// though only `"C"` is accepted, so the checker/parser can name the
    /// offending literal in its own diagnostic instead of losing it here.
    pub convention: StrLit,
    pub params: Vec<Param>,
    pub return_type: TypeRef,
    pub span: Span,
}

/// A function parameter.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Param {
    pub name: Ident,
    /// Ordered compile-time decorator applications attached to this parameter.
    pub decorators: Vec<DecoratorApplication>,
    pub ty: TypeRef,
    /// Member modifiers written on a class `construct` parameter.  Their
    /// presence makes this parameter a promoted field declaration.
    pub promoted: Option<PromotedParam>,
    /// `name?: T`, which makes the parameter nullable and defaultable to null.
    pub optional: bool,
    /// `name: T = expr`.
    pub default: Option<Expr>,
    /// `...name: T`, which collects the remaining arguments.
    pub variadic: bool,
    pub span: Span,
}

/// The member shape carried by a promoted constructor parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PromotedParam {
    pub visibility: Visibility,
    pub mutability: Mutability,
}

/// `fn dec Name(parameters) { target-blocks }`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DecoratorDecl {
    pub name: Ident,
    pub parameters: Vec<Param>,
    /// Marked `share`, so other files may import this compile-time declaration.
    pub shared: bool,
    pub repeatable: bool,
    pub dependencies: Vec<DecoratorDependency>,
    /// The contracts named by `implements`: the families of the decorator.
    pub families: Vec<TypeRef>,
    pub targets: Vec<DecoratorTargetBlock>,
    /// What runs once, after every decorator, with what they attached.
    #[serde(default)]
    pub program: Option<DecoratorProgramBlock>,
    pub span: Span,
}

/// `program(binding) { .. }` inside a decorator declaration.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DecoratorProgramBlock {
    pub binding: Ident,
    pub body: Block,
    pub span: Span,
}

/// A `requires`/`before`/`after decorators [...]` declaration constraint.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DecoratorDependency {
    pub kind: DecoratorDependencyKind,
    pub names: Vec<Ident>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DecoratorDependencyKind {
    Requires,
    Before,
    After,
}

/// One target-specific executable block inside a decorator declaration.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DecoratorTargetBlock {
    pub kind: DecoratorTargetKind,
    pub binding: Ident,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DecoratorTargetKind {
    Class,
    Attribute,
    Function,
    Method,
    Parameter,
}

/// `@Name` or `@Name(arguments)`, preserved in source order.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DecoratorApplication {
    pub name: Ident,
    pub arguments: Vec<Arg>,
    pub span: Span,
}

#[cfg(test)]
mod decorator_ast_tests {
    use super::*;

    fn ident(name: &str, start: u32) -> Ident {
        Ident::new(name, Span::new(start, start + name.len() as u32))
    }

    fn application(name: &str, start: u32) -> DecoratorApplication {
        DecoratorApplication {
            name: ident(name, start),
            arguments: Vec::new(),
            span: Span::new(start - 1, start + name.len() as u32 + 1),
        }
    }

    #[test]
    fn decorator_declaration_and_all_target_nodes_round_trip_with_ordered_spans() {
        let first = application("First", 2);
        let second = application("Second", 12);
        let apps = vec![first.clone(), second.clone()];
        let dependency = DecoratorDependency {
            kind: DecoratorDependencyKind::Before,
            names: vec![ident("Audit", 30), ident("Cache", 40)],
            span: Span::new(29, 46),
        };
        let targets = [
            DecoratorTargetKind::Class,
            DecoratorTargetKind::Attribute,
            DecoratorTargetKind::Function,
            DecoratorTargetKind::Method,
            DecoratorTargetKind::Parameter,
        ]
        .into_iter()
        .enumerate()
        .map(|(index, kind)| {
            let start = 50 + index as u32 * 10;
            DecoratorTargetBlock {
                kind,
                binding: ident("target", start),
                body: Block {
                    statements: Vec::new(),
                    span: Span::new(start + 1, start + 8),
                },
                span: Span::new(start, start + 9),
            }
        })
        .collect::<Vec<_>>();
        let declaration = DecoratorDecl {
            name: ident("Trace", 100),
            parameters: vec![Param {
                name: ident("label", 110),
                decorators: Vec::new(),
                ty: TypeRef::new("String", Span::new(117, 123)),
                promoted: None,
                optional: false,
                default: None,
                variadic: false,
                span: Span::new(110, 123),
            }],
            shared: true,
            repeatable: true,
            dependencies: vec![dependency],
            families: Vec::new(),
            targets,
            program: None,
            span: Span::new(98, 130),
        };
        let declaration_copy = declaration.clone();
        assert_eq!(declaration_copy, declaration);
        assert_eq!(declaration_copy.span, Span::new(98, 130));
        assert_eq!(declaration_copy.dependencies[0].span, Span::new(29, 46));
        assert_eq!(declaration_copy.targets.len(), 5);
        for (index, target) in declaration_copy.targets.iter().enumerate() {
            let start = 50 + index as u32 * 10;
            assert_eq!(target.span, Span::new(start, start + 9));
            assert_eq!(target.body.span, Span::new(start + 1, start + 8));
        }

        let class = ClassDecl {
            name: ident("Record", 140),
            decorators: apps.clone(),
            kind: ClassKind::Class,
            type_params: Vec::new(),
            implements: Vec::new(),
            extends: None,
            fields: Vec::new(),
            constructors: Vec::new(),
            methods: Vec::new(),
            nested: Vec::new(),
            is_final: false,
            is_inner: false,
            shared: true,
            span: Span::new(139, 180),
        };
        let field = FieldDecl {
            name: ident("value", 181),
            decorators: apps.clone(),
            ty: TypeRef::new("Int32", Span::new(188, 193)),
            visibility: Visibility::Public,
            mutability: Mutability::Immutable,
            explicit_modifiers: true,
            default: None,
            is_static: false,
            span: Span::new(181, 194),
        };
        let method = MethodDecl {
            name: ident("get", 195),
            decorators: apps.clone(),
            type_params: Vec::new(),
            is_override: false,
            is_final: false,
            is_static: false,
            params: Vec::new(),
            return_type: Some(TypeRef::new("Int32", Span::new(202, 207))),
            throws: None,
            body: Some(Block {
                statements: Vec::new(),
                span: Span::new(208, 210),
            }),
            visibility: Visibility::Public,
            is_abstract: false,
            span: Span::new(195, 211),
        };
        let parameter = Param {
            name: ident("initial", 212),
            decorators: apps.clone(),
            ty: TypeRef::new("Int32", Span::new(221, 226)),
            promoted: Some(PromotedParam {
                visibility: Visibility::Private,
                mutability: Mutability::Mutable,
            }),
            optional: false,
            default: None,
            variadic: false,
            span: Span::new(212, 226),
        };
        let function = FnDecl {
            name: ident("make", 227),
            decorators: apps.clone(),
            type_params: Vec::new(),
            params: vec![parameter.clone()],
            return_type: None,
            throws: None,
            body: Block {
                statements: Vec::new(),
                span: Span::new(232, 234),
            },
            shared: false,
            is_unsafe: false,
            is_const: false,
            is_generator: false,
            span: Span::new(227, 234),
        };
        let source_span = Span::in_file(zirk_diagnostics::FileId(7), 240, 300);
        let program = Program {
            package: None,
            imports: Vec::new(),
            modules: Vec::new(),
            module_reexports: Vec::new(),
            uses: Vec::new(),
            enums: Vec::new(),
            classes: vec![class.clone()],
            contracts: Vec::new(),
            functions: vec![function.clone()],
            decorator_declarations: vec![declaration.clone()],
            decorator_syntax_spans: vec![first.span, declaration.span],
            json_requests: Vec::new(),
            named_calls: Vec::new(),
            data_options: Vec::new(),
            type_aliases: Vec::new(),
            externs: Vec::new(),
            body: Vec::new(),
            span: source_span,
        };

        assert_eq!(class.clone(), class);
        assert_eq!(field.clone(), field);
        assert_eq!(method.clone(), method);
        assert_eq!(parameter.clone(), parameter);
        assert_eq!(function.clone(), function);
        assert_eq!(program.clone(), program);
        assert_eq!(program.span, source_span);
        assert_eq!(program.decorator_declarations[0].span, declaration.span);
        assert_eq!(program.classes[0].decorators, apps);
        assert_eq!(program.functions[0].decorators, vec![first, second]);
        assert_eq!(parameter.decorators[0].span, Span::new(1, 8));
        assert_eq!(parameter.span, Span::new(212, 226));
        assert_eq!(field.decorators[1].span, Span::new(11, 19));
        assert_eq!(method.decorators.len(), 2);
    }
}

/// An identifier together with its location.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

impl Ident {
    pub fn new(name: impl Into<String>, span: Span) -> Self {
        Self {
            name: name.into(),
            span,
        }
    }
}

/// A recursive source type expression.
///
/// `TypeRef` remains as the declaration-facing compatibility wrapper while
/// existing semantic consumers migrate. Composite expressions preserve their
/// full tree here so grouping cannot overwrite alternatives.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TypeExpr {
    Named {
        name: String,
        arguments: Vec<TypeRef>,
        nullable: bool,
        function: Option<Box<FnTypeRef>>,
        fixed_size: Option<IntLit>,
        template: Option<Box<TemplateLiteralType>>,
        span: Span,
    },
    Union {
        members: Vec<TypeExpr>,
        span: Span,
    },
    Intersection {
        members: Vec<TypeExpr>,
        span: Span,
    },
    Group {
        expression: Box<TypeExpr>,
        span: Span,
    },
    Value {
        value: TypeValue,
        span: Span,
    },
    Constant {
        source: String,
        expression: Box<Expr>,
        span: Span,
    },
    Object {
        properties: Vec<TypeShapeProperty>,
        span: Span,
    },
}

/// A built-in literal value written directly in type position.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TypeValue {
    Int(IntLit),
    Float(FloatLit),
    Duration(DurationLit),
    String(StrLit),
    Char(CharLit),
    Boolean(BoolLit),
    Null(NullLit),
    /// A temporal singleton value written with its owning type constructor.
    Temporal {
        kind: TemporalType,
        text: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TemporalType {
    Date,
    Time,
    DateTime,
}

/// One property in an anonymous structural object type expression.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TypeShapeProperty {
    pub name: Ident,
    pub optional: bool,
    pub readonly: bool,
    pub ty: TypeRef,
    pub span: Span,
}

/// A syntactic reference to a type.
///
/// This is what the user **wrote**, not the resolved type: `zirk-sema` turns it
/// into a type of the system and emits the diagnostic if it does not exist.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TypeRef {
    pub name: String,
    /// Type arguments, as in `Box<Int32>`.
    pub arguments: Vec<TypeRef>,
    /// Written `T?`, which per `ZIRK_LANGUAGE_SPEC.md` section 4 is `T | Null`.
    pub nullable: bool,
    /// The rest of a union's alternatives, as in `String | Int32`: this
    /// `TypeRef` is the first (`name`, `arguments`, `nullable` describe it
    /// alone), and each further `A |` adds one entry here. Empty for an
    /// ordinary, non-union type.
    pub union_with: Vec<TypeRef>,
    /// Additional operands in an intersection expression such as
    /// `Readable & Closeable`. Like `union_with`, this is a transitional flat
    /// representation until all type expressions use the recursive AST.
    pub intersection_with: Vec<TypeRef>,
    /// Whether this reference was explicitly grouped in source. This retains
    /// grouping while the recursive type-expression model is being migrated.
    pub grouped: bool,
    /// Lossless recursive source representation for composite and grouped
    /// types. Simple named references continue to use the legacy fields.
    pub expression: Option<Box<TypeExpr>>,
    /// Direct literal value in type position, when present.
    pub value: Option<TypeValue>,
    /// `Fn(P...) => R` / `Function(P...) => R` (roadmap Phase 4d), when this
    /// reference names a callable type instead of an ordinary one. `name` is
    /// still set (`"Fn"` or `"Function"`, whichever was written) purely for
    /// diagnostics; every consumer that cares about the callable shape reads
    /// this field first.
    pub function: Option<Box<FnTypeRef>>,
    /// `T[n]` — an allocation-only fixed-size array declaration
    /// (`range-syntax-and-collection-expansion`). When `Some`, this reference
    /// names an `Array<T>` of exactly that many slots; the parser rewrites
    /// `T[n]` into `name = "Array"`, `arguments = [T]`, `fixed_size = Some(n)`.
    pub fixed_size: Option<IntLit>,
    /// Lossless segments for an interpolated type string. `name` keeps its
    /// stable encoded spelling for existing semantic consumers while this
    /// field preserves each fixed fragment, interpolation identity, and span.
    pub template: Option<Box<TemplateLiteralType>>,
    /// Stands where no type was written: a lambda parameter or result left to
    /// be inferred. No written name means this.
    #[serde(default)]
    pub omitted: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TemplateLiteralType {
    pub parts: Vec<TemplateTypePart>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TemplateTypePart {
    Literal { text: String, span: Span },
    Interpolation { ty: Box<TypeRef>, span: Span },
}

impl TypeRef {
    /// The reference of a type that was not written.
    pub fn omitted(span: Span) -> Self {
        Self {
            omitted: true,
            ..Self::new("", span)
        }
    }

    pub fn new(name: impl Into<String>, span: Span) -> Self {
        Self {
            omitted: false,
            name: name.into(),
            arguments: Vec::new(),
            nullable: false,
            union_with: Vec::new(),
            intersection_with: Vec::new(),
            grouped: false,
            expression: None,
            value: None,
            function: None,
            fixed_size: None,
            template: None,
            span,
        }
    }

    pub fn nullable(name: impl Into<String>, span: Span) -> Self {
        Self {
            omitted: false,
            name: name.into(),
            arguments: Vec::new(),
            nullable: true,
            union_with: Vec::new(),
            intersection_with: Vec::new(),
            grouped: false,
            expression: None,
            value: None,
            function: None,
            fixed_size: None,
            template: None,
            span,
        }
    }

    /// `Fn(P...) => R`, written as `name` (`"Fn"` or `"Function"`).
    pub fn function(name: impl Into<String>, function: FnTypeRef, span: Span) -> Self {
        Self {
            omitted: false,
            name: name.into(),
            arguments: Vec::new(),
            nullable: false,
            union_with: Vec::new(),
            intersection_with: Vec::new(),
            grouped: false,
            expression: None,
            value: None,
            function: Some(Box::new(function)),
            fixed_size: None,
            template: None,
            span,
        }
    }

    /// A direct literal singleton written in type position.
    pub fn literal(value: TypeValue, span: Span) -> Self {
        Self {
            omitted: false,
            name: String::new(),
            arguments: Vec::new(),
            nullable: false,
            union_with: Vec::new(),
            intersection_with: Vec::new(),
            grouped: false,
            expression: None,
            value: Some(value),
            function: None,
            fixed_size: None,
            template: None,
            span,
        }
    }

    /// Builds the recursive source expression represented by this reference.
    pub fn to_type_expr(&self) -> TypeExpr {
        if let Some(expression) = &self.expression {
            return (**expression).clone();
        }
        if let Some(value) = &self.value {
            return TypeExpr::Value {
                value: value.clone(),
                span: self.span,
            };
        }
        let mut expression = TypeExpr::Named {
            name: self.name.clone(),
            arguments: self.arguments.clone(),
            nullable: self.nullable,
            function: self.function.clone(),
            fixed_size: self.fixed_size.clone(),
            template: self.template.clone(),
            span: self.span,
        };
        if !self.intersection_with.is_empty() {
            let mut members = vec![expression];
            members.extend(self.intersection_with.iter().map(TypeRef::to_type_expr));
            expression = TypeExpr::Intersection {
                members,
                span: self.span,
            };
        }
        if !self.union_with.is_empty() {
            let mut members = vec![expression];
            members.extend(self.union_with.iter().map(TypeRef::to_type_expr));
            expression = TypeExpr::Union {
                members,
                span: self.span,
            };
        }
        expression
    }
}

/// The parameter list and result of a written `Fn(P...) => R` type — see
/// [`TypeRef::function`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FnTypeRef {
    pub params: Vec<FnTypeParamRef>,
    pub returns: Box<TypeRef>,
}

/// One parameter of a written callable type: `T`, `name: T`, `name?: T`, or
/// `...name: T`. `label` is `None` for a bare `T`, written purely for its
/// type — matching how invoking a value of this type always passes
/// arguments positionally (`Checker::check_call`'s closure-call path rejects
/// named arguments), so a label here documents intent without being
/// semantically load-bearing the way a declared function's own parameter
/// name is.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FnTypeParamRef {
    pub label: Option<Ident>,
    /// `name?: T`.
    pub optional: bool,
    /// `...name: T`.
    pub variadic: bool,
    pub ty: TypeRef,
    pub span: Span,
}

/// A declared type parameter, as in `<T from Serializable>` or `<T = Int32>`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TypeParam {
    pub name: Ident,
    /// Written `in T` or `out T`. Invariant when neither is written.
    pub variance: Variance,
    /// Constraints written with `from`, combined with `&`.
    ///
    /// Several because `from A & B` requires all of them at once, which is
    /// what lets a body use everything each one promises.
    pub constraints: Vec<TypeRef>,
    /// Optional default type for trailing parameters (`<T = Int32>`).
    pub default: Option<TypeRef>,
    pub span: Span,
}

/// Declared variance of a generic parameter, `ZIRK_LANGUAGE_SPEC.md` section 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Variance {
    /// Neither `in` nor `out`: the default, and the only option a mutable
    /// attribute may use.
    Invariant,
    /// `in T`, restricted to contravariant input positions.
    In,
    /// `out T`, restricted to covariant output positions.
    Out,
}

/// A block of statements with its own scope.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Block {
    pub statements: Vec<Stmt>,
    pub span: Span,
}

/// Mutability of a variable declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Mutability {
    /// `mut`: allows reassignment.
    Mutable,
    /// `inmut`: freezes the reference.
    Immutable,
    /// `inmut::strict`: freezes the reachable graph, not just the binding
    /// (D11) — no mutable aliases can be produced from it, and it cannot be
    /// acquired from a mutable alias that is still accessible.
    Strict,
}

/// A statement.
// Keep recursive AST payloads inline; boxing every large arm would add heap
// allocations to traversal and alter the public AST representation.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Stmt {
    /// `mut x: Int32 = 0;`
    Let(LetStmt),
    /// `mut first, second: String;` (roadmap Phase 4d, comma-grouped
    /// declarations) — a genuinely distinct shape from `Let`, not its N=1
    /// case reused, and not a tuple: `design.md` D1/D2.
    MultiLet(MultiLetStmt),
    /// `x = 1;`
    Assign(AssignStmt),
    /// `left, right = right, left;` (roadmap Phase 4d, simultaneous
    /// assignment) — one node carrying both comma-separated lists, arities
    /// preserved even when they differ (`design.md` D1).
    MultiAssign(MultiAssignStmt),
    /// `if cond { } else { }`
    If(IfStmt),
    /// `while cond { }`, `loop { }`, `do { } while cond;` and
    /// `for init; cond; step { }`, which share a shape once parsed.
    Loop(LoopStmt),
    /// `for x in iterable { }`
    ForIn(ForInStmt),
    /// `break;`
    Break(JumpStmt),
    /// `continue;`
    Continue(JumpStmt),
    /// `return expr;`
    Return(ReturnStmt),
    /// An expression evaluated for its effect, such as a call.
    Expr(ExprStmt),
    /// A nested block.
    Block(Block),
    /// `concurrent { ... }`, a structured scope whose direct bindings are
    /// concurrent branches and whose result bindings hoist after the close.
    Concurrent(ConcurrentBlock),
    /// `parallel { ... }` / `parallel; cores: N { ... }`, a CPU-bound region
    /// whose `for` loops and pipelines run across the worker pool. Also
    /// usable as [`Expr::Parallel`], the same way [`UnsafeBlock`] is shared
    /// between `Stmt::Unsafe` and `Expr::Unsafe`.
    Parallel(ParallelBlock),
    /// `throw expr;` / `throw;` (rethrow, roadmap Phase 4b).
    Throw(ThrowStmt),
    /// `try { } catch Type(name) { } ... finally { }` (roadmap Phase 4b).
    Try(TryStmt),
    /// `unsafe { }` used for its effect (roadmap Phase 4e). Shares
    /// [`UnsafeBlock`] with [`Expr::Unsafe`] the same way `IfStmt` is shared
    /// between `Stmt::If` and `Expr::If`.
    Unsafe(UnsafeBlock),
    /// `commit { }` used for its effect (roadmap Phase 4e). Valid only nested
    /// inside `unsafe {}` — enforced by the checker (design D3), not here:
    /// the grammar parses it anywhere so the checker can produce its own
    /// contextual diagnostic instead of a raw parse error.
    Commit(CommitBlock),
    /// A `class` declaration inside a body — a local class, scoped to its
    /// enclosing block.
    LocalClass(ClassDecl),
    /// `yield expr;`, one value of the enclosing `fn gen`.
    Yield(YieldStmt),
}

impl Stmt {
    pub fn span(&self) -> Span {
        match self {
            Stmt::Let(s) => s.span,
            Stmt::MultiLet(s) => s.span,
            Stmt::Assign(s) => s.span,
            Stmt::MultiAssign(s) => s.span,
            Stmt::If(s) => s.span,
            Stmt::Loop(s) => s.span,
            Stmt::ForIn(s) => s.span,
            Stmt::Break(s) | Stmt::Continue(s) => s.span,
            Stmt::Return(s) => s.span,
            Stmt::Expr(s) => s.span,
            Stmt::Block(b) => b.span,
            Stmt::Concurrent(s) => s.span,
            Stmt::Parallel(s) => s.span,
            Stmt::Throw(s) => s.span,
            Stmt::Try(s) => s.span,
            Stmt::Unsafe(s) => s.span,
            Stmt::Commit(s) => s.span,
            Stmt::LocalClass(c) => c.span,
            Stmt::Yield(s) => s.span,
        }
    }
}

/// A structured `concurrent { ... }` scope.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ConcurrentBlock {
    /// The source body, including direct bindings and ordinary statements.
    pub body: Block,
    /// Direct binding statements in source order. The parser records these
    /// explicitly so the checker can construct Rule B's dependency DAG without
    /// reclassifying nested blocks.
    pub bindings: Vec<ConcurrentBinding>,
    pub span: Span,
}

/// One direct binding that becomes a branch of a [`ConcurrentBlock`].
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ConcurrentBinding {
    pub name: Ident,
    /// Index into [`ConcurrentBlock::body`]'s statements.
    pub statement_index: usize,
    pub span: Span,
}

/// `parallel { ... }` / `parallel; name: expr; ... { ... }`, a lexically
/// scoped CPU region (design D2/D3 of `parallel-cpu-regions`). `options` are
/// the `;`-separated `name: expr` header entries in source order (e.g.
/// `cores`, reserved `chunk`); empty when the bare `parallel { }` form is
/// used. Shared between `Stmt::Parallel` and `Expr::Parallel`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ParallelBlock {
    pub options: Vec<(Ident, Expr)>,
    pub body: Block,
    pub span: Span,
}

/// `unsafe { ... }`, in either statement or expression position (roadmap
/// Phase 4e). See design D3/D4 for the checker context this opens.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UnsafeBlock {
    pub body: Block,
    pub span: Span,
}

/// `commit { ... }`, in either statement or expression position (roadmap
/// Phase 4e). Legal only nested inside an enclosing `unsafe {}` — a rule the
/// checker enforces (design D3), not the grammar.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CommitBlock {
    pub body: Block,
    pub span: Span,
}

/// `throw expr;` / `throw;` (roadmap Phase 4b).
///
/// `value: None` is the bare rethrow, legal only directly inside a `catch`
/// (`docs/ERROR_RESOURCE_PERMISSION_SEMANTICS.md` section 3: "legal only in a
/// catch and preserves exact identity, original throw point, cause,
/// suppressed list, and trace").
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ThrowStmt {
    pub value: Option<Expr>,
    pub span: Span,
}

/// `try { } catch Type(name) { } ... finally { }` (roadmap Phase 4b).
///
/// At least one `catch` or a `finally` — a bare `try { }` with neither is
/// rejected by the parser the same way an `if` with no `else` used as an
/// expression is: syntactically total, semantically pointless.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TryStmt {
    pub body: Block,
    pub catches: Vec<CatchClause>,
    pub finally: Option<Block>,
    pub span: Span,
}

/// One `catch Type(name) { }` arm of a `try`.
///
/// By class type only — no variant pattern (`catch NetworkError.Timeout(d)`)
/// yet, since a user exception has no way to declare one (roadmap Phase 4b's
/// own "fuera de alcance").
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CatchClause {
    pub ty: TypeRef,
    pub binding: Ident,
    pub body: Block,
    pub span: Span,
}

/// The loop forms that are not `for ... in`.
///
/// `while c { b }` is `LoopStmt { condition: Some(c), .. }`, `loop { b }` is
/// the same with no condition, and `for i; c; s { b }` adds the initialization
/// and the step. Keeping one node instead of four avoids repeating the same
/// lowering four times for what LLVM sees as one shape.
///
/// `do { b } while c;` shares that shape too: the only difference is which
/// block execution enters first, which is one edge in the lowering rather than
/// a node of its own.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LoopStmt {
    /// The syntactic form written, kept for diagnostics.
    pub kind: LoopKind,
    /// Runs once before the loop, in a scope enclosing it. Only `for`.
    pub init: Option<Box<Stmt>>,
    /// Checked before each iteration. Absent in `loop`.
    pub condition: Option<Expr>,
    /// Runs after each iteration, and is where `continue` jumps to. Only `for`.
    pub step: Option<Box<Stmt>>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LoopKind {
    For,
    While,
    Loop,
    /// `do { } while cond;`, which checks its condition after the body.
    DoWhile,
}

impl LoopKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            LoopKind::For => "for",
            LoopKind::While => "while",
            LoopKind::Loop => "loop",
            LoopKind::DoWhile => "do ... while",
        }
    }

    /// Whether the body runs before the condition is ever checked.
    pub const fn body_runs_first(self) -> bool {
        matches!(self, LoopKind::DoWhile)
    }
}

/// `for binding in iterable { }`
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ForInStmt {
    pub binding: Ident,
    pub iterable: Expr,
    pub body: Block,
    pub span: Span,
}

/// `break;` or `continue;`
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct JumpStmt {
    pub span: Span,
}

/// A variable declaration.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LetStmt {
    pub mutability: Mutability,
    pub pattern: Pattern,
    /// Explicit annotation. Absent when the type is inferred.
    pub ty: Option<TypeRef>,
    pub init: Option<Expr>,
    pub span: Span,
}

/// `mut first, second: String;` — a comma-separated list of simple binding
/// names sharing one type annotation and (optionally) one comma-separated
/// initializer list (roadmap Phase 4d).
///
/// Kept as its own node rather than `LetStmt` with `names.len() == 1`
/// (`design.md` D2): the single-name case keeps its existing diagnostics,
/// spans and lowering unchanged. `inits` is empty when no initializer list
/// is written; its length is preserved as parsed even when it does not match
/// `names.len()`, so the checker can emit the targeted arity diagnostic
/// (`design.md` D1/D5) instead of a generic one.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MultiLetStmt {
    pub mutability: Mutability,
    pub names: Vec<Ident>,
    /// The one type annotation shared by every name. Absent only when an
    /// initializer list is present to infer it from, the same rule
    /// `LetStmt` already applies to its own single name.
    pub ty: Option<TypeRef>,
    pub inits: Vec<Expr>,
    pub span: Span,
}

/// Reassignment of an existing variable.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AssignStmt {
    pub target: AssignTarget,
    pub value: Expr,
    pub span: Span,
}

/// `left, right = right, left;` — simultaneous assignment to a
/// comma-separated list of assignable places from a comma-separated list of
/// source expressions (roadmap Phase 4d).
///
/// Both lists' lengths are preserved as parsed even when they differ, so the
/// checker can emit the targeted arity diagnostic (`design.md` D1/D5)
/// instead of a generic one. Lowering evaluates every `values[i]` before
/// writing any `targets[i]` (`design.md` D3), which is what makes the swap
/// scenario correct.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MultiAssignStmt {
    pub targets: Vec<AssignTarget>,
    pub values: Vec<Expr>,
    pub span: Span,
}

/// The place an assignment writes to.
///
/// Not every expression is one: `f() = 1` names no storage. Keeping the
/// admissible forms in their own type is what lets the parser reject the rest
/// where it reads them, instead of every later layer having to ask again.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum AssignTarget {
    /// `count = 1`
    Name(Ident),
    /// `this.name = value` and `user.name = value`
    Field(FieldExpr),
    /// `view[0] = value` (roadmap Phase 4e, `fase-4e-native-slice`, design
    /// D5) — the same "place" classification `Field` already receives.
    Index(IndexExpr),
    /// `values[1:4] = replacement`: an equal-length replacement of a slice.
    Slice(SliceExpr),
}

impl AssignTarget {
    pub fn span(&self) -> Span {
        match self {
            AssignTarget::Name(i) => i.span,
            AssignTarget::Field(f) => f.span,
            AssignTarget::Index(i) => i.span,
            AssignTarget::Slice(s) => s.span,
        }
    }

    /// The name being written, for a diagnostic that has to say one.
    ///
    /// An index target has no single name to report — callers that need one
    /// (`i++`'s own diagnostic) never reach an index target: `check_increment`
    /// rejects it before this would be called, the same way it already
    /// rejects `Field`.
    pub fn name(&self) -> &str {
        match self {
            AssignTarget::Name(i) => &i.name,
            AssignTarget::Field(f) => &f.name.name,
            AssignTarget::Index(_) => "<index>",
            AssignTarget::Slice(_) => "<slice>",
        }
    }
}

/// Conditional as a statement.
///
/// `if` as an expression belongs to Phase 2, even though the spec allows it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IfStmt {
    pub condition: Expr,
    pub then_branch: Block,
    pub else_branch: Option<ElseBranch>,
    pub span: Span,
}

/// Alternative branch of a conditional.
///
/// A block is distinguished from a chain so `else if` does not lose its shape
/// in the tree.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ElseBranch {
    Block(Block),
    If(Box<IfStmt>),
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReturnStmt {
    pub value: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct YieldStmt {
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ExprStmt {
    pub expr: Expr,
    pub span: Span,
}

/// An expression.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Expr {
    Int(IntLit),
    /// A fractional or scientific literal (roadmap Phase 3b).
    Float(FloatLit),
    /// A duration literal such as `250ms` or `1.5s`.
    Duration(DurationLit),
    /// A regex literal such as `re'[a-z]+'`.
    Regex(RegexLit),
    /// A character literal (roadmap Phase 3b).
    Char(CharLit),
    Str(StrLit),
    Bool(BoolLit),
    /// `null`, the sole value of the `Null` half of `T?`.
    Null(NullLit),
    Path(Ident),
    Unary(UnaryExpr),
    Binary(BinaryExpr),
    Call(CallExpr),
    /// `0..10` and `0..=10`.
    Range(RangeExpr),
    /// `[e0, e1, ...]` — a collection literal
    /// (`range-syntax-and-collection-expansion`). Defaults to `Array<T>`;
    /// a `List<T>` destination context selects a list. A range element is
    /// expanded in place.
    Collection(CollectionLiteralExpr),
    /// `{ ...source, field: value }` — a dynamic object literal with an
    /// optional spread source and explicit field values.
    Object(ObjectLiteralExpr),
    /// `if c { a } else { b }` used where a value is expected.
    ///
    /// The node is the same one the statement form uses: what changes is the
    /// position, and with it whether the branches must produce a value.
    /// Decision D7 of the design.
    If(Box<IfStmt>),
    /// `cond ? a : b`.
    ///
    /// Kept apart from [`Expr::If`] even though both choose between two values:
    /// its branches are expressions rather than blocks, and a diagnostic that
    /// called it an `if` would name something the author did not write.
    Ternary(TernaryExpr),
    /// `i++`, `++i`, `i--` and `--i` where a value is expected.
    ///
    /// In statement position the parser still desugars these into the
    /// equivalent assignment: there is no value to observe, so the prefix and
    /// postfix forms are indistinguishable and the simpler tree wins.
    Increment(IncrementExpr),
    /// `this`, the instance a method or constructor runs on.
    This(ThisExpr),
    /// `super`, which reaches the base class rather than the object's own
    /// type. Only meaningful as `super(...)` or `super.method()`.
    Super(SuperExpr),
    /// `object.field`, and `object?.field` for the safe form.
    ///
    /// Enum variants have their own node because `Direction.North` names a
    /// type rather than a value: there is no object to read a member from.
    Field(FieldExpr),
    /// `receiver[index]` (roadmap Phase 4e, `fase-4e-native-slice`, design
    /// D5) — see [`IndexExpr`].
    Index(IndexExpr),
    /// `receiver[start:end:step]` (roadmap Phase 7) — see [`SliceExpr`].
    Slice(SliceExpr),
    /// `match x { p => v, ... }`, in either position.
    ///
    /// There is no separate statement node: in statement position the parser
    /// wraps this in `Stmt::Expr`, and the checker is what decides whether the
    /// arms must produce a value.
    Match(MatchExpr),
    /// `(a: Int32): Int32 => a + 1`
    Lambda(LambdaExpr),
    /// `Direction.North`, the value of an enum variant.
    Variant(VariantExpr),
    /// `stdout.print(expr, ...)` and `stdout.println(expr, ...)`.
    ///
    /// A special syntactic form recognized by the compiler while neither
    /// modules nor a standard library exist. Deliberate debt, documented in
    /// decision D4 of the design, retired in Phase 7.
    Println(PrintlnExpr),
    /// `expr as Type` or `<Type>expr`, the postfix and prefix spellings of
    /// the same checkable cast (`ZIRK_LANGUAGE_SPEC.md` section 11).
    Cast(CastExpr),
    /// `expr satisfies Type` validates compatibility but retains the
    /// expression's inferred type.
    Satisfies(SatisfiesExpr),
    /// `"text {expr} more text"` (roadmap Phase 3b).
    Interpolated(InterpolatedStrExpr),
    /// `unsafe { ... }` used where a value is expected (roadmap Phase 4e),
    /// e.g. `mut result = unsafe { ptr.read() };`. Shares [`UnsafeBlock`]
    /// with the statement form the same way `Expr::If` shares `IfStmt`.
    Unsafe(Box<UnsafeBlock>),
    /// `commit { ... }` used where a value is expected (roadmap Phase 4e).
    Commit(Box<CommitBlock>),
    /// `parallel { ... }` used where a value is expected. Shares
    /// [`ParallelBlock`] with `Stmt::Parallel`.
    Parallel(Box<ParallelBlock>),
    /// `transfer(expr)` — ownership transfer of a `TransferableResource`.
    Transfer(TransferExpr),
    /// `(a, b, ...)` — a tuple literal (roadmap Phase 3b).
    Tuple(TupleExpr),
    /// `spawn expr` or `spawn { ... }`, a dynamic branch owned by the nearest
    /// concurrent scope.
    Spawn(SpawnExpr),
}

// The AST represents literal data textually rather than as IEEE values and
// every remaining node is a finite source tree, so expression equality is
// reflexive and supports Eq wherever a type expression owns an Expr.
impl Eq for Expr {}

/// The body of a [`SpawnExpr`].
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SpawnBody {
    Expr(Box<Expr>),
    Block(Block),
}

/// A dynamic branch expression.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SpawnExpr {
    pub body: SpawnBody,
    pub span: Span,
}

/// `expr as Type`, `expr as? Type`, or `<Type>expr`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CastExpr {
    pub expr: Box<Expr>,
    pub target: TypeRef,
    /// `true` for the nullable form `as?`.
    pub optional: bool,
    pub span: Span,
}

/// `expr satisfies Type`: a checked expression that keeps the original type.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SatisfiesExpr {
    pub expr: Box<Expr>,
    pub target: TypeRef,
    pub span: Span,
}

/// `transfer(expr)` — ownership transfer of a `TransferableResource`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TransferExpr {
    pub expr: Box<Expr>,
    pub span: Span,
}

impl Expr {
    pub fn span(&self) -> Span {
        match self {
            Expr::Int(e) => e.span,
            Expr::Float(e) => e.span,
            Expr::Duration(e) => e.span,
            Expr::Regex(e) => e.span,
            Expr::Char(e) => e.span,
            Expr::Str(e) => e.span,
            Expr::Bool(e) => e.span,
            Expr::Null(e) => e.span,
            Expr::Path(i) => i.span,
            Expr::Unary(e) => e.span,
            Expr::Binary(e) => e.span,
            Expr::Call(e) => e.span,
            Expr::Range(e) => e.span,
            Expr::Collection(e) => e.span,
            Expr::Object(e) => e.span,
            Expr::If(e) => e.span,
            Expr::This(e) => e.span,
            Expr::Super(e) => e.span,
            Expr::Field(e) => e.span,
            Expr::Index(e) => e.span,
            Expr::Slice(e) => e.span,
            Expr::Ternary(e) => e.span,
            Expr::Increment(e) => e.span,
            Expr::Match(e) => e.span,
            Expr::Lambda(e) => e.span,
            Expr::Variant(e) => e.span,
            Expr::Println(e) => e.span,
            Expr::Cast(e) => e.span,
            Expr::Satisfies(e) => e.span,
            Expr::Interpolated(e) => e.span,
            Expr::Unsafe(e) => e.span,
            Expr::Commit(e) => e.span,
            Expr::Parallel(e) => e.span,
            Expr::Transfer(e) => e.span,
            Expr::Tuple(e) => e.span,
            Expr::Spawn(e) => e.span,
        }
    }
}

/// One piece of an interpolated string literal, in the order it was written.
// Expressions are the primary payload; retain the existing inline visitor shape.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum InterpolatedPart {
    /// Text between `{...}` sections, with escapes already resolved.
    Literal(String),
    /// One `{expr}` section.
    Expr(Expr),
}

/// `"text {expr} more text"`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct InterpolatedStrExpr {
    pub parts: Vec<InterpolatedPart>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NullLit {
    pub span: Span,
}

/// `start..end`, `start..=end`, `start..end:step` or `start..=end:step`
/// (`range-syntax-and-collection-expansion`).
///
/// The legacy second-`..` step spelling (`start..end..step`) is still parsed
/// for recovery but reported as a migration warning.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RangeExpr {
    pub start: Box<Expr>,
    pub end: Box<Expr>,
    /// The distance between elements, `None` when the source did not write
    /// one (which means `+1` for an ascending range and `-1` for a
    /// descending one).
    pub step: Option<Box<Expr>>,
    /// `..=` includes the endpoint; `..` does not.
    pub inclusive: bool,
    /// Whether each operand was written as an explicitly braced `{ expr }`.
    /// A non-literal operand must be braced; these flags let the checker
    /// tell a missing brace from a type error. `step_braced` is `false`
    /// when no step was written.
    pub start_braced: bool,
    pub end_braced: bool,
    pub step_braced: bool,
    pub span: Span,
}

/// `(a, b, ...)` — a tuple literal (roadmap Phase 3b).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TupleExpr {
    pub elements: Vec<Expr>,
    pub span: Span,
}

/// `[e0, e1, ...]` — a collection literal
/// (`range-syntax-and-collection-expansion`).
///
/// Elements are evaluated left to right. An [`Expr::Range`] element expands
/// into its generated sequence in place; there is no nested-range escape
/// hatch. An explicit spread element (`...expr`) expands its `Iterable<T>`
/// source in place. An empty literal (`[]`) is valid.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CollectionLiteralExpr {
    pub elements: Vec<CollectionElement>,
    pub span: Span,
}

/// One element of a collection literal: a scalar expression or an explicit
/// spread (`...expr`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CollectionElement {
    Scalar(Expr),
    Spread(SpreadElement),
}

impl CollectionElement {
    pub fn span(&self) -> Span {
        match self {
            CollectionElement::Scalar(e) => e.span(),
            CollectionElement::Spread(s) => s.span,
        }
    }
}

/// `...expr` in a call argument or a collection literal.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SpreadElement {
    pub expr: Expr,
    pub span: Span,
}

/// One element of a record/object literal.
// These AST variants intentionally keep their current inline representation.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ObjectLiteralElement {
    Field(ObjectLiteralField),
    Spread(SpreadElement),
}

impl ObjectLiteralElement {
    pub fn span(&self) -> Span {
        match self {
            ObjectLiteralElement::Field(f) => f.span,
            ObjectLiteralElement::Spread(s) => s.span,
        }
    }
}

/// `field: value` in a record/object literal.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ObjectLiteralField {
    /// The static key spelling. Quoted string keys are stored here without
    /// quotes; interpolated keys use an empty placeholder and `dynamic_key`.
    pub name: Ident,
    /// A runtime-computed key, such as `"{name}"`.
    pub dynamic_key: Option<Expr>,
    pub value: Expr,
    pub span: Span,
}

/// `{ ...source, field: value, ... }` — a record/object literal.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ObjectLiteralExpr {
    pub elements: Vec<ObjectLiteralElement>,
    pub span: Span,
}

/// `this`
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ThisExpr {
    pub span: Span,
}

/// `super` or `TraitName.super`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SuperExpr {
    /// When `Some`, this is the `TraitName` in `TraitName.super`.
    pub trait_name: Option<Ident>,
    pub span: Span,
}

/// `object.field` or `object?.field`
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FieldExpr {
    pub object: Box<Expr>,
    pub name: Ident,
    /// Written `?.`: the whole access produces `null` when the object is
    /// absent, instead of reading through it.
    pub safe: bool,
    /// The written separator. `::` selects a member published by an imported
    /// module; semantic resolution is intentionally deferred to package work.
    pub access: FieldAccess,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FieldAccess {
    Dot,
}

/// `receiver[index]` (roadmap Phase 4e, `fase-4e-native-slice`, design D5) —
/// a general postfix index expression. The grammar accepts any receiver;
/// only the checker decides which receiver types actually support it
/// (today, `NativeSlice<T>`/`NativeSliceMut<T>`), through an explicitly
/// extensible dispatch table Phase 7's `Array<T>`/`List<T>` can register
/// into later.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IndexExpr {
    pub receiver: Box<Expr>,
    pub index: Box<Expr>,
    pub span: Span,
}

/// `receiver[start:end:step]` (roadmap Phase 7, `String` slicing) — each
/// part is optional, so `s[:]`, `s[::2]` and `s[1:]` all parse.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SliceExpr {
    pub receiver: Box<Expr>,
    pub start: Option<Box<Expr>>,
    pub end: Option<Box<Expr>>,
    pub step: Option<Box<Expr>>,
    pub span: Span,
}

/// `condition ? when_true : when_false`
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TernaryExpr {
    pub condition: Box<Expr>,
    pub when_true: Box<Expr>,
    pub when_false: Box<Expr>,
    /// The `?`, so a diagnostic can point at the operator and not the whole
    /// expression.
    pub op_span: Span,
    pub span: Span,
}

/// `i++`, `++i`, `i--` or `--i` in expression position.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IncrementExpr {
    /// The place being incremented. It must be assignable and mutable.
    pub target: AssignTarget,
    pub op: IncrementOp,
    pub fix: IncrementFix,
    pub op_span: Span,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IncrementOp {
    /// `++`
    Increment,
    /// `--`
    Decrement,
}

impl IncrementOp {
    pub const fn as_str(self) -> &'static str {
        match self {
            IncrementOp::Increment => "++",
            IncrementOp::Decrement => "--",
        }
    }

    /// The binary operation the increment stands for.
    pub const fn as_binary(self) -> BinaryOp {
        match self {
            IncrementOp::Increment => BinaryOp::Add,
            IncrementOp::Decrement => BinaryOp::Sub,
        }
    }
}

/// Which value the expression produces, per `ZIRK_LANGUAGE_SPEC.md` section 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IncrementFix {
    /// `++i`: the operand is updated first and the expression is the new value.
    Prefix,
    /// `i++`: the expression is the previous value and the operand is updated
    /// afterwards.
    Postfix,
}

/// One acquisition clause of a (possibly grouped) `match ... with`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MatchAcquisition {
    pub expr: Box<Expr>,
    pub binding: Ident,
}

/// `match scrutinee { arms }`, or `match scrutinee with binding { arms }`
/// (roadmap Phase 4c, `docs/ERROR_RESOURCE_PERMISSION_SEMANTICS.md` section
/// 4): the `with` form owns whichever arm's pattern binds `with_binding`'s
/// name and closes it — calling its `Resource<E>` `close()` — on every exit
/// from that arm, normal or not.
///
/// The grouped form stores its clauses in `acquisitions`, a single `body` and
/// an optional `error` branch. When `acquisitions` is empty the single form is
/// used and `scrutinee`/`with_binding`/`arms` carry the original structure.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MatchExpr {
    pub scrutinee: Box<Expr>,
    pub with_binding: Option<Ident>,
    pub arms: Vec<MatchArm>,
    pub acquisitions: Vec<MatchAcquisition>,
    pub body: Option<Box<ArmBody>>,
    pub error: Option<Box<MatchArm>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub body: ArmBody,
    pub span: Span,
}

/// The body of a `match` arm.
// These AST variants intentionally keep their current inline representation.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ArmBody {
    Expr(Expr),
    Block(Block),
}

impl ArmBody {
    pub fn span(&self) -> Span {
        match self {
            ArmBody::Expr(e) => e.span(),
            ArmBody::Block(b) => b.span,
        }
    }
}

/// What [`Pattern::is_irrefutable`] needs to know about a matched type.
pub enum PatternShape<T> {
    /// The value may be `null`.
    Nullable,
    /// A tuple, with its element types.
    Tuple(Vec<T>),
    /// An ordered collection of one element type.
    Elements(T),
    /// A type that is already in error.
    Unknown,
    Other,
}

/// A pattern of a `match` arm.
///
/// Destructuring and patterns over unions need records and unions, which are
/// Phase 3. This phase covers what a closed set of constructors needs in order
/// for exhaustiveness to mean something.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Pattern {
    /// `_`
    Wildcard(Span),
    /// A name, which binds the scrutinee.
    Binding(Ident),
    /// `Direction.North`
    Variant(VariantPattern),
    Int(IntLit),
    Float(FloatLit),
    Duration(DurationLit),
    Str(StrLit),
    Char(CharLit),
    Bool(BoolLit),
    Null(NullLit),
    Tuple(TuplePattern),
    /// `[first, ...rest]` — a collection pattern with an optional final rest
    /// binding.
    Collection(CollectionPattern),
    /// `{ id, ...details }` — an object pattern with optional field bindings and
    /// an optional final rest binding.
    Object(ObjectPattern),
    /// `re'pattern' name?` — matches a `String` scrutinee against the regex
    /// and optionally binds the resulting `Regex.Match` to `name`.
    Regex(RegexPattern),
    /// A deterministic constructor call used as an exact value pattern,
    /// such as `Date(2026, 12, 25)` or `Time(9, 30)`.
    Constant(Expr),
}

/// `re'pattern' name?` in pattern position (roadmap Phase 7, `zirk-regex`
/// "Regex integration in match statements").
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RegexPattern {
    /// The source pattern, escapes intact (same payload a `RegexLit`
    /// expression carries).
    pub pattern: String,
    /// The name the `Regex.Match` binds to inside the arm, if written.
    pub binding: Option<Ident>,
    pub span: Span,
}

impl Pattern {
    pub fn span(&self) -> Span {
        match self {
            Pattern::Wildcard(s) => *s,
            Pattern::Binding(i) => i.span,
            Pattern::Variant(v) => v.span,
            Pattern::Int(l) => l.span,
            Pattern::Float(l) => l.span,
            Pattern::Duration(l) => l.span,
            Pattern::Str(l) => l.span,
            Pattern::Char(l) => l.span,
            Pattern::Bool(l) => l.span,
            Pattern::Null(l) => l.span,
            Pattern::Tuple(t) => t.span,
            Pattern::Collection(c) => c.span,
            Pattern::Object(r) => r.span,
            Pattern::Regex(r) => r.span,
            Pattern::Constant(e) => e.span(),
        }
    }

    /// Whether this pattern matches every value of `ty`, described by
    /// `shape`. It depends on the type: a tuple or collection pattern never
    /// matches `null`, at any depth.
    pub fn is_irrefutable<T: Copy>(&self, ty: T, shape: &impl Fn(T) -> PatternShape<T>) -> bool {
        match self {
            Pattern::Wildcard(_) | Pattern::Binding(_) => true,
            Pattern::Tuple(t) => match shape(ty) {
                PatternShape::Tuple(elements) => {
                    elements.len() == t.elements.len()
                        && t.elements
                            .iter()
                            .zip(elements)
                            .all(|(p, element)| p.is_irrefutable(element, shape))
                }
                PatternShape::Unknown => true,
                _ => false,
            },
            Pattern::Collection(c) => {
                c.rest.is_some()
                    && match shape(ty) {
                        PatternShape::Elements(element) => {
                            c.elements.iter().all(|p| p.is_irrefutable(element, shape))
                        }
                        PatternShape::Nullable => false,
                        PatternShape::Unknown => true,
                        _ => c
                            .elements
                            .iter()
                            .all(|p| matches!(p, Pattern::Wildcard(_) | Pattern::Binding(_))),
                    }
            }
            Pattern::Object(r) => {
                !matches!(shape(ty), PatternShape::Nullable)
                    && r.fields.iter().all(|f| f.is_irrefutable())
                    && r.rest.is_some()
            }
            _ => false,
        }
    }

    /// The name bound by a simple binding pattern, if any.
    pub fn binding_name(&self) -> Option<&str> {
        match self {
            Pattern::Binding(i) => Some(&i.name),
            _ => None,
        }
    }
}

impl ObjectPatternField {
    /// A record field pattern (`name` or `field: binding`) is always
    /// irrefutable: it binds one name.
    pub fn is_irrefutable(&self) -> bool {
        true
    }
}

/// `Direction.North` in expression position.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct VariantExpr {
    pub enum_name: Ident,
    pub variant: Ident,
    pub span: Span,
}

/// `Direction.North` in pattern position, or `Shape.Circle(radius)`
/// destructuring an algebraic variant's associated data.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct VariantPattern {
    pub enum_name: Ident,
    pub variant: Ident,
    /// One pattern per associated field, in declaration order. Empty for a
    /// traditional variant or a bare algebraic variant with no data.
    pub bindings: Vec<Pattern>,
    pub span: Span,
}

/// `(a, b)` in pattern position — one pattern per element, in source order.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TuplePattern {
    pub elements: Vec<Pattern>,
    pub span: Span,
}

/// `[first, ...rest]` in pattern position — one pattern per scalar element
/// and an optional final `...rest` binding.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CollectionPattern {
    pub elements: Vec<Pattern>,
    /// Final `...rest` binding, if present.
    pub rest: Option<Ident>,
    pub span: Span,
}

/// `{ id, name: n, ...details }` in pattern position — a fixed field selection
/// and an optional final `...rest` binding that collects the remaining fields.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ObjectPattern {
    pub fields: Vec<ObjectPatternField>,
    /// Final `...rest` binding, if present.
    pub rest: Option<Ident>,
    pub span: Span,
}

/// One field of a record pattern. The shorthand `name` binds `name` to the
/// field `name`; the long form `field: binding` binds `binding` to `field`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ObjectPatternField {
    pub name: Ident,
    pub binding: Option<Ident>,
    pub span: Span,
}

/// A lambda, which is a function value.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LambdaExpr {
    pub params: Vec<Param>,
    pub return_type: TypeRef,
    pub body: Box<LambdaBody>,
    pub span: Span,
}

// Lambda bodies intentionally preserve the same inline shape as match arms.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum LambdaBody {
    Expr(Expr),
    Block(Block),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IntLit {
    /// Value already normalized, without separators. Stored as `i128` so
    /// overflow of the destination type can be detected in `zirk-sema` instead
    /// of being lost while parsing.
    pub value: i128,
    pub span: Span,
}

/// A duration literal, stored as nanoseconds.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DurationLit {
    pub nanos: i64,
    pub span: Span,
}

/// A regex literal, stored as the source pattern.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RegexLit {
    pub pattern: String,
    pub span: Span,
}

/// A fractional or scientific literal (roadmap Phase 3b).
///
/// The text is kept as written rather than parsed to `f64` here, for the
/// same reason `zirk_lexer::NumberLit` does: the checker chooses the width,
/// and a `Float128` value may exceed what a host `f64` represents exactly —
/// parsing here would decide, in the wrong layer, a precision the target
/// type may not lose. `zirk-codegen-llvm` parses this same text once, at
/// its own destination width, through LLVM's own literal parser.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FloatLit {
    /// Digits, decimal point and exponent as written, without `_` or a width
    /// suffix.
    pub text: String,
    /// The explicit suffix, such as the `f32` of `1.5f32`, if the literal
    /// wrote one.
    pub width: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StrLit {
    /// Contents with escapes already resolved.
    pub value: String,
    pub span: Span,
}

/// A character literal (roadmap Phase 3b): exactly one Unicode grapheme.
///
/// Whether the content is exactly one grapheme is not decided by the lexer
/// (`zirk_lexer::character()`'s own doc comment) — that is `zirk-sema`'s
/// `check_char_literal`, which needs Unicode segmentation the lexer does not
/// have.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CharLit {
    pub value: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BoolLit {
    pub value: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UnaryExpr {
    pub op: UnaryOp,
    pub operand: Box<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UnaryOp {
    /// `-x`
    Neg,
    /// `!x`
    Not,
    /// `~x`
    BitNot,
}

impl UnaryOp {
    pub const fn as_str(self) -> &'static str {
        match self {
            UnaryOp::Neg => "-",
            UnaryOp::Not => "!",
            UnaryOp::BitNot => "~",
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BinaryExpr {
    pub op: BinaryOp,
    pub left: Box<Expr>,
    pub right: Box<Expr>,
    /// Location of the operator, so type diagnostics can point at it.
    pub op_span: Span,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    And,
    Or,
    /// `is`, which asks whether two references name the same instance.
    ///
    /// Distinct from `==`: that one compares content, and two objects may hold
    /// the same content while being different objects — which is exactly the
    /// difference this operator exists to make visible.
    Is,
    /// `key in object`, a runtime or statically understood property-presence test.
    In,
    /// `??`, which yields the left operand unless it is null.
    Coalesce,
    /// `&`
    BitAnd,
    /// `|`
    BitOr,
    /// `^`
    BitXor,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
}

impl BinaryOp {
    pub const fn as_str(self) -> &'static str {
        use BinaryOp::*;
        match self {
            Is => "is",
            In => "in",
            Add => "+",
            Sub => "-",
            Mul => "*",
            Div => "/",
            Rem => "%",
            Eq => "==",
            NotEq => "!=",
            Lt => "<",
            LtEq => "<=",
            Gt => ">",
            GtEq => ">=",
            And => "&&",
            Or => "||",
            Coalesce => "??",
            BitAnd => "&",
            BitOr => "|",
            BitXor => "^",
            Shl => "<<",
            Shr => ">>",
        }
    }

    /// Whether the operator produces a `Boolean` regardless of its operand
    /// types.
    pub const fn yields_boolean(self) -> bool {
        use BinaryOp::*;
        matches!(self, Eq | NotEq | Lt | LtEq | Gt | GtEq | And | Or | In)
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CallExpr {
    /// What is being called.
    ///
    /// An expression rather than a name, because a closure held in a variable
    /// is called the same way a function is.
    pub callee: Box<Expr>,
    /// Explicit type arguments on a generic callable, when written as
    /// `identity<Int32>(value)` or `Parser.parse<MyRecord>(text)`.
    pub type_args: Vec<TypeRef>,
    pub args: Vec<Arg>,
    pub span: Span,
}

/// One argument of a call.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Arg {
    /// Present for `name: value`, which matches by name instead of position.
    pub name: Option<Ident>,
    pub value: Expr,
    /// `...value` — expand the iterable into positional arguments.
    pub is_spread: bool,
    pub span: Span,
}

impl Arg {
    /// A plain positional argument.
    pub fn positional(value: Expr) -> Self {
        Self {
            name: None,
            span: value.span(),
            value,
            is_spread: false,
        }
    }

    /// The `...` of `next(...)`, which stands for every argument the
    /// decorated target received. The parser accepts it only there, and
    /// decorator expansion replaces it before the program is checked.
    pub fn forwarded(span: Span) -> Self {
        Self {
            name: None,
            value: Expr::Path(Ident::new("...", span)),
            is_spread: true,
            span,
        }
    }

    /// Whether this is the argument built by [`Self::forwarded`].
    pub fn is_forwarded(&self) -> bool {
        self.is_spread && matches!(&self.value, Expr::Path(path) if path.name == "...")
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PrintlnExpr {
    /// Arguments are evaluated and printed from left to right.
    pub args: Vec<Expr>,
    /// `true` for `println`, `false` for `print`.
    pub newline: bool,
    /// Compiler-verified standard stream that owns this operation. `None`
    /// denotes the opened-member spelling; semantic analysis resolves it to
    /// `stdout` or `stderr` before lowering.
    pub stream: Option<String>,
    /// `true` only for the opened `println(...)`/`print(...)` spelling; the
    /// checker then requires an imported module to have published it.
    pub requires_import: bool,
    pub span: Span,
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Span = Span::new(0, 1);

    #[test]
    fn every_statement_exposes_its_span() {
        let stmts = vec![
            Stmt::Return(ReturnStmt {
                value: None,
                span: S,
            }),
            Stmt::Block(Block {
                statements: vec![],
                span: S,
            }),
            Stmt::Concurrent(ConcurrentBlock {
                body: Block {
                    statements: vec![],
                    span: S,
                },
                bindings: vec![],
                span: S,
            }),
            Stmt::Expr(ExprStmt {
                expr: Expr::Bool(BoolLit {
                    value: true,
                    span: S,
                }),
                span: S,
            }),
        ];

        for stmt in stmts {
            assert_eq!(stmt.span(), S);
        }
    }

    #[test]
    fn every_expression_exposes_its_span() {
        let exprs = vec![
            Expr::Int(IntLit { value: 1, span: S }),
            Expr::Str(StrLit {
                value: "a".into(),
                span: S,
            }),
            Expr::Bool(BoolLit {
                value: false,
                span: S,
            }),
            Expr::Path(Ident::new("x", S)),
            Expr::Spawn(SpawnExpr {
                body: SpawnBody::Expr(Box::new(Expr::Path(Ident::new("work", S)))),
                span: S,
            }),
        ];

        for expr in exprs {
            assert_eq!(expr.span(), S);
        }
    }

    #[test]
    fn comparison_and_logical_operators_yield_boolean() {
        for op in [
            BinaryOp::Eq,
            BinaryOp::Lt,
            BinaryOp::GtEq,
            BinaryOp::And,
            BinaryOp::Or,
        ] {
            assert!(op.yields_boolean(), "for `{}`", op.as_str());
        }
    }

    #[test]
    fn arithmetic_operators_do_not_yield_boolean() {
        for op in [BinaryOp::Add, BinaryOp::Sub, BinaryOp::Mul, BinaryOp::Rem] {
            assert!(!op.yields_boolean(), "for `{}`", op.as_str());
        }
    }
}

/// The variable in which generated checks gather the rules that an object does
/// not follow.
pub const VALIDATION_ISSUES: &str = "__zirk_internal_validation_issues";

/// The name a declaration was written with, without the package qualifier the
/// loader adds to keep a library's declaration apart from another package's
/// (`std_http$HTTPStatus`).
pub fn declared_name(name: &str) -> &str {
    name.rsplit_once('$').map_or(name, |(_, written)| written)
}
