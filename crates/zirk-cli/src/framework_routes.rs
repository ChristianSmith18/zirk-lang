//! Generation of the typed HTTP route table from checked framework metadata.
//!
//! Each route is first resolved into a complete description or a
//! [`RouteFailure`], and only complete descriptions are written out. A program
//! that asks for the route table therefore serves every route it declares or
//! does not compile; no route is left out silently.

use std::collections::{BTreeSet, HashMap};

use zirk_decorators::{
    ProviderConstructionStep, ProviderScope, RouteParameterBinding, RouteValidator,
};
use zirk_diagnostics::{Code, Diagnostic, SourceMap, Span};

use crate::component_templates::zirk_string_literal;
use crate::frontend::{
    FRAMEWORK_ROUTE_FACTORY, is_framework_route_placeholder, portable_component_field,
    portable_framework_string, provider_declaration_file, relative_import_path,
};
use crate::zpkg::{
    PortableFrameworkRecord, PortableFrameworkValue, PortableRouteParameterBinding,
    PortableSourceRange, find_portable_source,
};

/// A generated class that holds the providers of one scope.
pub(crate) struct ScopeContainer<'a> {
    pub type_name: &'a str,
    pub create_name: &'a str,
    pub holds_resources: bool,
}

/// What the provider generator already knows when it writes the routes.
pub(crate) struct RouteContext<'a> {
    pub program: &'a zirk_ast::Program,
    pub sources: &'a SourceMap,
    pub generated_file_name: &'a str,
    pub checked: &'a zirk_sema::CheckedProgram,
    pub metadata_graph: &'a [PortableFrameworkRecord],
    pub factory_effects: &'a HashMap<String, Vec<String>>,
    pub route_parameter_bindings: &'a [PortableRouteParameterBinding],
    pub steps: &'a [ProviderConstructionStep],
    pub indices: &'a HashMap<String, usize>,
    pub value_types: &'a HashMap<String, String>,
    pub application: Option<ScopeContainer<'a>>,
    pub request: Option<ScopeContainer<'a>>,
    pub local_package: &'a str,
    /// Set when the program calls the generated route table. Without that
    /// call the routes are only metadata, and nothing is being served.
    pub requires_every_route: bool,
}

/// Why the generated provider and route source could not be written.
pub(crate) enum GenerationFailure {
    Container(String),
    Routes(Vec<RouteFailure>),
}

impl From<String> for GenerationFailure {
    fn from(error: String) -> Self {
        Self::Container(error)
    }
}

/// One declared route the server would not be able to dispatch.
pub(crate) struct RouteFailure {
    route: String,
    cause: String,
    help: String,
    package: String,
    source: PortableSourceRange,
}

impl RouteFailure {
    pub(crate) fn into_diagnostic(self, sources: &SourceMap) -> Diagnostic {
        let diagnostic = Diagnostic::error(
            Code::new("E0497"),
            format!("route `{}` cannot be served", self.route),
        )
        .with_cause(self.cause)
        .with_help(self.help);
        match find_portable_source(sources, &self.package, &self.source.file) {
            Some(file) => {
                let span = Span::in_file(file, self.source.start, self.source.end);
                diagnostic
                    .at(sources.location(span))
                    .with_snippet(sources.snippet(span))
            }
            None => diagnostic,
        }
    }
}

/// The routes that no function or method would answer. A route that a class
/// declares for one of its public methods already belongs to that method.
pub(crate) fn routes_without_a_handler(records: &[PortableFrameworkRecord]) -> Vec<RouteFailure> {
    records
        .iter()
        .filter(|record| {
            record.schema == "route"
                && !matches!(record.target_kind.as_str(), "function" | "method")
        })
        .map(|record| {
            let route = record.target.declaration.clone();
            let (cause, help) = if record.target_kind == "class" {
                (
                    format!("its handler is not a public method of `{route}`"),
                    "name one of the public methods of the class as the handler",
                )
            } else {
                (
                    format!("it is declared on a {}", record.target_kind),
                    "declare the route on a function or a method",
                )
            };
            RouteFailure {
                route,
                cause,
                help: help.to_owned(),
                package: record.target.package.clone(),
                source: record.target_source.clone(),
            }
        })
        .collect()
}

/// The limits of the text the generated table reads from a request.
const MAX_QUERY_BYTES: usize = 16 * 1024;
const MAX_FIELDS: usize = 128;
const MAX_SCALAR_BYTES: usize = 8 * 1024;
const MAX_BODY_BYTES: usize = 1024 * 1024;

/// What the client receives when the handler throws `type_name`.
struct ErrorMapping {
    type_name: String,
    answer: ErrorAnswer,
}

enum ErrorAnswer {
    /// The route declares it.
    Mapped { status: u16, public_message: String },
    /// The error implements `HTTPResponder`.
    Own,
}

/// How the value a handler returns becomes a response.
#[derive(PartialEq, Eq)]
enum Answer {
    Response,
    Text,
    /// A class, or a list of one.
    Json {
        list: bool,
        codec: AnswerCodec,
    },
    Empty,
}

/// How a class is written as JSON.
#[derive(PartialEq, Eq)]
enum AnswerCodec {
    /// It has no codec: its public fields.
    Fields,
    /// It is its own `JSONCodec`.
    Itself,
    /// The expression that creates its codec.
    Declared(String),
}

/// Decides how a route answers with the value its handler returns.
fn resolve_answer(
    context: &RouteContext<'_>,
    returns: zirk_sema::Type,
    imports: &mut BTreeSet<String>,
) -> Result<Answer, ArgumentFailure> {
    let checked = context.checked;
    let refuse = || {
        (
            format!("the handler returns `{}`", checked.describe_type(returns)),
            "return a class, a list of a class, `String`, `Void`, or `HTTPResponse`".to_owned(),
        )
    };
    let (element, list) = match returns.base {
        _ if returns.nullable => return Err(refuse()),
        zirk_sema::Base::Void => return Ok(Answer::Empty),
        zirk_sema::Base::String => return Ok(Answer::Text),
        _ if checked.describe_type(returns).ends_with("HTTPResponse") => {
            return Ok(Answer::Response);
        }
        zirk_sema::Base::List(id) => (checked.list_types[id as usize], true),
        _ => (returns, false),
    };
    if element.nullable
        || !matches!(
            element.base,
            zirk_sema::Base::Class(_) | zirk_sema::Base::Instance(_)
        )
    {
        return Err(refuse());
    }
    imports.insert("import { JSON } from std.json;".to_owned());
    let name = checked.describe_type(element);
    let codecs = json_codecs(checked, context.sources, &name);
    let codec = if codecs.is_empty() {
        AnswerCodec::Fields
    } else if codecs.iter().any(|codec| codec.name == name) {
        AnswerCodec::Itself
    } else {
        match body_codec(checked, context.sources, &name) {
            Ok(BodyCodec::Declared(codec)) => {
                let import = class_import(context, codec).filter(|_| codec.shared);
                imports.insert(import.ok_or_else(|| {
                    (
                        format!(
                            "the handler returns `{name}`, written by `{}`, which is not shared",
                            codec.name
                        ),
                        format!("declare it as `share class {}`", codec.name),
                    )
                })?);
                AnswerCodec::Declared(format!("{}()", codec.name))
            }
            Ok(BodyCodec::Generated) => AnswerCodec::Itself,
            Err(cause) => {
                return Err((
                    format!("the handler returns `{name}`, {cause}"),
                    "keep one codec class without constructor parameters, or return `HTTPResponse`"
                        .to_owned(),
                ));
            }
        }
    };
    // A subclass with its own codec would write itself in place of the class.
    if codec == AnswerCodec::Itself
        && let zirk_sema::Base::Class(id) = element.base
        && let Some(other) = subclasses(checked, id)
            .find(|other| !json_codecs(checked, context.sources, &other.name).is_empty())
    {
        return Err((
            format!(
                "the handler returns `{name}`, {}",
                shows_more(other, &checked.classes[id as usize])
            ),
            "return the subclass, or `HTTPResponse`".to_owned(),
        ));
    }
    if codec == AnswerCodec::Fields {
        only_declared_fields(checked, context.sources, element).map_err(|cause| {
            (
                format!("the handler returns `{name}`, {cause}"),
                format!(
                    "say what the client receives: declare `share class {name} implements JSONCodec<{name}>`, or return `HTTPResponse`"
                ),
            )
        })?;
    }
    Ok(Answer::Json { list, codec })
}

/// The classes that extend a class, directly or not.
fn subclasses(
    checked: &zirk_sema::CheckedProgram,
    class: u32,
) -> impl Iterator<Item = &zirk_sema::ClassType> {
    checked.classes.iter().filter(move |other| {
        std::iter::successors(other.base, |base| checked.classes[*base as usize].base)
            .any(|base| base == class)
    })
}

fn shows_more(subclass: &zirk_sema::ClassType, class: &zirk_sema::ClassType) -> String {
    format!(
        "and `{}`, which extends `{}`, would show more than `{}` declares",
        subclass.name, class.name, class.name
    )
}

/// Checks that writing the public fields of `returned` shows only what its
/// type declares. `JSON.stringify` writes the object it finds, so a subclass
/// would add its own fields, and a class with a codec would skip that codec.
fn only_declared_fields(
    checked: &zirk_sema::CheckedProgram,
    sources: &SourceMap,
    returned: zirk_sema::Type,
) -> Result<(), String> {
    let mut pending = vec![returned.base];
    let mut seen = Vec::new();
    while let Some(base) = pending.pop() {
        if seen.contains(&base) {
            continue;
        }
        seen.push(base);
        let id = match base {
            zirk_sema::Base::List(id) => {
                pending.push(checked.list_types[id as usize].base);
                continue;
            }
            zirk_sema::Base::Array(id) => {
                pending.push(checked.array_types[id as usize].base);
                continue;
            }
            zirk_sema::Base::Contract(_)
            | zirk_sema::Base::ContractInstance(_)
            | zirk_sema::Base::Intersection(_)
            | zirk_sema::Base::Object => {
                let name = checked.describe_type(zirk_sema::Type::of(base));
                return Err(format!(
                    "which has a field of type `{name}` that can hold any class"
                ));
            }
            zirk_sema::Base::Class(id) => id,
            zirk_sema::Base::Instance(id) => {
                let instance = &checked.generic_instances[id as usize];
                pending.extend(instance.args.iter().map(|argument| argument.base));
                instance.class
            }
            _ => continue,
        };
        let class = &checked.classes[id as usize];
        if !json_codecs(checked, sources, &class.name).is_empty() {
            return Err(format!(
                "which holds `{}`, and its `JSONCodec` would not be used",
                class.name
            ));
        }
        let shown = |class: &zirk_sema::ClassType| {
            class
                .fields
                .iter()
                .filter(|field| {
                    !field.is_static && field.visibility == zirk_ast::Visibility::Public
                })
                .count()
        };
        for other in subclasses(checked, id) {
            if shown(other) > shown(class) || !json_codecs(checked, sources, &other.name).is_empty()
            {
                return Err(shows_more(other, class));
            }
        }
        pending.extend(
            class
                .fields
                .iter()
                .filter(|field| {
                    !field.is_static && field.visibility == zirk_ast::Visibility::Public
                })
                .map(|field| field.ty.base),
        );
    }
    Ok(())
}

impl Answer {
    /// The statements that call the handler and hand over the response:
    /// `target` is `return` or `response =`.
    fn statement(&self, target: &str, call: &str) -> String {
        let value = "_zirk_route_value";
        // The codec that writes `item`, when the class has one.
        let codec_of = |codec: &AnswerCodec, item: &str| match codec {
            AnswerCodec::Fields => None,
            AnswerCodec::Itself => Some(item.to_owned()),
            AnswerCodec::Declared(codec) => Some(codec.clone()),
        };
        match self {
            Self::Response => format!("{target} {call};"),
            Self::Text => format!("{target} HTTPResponse.from_text(200, {call});"),
            Self::Json { list, codec } => match (codec_of(codec, value), list) {
                (None, _) => format!(
                    "inmut {value} = {call}; {target} HTTPResponse.from_json_text(200, JSON.stringify({value}));"
                ),
                (Some(codec), false) => format!(
                    "inmut {value} = {call}; {target} HTTPResponse.from_json_text(200, JSON.encode({value}, {codec}));"
                ),
                (Some(_), true) => {
                    let codec = codec_of(codec, "item").unwrap_or_default();
                    format!(
                        "mut {value}: List<Dynamic> = List(); for item in {call} {{ {value}.add({codec}.encode(item)); }} {target} HTTPResponse.from_json_text(200, JSON.stringify({value}));"
                    )
                }
            },
            Self::Empty => format!("{call}; {target} HTTPResponse.from_bytes(204, []);"),
        }
    }
}

/// A route with everything the generated table needs.
struct ResolvedRoute<'a> {
    method: &'a str,
    path: &'a str,
    imports: BTreeSet<String>,
    /// The expression that is called with the bound arguments.
    callee: String,
    prelude: Vec<String>,
    arguments: Vec<String>,
    answer: Answer,
    errors: Vec<ErrorMapping>,
    throws: bool,
    has_unmapped_error: bool,
}

/// Appends the factory that builds the route table to `source`.
pub(crate) fn append_route_factory(
    source: &mut String,
    context: &RouteContext<'_>,
    imports: &mut BTreeSet<String>,
) -> Result<(), GenerationFailure> {
    let mut resolved = Vec::new();
    let mut failures = Vec::new();
    for (index, record) in context
        .metadata_graph
        .iter()
        .filter(|record| record.schema == "route")
        .enumerate()
    {
        match resolve_route(context, record, index) {
            Ok(route) => resolved.push(route),
            Err(failure) => failures.push(*failure),
        }
    }
    if context.requires_every_route && !failures.is_empty() {
        return Err(GenerationFailure::Routes(failures));
    }
    if resolved.is_empty() {
        return Ok(());
    }

    imports.insert(
        "import { HTTPRequest, HTTPResponse, HTTPRouteHandler, HTTPRouteParameters } from std.http;"
            .to_owned(),
    );
    let registrations = resolved
        .iter()
        .map(|route| registration(context, route))
        .collect::<Vec<_>>();
    for route in resolved {
        imports.extend(route.imports);
    }

    let application = context
        .application
        .as_ref()
        .map(|scope| {
            format!(
                "mut application: {} = {}(); ",
                scope.type_name, scope.create_name
            )
        })
        .unwrap_or_default();
    source.push_str(&format!(
        "share fn {}(): List<HTTPRouteHandler>{} {{ {application}mut routes: List<HTTPRouteHandler> = List(); {} return routes; }}\n",
        factory_name(context),
        startup_throws(context),
        registrations.join(" ")
    ));
    Ok(())
}

fn factory_name(context: &RouteContext<'_>) -> String {
    let mut name = FRAMEWORK_ROUTE_FACTORY.to_owned();
    let functions = &context.program.functions;
    if functions
        .iter()
        .any(|function| is_framework_route_placeholder(function, context.sources))
    {
        return name;
    }
    while functions.iter().any(|function| function.name.name == name) {
        name.push('_');
    }
    name
}

fn startup_throws(context: &RouteContext<'_>) -> String {
    let effects = context
        .steps
        .iter()
        .filter(|step| step.scope == ProviderScope::Application)
        .filter_map(|step| context.factory_effects.get(step.implementation.stable_id()))
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>();
    if effects.is_empty() {
        String::new()
    } else {
        format!(
            " throws {}",
            effects.into_iter().collect::<Vec<_>>().join(" | ")
        )
    }
}

fn resolve_route<'a>(
    context: &RouteContext<'a>,
    record: &'a PortableFrameworkRecord,
    index: usize,
) -> Result<ResolvedRoute<'a>, Box<RouteFailure>> {
    let fail = |cause: String, help: &str| {
        Box::new(RouteFailure {
            route: record.target.declaration.clone(),
            cause,
            help: help.to_owned(),
            package: record.target.package.clone(),
            source: record.target_source.clone(),
        })
    };
    let checked = context.checked;
    let mut imports = BTreeSet::new();
    let handler = resolve_handler(context, record, index, &mut imports)
        .map_err(|(cause, help): ArgumentFailure| fail(cause, &help))?;
    let field = |name: &str| {
        portable_component_field(&record.descriptor, name)
            .and_then(portable_framework_string)
            .ok_or_else(|| {
                fail(
                    format!("its descriptor has no text field `{name}`"),
                    "emit `method`, `path` and `response_type` in the route descriptor",
                )
            })
    };
    let method = field("method")?;
    let path = field("path")?;
    field("response_type")?;
    // `HTTPResponse` is the transport adapter returned by a generated handler.
    // The descriptor separately declares the body schema consumed by OpenAPI.
    let answer = resolve_answer(context, handler.returns, &mut imports)
        .map_err(|(cause, help)| fail(cause, &help))?;
    let writes_json = matches!(answer, Answer::Json { .. });

    let thrown = handler
        .throws
        .iter()
        .map(|error| checked.describe_type(*error))
        .collect::<Vec<_>>();
    let mut errors = resolve_error_mappings(context, record, &thrown, &fail)?;
    for error in &thrown {
        if !errors.iter().any(|mapping| mapping.type_name == *error) && is_responder(context, error)
        {
            errors.push(ErrorMapping {
                type_name: error.clone(),
                answer: ErrorAnswer::Own,
            });
        }
    }
    // An error is caught before the class it extends.
    errors.sort_by_key(|mapping| std::cmp::Reverse(ancestors(checked, &mapping.type_name)));
    let has_unmapped_error = writes_json
        || thrown
            .iter()
            .any(|error| !errors.iter().any(|mapping| mapping.type_name == *error));

    for mapping in &errors {
        let import = checked
            .classes
            .iter()
            .find(|class| class.name == mapping.type_name)
            .and_then(|class| class_import(context, class))
            .ok_or_else(|| {
                fail(
                    format!(
                        "the generated table cannot import its error `{}`",
                        mapping.type_name
                    ),
                    "declare the error in a module of the program and mark it `share`",
                )
            })?;
        imports.insert(import);
    }

    let mut bindings = context
        .route_parameter_bindings
        .iter()
        .filter(|binding| binding.route.id == record.target.id)
        .collect::<Vec<_>>();
    bindings.sort_by_key(|binding| binding.position);
    let mut prelude = Vec::new();
    let mut arguments = Vec::with_capacity(handler.params.len());
    for (position, parameter) in handler.params.iter().enumerate() {
        let mut at_position = bindings
            .iter()
            .filter(|binding| binding.position as usize == position);
        let (Some(binding), None) = (at_position.next(), at_position.next()) else {
            return Err(fail(
                format!(
                    "parameter `{}` needs exactly one source for its value",
                    parameter.name
                ),
                "decorate every handler parameter with one route binding",
            ));
        };
        let value = resolve_argument(
            context,
            index,
            binding,
            parameter.default,
            &mut prelude,
            &mut imports,
        )
        .map_err(|(cause, help)| {
            Box::new(RouteFailure {
                route: record.target.declaration.clone(),
                cause: format!("parameter `{}` {cause}", binding.label),
                help,
                package: record.target.package.clone(),
                source: parameter_source(context, binding)
                    .unwrap_or_else(|| record.target_source.clone()),
            })
        })?;
        arguments.push(value);
    }

    Ok(ResolvedRoute {
        method,
        path,
        imports,
        callee: handler.callee,
        prelude,
        arguments,
        answer,
        errors,
        // Writing the JSON can fail too.
        throws: !thrown.is_empty() || writes_json,
        has_unmapped_error,
    })
}

/// The function or method that answers a route.
struct Handler<'a> {
    callee: String,
    params: Vec<HandlerParameter<'a>>,
    returns: zirk_sema::Type,
    throws: Vec<zirk_sema::Type>,
}

struct HandlerParameter<'a> {
    name: &'a str,
    default: Option<&'a zirk_ast::Expr>,
}

fn handler_parameters(params: &[zirk_ast::Param]) -> Vec<HandlerParameter<'_>> {
    params
        .iter()
        .map(|parameter| HandlerParameter {
            name: &parameter.name.name,
            default: parameter.default.as_ref(),
        })
        .collect()
}

fn resolve_handler<'a>(
    context: &RouteContext<'a>,
    record: &PortableFrameworkRecord,
    index: usize,
    imports: &mut BTreeSet<String>,
) -> Result<Handler<'a>, ArgumentFailure> {
    let name = &record.target.declaration;
    let missing = || {
        (
            "its handler is not part of the program".to_owned(),
            "import the module that declares the handler".to_owned(),
        )
    };
    match record.target_kind.as_str() {
        "function" => {
            let signature = context.checked.functions.get(name).ok_or_else(missing)?;
            let declaration = context
                .program
                .functions
                .iter()
                .find(|function| {
                    function.name.name == *name && function.name.span.file == signature.span.file
                })
                .ok_or_else(missing)?;
            let source = handler_import_source(context, record).ok_or_else(|| {
                (
                    "the generated table cannot import its handler".to_owned(),
                    "declare the handler in a module of the program and mark it `share`".to_owned(),
                )
            })?;
            let callee = format!("_zirk_framework_route_{index}");
            imports.insert(format!("import {{ {name} -> {callee} }} from {source};"));
            Ok(Handler {
                callee,
                params: handler_parameters(&declaration.params),
                returns: signature.returns,
                throws: signature.throws.clone(),
            })
        }
        "method" => {
            let (class, method) = find_method(context, record).ok_or_else(missing)?;
            let class_name = &class.name.name;
            let reject = |cause: String, help: &str| Err((cause, help.to_owned()));
            if method.is_static || !method.type_params.is_empty() || method.body.is_none() {
                return reject(
                    format!("`{class_name}.{name}` is static, generic or abstract"),
                    "declare the route on an ordinary method",
                );
            }
            if method.visibility != zirk_ast::Visibility::Public {
                return reject(
                    format!("`{class_name}.{name}` is not public"),
                    "remove `private` or `protected` from the handler",
                );
            }
            let info = context
                .checked
                .classes
                .iter()
                .find(|checked| checked.span == class.name.span)
                .and_then(|checked| checked.method(name))
                .ok_or_else(missing)?;
            let instance = resolve_provider(context, class_name)?;
            Ok(Handler {
                callee: format!("{instance}.{name}"),
                params: handler_parameters(&method.params),
                returns: info.returns,
                throws: info.throws.clone(),
            })
        }
        kind => Err((
            format!("it is declared on a {kind}"),
            "declare the route on a function or a method".to_owned(),
        )),
    }
}

/// The method a route decorates, found by its place in the source because
/// several classes can have a method with the same name.
fn find_method<'a>(
    context: &RouteContext<'a>,
    record: &PortableFrameworkRecord,
) -> Option<(&'a zirk_ast::ClassDecl, &'a zirk_ast::MethodDecl)> {
    let source = &record.target_source;
    let file = find_portable_source(context.sources, &record.target.package, &source.file)?;
    context.program.classes.iter().find_map(|class| {
        let method = class
            .methods
            .iter()
            .find(|method| method.span == Span::in_file(file, source.start, source.end))?;
        Some((class, method))
    })
}

/// The import of a class that generated code names.
fn class_import(context: &RouteContext<'_>, class: &zirk_sema::ClassType) -> Option<String> {
    let file = context.sources.file(class.span.file);
    let source = match file.identity() {
        Some(identity)
            if identity.package != "local" && identity.package != context.local_package =>
        {
            let module = identity
                .canonical_module_path
                .strip_prefix("src.")
                .unwrap_or(&identity.canonical_module_path);
            if module == "package" {
                identity.package.clone()
            } else {
                format!("{}::{module}", identity.package)
            }
        }
        _ => format!(
            "\"{}\"",
            relative_import_path(context.generated_file_name, file.name())?
        ),
    };
    Some(format!("import {{ {} }} from {source};", class.name))
}

fn resolve_error_mappings(
    context: &RouteContext<'_>,
    route: &PortableFrameworkRecord,
    thrown: &[String],
    fail: &impl Fn(String, &str) -> Box<RouteFailure>,
) -> Result<Vec<ErrorMapping>, Box<RouteFailure>> {
    let mut mappings = Vec::<ErrorMapping>::new();
    for record in context
        .metadata_graph
        .iter()
        .filter(|record| record.schema == "route_error" && record.target.id == route.target.id)
    {
        let text = |name: &str| {
            portable_component_field(&record.descriptor, name).and_then(portable_framework_string)
        };
        let status = match portable_component_field(&record.descriptor, "status") {
            Some(PortableFrameworkValue::Integer { value, .. }) => value.parse::<u16>().ok(),
            _ => None,
        };
        let (Some(type_name), Some(status), Some(public_message)) =
            (text("error_type"), status, text("public_message"))
        else {
            return Err(fail(
                "one of its error mappings is incomplete".to_owned(),
                "emit `error_type`, `status` and `public_message` in every error mapping",
            ));
        };
        if !thrown.iter().any(|error| error == type_name) {
            return Err(fail(
                format!("it maps `{type_name}`, which the handler does not throw"),
                "declare the error in the handler's `throws` or remove the mapping",
            ));
        }
        if mappings
            .iter()
            .any(|mapping| mapping.type_name == type_name)
        {
            return Err(fail(
                format!("it maps `{type_name}` more than once"),
                "keep one mapping for each error",
            ));
        }
        mappings.push(ErrorMapping {
            type_name: type_name.to_owned(),
            answer: ErrorAnswer::Mapped {
                status,
                public_message: public_message.to_owned(),
            },
        });
    }
    Ok(mappings)
}

/// Whether a class implements `HTTPResponder` of `std.http`.
fn is_responder(context: &RouteContext<'_>, type_name: &str) -> bool {
    let checked = context.checked;
    let class = checked.classes.iter().find(|class| class.name == type_name);
    class.is_some_and(|class| {
        class.contracts.iter().any(|id| {
            let contract = &checked.contracts[*id as usize];
            zirk_ast::declared_name(&contract.name) == "HTTPResponder"
                && context
                    .sources
                    .file(contract.span.file)
                    .identity()
                    .is_some_and(|identity| identity.package == "std.http")
        })
    })
}

/// How many classes `type_name` extends, directly or not.
fn ancestors(checked: &zirk_sema::CheckedProgram, type_name: &str) -> usize {
    let class = checked.classes.iter().find(|class| class.name == type_name);
    std::iter::successors(class, |class| {
        class.base.map(|base| &checked.classes[base as usize])
    })
    .count()
}

fn handler_import_source(
    context: &RouteContext<'_>,
    route: &PortableFrameworkRecord,
) -> Option<String> {
    let target = &route.target;
    if target.package != context.local_package {
        let module = target.module.strip_prefix("src.").unwrap_or(&target.module);
        return Some(if module == "package" {
            target.package.clone()
        } else {
            format!("{}::{module}", target.package)
        });
    }
    let reference = zirk_decorators::DeclarationReference::compiler_generated(
        target.package.clone(),
        target.module.clone(),
        target.declaration.clone(),
        target.source_anchor.clone(),
        target.visibility.clone(),
        target.contract_fingerprint.clone(),
    );
    let file = provider_declaration_file(
        context.program,
        context.sources,
        &reference,
        context.local_package,
    )?;
    relative_import_path(context.generated_file_name, file).map(|path| format!("\"{path}\""))
}

fn parameter_source(
    context: &RouteContext<'_>,
    binding: &PortableRouteParameterBinding,
) -> Option<PortableSourceRange> {
    context
        .metadata_graph
        .iter()
        .find(|record| {
            record.schema == "route_parameter" && record.target.id == binding.parameter.id
        })
        .map(|record| record.target_source.clone())
}

/// The cause and the help of a parameter that cannot be bound.
type ArgumentFailure = (String, String);

/// Returns the expression passed to the handler. Statements that must run
/// first, including the early 4xx responses, go to `prelude`.
fn resolve_argument(
    context: &RouteContext<'_>,
    route_index: usize,
    binding: &PortableRouteParameterBinding,
    default: Option<&zirk_ast::Expr>,
    prelude: &mut Vec<String>,
    imports: &mut BTreeSet<String>,
) -> Result<String, ArgumentFailure> {
    if binding.is_variadic {
        return Err((
            "is variadic".to_owned(),
            "declare one parameter for each value".to_owned(),
        ));
    }
    let may_be_absent = binding.type_name.ends_with('?') || binding.has_default;
    let parameter = format!("_zirk_route_{route_index}_arg_{}", binding.position);
    match binding.binding {
        RouteParameterBinding::Dependency | RouteParameterBinding::Path if may_be_absent => Err((
            "is optional or has a default value, and its source always has one".to_owned(),
            "make the parameter required".to_owned(),
        )),
        RouteParameterBinding::Dependency => resolve_provider(context, &binding.type_name),
        RouteParameterBinding::JsonBody if may_be_absent => Err((
            "is an optional body".to_owned(),
            "make the parameter required".to_owned(),
        )),
        RouteParameterBinding::JsonBody => {
            let rejection = "HTTPResponse.from_text(400, \"JSON body validation failed\")";
            imports.insert("import { JSON } from std.json;".to_owned());
            if binding.type_name == "Int32" {
                push_json_scalar(&parameter, prelude);
            } else {
                push_json_class(context, binding, &parameter, prelude, imports)?;
            }
            push_validators(binding, &parameter, rejection, prelude)?;
            Ok(parameter)
        }
        RouteParameterBinding::Path => {
            let rejection = "HTTPResponse.from_text(400, \"Invalid route parameter\")";
            let key = binding_key(binding);
            if binding.type_name == "String" {
                prelude.push(format!(
                    "mut {parameter}: String = parameters.get({key}) ?? \"\";"
                ));
            } else {
                let empty = scalar_zero(binding)?;
                prelude.push(format!(
                    "mut {parameter}_raw: String = parameters.get({key}) ?? \"\"; mut {parameter}: {} = {empty};",
                    binding.type_name
                ));
                push_scalar(binding, &parameter, rejection, prelude);
            }
            push_validators(binding, &parameter, rejection, prelude)?;
            Ok(parameter)
        }
        RouteParameterBinding::Query
        | RouteParameterBinding::Header
        | RouteParameterBinding::Cookie => {
            push_field(context, binding, default, &parameter, prelude)?;
            Ok(parameter)
        }
    }
}

fn binding_key(binding: &PortableRouteParameterBinding) -> String {
    zirk_string_literal(binding.key.as_deref().unwrap_or(&binding.label))
}

fn scalar_type(binding: &PortableRouteParameterBinding) -> &str {
    binding
        .type_name
        .strip_suffix('?')
        .unwrap_or(&binding.type_name)
}

/// The value a scalar variable holds until the request's text is parsed.
fn scalar_zero(binding: &PortableRouteParameterBinding) -> Result<&'static str, ArgumentFailure> {
    match scalar_type(binding) {
        "String" => Ok("\"\""),
        "Int32" | "Int64" | "UInt64" => Ok("0"),
        "Float64" => Ok("0.0"),
        "Boolean" => Ok("false"),
        other => Err((
            format!("has type `{other}`, which cannot be read from text"),
            "use `String`, `Int32`, `Int64`, `UInt64`, `Float64` or `Boolean`".to_owned(),
        )),
    }
}

/// Parses `{parameter}_raw` into `parameter`, or answers with `rejection`.
fn push_scalar(
    binding: &PortableRouteParameterBinding,
    parameter: &str,
    rejection: &str,
    prelude: &mut Vec<String>,
) {
    prelude.push(match scalar_type(binding) {
        "String" => format!("{parameter} = {parameter}_raw;"),
        "Boolean" => format!(
            "if {parameter}_raw == \"true\" {{ {parameter} = true; }} else if {parameter}_raw == \"false\" {{ {parameter} = false; }} else {{ return {rejection}; }}"
        ),
        number => format!(
            "match {number}.parse({parameter}_raw) {{ Ok(value) => {{ {parameter} = value; }} Error(_) => {{ return {rejection}; }} }}"
        ),
    });
}

/// Reads a query, header or cookie value. The client's text never goes into
/// a response, only the name the route declares.
fn push_field(
    context: &RouteContext<'_>,
    binding: &PortableRouteParameterBinding,
    default: Option<&zirk_ast::Expr>,
    parameter: &str,
    prelude: &mut Vec<String>,
) -> Result<(), ArgumentFailure> {
    let key = binding_key(binding);
    let source = match binding.binding {
        RouteParameterBinding::Query => "query",
        RouteParameterBinding::Header => "header",
        _ => "cookie",
    };
    let respond = |status: u16, problem: &str| {
        let text = format!(
            "{problem} {source} parameter: {}",
            binding.key.as_deref().unwrap_or(&binding.label)
        );
        format!(
            "HTTPResponse.from_text({status}, {})",
            zirk_string_literal(&text)
        )
    };
    let (invalid, too_large) = (respond(400, "Invalid"), respond(413, "Too large"));
    let values = format!("{parameter}_values");
    let mut read = format!("mut {values}: List<String> = List(); ");
    read.push_str(&match binding.binding {
        RouteParameterBinding::Query => format!(
            "if request.target().bytes().length > {MAX_QUERY_BYTES} {{ return {too_large}; }} match request.query_parameters() {{ Ok(fields) => {{ if fields.length() > {MAX_FIELDS} {{ return {too_large}; }} {values} = fields.get_all({key}); }} Error(_) => {{ return {invalid}; }} }}"
        ),
        RouteParameterBinding::Header => format!(
            "match request.header_values({key}) {{ Ok(fields) => {{ {values} = fields; }} Error(_) => {{ return {invalid}; }} }}"
        ),
        _ => format!(
            "match request.header_values(\"cookie\") {{ Ok(fields) => {{ for field in fields {{ if field.bytes().length > {MAX_SCALAR_BYTES} {{ return {too_large}; }} }} }} Error(_) => {{ return {invalid}; }} }} for cookie in request.cookies() {{ if cookie.name() == {key} {{ {values}.add(cookie.value()); }} }}"
        ),
    });
    read.push_str(&format!(" if {values}.length > 1 {{ return {invalid}; }}"));
    prelude.push(read);

    let initial = match default {
        Some(default) => default_literal(context, default)?,
        None if binding.type_name.ends_with('?') => "null".to_owned(),
        None => {
            prelude.push(format!(
                "if {values}.length == 0 {{ return {}; }}",
                respond(400, "Missing")
            ));
            scalar_zero(binding)?.to_owned()
        }
    };
    scalar_zero(binding)?;
    prelude.push(format!(
        "mut {parameter}: {} = {initial};",
        binding.type_name
    ));
    let mut parse = Vec::new();
    push_scalar(binding, parameter, &invalid, &mut parse);
    // A value the client did not send is the handler's own default, so only
    // what was sent is validated.
    let checked = format!("{parameter}_sent");
    let mut validate = Vec::new();
    push_validators(binding, &checked, &invalid, &mut validate)?;
    let parse = parse.join(" ");
    let parse = if validate.is_empty() {
        parse
    } else {
        format!(
            "mut {checked}: {} = {}; {} {} {parameter} = {checked};",
            scalar_type(binding),
            scalar_zero(binding)?,
            parse.replace(&format!("{parameter} = "), &format!("{checked} = ")),
            validate.join(" ")
        )
    };
    prelude.push(format!(
        "if {values}.length == 1 {{ inmut {parameter}_raw: String = {values}[0]; if {parameter}_raw.bytes().length > {MAX_SCALAR_BYTES} {{ return {too_large}; }} {parse} }}"
    ));
    Ok(())
}

/// The source of a default value. The generated table cannot omit one
/// argument among several, so it repeats the value, which has to mean the
/// same outside the handler's module.
fn default_literal(
    context: &RouteContext<'_>,
    default: &zirk_ast::Expr,
) -> Result<String, ArgumentFailure> {
    use zirk_ast::Expr;
    let operand = match default {
        Expr::Unary(unary) => &unary.operand,
        other => other,
    };
    match operand {
        Expr::Str(value) => Ok(zirk_string_literal(&value.value)),
        Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Null(_) => {
            Ok(context.sources.slice(default.span()).to_owned())
        }
        _ => Err((
            "has a default value that is not a literal".to_owned(),
            "use a literal, or make the parameter nullable and choose the value in the handler"
                .to_owned(),
        )),
    }
}

/// Decodes the body into a class through the codec the program declares.
fn push_json_class(
    context: &RouteContext<'_>,
    binding: &PortableRouteParameterBinding,
    parameter: &str,
    prelude: &mut Vec<String>,
    imports: &mut BTreeSet<String>,
) -> Result<(), ArgumentFailure> {
    let type_name = &binding.type_name;
    let checked = context.checked;
    let decode = match body_codec(checked, context.sources, type_name) {
        Ok(BodyCodec::Generated) => {
            format!("{type_name}.decode_json(JSON.parse({parameter}_text))")
        }
        Ok(BodyCodec::Declared(codec)) => {
            let import = class_import(context, codec).filter(|_| codec.shared);
            imports.insert(import.ok_or_else(|| {
                (
                    format!("is decoded by `{}`, which is not shared", codec.name),
                    format!("declare it as `share class {}`", codec.name),
                )
            })?);
            format!(
                "JSON.decode<{type_name}>({parameter}_text, {}())",
                codec.name
            )
        }
        Err(cause) => {
            return Err((
                format!("has type `{type_name}`, {cause}"),
                format!(
                    "declare `share class {type_name} implements JSONCodec<{type_name}>`, or one codec class without constructor parameters"
                ),
            ));
        }
    };
    let import = checked
        .classes
        .iter()
        .find(|class| class.name == *type_name && class.shared)
        .and_then(|class| class_import(context, class))
        .ok_or_else(|| {
            (
                format!("has type `{type_name}`, which is not shared"),
                format!("declare it as `share class {type_name}`"),
            )
        })?;
    imports.insert(import);
    push_json_text(parameter, prelude);
    // A codec written by hand can fail with any error, and none of them may
    // reach the client.
    prelude.push(format!(
        "mut {parameter}: {type_name}; try {{ {parameter} = {decode}; }} catch Throwable(_) {{ return HTTPResponse.from_text(400, \"Invalid JSON request body\"); }}"
    ));
    Ok(())
}

/// How a JSON body becomes a value of a class.
pub(crate) enum BodyCodec<'a> {
    /// The class asked for a generated codec.
    Generated,
    /// Another class implements `JSONCodec` for it by hand.
    Declared(&'a zirk_sema::ClassType),
}

/// The classes that implement `JSONCodec` of `std.json` for a class.
pub(crate) fn json_codecs<'a>(
    checked: &'a zirk_sema::CheckedProgram,
    sources: &SourceMap,
    type_name: &str,
) -> Vec<&'a zirk_sema::ClassType> {
    let implements = |class: &&zirk_sema::ClassType| {
        class.contract_instances.iter().any(|instance| {
            let Some(instance) = checked.contract_instances.get(*instance as usize) else {
                return false;
            };
            let Some(contract) = checked.contracts.get(instance.contract as usize) else {
                return false;
            };
            zirk_ast::declared_name(&contract.name) == "JSONCodec"
                && sources
                    .file(contract.span.file)
                    .identity()
                    .is_some_and(|identity| identity.package == "std.json")
                && matches!(instance.args.as_slice(), [argument]
                    if checked.describe_type(*argument) == type_name)
        })
    };
    checked.classes.iter().filter(implements).collect()
}

pub(crate) fn body_codec<'a>(
    checked: &'a zirk_sema::CheckedProgram,
    sources: &SourceMap,
    type_name: &str,
) -> Result<BodyCodec<'a>, &'static str> {
    let Some(own) = checked.classes.iter().find(|class| class.name == type_name) else {
        return Err("which is neither `Int32` nor a class of the program");
    };
    let implementing = json_codecs(checked, sources, type_name);
    if own.method("decode_json").is_some()
        && implementing.iter().any(|class| class.name == own.name)
    {
        return Ok(BodyCodec::Generated);
    }
    let mut codecs = implementing.into_iter().filter(|class| {
        class.constructors.is_empty() || class.constructors.iter().any(|params| params.is_empty())
    });
    match (codecs.next(), codecs.next()) {
        (Some(codec), None) => Ok(BodyCodec::Declared(codec)),
        (None, _) => Err("which has no `JSONCodec` that the server can create"),
        (Some(_), Some(_)) => Err("which has more than one `JSONCodec`"),
    }
}

/// Checks the media type and reads the body into `{parameter}_text`.
fn push_json_text(parameter: &str, prelude: &mut Vec<String>) {
    let bad_text = "HTTPResponse.from_text(400, \"Invalid UTF-8 request body\")";
    let too_large = "HTTPResponse.from_text(413, \"Request body too large\")";
    let bad_media = "HTTPResponse.from_text(415, \"Unsupported media type\")";
    prelude.push(format!(
        "mut {parameter}_content_types: List<String> = List(); match request.header_values(\"content-type\") {{ Ok(values) => {{ {parameter}_content_types = values; }} Error(_) => {{ return {bad_media}; }} }} if {parameter}_content_types.length != 1 {{ return {bad_media}; }}"
    ));
    // `application/json` or `application/*+json`, with or without options.
    prelude.push(format!(
        "inmut {parameter}_media: String = {parameter}_content_types[0].split(\";\")[0].trim().to_lowercase(); if {parameter}_media != \"application/json\" && !({parameter}_media.starts_with(\"application/\") && {parameter}_media.ends_with(\"+json\")) {{ return {bad_media}; }}"
    ));
    prelude.push(format!(
        "if request.body().length > {MAX_BODY_BYTES} {{ return {too_large}; }} mut {parameter}_text: String = \"\"; match request.text_body() {{ Ok(value) => {{ {parameter}_text = value; }} Error(_) => {{ return {bad_text}; }} }}"
    ));
}

fn push_json_scalar(parameter: &str, prelude: &mut Vec<String>) {
    let bad_json = "HTTPResponse.from_text(400, \"Malformed JSON request body\")";
    let bad_scalar = "HTTPResponse.from_text(400, \"Invalid JSON scalar\")";
    push_json_text(parameter, prelude);
    prelude.push(format!(
        "mut {parameter}_json: Dynamic = JSON.null_value(); try {{ {parameter}_json = JSON.parse({parameter}_text); }} catch JsonConversionError(_) {{ return {bad_json}; }}"
    ));
    prelude.push(format!(
        "mut {parameter}_serialized: String = \"\"; try {{ {parameter}_serialized = JSON.stringify({parameter}_json); }} catch JsonConversionError(_) {{ return {bad_json}; }}"
    ));
    prelude.push(format!(
        "mut {parameter}: Int32 = 0; match Int32.parse({parameter}_serialized) {{ Ok(value) => {{ {parameter} = value; }} Error(_) => {{ return {bad_scalar}; }} }}"
    ));
}

fn push_validators(
    binding: &PortableRouteParameterBinding,
    parameter: &str,
    rejection: &str,
    prelude: &mut Vec<String>,
) -> Result<(), ArgumentFailure> {
    for validator in &binding.validators {
        let number = matches!(
            scalar_type(binding),
            "Int32" | "Int64" | "UInt64" | "Float64"
        );
        let text = scalar_type(binding) == "String";
        let fraction = if scalar_type(binding) == "Float64" {
            ".0"
        } else {
            ""
        };
        let check = match validator {
            RouteValidator::Required => continue,
            RouteValidator::MinValue(value) if number => {
                format!("{parameter} < {value}{fraction}")
            }
            RouteValidator::MaxValue(value) if number => {
                format!("{parameter} > {value}{fraction}")
            }
            RouteValidator::NonEmpty if text => format!("{parameter}.length == 0"),
            RouteValidator::MinLength(value) if text => format!("{parameter}.length < {value}"),
            RouteValidator::MaxLength(value) if text => format!("{parameter}.length > {value}"),
            _ => {
                return Err((
                    format!(
                        "has a validator that does not apply to `{}`",
                        binding.type_name
                    ),
                    "use `min` and `max` with numbers, and `non_empty`, `min_length` and `max_length` with `String`"
                        .to_owned(),
                ));
            }
        };
        prelude.push(format!("if {check} {{ return {rejection}; }}"));
    }
    Ok(())
}

/// The expression that reads the provided value of `type_name`.
fn resolve_provider(
    context: &RouteContext<'_>,
    type_name: &str,
) -> Result<String, ArgumentFailure> {
    let missing = || {
        (
            format!("needs a provider of `{type_name}`, and there is none"),
            format!("declare a provider whose token and value type are `{type_name}`"),
        )
    };
    let provider = context
        .metadata_graph
        .iter()
        .filter(|record| record.schema == "provider")
        .filter(|record| {
            portable_component_field(&record.descriptor, "token")
                .and_then(portable_framework_string)
                == Some(type_name)
        })
        .find_map(|record| {
            let implementation = portable_component_field(&record.descriptor, "implementation")
                .and_then(portable_framework_string)
                .unwrap_or(&record.target_name);
            context
                .steps
                .iter()
                .find(|step| step.implementation.declaration() == implementation)
        })
        .ok_or_else(missing)?;
    let id = provider.implementation.stable_id();
    let index = *context.indices.get(id).ok_or_else(missing)?;
    if context.value_types.get(id).map(String::as_str) != Some(type_name) {
        return Err(missing());
    }
    let application = context.application.is_some();
    let request = context.request.is_some();
    match provider.scope {
        ProviderScope::Application if application && request => {
            Ok(format!("request_scope.application_provider_{index}()"))
        }
        ProviderScope::Application if application => Ok(format!("application.provider_{index}()")),
        ProviderScope::Request if request => Ok(format!("request_scope.provider_{index}()")),
        ProviderScope::Transient => Ok(format!(
            "_zirk_resolve_provider_{index}({})",
            if application { "application" } else { "" }
        )),
        _ => Err(missing()),
    }
}

/// The `routes.add(...)` statement of one resolved route.
fn registration(context: &RouteContext<'_>, route: &ResolvedRoute<'_>) -> String {
    let call = format!("{}({})", route.callee, route.arguments.join(", "));
    let closes_request = context
        .request
        .as_ref()
        .is_some_and(|scope| scope.holds_resources);
    let mut body = String::new();
    if let Some(scope) = &context.request {
        body.push_str(&format!(
            "mut request_scope: {} = {}({}); ",
            scope.type_name,
            scope.create_name,
            if context.application.is_some() {
                "application"
            } else {
                ""
            }
        ));
    }
    if closes_request {
        body.push_str("mut response: HTTPResponse = HTTPResponse.from_text(500, \"handler cancelled\"); try { ");
    }
    body.push_str(&route.prelude.join(" "));
    if route.throws {
        if !closes_request {
            body.push_str("mut response: HTTPResponse = HTTPResponse.from_text(500, \"Internal Server Error\"); ");
        }
        body.push_str(&format!(
            "try {{ {} }}",
            route.answer.statement("response =", &call)
        ));
        for mapping in &route.errors {
            let (binding, response) = match &mapping.answer {
                ErrorAnswer::Mapped {
                    status,
                    public_message,
                } => (
                    "_",
                    format!(
                        "HTTPResponse.from_text({status}, {})",
                        zirk_string_literal(public_message)
                    ),
                ),
                ErrorAnswer::Own => ("error", "error.to_response()".to_owned()),
            };
            body.push_str(&format!(
                " catch {}({binding}) {{ response = {response}; }}",
                mapping.type_name
            ));
        }
        // The error itself stays out of the response: its message may carry
        // details that are not meant for the client.
        if route.has_unmapped_error {
            body.push_str(" catch Throwable(_) { response = HTTPResponse.from_text(500, \"Internal Server Error\"); }");
        }
    } else if closes_request {
        body.push_str(&route.answer.statement("response =", &call));
    } else {
        body.push_str(&route.answer.statement("return", &call));
    }
    if closes_request {
        body.push_str(" } finally { request_scope.close(); } return response;");
    } else if route.throws {
        body.push_str(" return response;");
    }

    let callback = format!(
        "(request: HTTPRequest, parameters: HTTPRouteParameters): HTTPResponse => {{ {body} }}"
    );
    // Metadata can come from a package, so it only enters the generated
    // source as encoded text.
    let method = zirk_string_literal(route.method);
    let path = zirk_string_literal(route.path);
    if context
        .application
        .as_ref()
        .is_some_and(|scope| scope.holds_resources)
    {
        format!(
            "routes.add(HTTPRouteHandler.create_with_lifecycle({method}, {path}, -1, {callback}, (): Void => {{ application.close(); }}));"
        )
    } else {
        format!("routes.add(HTTPRouteHandler.create({method}, {path}, -1, {callback}));")
    }
}
