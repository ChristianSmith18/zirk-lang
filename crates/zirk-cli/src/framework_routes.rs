//! Generation of the typed HTTP route table from checked framework metadata.
//!
//! Each route is first resolved into a complete description or a
//! [`RouteFailure`], and only complete descriptions are written out. A program
//! that asks for the route table therefore serves every route it declares or
//! does not compile; no route is left out silently.

use std::collections::{BTreeSet, HashMap, HashSet};

use zirk_decorators::{
    ProviderConstructionStep, ProviderScope, ResolvedProviderDependency, RouteParameterBinding,
    RouteValidator,
};
use zirk_diagnostics::{Code, Diagnostic, SourceMap, Span};

use crate::frontend::{
    FRAMEWORK_ROUTE_FACTORY, is_framework_route_placeholder, module_routes_placeholder,
    portable_component_field, portable_framework_string, provider_declaration_file,
    relative_import_path, transient_resource,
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
    pub dependencies: &'a [ResolvedProviderDependency],
    pub indices: &'a HashMap<String, usize>,
    pub value_types: &'a HashMap<String, String>,
    pub application: Option<ScopeContainer<'a>>,
    pub request: Option<ScopeContainer<'a>>,
    pub local_package: &'a str,
    pub local_version: &'a str,
    /// Set when the program calls the generated route table. Without that
    /// call the routes are only metadata, and nothing is being served.
    pub requires_every_route: bool,
    /// Set when the program asks for the routes of a module.
    pub serves_modules: bool,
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
    /// `route` or `module`.
    subject: &'static str,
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
            format!("{} `{}` cannot be served", self.subject, self.route),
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
                subject: "route",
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
    /// The codec that the compiler gives to the class with this name, because
    /// the decorators of `std.data::transform` say how it is written.
    Generated(String),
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
            "return a class, a list of a class or of text, numbers or `Boolean`, `String`, `Void`, or `HTTPResponse`".to_owned(),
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
    // The values that a body can have in a list too.
    if list
        && matches!(
            checked.describe_type(element).as_str(),
            "String" | "Boolean" | "Int32" | "Int64" | "UInt64" | "Float64"
        )
    {
        imports.insert("import { JSON } from std.json;".to_owned());
        let codec = AnswerCodec::Fields;
        return Ok(Answer::Json { list, codec });
    }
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
        match transformed_class(context, element).or_else(|| plain_class(context, element, 0)) {
            Some(class) => {
                let import = class_import(context, class).ok_or_else(refuse)?;
                imports.insert(import);
                AnswerCodec::Generated(name.clone())
            }
            None => AnswerCodec::Fields,
        }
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
    if matches!(codec, AnswerCodec::Fields | AnswerCodec::Generated(_)) {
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

/// The class of a route's answer, when its fields hold only text, numbers and
/// other such classes. Its codec writes the same text as `JSON.stringify`, and
/// faster: that one asks each object for its fields while it runs. The codec
/// also gives the name of a case of an enum, as a body has it, and not its
/// number.
fn plain_class<'a>(
    context: &RouteContext<'a>,
    answer: zirk_sema::Type,
    depth: u32,
) -> Option<&'a zirk_sema::ClassType> {
    let checked = context.checked;
    let zirk_sema::Base::Class(id) = answer.base else {
        return None;
    };
    let class = &checked.classes[id as usize];
    // A class that can hold itself can hold a cycle, which only
    // `JSON.stringify` refuses.
    if depth > 8
        || !class.shared
        || class.base.is_some()
        || !checked.data_classes.contains(&class.name)
        || class_import(context, class).is_none()
    {
        return None;
    }
    let plain = (class.fields.iter())
        .filter(|field| !field.is_static)
        .all(|field| {
            let mut ty = field.ty;
            while let zirk_sema::Base::List(id) = ty.base {
                ty = checked.list_types[id as usize];
            }
            field.visibility == zirk_ast::Visibility::Public
                && match ty.base {
                    zirk_sema::Base::String
                    | zirk_sema::Base::Boolean
                    | zirk_sema::Base::Int(
                        zirk_sema::IntWidth::I8
                        | zirk_sema::IntWidth::I16
                        | zirk_sema::IntWidth::I32
                        | zirk_sema::IntWidth::I64
                        | zirk_sema::IntWidth::U8
                        | zirk_sema::IntWidth::U16
                        | zirk_sema::IntWidth::U32
                        | zirk_sema::IntWidth::U64,
                    )
                    | zirk_sema::Base::Float(zirk_sema::FloatWidth::F64) => true,
                    zirk_sema::Base::Enum(id) => (checked.enums[id as usize].variants.iter())
                        .all(|variant| variant.associated.is_empty()),
                    _ => plain_class(context, ty, depth + 1).is_some(),
                }
        });
    plain.then_some(class)
}

/// The class of a route's answer, when it or what it holds has a decorator of
/// `std.data::transform` and the compiler can write its codec.
fn transformed_class<'a>(
    context: &RouteContext<'a>,
    answer: zirk_sema::Type,
) -> Option<&'a zirk_sema::ClassType> {
    let options = &context.program.data_options;
    let zirk_sema::Base::Class(answer) = answer.base else {
        return None;
    };
    if options.is_empty() {
        return None;
    }
    let checked = context.checked;
    let mut pending = vec![zirk_sema::Base::Class(answer)];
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
            zirk_sema::Base::Class(id) => id,
            _ => continue,
        };
        let class = &checked.classes[id as usize];
        let has_option = (context.program.classes.iter())
            .find(|declared| declared.name.name == class.name)
            .is_some_and(|declared| {
                let fields = declared.fields.iter().map(|field| field.span);
                let methods = declared.methods.iter().map(|method| method.span);
                let params = (declared.constructors.iter())
                    .flat_map(|constructor| constructor.params.iter().map(|param| param.span));
                (fields.chain(methods).chain(params))
                    .any(|span| options.iter().any(|option| option.target == span))
            });
        if has_option {
            return checked.classes.get(answer as usize);
        }
        pending.extend(class.fields.iter().map(|field| field.ty.base));
    }
    None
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

/// What a route declares about the answer that it gives for a value.
#[derive(Default)]
struct Success {
    status: Option<i64>,
    /// The name and the value of each header, one after the other.
    headers: Vec<String>,
}

impl Success {
    /// Reads the descriptor of the route, which can come from a package.
    fn of(record: &PortableFrameworkRecord, answer: &Answer) -> Result<Self, ArgumentFailure> {
        let status = portable_component_field(&record.descriptor, "status")
            .and_then(portable_framework_string)
            .filter(|status| !status.is_empty())
            .map(|status| status.parse::<i64>().map_err(|_| status))
            .transpose()
            .map_err(|status| {
                (
                    format!("its status {} is not a number", zirk_string_literal(status)),
                    "use a status from 200 through 399".to_owned(),
                )
            })?;
        if let Some(status) = status {
            if !(200..=399).contains(&status) {
                return Err((
                    format!("its status is {status}"),
                    "use a status from 200 through 399; for a failure, throw an error".to_owned(),
                ));
            }
            if matches!(status, 204 | 205 | 304)
                && matches!(answer, Answer::Text | Answer::Json { .. })
            {
                return Err((
                    format!("its status is {status}, whose answer has no content"),
                    "return `Void`, or use another status".to_owned(),
                ));
            }
        }
        let headers = match portable_component_field(&record.descriptor, "headers") {
            Some(PortableFrameworkValue::Sequence(values)) => values
                .iter()
                .filter_map(portable_framework_string)
                .map(str::to_owned)
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        if headers.len() % 2 != 0 {
            return Err((
                "its headers are not pairs".to_owned(),
                "give the name and the value of each header".to_owned(),
            ));
        }
        for pair in headers.chunks_exact(2) {
            let (name, value) = (&pair[0], &pair[1]);
            let lower = name.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "set-cookie" | "content-length" | "transfer-encoding" | "connection"
            ) {
                return Err((
                    format!("its header `{lower}` cannot be declared"),
                    "return an `HTTPResponse` and use `set_cookie` for cookies; the server writes the others"
                        .to_owned(),
                ));
            }
            let mut checked = zirk_runtime_core::http_values::Headers::new();
            if checked.append(name, value.as_bytes()).is_err() {
                return Err((
                    format!("its header {} is not valid", zirk_string_literal(name)),
                    "use letters, digits and `-` in the name, and one line in the value".to_owned(),
                ));
            }
        }
        Ok(Self { status, headers })
    }

    fn with_headers(&self, response: &str, created: bool) -> String {
        if self.headers.is_empty() {
            return response.to_owned();
        }
        let headers = (self.headers.iter())
            .map(|text| zirk_string_literal(text))
            .collect::<Vec<_>>()
            .join(", ");
        format!("HTTPResponse._with_headers({response}, [{headers}], {created})")
    }
}

impl Answer {
    /// The statements that call the handler and hand over the response:
    /// `target` is `return` or `response =`, and each of `editors` can change
    /// the response that the route creates.
    fn statement(&self, success: &Success, editors: &[Editor], target: &str, call: &str) -> String {
        let value = "_zirk_route_value";
        let status = success.status.unwrap_or(match self {
            Self::Empty => 204,
            _ => 200,
        });
        let target = |response: &str| {
            let creates = *self != Self::Response;
            let mut response = success.with_headers(response, creates);
            for editor in editors.iter().filter(|_| creates) {
                response = format!("{}.edit_response({response})", editor.name);
            }
            // It can be another response, without the declared headers.
            if creates && !editors.is_empty() {
                response = success.with_headers(&response, false);
            }
            format!("{target} {response};")
        };
        // The codec that writes `item`, when the class has one.
        let codec_of = |codec: &AnswerCodec, item: &str| match codec {
            AnswerCodec::Fields | AnswerCodec::Generated(_) => None,
            AnswerCodec::Itself => Some(item.to_owned()),
            AnswerCodec::Declared(codec) => Some(codec.clone()),
        };
        match self {
            Self::Response => target(call),
            Self::Text => target(&format!("HTTPResponse.from_text({status}, {call})")),
            Self::Json {
                list: false,
                codec: AnswerCodec::Generated(class),
            } => format!(
                "inmut {value} = {call}; {}",
                target(&format!(
                    "HTTPResponse.from_json_text({status}, HTTPResponse._json_document(false, (writer: Dynamic): Void => {{ {class}.__encode_into(writer, {value}); }}))"
                ))
            ),
            Self::Json {
                list: true,
                codec: AnswerCodec::Generated(class),
            } => format!(
                "inmut {value} = {call}; {}",
                target(&format!(
                    "HTTPResponse.from_json_text({status}, HTTPResponse._json_document(true, (writer: Dynamic): Void => {{ for item in {value} {{ {class}.__encode_into(writer, item); }} }}))"
                ))
            ),
            Self::Json { list, codec } => match (codec_of(codec, value), list) {
                (None, _) => format!(
                    "inmut {value} = {call}; {}",
                    target(&format!(
                        "HTTPResponse.from_json_text({status}, JSON.stringify({value}))"
                    ))
                ),
                (Some(codec), false) => format!(
                    "inmut {value} = {call}; {}",
                    target(&format!(
                        "HTTPResponse.from_json_text({status}, JSON.encode({value}, {codec}))"
                    ))
                ),
                (Some(_), true) => {
                    let codec = codec_of(codec, "item").unwrap_or_default();
                    format!(
                        "mut {value}: List<Dynamic> = List(); for item in {call} {{ {value}.add({codec}.encode(item)); }} {}",
                        target(&format!(
                            "HTTPResponse.from_json_text({status}, JSON.stringify({value}))"
                        ))
                    )
                }
            },
            Self::Empty => format!(
                "{call}; {}",
                target(&format!("HTTPResponse.from_bytes({status}, [])"))
            ),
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
    /// What turns the failed rule of a parameter into a rejection.
    rejects: Option<Rejects>,
    /// The function that runs the rules of the parameters by themselves, when
    /// something runs around the call.
    rules: Option<String>,
    prelude: Vec<String>,
    arguments: Vec<String>,
    editors: Vec<Editor>,
    answer: Answer,
    success: Success,
    errors: Vec<ErrorMapping>,
    throws: bool,
    has_unmapped_error: bool,
    /// The steps that run before the parameters are read, the first outermost.
    before: Vec<ResolvedStep>,
    /// The steps that run around the call, once the parameters are valid.
    around: Vec<ResolvedStep>,
    /// What its steps can read about it: each name with its values.
    metadata: Vec<(String, Vec<String>)>,
    /// Its files that are not in memory, if it says how it receives its body.
    receives: Option<FilesElsewhere>,
    /// Where the name of the class that declares the route is written.
    controller: Option<Span>,
}

/// The names of the files of a form that a route does not have in memory.
#[derive(Default)]
struct FilesElsewhere {
    on_disk: Vec<String>,
    live: Option<String>,
}

/// An object created for the request that implements `HTTPResponseEditor`.
struct Editor {
    name: String,
    create: String,
}

/// How a route answers when a parameter does not follow its rule.
struct Rejects {
    /// The class of the error, and what finds its parameter.
    error: String,
    places: String,
}

impl Rejects {
    /// The clause that keeps the answer in `target`.
    fn clause(&self, target: &str) -> String {
        format!(
            "catch {}(failed) {{ mut rejected: HTTPResponse? = null; {}if rejected == null {{ throw failed; }} {target} = rejected; }}",
            self.error, self.places
        )
    }
}

impl ResolvedRoute<'_> {
    fn statement(&self, target: &str, call: &str) -> String {
        format!(
            "{}{}",
            self.create_editors(),
            self.answer
                .statement(&self.success, &self.editors, target, call)
        )
    }

    fn create_editors(&self) -> String {
        (self.editors.iter())
            .map(|editor| format!("inmut {} = {}; ", editor.name, editor.create))
            .collect()
    }

    fn has_steps(&self) -> bool {
        !self.before.is_empty() || !self.around.is_empty()
    }
}

/// An `HTTPRouteStep` of a route, ready to be called.
struct ResolvedStep {
    /// The expression that gives the object.
    instance: String,
    errors: CaughtErrors,
}

/// The errors of one call, and whether some have no answer of their own.
struct CaughtErrors {
    mappings: Vec<ErrorMapping>,
    has_unmapped_error: bool,
}

impl CaughtErrors {
    /// Every error that chooses its answer gives it; the others answer 500.
    fn of(
        context: &RouteContext<'_>,
        thrown: &[String],
        imports: &mut BTreeSet<String>,
    ) -> Result<Self, ArgumentFailure> {
        let mut mappings = Vec::new();
        let has_unmapped_error = complete_error_mappings(context, thrown, &mut mappings, imports)?;
        Ok(Self {
            mappings,
            has_unmapped_error,
        })
    }

    fn any(&self) -> bool {
        self.has_unmapped_error || !self.mappings.is_empty()
    }

    fn catches(&self, target: &str) -> String {
        catches(&self.mappings, self.has_unmapped_error, target)
    }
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
    failures.extend(steps_without_a_method(context));
    if context.requires_every_route && !failures.is_empty() {
        return Err(GenerationFailure::Routes(failures));
    }
    if context.serves_modules {
        append_module_routes(source, context, &resolved, imports)?;
    }
    let serves_modules_only = context.serves_modules
        && !context
            .program
            .functions
            .iter()
            .any(|function| is_framework_route_placeholder(function, context.sources));
    if !resolved.is_empty() || context.serves_modules {
        imports.insert(
            "import { HTTPRequest, HTTPResponse, HTTPRouteHandler, HTTPRouteParameters } from std.http;"
                .to_owned(),
        );
    }
    if resolved.iter().any(ResolvedRoute::has_steps) {
        imports.insert("import { HTTPNext } from std.http;".to_owned());
    }
    let registrations = resolved
        .iter()
        .map(|route| format!("routes.add({});", route_handler(context, route)))
        .collect::<Vec<_>>();
    for route in resolved {
        imports.extend(route.imports);
    }
    if registrations.is_empty() || serves_modules_only {
        return Ok(());
    }

    let application = create_application(context);
    source.push_str(&format!(
        "share fn {}(): List<HTTPRouteHandler>{} {{ {application}mut routes: List<HTTPRouteHandler> = List(); {} return routes; }}\n",
        factory_name(context),
        startup_throws(context),
        registrations.join(" ")
    ));
    Ok(())
}

/// Creates the providers that live as long as the application.
fn create_application(context: &RouteContext<'_>) -> String {
    context
        .application
        .as_ref()
        .map(|scope| {
            let start = if context.serves_modules {
                "HTTPModuleStart.silent()"
            } else {
                ""
            };
            format!(
                "mut application: {} = {}({start}); ",
                scope.type_name, scope.create_name
            )
        })
        .unwrap_or_default()
}

/// A class that groups routes: its own controllers and providers, the modules
/// it imports, and what it offers to the modules that import it.
struct Module<'a> {
    record: &'a PortableFrameworkRecord,
    class: &'a zirk_sema::ClassType,
    controllers: Vec<Span>,
    imports: Vec<Span>,
    providers: Vec<&'a ProviderConstructionStep>,
    exports: Vec<&'a ProviderConstructionStep>,
    exported_modules: Vec<Span>,
    /// Every module receives what this one exports, once any of them imports it.
    global: bool,
}

impl Module<'_> {
    fn fail(&self, cause: String, help: String) -> RouteFailure {
        RouteFailure {
            subject: "module",
            route: self.record.target.declaration.clone(),
            cause,
            help,
            package: self.record.target.package.clone(),
            source: self.record.target_source.clone(),
        }
    }

    fn has(&self, provider: &ProviderConstructionStep) -> bool {
        contains_provider(&self.providers, provider)
    }
}

fn contains_provider(
    providers: &[&ProviderConstructionStep],
    provider: &ProviderConstructionStep,
) -> bool {
    providers
        .iter()
        .any(|known| known.implementation == provider.implementation)
}

/// The provider an entry of `providers` or `exports` names: by its class, or
/// by the token a function provides.
fn listed_provider<'a>(
    context: &RouteContext<'a>,
    text: &str,
) -> Option<&'a ProviderConstructionStep> {
    let name = described_class(context, text).map_or(text, |class| class.name.as_str());
    context
        .steps
        .iter()
        .find(|step| step.implementation.declaration() == name)
        .or_else(|| find_provider(context, name))
}

/// Whether a module offers its exports to every module of the program.
pub(crate) fn is_global_module(record: &PortableFrameworkRecord) -> bool {
    matches!(
        portable_component_field(&record.descriptor, "global"),
        Some(PortableFrameworkValue::Boolean(true))
    )
}

fn listed_names<'a>(record: &'a PortableFrameworkRecord, field: &str) -> Vec<&'a str> {
    match portable_component_field(&record.descriptor, field) {
        Some(PortableFrameworkValue::Sequence(values)) => values
            .iter()
            .filter_map(portable_framework_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether the value of a provider is a contract. The lists of a module name
/// classes, so such a provider can only be left out of them.
fn provides_contract(context: &RouteContext<'_>, provider: &ProviderConstructionStep) -> bool {
    context
        .value_types
        .get(provider.implementation.stable_id())
        .is_some_and(|ty| {
            context
                .checked
                .contracts
                .iter()
                .any(|contract| contract.name == *ty)
        })
}

/// What a module offers to the ones that import it, with the providers of the
/// modules it exports in turn.
fn exported_providers<'a>(
    modules: &[Module<'a>],
    module: Span,
) -> Vec<&'a ProviderConstructionStep> {
    let mut exported = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = vec![module];
    while let Some(at) = pending.pop() {
        if !seen.insert(at) {
            continue;
        }
        if let Some(module) = modules.iter().find(|module| module.class.span == at) {
            exported.extend(&module.exports);
            pending.extend(&module.exported_modules);
        }
    }
    exported
}

/// The providers that the classes of a module can receive, once each.
fn visible_providers<'a>(
    modules: &[Module<'a>],
    module: &Module<'a>,
) -> Vec<&'a ProviderConstructionStep> {
    let mut visible = module.providers.clone();
    let global = modules
        .iter()
        .filter(|global| {
            global.global
                && modules
                    .iter()
                    .any(|module| module.imports.contains(&global.class.span))
        })
        .map(|global| &global.class.span);
    for import in module.imports.iter().chain(global) {
        for provider in exported_providers(modules, *import) {
            if !contains_provider(&visible, provider) {
                visible.push(provider);
            }
        }
    }
    visible
}

/// What the classes of a module receive: each with the provider it asks for.
fn module_uses<'a>(
    context: &RouteContext<'a>,
    module: &Module<'a>,
) -> Vec<(String, &'a ProviderConstructionStep)> {
    let mut uses = Vec::new();
    let mut members = module.providers.clone();
    for controller in &module.controllers {
        let Some(class) = context
            .checked
            .classes
            .iter()
            .find(|class| class.span == *controller)
        else {
            continue;
        };
        members.extend(listed_provider(context, &class.name));
        for record in context.metadata_graph {
            let of_class = decorated_class(context, record)
                .or_else(|| find_method(context, record).map(|(class, _)| class))
                .is_some_and(|class| class.name.span == *controller);
            if !of_class {
                continue;
            }
            if record.schema == "route_step" {
                let step = portable_component_field(&record.descriptor, "step")
                    .and_then(portable_framework_string)
                    .and_then(|text| listed_provider(context, text));
                uses.extend(step.map(|step| (class.name.clone(), step)));
            }
            if record.schema == "route" {
                uses.extend(
                    context
                        .route_parameter_bindings
                        .iter()
                        .filter(|binding| {
                            binding.route.id == record.target.id
                                && matches!(binding.binding, RouteParameterBinding::Dependency)
                        })
                        .filter_map(|binding| find_provider(context, &binding.type_name))
                        .map(|provider| (class.name.clone(), provider)),
                );
            }
        }
    }
    for member in members {
        for dependency in context
            .dependencies
            .iter()
            .filter(|dependency| dependency.consumer == member.implementation)
        {
            let provider = context
                .steps
                .iter()
                .find(|step| step.implementation == dependency.provider);
            uses.extend(
                provider.map(|provider| (member.implementation.declaration().to_owned(), provider)),
            );
        }
    }
    uses
}

/// Checks that each provider belongs to one module at most, and that a class
/// receives only what its module has or imports.
fn check_module_providers(context: &RouteContext<'_>, modules: &[Module<'_>]) -> Vec<RouteFailure> {
    let mut failures = Vec::new();
    for (index, module) in modules.iter().enumerate() {
        for provider in &module.providers {
            let name = provider.implementation.declaration();
            if let Some(owner) = modules[..index].iter().find(|other| other.has(provider)) {
                failures.push(module.fail(
                    format!(
                        "`{name}` is already in the `providers` of `{}`, and it belongs to one module",
                        owner.class.name
                    ),
                    format!(
                        "add `{name}` to the `exports` of `{}` and import that module",
                        owner.class.name
                    ),
                ));
            }
        }
        let visible = visible_providers(modules, module);
        let mut reported = HashSet::new();
        for (consumer, provider) in module_uses(context, module) {
            let name = provider.implementation.declaration();
            let owner = modules.iter().find(|other| other.has(provider));
            if contains_provider(&visible, provider)
                || (owner.is_none() && provides_contract(context, provider))
                || !reported.insert((consumer.clone(), name.to_owned()))
            {
                continue;
            }
            let this = &module.class.name;
            let help = match owner {
                None => format!("add `{name}` to the `providers` of `{this}`"),
                Some(owner) => {
                    let exported =
                        contains_provider(&exported_providers(modules, owner.class.span), provider);
                    let imported = module.imports.contains(&owner.class.span);
                    let owner = &owner.class.name;
                    match (exported, imported) {
                        (true, _) => format!("add `{owner}` to the `imports` of `{this}`"),
                        (false, true) => format!("add `{name}` to the `exports` of `{owner}`"),
                        (false, false) => format!(
                            "add `{name}` to the `exports` of `{owner}`, and `{owner}` to the `imports` of `{this}`"
                        ),
                    }
                }
            };
            failures.push(module.fail(
                format!(
                    "`{consumer}` receives `{name}`, which is not in its `providers` and no module it imports exports it"
                ),
                help,
            ));
        }
    }
    failures
}

/// Appends the function behind `HTTPModule.create`, which gives the routes of
/// the controllers that a module reaches and the steps that it can receive.
fn append_module_routes(
    source: &mut String,
    context: &RouteContext<'_>,
    routes: &[ResolvedRoute<'_>],
    imports: &mut BTreeSet<String>,
) -> Result<(), GenerationFailure> {
    let Some(placeholder) = module_routes_placeholder(context.program, context.sources) else {
        return Ok(());
    };
    let modules = resolve_modules(context, imports).map_err(GenerationFailure::Routes)?;
    let (parameter, argument) = match &context.application {
        Some(scope) => (format!("application: {}", scope.type_name), "application"),
        None => (String::new(), ""),
    };
    let mut names = Vec::with_capacity(routes.len());
    for (index, route) in routes.iter().enumerate() {
        let mut name = format!("_zirk_module_route_{index}");
        while context
            .program
            .functions
            .iter()
            .any(|function| function.name.name == name)
        {
            name.push('_');
        }
        source.push_str(&format!(
            "fn {name}({parameter}): HTTPRouteHandler {{ return {}; }}\n",
            route_handler(context, route)
        ));
        names.push(name);
    }
    imports.extend(
        [
            "HTTPModule",
            "HTTPModuleDocument",
            "HTTPModuleEvent",
            "HTTPModuleEventKind",
            "HTTPModuleObject",
            "HTTPModuleStart",
            "HTTPModuleStep",
            "HTTPNext",
            "HTTPRequestScope",
        ]
        .map(|name| format!("import {{ {name} }} from std.http;")),
    );
    let mut branches = String::new();
    for module in &modules {
        let controllers = reachable_controllers(&modules, module);
        let registrations = routes
            .iter()
            .zip(&names)
            .filter(|(route, _)| route.controller.is_some_and(|at| controllers.contains(&at)))
            .map(|(_, name)| format!("routes.add({name}({argument})); "))
            .collect::<String>();
        let mut steps = String::new();
        for provider in visible_providers(&modules, module) {
            let step = module_step(context, provider, imports).map_err(|(cause, help)| {
                GenerationFailure::Routes(vec![module.fail(cause, help)])
            })?;
            steps.extend(step.map(|step| format!("steps.add({step}); ")));
        }
        branches.push_str(&format!(
            "if module == {} {{ {}mut routes: List<HTTPRouteHandler> = List(); {registrations}mut steps: List<HTTPModuleStep> = List(); {steps}mut services: List<HTTPModuleObject> = List(); {}return HTTPModule.of({}, routes, steps, services, {}); }} ",
            module.class.name,
            start_module(context, &modules, module),
            module_objects(context, &modules, module, imports),
            zirk_string_literal(zirk_ast::declared_name(&module.class.name)),
            module_document(context, module, &controllers)?
        ));
    }
    source.push_str(&format!(
        "fn {}<T>(module: Class<T>, observer: Fn(HTTPModuleEvent) => Void, replacements: List<HTTPModuleObject>): HTTPModule throws Throwable {{ {branches}throw InvalidArgumentError(\"the class is not a module of this program\"); }}\n",
        placeholder.name.name
    ));
    Ok(())
}

/// The OpenAPI document of the routes that a module reaches, when a
/// `route_document` record of its class asks for it, or `null`.
fn module_document(
    context: &RouteContext<'_>,
    module: &Module<'_>,
    controllers: &HashSet<Span>,
) -> Result<String, GenerationFailure> {
    let Some(record) = (context.metadata_graph.iter())
        .filter(|record| record.schema == "route_document")
        .find(|record| {
            decorated_class(context, record)
                .is_some_and(|class| class.name.span == module.class.span)
        })
    else {
        return Ok("null".to_owned());
    };
    let text = |name: &str| {
        portable_component_field(&record.descriptor, name)
            .and_then(portable_framework_string)
            .unwrap_or_default()
    };
    let or_project =
        |text: &'_ str, project: &str| if text.is_empty() { project } else { text }.to_owned();
    let refuse = |cause: String, help: &str| {
        Err(GenerationFailure::Routes(vec![
            module.fail(cause, help.to_owned()),
        ]))
    };
    let path = text("path");
    if !path.starts_with('/') {
        return refuse(
            format!("the path of its document is `{path}`"),
            "write a path that starts with `/`, such as `/docs`",
        );
    }
    let of_module = (context.metadata_graph.iter())
        .filter(|record| {
            record.schema != "route"
                || find_method(context, record)
                    .is_some_and(|(class, _)| controllers.contains(&class.name.span))
        })
        .cloned()
        .collect::<Vec<_>>();
    let title = or_project(text("title"), context.local_package);
    let version = or_project(text("version"), context.local_version);
    let document = crate::framework_openapi::generate_for_program(
        &of_module,
        context.route_parameter_bindings,
        &title,
        &version,
        context.program,
        context.checked,
        context.sources,
    );
    let document = match document {
        Ok(document) => document,
        Err(error) => {
            return refuse(
                format!(
                    "its document cannot describe `{}`, of the route `{}`",
                    error.type_name, error.route
                ),
                "use a type with a generated JSON form, or remove the document",
            );
        }
    };
    // The same document, without the spaces that are only for people.
    let compact = serde_json::from_str::<serde_json::Value>(&document)
        .map_or(document, |document| document.to_string());
    Ok(format!(
        "HTTPModuleDocument({}, {})",
        zirk_string_literal(path),
        zirk_string_literal(&compact)
    ))
}

/// The statements that create the application of a module and tell `observer`
/// about each object. An error names the object that was not created.
fn start_module(context: &RouteContext<'_>, modules: &[Module<'_>], root: &Module<'_>) -> String {
    let owner_of = |provider: &ProviderConstructionStep| {
        let class = context
            .checked
            .classes
            .iter()
            .find(|class| class.name == provider.implementation.declaration())
            .map(|class| class.span);
        let controls =
            |module: &&Module<'_>| class.is_some_and(|class| module.controllers.contains(&class));
        match modules.iter().find(controls) {
            Some(module) => (Some(module), "Controller"),
            None => (
                modules.iter().find(|module| module.has(provider)),
                "Provider",
            ),
        }
    };
    let objects: Vec<_> = context
        .steps
        .iter()
        .filter(|step| step.scope == ProviderScope::Application)
        .map(|step| (step, owner_of(step)))
        .collect();
    // The objects of the modules that this one does not import exist too.
    let mut order = import_order(modules, root);
    for (_, (owner, _)) in &objects {
        if let Some(owner) = owner {
            for at in import_order(modules, owner) {
                if !order.contains(&at) {
                    order.push(at);
                }
            }
        }
    }
    let event = |kind: &str, name: &str, module: Option<&Module<'_>>| {
        format!(
            "HTTPModuleEvent(HTTPModuleEventKind.{kind}, {}, {}, {})",
            zirk_string_literal(zirk_ast::declared_name(name)),
            zirk_string_literal(
                module.map_or("", |module| zirk_ast::declared_name(&module.class.name))
            ),
            module.is_some_and(|module| module.global)
        )
    };
    let announced: String = order
        .iter()
        .filter_map(|at| modules.iter().find(|module| module.class.span == *at))
        .map(|module| {
            format!(
                "modules.add({}); ",
                event("Module", &module.class.name, Some(module))
            )
        })
        .collect();
    let created: String = objects
        .iter()
        .map(|(step, (owner, kind))| {
            let name = context
                .value_types
                .get(step.implementation.stable_id())
                .map_or(step.implementation.declaration(), String::as_str);
            let before = owner.map_or(0, |owner| {
                order
                    .iter()
                    .position(|at| *at == owner.class.span)
                    .map_or(0, |position| position + 1)
            });
            format!(
                "objects.add({}); before.add({before}); ",
                event(kind, name, *owner)
            )
        })
        .collect();
    let create = context.application.as_ref().map_or_else(String::new, |scope| {
        format!(
            "mut application: {}; try {{ application = {}(start); }} catch Throwable(error) {{ throw start.failed(error); }} ",
            scope.type_name, scope.create_name
        )
    });
    // An object that replaces nothing is an error, and nobody will close the
    // application.
    let finish = match &context.application {
        Some(scope) if scope.holds_resources => {
            "try { start.finish(); } catch InvalidArgumentError(unused) { application.close(); throw unused; } "
        }
        _ => "start.finish(); ",
    };
    format!(
        "mut modules: List<HTTPModuleEvent> = List(); {announced}mut objects: List<HTTPModuleEvent> = List(); mut before: List<UInt64> = List(); {created}mut start: HTTPModuleStart = HTTPModuleStart.of(observer, modules, objects, before, replacements); {create}{finish}"
    )
}

/// The statements that list the objects of a module and of every module it
/// imports, each with its class.
fn module_objects(
    context: &RouteContext<'_>,
    modules: &[Module<'_>],
    root: &Module<'_>,
    imports: &mut BTreeSet<String>,
) -> String {
    if context.application.is_none() {
        return String::new();
    }
    let reached = import_order(modules, root);
    let controllers = reachable_controllers(modules, root);
    context
        .steps
        .iter()
        .filter(|step| step.scope == ProviderScope::Application)
        .filter_map(|step| {
            let id = step.implementation.stable_id();
            let name = context.value_types.get(id)?;
            let class = context
                .checked
                .classes
                .iter()
                .find(|class| class.name == *name && class.shared)?;
            let belongs = controllers.contains(&class.span)
                || modules
                    .iter()
                    .any(|module| reached.contains(&module.class.span) && module.has(step));
            let index = context.indices.get(id).filter(|_| belongs)?;
            imports.insert(class_import(context, class)?);
            Some(format!(
                "services.add(HTTPModuleObject.create({name}, application.provider_{index}())); "
            ))
        })
        .collect()
}

/// A module and every module it imports, once each, after the ones it imports.
fn import_order(modules: &[Module<'_>], root: &Module<'_>) -> Vec<Span> {
    let mut order = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = vec![(root.class.span, false)];
    while let Some((at, imported)) = pending.pop() {
        if imported {
            order.push(at);
        } else if seen.insert(at) {
            pending.push((at, true));
            if let Some(module) = modules.iter().find(|module| module.class.span == at) {
                pending.extend(module.imports.iter().rev().map(|&import| (import, false)));
            }
        }
    }
    order
}

/// The expression that creates the step of an injected class, or `None` when
/// the class is not one. Such a step also runs when no route answers, so the
/// first one creates the objects of the request, and the route receives them.
fn module_step(
    context: &RouteContext<'_>,
    provider: &ProviderConstructionStep,
    imports: &mut BTreeSet<String>,
) -> Result<Option<String>, ArgumentFailure> {
    // A function can also provide the class.
    let Some(class) = context
        .value_types
        .get(provider.implementation.stable_id())
        .and_then(|name| {
            let classes = &context.checked.classes;
            classes.iter().find(|class| class.name == *name)
        })
        .filter(|class| class.shared && implements_http_contract(context, class, "HTTPRouteStep"))
    else {
        return Ok(None);
    };
    let Some(import) = class_import(context, class) else {
        return Ok(None);
    };
    let name = &class.name;
    let step = step_of_class(context, class, name, imports)?;
    imports.insert(import);
    let requests = ["received".to_owned(), "request".to_owned()];
    let run = run_steps(
        &[step],
        "module",
        &requests,
        "return next.proceed(request);".to_owned(),
    );
    let closes_request = context
        .request
        .as_ref()
        .is_some_and(|scope| scope.holds_resources);
    let run = if closes_request {
        closing_request(context, &run)
    } else {
        run
    };
    Ok(Some(format!(
        "HTTPModuleStep.create({name}, (received: HTTPRequest, next: HTTPNext): HTTPResponse => {{ {}{run} }})",
        request_scope(context, "received")
    )))
}

/// The controllers of a module and of every module it imports, once each.
fn reachable_controllers(modules: &[Module<'_>], root: &Module<'_>) -> HashSet<Span> {
    let mut controllers = HashSet::new();
    let mut seen = HashSet::new();
    let mut pending = vec![root.class.span];
    while let Some(at) = pending.pop() {
        if !seen.insert(at) {
            continue;
        }
        if let Some(module) = modules.iter().find(|module| module.class.span == at) {
            controllers.extend(&module.controllers);
            pending.extend(&module.imports);
        }
    }
    controllers
}

fn resolve_modules<'a>(
    context: &RouteContext<'a>,
    imports: &mut BTreeSet<String>,
) -> Result<Vec<Module<'a>>, Vec<RouteFailure>> {
    let records = context
        .metadata_graph
        .iter()
        .filter(|record| record.schema == "route_group")
        .collect::<Vec<_>>();
    let module_names = records
        .iter()
        .filter_map(|record| decorated_class(context, record))
        .map(|class| class.name.span)
        .collect::<HashSet<_>>();
    let mut modules = Vec::new();
    let mut failures = Vec::new();
    for record in records {
        let mut fail = |cause: String, help: &str| {
            failures.push(RouteFailure {
                subject: "module",
                route: record.target.declaration.clone(),
                cause,
                help: help.to_owned(),
                package: record.target.package.clone(),
                source: record.target_source.clone(),
            });
        };
        let class = decorated_class(context, record).and_then(|declaration| {
            context
                .checked
                .classes
                .iter()
                .find(|class| class.span == declaration.name.span)
        });
        let Some(class) = class else {
            fail(
                "its class is not part of the program".to_owned(),
                "import the module that declares the class",
            );
            continue;
        };
        match class_import(context, class).filter(|_| class.shared) {
            Some(import) => {
                imports.insert(import);
            }
            None => fail(
                "its class is not shared".to_owned(),
                "declare it as `share class`",
            ),
        }
        let mut listed = |field: &str| {
            let mut spans = Vec::new();
            let values = match portable_component_field(&record.descriptor, field) {
                Some(PortableFrameworkValue::Sequence(values)) => values.as_slice(),
                _ => &[],
            };
            for value in values {
                let text = portable_framework_string(value).unwrap_or_default();
                let name = text.split('|').next().unwrap_or(text);
                match described_class(context, text) {
                    Some(class) if field == "imports" && !module_names.contains(&class.span) => {
                        fail(
                            format!("it imports `{name}`, which is not a module"),
                            "import a class that has the module decorator",
                        );
                    }
                    Some(class) => spans.push(class.span),
                    None => fail(
                        format!("`{name}` is not one class of the program"),
                        "name a class that the program declares or imports",
                    ),
                }
            }
            spans
        };
        let controllers = listed("controllers");
        let imported = listed("imports");
        let mut providers = Vec::new();
        for text in listed_names(record, "providers") {
            let name = text.split('|').next().unwrap_or(text);
            match listed_provider(context, text) {
                Some(provider) if contains_provider(&providers, provider) => {}
                Some(provider) => providers.push(provider),
                None => fail(
                    format!("`{name}` is in its `providers`, and nothing provides it"),
                    "give the class the decorator that makes it injectable",
                ),
            }
        }
        let mut exports = Vec::new();
        let mut exported_modules = Vec::new();
        for text in listed_names(record, "exports") {
            let name = text.split('|').next().unwrap_or(text);
            let exported_module = described_class(context, text)
                .map(|class| class.span)
                .filter(|span| imported.contains(span));
            match listed_provider(context, text) {
                _ if exported_module.is_some() => exported_modules.extend(exported_module),
                Some(provider) if contains_provider(&providers, provider) => exports.push(provider),
                _ => fail(
                    format!(
                        "it exports `{name}`, which is neither in its `providers` nor in its `imports`"
                    ),
                    "export only what the module has or imports",
                ),
            }
        }
        modules.push(Module {
            record,
            class,
            controllers,
            imports: imported,
            providers,
            exports,
            exported_modules,
            global: is_global_module(record),
        });
    }
    if failures.is_empty() {
        failures = check_module_providers(context, &modules);
    }
    if failures.is_empty() {
        Ok(modules)
    } else {
        Err(failures)
    }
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
            subject: "route",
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
    let success = Success::of(record, &answer).map_err(|(cause, help)| fail(cause, &help))?;
    let writes_json = matches!(answer, Answer::Json { .. });

    let mut thrown = handler
        .throws
        .iter()
        .map(|error| checked.describe_type(*error))
        .collect::<Vec<_>>();
    let mut errors = resolve_error_mappings(context, record, &thrown, &fail)?;
    if let Some((class, _)) = find_method(context, record) {
        thrown.extend(creation_effects(context, &class.name.name));
    }

    let mut bindings = context
        .route_parameter_bindings
        .iter()
        .filter(|binding| binding.route.id == record.target.id)
        .collect::<Vec<_>>();
    bindings.sort_by_key(|binding| binding.position);
    let mut prelude = Vec::new();
    let mut arguments = Vec::with_capacity(handler.params.len());
    let mut editors = Vec::new();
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
        .inspect(|_| match binding.binding {
            RouteParameterBinding::Dependency => {
                thrown.extend(creation_effects(context, &binding.type_name));
            }
            RouteParameterBinding::Created => {
                thrown.extend(constructor_effects(context, &binding.type_name));
            }
            _ => {}
        })
        .map_err(|(cause, help)| {
            Box::new(RouteFailure {
                subject: "route",
                route: record.target.declaration.clone(),
                cause: format!("parameter `{}` {cause}", binding.label),
                help,
                package: record.target.package.clone(),
                source: parameter_source(context, binding)
                    .unwrap_or_else(|| record.target_source.clone()),
            })
        })?;
        if binding.binding == RouteParameterBinding::Created
            && class_implements(context, &binding.type_name, "HTTPResponseEditor")
        {
            let name = route_argument(index, binding);
            arguments.push(name.clone());
            editors.push(Editor {
                name,
                create: value,
            });
        } else {
            arguments.push(value);
        }
    }

    let of_kind = |kinds: &[RouteParameterBinding]| {
        (bindings.iter()).find(|binding| kinds.contains(&binding.binding))
    };
    if let (Some(file), Some(body)) = (
        (bindings.iter()).find(|binding| binding.binding.is_file()),
        of_kind(&[RouteParameterBinding::JsonBody, RouteParameterBinding::Body]),
    ) {
        return Err(fail(
            format!(
                "`{}` is a file of a form, and `{}` reads the same body in another way",
                file.label, body.label
            ),
            "read the other fields of the form with `form_body`",
        ));
    }

    let rejects = reject_parameters(context, &thrown, &bindings, &mut imports);
    let unmapped = complete_error_mappings(context, &thrown, &mut errors, &mut imports)
        .map_err(|(cause, help)| fail(cause, &help))?;
    let has_unmapped_error = writes_json || unmapped;
    let before = resolve_steps(context, record, "before", &mut imports)
        .map_err(|(cause, help)| fail(cause, &help))?;
    let around = resolve_steps(context, record, "around", &mut imports)
        .map_err(|(cause, help)| fail(cause, &help))?;
    let metadata = resolve_metadata(context, record).map_err(|(cause, help)| fail(cause, &help))?;

    let receives =
        received_body(&bindings, &metadata).map_err(|(cause, help)| fail(cause, &help))?;

    Ok(ResolvedRoute {
        method,
        path,
        imports,
        rules: rejects
            .as_ref()
            .filter(|_| !around.is_empty() || context.serves_modules)
            .and(handler.rules),
        callee: handler.callee,
        rejects,
        prelude,
        arguments,
        editors,
        answer,
        success,
        errors,
        // Writing the JSON can fail too.
        throws: !thrown.is_empty() || writes_json,
        has_unmapped_error,
        before,
        around,
        metadata,
        receives,
        controller: find_method(context, record).map(|(class, _)| class.name.span),
    })
}

/// The name of the metadata that says the largest body of a route, in bytes.
const BODY_LIMIT: &str = "http.body_limit";
/// The largest body that a route can have in memory.
const MOST_IN_MEMORY: u64 = 16 * 1024 * 1024;

/// How a route receives its body, when it is not as the server says for all.
fn received_body(
    bindings: &[&PortableRouteParameterBinding],
    metadata: &[(String, Vec<String>)],
) -> Result<Option<FilesElsewhere>, ArgumentFailure> {
    let mut files = FilesElsewhere::default();
    for binding in bindings {
        let key = binding.key.as_deref().unwrap_or(&binding.label).to_owned();
        match binding.binding {
            RouteParameterBinding::FormFileOnDisk => files.on_disk.push(key),
            RouteParameterBinding::FormFileLive => {
                let several = binding.type_name.starts_with("List<");
                if files.live.replace(key).is_some() || several {
                    return Err((
                        format!(
                            "`{}` is not the only file that it reads while it arrives",
                            binding.label
                        ),
                        "read one file while it arrives, and keep the others on disk or in memory"
                            .to_owned(),
                    ));
                }
            }
            _ => {}
        }
    }
    let limit = metadata.iter().find(|(name, _)| name == BODY_LIMIT);
    let in_memory = files.on_disk.is_empty() && files.live.is_none();
    if let Some((_, values)) = limit {
        let most = match values.as_slice() {
            [only] => only.parse::<u64>().ok().filter(|most| *most > 0),
            _ => None,
        };
        let Some(most) = most else {
            return Err((
                format!("its metadata `{BODY_LIMIT}` is not a number of bytes"),
                "give one whole number above 0".to_owned(),
            ));
        };
        if in_memory && most > MOST_IN_MEMORY {
            return Err((
                "its body can have more than 16 MB, and it has all of it in memory".to_owned(),
                "keep its files on disk, read the file while it arrives, or lower the limit"
                    .to_owned(),
            ));
        }
    }
    Ok((limit.is_some() || !in_memory).then_some(files))
}

/// The clause that catches the failed rule of a parameter of the handler and
/// rejects the request, as when its text cannot be read.
fn reject_parameters(
    context: &RouteContext<'_>,
    thrown: &[String],
    bindings: &[&PortableRouteParameterBinding],
    imports: &mut BTreeSet<String>,
) -> Option<Rejects> {
    let error = context.checked.classes.iter().find(|class| {
        thrown.contains(&class.name)
            && zirk_ast::declared_name(&class.name) == "ParameterError"
            && (context.sources.file(class.span.file).identity())
                .is_some_and(|identity| identity.package == "std.data")
    })?;
    let places = bindings
        .iter()
        .filter(|binding| binding.binding.is_sent())
        .filter_map(|binding| {
            let start = parameter_source(context, binding)?.start;
            let place = zirk_decorators::parameter_place(&binding.label, start);
            let text = match binding.binding {
                RouteParameterBinding::JsonBody => "JSON body validation failed",
                RouteParameterBinding::FormBody => "Form validation failed",
                kind if kind.is_file() => "File validation failed",
                RouteParameterBinding::Body => "Request body validation failed",
                _ => "Invalid route parameter",
            };
            let label = zirk_string_literal(&binding.label);
            // A file is one of the fields of the form.
            let texts = match binding.binding {
                kind if kind.is_file() => {
                    format!("failed.__texts_in({label}, {})", binding_key(binding))
                }
                _ => format!("failed.__texts({label})"),
            };
            Some(format!(
                "if failed.__place() == {} {{ rejected = {}; }} ",
                zirk_string_literal(&place),
                Rejection::new(binding, 400, text).with(&texts)
            ))
        })
        .collect::<String>();
    if places.is_empty() {
        return None;
    }
    imports.insert(class_import(context, error)?);
    Some(Rejects {
        error: error.name.clone(),
        places,
    })
}

/// Adds the errors that choose their own answer to `errors`, orders them so
/// that an error is caught before the class it extends, and imports them all.
/// Returns whether an error is left without an answer.
fn complete_error_mappings(
    context: &RouteContext<'_>,
    thrown: &[String],
    errors: &mut Vec<ErrorMapping>,
    imports: &mut BTreeSet<String>,
) -> Result<bool, ArgumentFailure> {
    let checked = context.checked;
    for error in thrown {
        if !errors.iter().any(|mapping| mapping.type_name == *error)
            && class_implements(context, error, "HTTPResponder")
        {
            errors.push(ErrorMapping {
                type_name: error.clone(),
                answer: ErrorAnswer::Own,
            });
        }
    }
    errors.sort_by_key(|mapping| std::cmp::Reverse(ancestors(checked, &mapping.type_name)));
    for mapping in &*errors {
        let class = checked
            .classes
            .iter()
            .find(|class| class.name == mapping.type_name);
        if class.is_some_and(|class| crate::frontend::is_built_in(class.span)) {
            continue;
        }
        let import = class
            .and_then(|class| class_import(context, class))
            .ok_or_else(|| {
                (
                    format!(
                        "the generated table cannot import its error `{}`",
                        mapping.type_name
                    ),
                    "declare the error in a module of the program and mark it `share`".to_owned(),
                )
            })?;
        imports.insert(import);
    }
    Ok(thrown
        .iter()
        .any(|error| !errors.iter().any(|mapping| mapping.type_name == *error)))
}

/// What asking for a provider can throw at the place that asks: the ones of
/// the application already exist, and the others are created there.
fn creation_effects(context: &RouteContext<'_>, type_name: &str) -> Vec<String> {
    find_provider(context, type_name)
        .filter(|provider| provider.scope != ProviderScope::Application)
        .and_then(|provider| {
            context
                .factory_effects
                .get(provider.implementation.stable_id())
        })
        .cloned()
        .unwrap_or_default()
}

/// The class a descriptor names, by its identity as the value of a
/// `Class<T>`, or by its name alone when only one class has it.
fn described_class<'a>(context: &RouteContext<'a>, text: &str) -> Option<&'a zirk_sema::ClassType> {
    let mut parts = text.splitn(3, '|');
    let name = parts.next()?;
    let origin = parts.next().zip(parts.next());
    let mut classes = context.checked.classes.iter().filter(|class| {
        let file = context.sources.file(class.span.file);
        zirk_ast::declared_name(&class.name) == name
            && origin.is_none_or(|(package, module)| {
                file.identity().map_or_else(
                    || module == file.name(),
                    |identity| {
                        identity.package == package && identity.canonical_module_path == module
                    },
                )
            })
    });
    match (classes.next(), classes.next()) {
        (Some(class), None) => Some(class),
        _ => None,
    }
}

/// The class a class decorator was applied to.
fn decorated_class<'a>(
    context: &RouteContext<'a>,
    record: &PortableFrameworkRecord,
) -> Option<&'a zirk_ast::ClassDecl> {
    if record.target_kind != "class" {
        return None;
    }
    let source = &record.target_source;
    let file = find_portable_source(context.sources, &record.target.package, &source.file)?;
    let span = Span::in_file(file, source.start, source.end);
    context
        .program
        .classes
        .iter()
        .find(|class| class.span == span)
}

fn integer_field(record: &PortableFrameworkRecord, name: &str) -> Option<i64> {
    match portable_component_field(&record.descriptor, name) {
        Some(PortableFrameworkValue::Integer { value, .. }) => value.parse().ok(),
        _ => None,
    }
}

/// The records of `schema` that are about a route, in source order, and whether
/// each one is about every route of its class.
fn records_of_route<'a>(
    context: &RouteContext<'a>,
    route: &PortableFrameworkRecord,
    schema: &str,
) -> Vec<(bool, &'a PortableFrameworkRecord)> {
    let controller = find_method(context, route).map(|(class, _)| class.span);
    context
        .metadata_graph
        .iter()
        .filter(|record| record.schema == schema)
        .filter_map(|record| {
            let of_class = match decorated_class(context, record) {
                Some(class) => {
                    let handler = portable_component_field(&record.descriptor, "handler")
                        .and_then(portable_framework_string)?;
                    if Some(class.span) != controller
                        || !(handler.is_empty() || handler == route.target.declaration)
                    {
                        return None;
                    }
                    handler.is_empty()
                }
                None if record.target.id == route.target.id => false,
                None => return None,
            };
            Some((of_class, record))
        })
        .collect()
}

/// What the steps of a route can read about it. What the route says under a
/// name replaces what its class does.
fn resolve_metadata(
    context: &RouteContext<'_>,
    route: &PortableFrameworkRecord,
) -> Result<Vec<(String, Vec<String>)>, ArgumentFailure> {
    let mut found: Vec<(bool, String, Vec<String>)> = Vec::new();
    for (of_class, record) in records_of_route(context, route, "route_metadata") {
        let name = portable_component_field(&record.descriptor, "name")
            .and_then(portable_framework_string)
            .unwrap_or_default();
        let values = match portable_component_field(&record.descriptor, "values") {
            Some(PortableFrameworkValue::Sequence(values)) => values
                .iter()
                .filter_map(portable_framework_string)
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        };
        match found.iter_mut().find(|(_, known, _)| known == name) {
            // Choosing one of them could open a route.
            Some((known, ..)) if *known == of_class => {
                return Err((
                    format!("its metadata has `{name}` twice"),
                    "give all its values in one record".to_owned(),
                ));
            }
            Some(known) if !of_class => *known = (of_class, name.to_owned(), values),
            Some(_) => {}
            None => found.push((of_class, name.to_owned(), values)),
        }
    }
    Ok(found
        .into_iter()
        .map(|(_, name, values)| (name, values))
        .collect())
}

/// The steps of one stage of a route: the ones of its class and its own, by
/// their order.
/// With the same order, the ones of the class run first.
fn resolve_steps(
    context: &RouteContext<'_>,
    route: &PortableFrameworkRecord,
    stage: &str,
    imports: &mut BTreeSet<String>,
) -> Result<Vec<ResolvedStep>, ArgumentFailure> {
    let mut records = records_of_route(context, route, "route_step")
        .into_iter()
        .filter(|(_, record)| {
            portable_component_field(&record.descriptor, "stage")
                .and_then(portable_framework_string)
                == Some(stage)
        })
        .map(|(of_class, record)| (integer_field(record, "order"), !of_class, record))
        .collect::<Vec<_>>();
    records.sort_by_key(|(order, of_route, _)| (*order, *of_route));
    records
        .into_iter()
        .map(|(_, _, record)| resolve_step(context, record, imports))
        .collect()
}

fn resolve_step(
    context: &RouteContext<'_>,
    record: &PortableFrameworkRecord,
    imports: &mut BTreeSet<String>,
) -> Result<ResolvedStep, ArgumentFailure> {
    let text = portable_component_field(&record.descriptor, "step")
        .and_then(portable_framework_string)
        .unwrap_or_default();
    let name = text.split('|').next().unwrap_or(text);
    let class = described_class(context, text).ok_or_else(|| {
        (
            format!("its step `{name}` is not one class of the program"),
            "name a class that the program declares or imports".to_owned(),
        )
    })?;
    step_of_class(context, class, name, imports)
        .map_err(|(cause, help)| (format!("its step {cause}"), help))
}

/// How to create and run a class that is a step, called `name` in the errors.
fn step_of_class(
    context: &RouteContext<'_>,
    class: &zirk_sema::ClassType,
    name: &str,
    imports: &mut BTreeSet<String>,
) -> Result<ResolvedStep, ArgumentFailure> {
    let run = class
        .method("run")
        .filter(|_| implements_http_contract(context, class, "HTTPRouteStep"))
        .ok_or_else(|| {
            (
                format!("`{name}` does not implement `HTTPRouteStep`"),
                "implement `HTTPRouteStep` of `std.http` in the class".to_owned(),
            )
        })?;
    let instance = resolve_provider(context, &class.name)
        .map_err(|(cause, help)| (format!("`{name}` {cause}"), help))?;
    let mut thrown = run
        .throws
        .iter()
        .map(|error| context.checked.describe_type(*error))
        .collect::<Vec<_>>();
    thrown.extend(creation_effects(context, &class.name));
    Ok(ResolvedStep {
        instance,
        errors: CaughtErrors::of(context, &thrown, imports)?,
    })
}

/// The steps that name a method their class does not have. Leaving one out
/// could open a route that a guard was meant to close.
fn steps_without_a_method(context: &RouteContext<'_>) -> Vec<RouteFailure> {
    context
        .metadata_graph
        .iter()
        .filter(|record| matches!(record.schema.as_str(), "route_step" | "route_metadata"))
        .filter_map(|record| {
            let class = decorated_class(context, record)?;
            let handler = portable_component_field(&record.descriptor, "handler")
                .and_then(portable_framework_string)?;
            let known = handler.is_empty()
                || class
                    .methods
                    .iter()
                    .any(|method| method.name.name == handler);
            (!known).then(|| RouteFailure {
                subject: "route",
                route: handler.to_owned(),
                cause: format!(
                    "a decorator names it, and `{}` has no such method",
                    class.name.name
                ),
                help: "name a method of the class, or leave `handler` empty for every route"
                    .to_owned(),
                package: record.target.package.clone(),
                source: record.target_source.clone(),
            })
        })
        .collect()
}

/// The function or method that answers a route.
struct Handler<'a> {
    callee: String,
    params: Vec<HandlerParameter<'a>>,
    returns: zirk_sema::Type,
    throws: Vec<zirk_sema::Type>,
    /// The function that only runs the rules of its parameters.
    rules: Option<String>,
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
            let rules = zirk_decorators::parameter_rules_name(
                name,
                declaration.span,
                (context.program.functions.iter()).map(|item| (item.name.name.as_str(), item.span)),
            );
            let has_rules = (context.program.functions.iter()).any(|item| item.name.name == rules);
            let rules = has_rules.then(|| {
                let alias = format!("{callee}_rules");
                imports.insert(format!("import {{ {rules} -> {alias} }} from {source};"));
                alias
            });
            Ok(Handler {
                callee,
                rules,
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
            let rules = zirk_decorators::parameter_rules_name(
                name,
                method.span,
                (class.methods.iter()).map(|item| (item.name.name.as_str(), item.span)),
            );
            let has_rules = class.methods.iter().any(|item| item.name.name == rules);
            Ok(Handler {
                callee: format!("{instance}.{name}"),
                rules: has_rules.then(|| format!("{instance}.{rules}")),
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

/// Whether the class `type_name` implements a contract of `std.http`.
fn class_implements(context: &RouteContext<'_>, type_name: &str, contract: &str) -> bool {
    let class = context
        .checked
        .classes
        .iter()
        .find(|class| class.name == type_name);
    class.is_some_and(|class| implements_http_contract(context, class, contract))
}

/// Whether a class implements a contract of `std.http`, directly or through
/// another contract.
fn implements_http_contract(
    context: &RouteContext<'_>,
    class: &zirk_sema::ClassType,
    name: &str,
) -> bool {
    let contracts = &context.checked.contracts;
    let mut pending = class.contracts.clone();
    let mut seen = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        let contract = &contracts[id as usize];
        if zirk_ast::declared_name(&contract.name) == name
            && context
                .sources
                .file(contract.span.file)
                .identity()
                .is_some_and(|identity| identity.package == "std.http")
        {
            return true;
        }
        pending.extend(contract.implements.iter().map(|link| link.contract));
    }
    false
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
    let parameter = route_argument(route_index, binding);
    match binding.binding {
        RouteParameterBinding::Dependency | RouteParameterBinding::Path if may_be_absent => Err((
            "is optional or has a default value, and its source always has one".to_owned(),
            "make the parameter required".to_owned(),
        )),
        RouteParameterBinding::Dependency => resolve_provider(context, &binding.type_name),
        RouteParameterBinding::JsonBody
        | RouteParameterBinding::FormBody
        | RouteParameterBinding::Body
            if may_be_absent =>
        {
            push_optional_body(context, binding, default, &parameter, prelude, imports)?;
            Ok(parameter)
        }
        RouteParameterBinding::JsonBody
        | RouteParameterBinding::FormBody
        | RouteParameterBinding::Body => {
            let body = read_body(context, binding, &parameter, imports)?;
            prelude.extend(body.text);
            prelude.extend(body.value);
            Ok(parameter)
        }
        RouteParameterBinding::FormFile
        | RouteParameterBinding::FormFileOnDisk
        | RouteParameterBinding::FormFileLive => {
            push_files(context, binding, &parameter, prelude, imports)?;
            Ok(parameter)
        }
        RouteParameterBinding::Request | RouteParameterBinding::Created if may_be_absent => Err((
            "is optional or has a default value, and its source always has one".to_owned(),
            "make the parameter required".to_owned(),
        )),
        RouteParameterBinding::Request if binding.type_name == "HTTPRequest" => {
            Ok("request".to_owned())
        }
        RouteParameterBinding::Request => Err((
            format!("has type `{}`", binding.type_name),
            "declare it as `HTTPRequest`".to_owned(),
        )),
        RouteParameterBinding::ClientAddress => match binding.type_name.as_str() {
            "String" => Ok("request.client_address() ?? \"\"".to_owned()),
            "String?" => Ok("request.client_address()".to_owned()),
            other => Err((
                format!("has type `{other}`"),
                "declare it as `String` or `String?`".to_owned(),
            )),
        },
        RouteParameterBinding::Created => created_object(context, &binding.type_name, imports),
        RouteParameterBinding::Path => {
            let rejection = Rejection::new(binding, 400, "Invalid route parameter");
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
                push_scalar(binding, &parameter, &rejection, prelude);
            }
            push_validators(binding, &parameter, &rejection, prelude)?;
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

/// The part of the request that a parameter comes from, as `_reject` names it.
fn rejected_source(binding: &PortableRouteParameterBinding) -> &'static str {
    match binding.binding {
        RouteParameterBinding::Path => "path",
        RouteParameterBinding::Query => "query",
        RouteParameterBinding::Header => "header",
        RouteParameterBinding::Cookie => "cookie",
        _ => "body",
    }
}

/// The answer of a route that cannot use a parameter, which the program can
/// write with `HTTPRouter.on_rejection`.
struct Rejection(String);

impl Rejection {
    fn new(binding: &PortableRouteParameterBinding, status: u16, text: &str) -> Self {
        Self(format!(
            "request._reject({status}, \"{}\", {}, {}",
            rejected_source(binding),
            binding_key(binding),
            zirk_string_literal(text)
        ))
    }

    /// The answer with the issues of the list `found`.
    fn with(&self, found: &str) -> String {
        format!("{}, {found})", self.0)
    }
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{})", self.0)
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
    rejection: &Rejection,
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
    let source = rejected_source(binding);
    let respond = |status: u16, problem: &str| {
        let text = format!(
            "{problem} {source} parameter: {}",
            binding.key.as_deref().unwrap_or(&binding.label)
        );
        Rejection::new(binding, status, &text)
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

/// The statements that declare a parameter with what a body has.
struct BodyRead {
    /// Read the JSON document into `{parameter}_text`. Empty for other bodies.
    text: Vec<String>,
    value: Vec<String>,
}

fn read_body(
    context: &RouteContext<'_>,
    binding: &PortableRouteParameterBinding,
    parameter: &str,
    imports: &mut BTreeSet<String>,
) -> Result<BodyRead, ArgumentFailure> {
    let (mut text, mut value) = (Vec::new(), Vec::new());
    let problem = match binding.binding {
        RouteParameterBinding::FormBody => {
            push_form(context, binding, parameter, &mut value, imports)?;
            return Ok(BodyRead { text, value });
        }
        RouteParameterBinding::JsonBody => {
            imports.insert("import { JSON } from std.json;".to_owned());
            push_json_text(binding, parameter, &mut text);
            if binding.type_name == "Int32" {
                push_json_scalar(binding, parameter, &mut value);
            } else {
                push_json_class(context, binding, parameter, &mut value, imports)?;
            }
            "JSON body validation failed"
        }
        _ => {
            push_body(binding, parameter, &mut value)?;
            "Request body validation failed"
        }
    };
    let rejection = Rejection::new(binding, 400, problem);
    push_validators(binding, parameter, &rejection, &mut value)?;
    Ok(BodyRead { text, value })
}

/// Reads a body that the client may leave out. Without one the parameter is
/// null, or its default value; any other body is read as a required one.
fn push_optional_body(
    context: &RouteContext<'_>,
    binding: &PortableRouteParameterBinding,
    default: Option<&zirk_ast::Expr>,
    parameter: &str,
    prelude: &mut Vec<String>,
    imports: &mut BTreeSet<String>,
) -> Result<(), ArgumentFailure> {
    let initial = match default {
        Some(default) => default_literal(context, default)?,
        None => "null".to_owned(),
    };
    let mut sent = binding.clone();
    let may_be_null = sent.type_name.ends_with('?');
    sent.type_name = scalar_type(binding).to_owned();
    let value = format!("{parameter}_sent");
    let body = read_body(context, &sent, &value, imports)?;
    let mut read = format!("{} {parameter} = {value};", body.value.join(" "));
    // The JSON `null` is a value of the type.
    if may_be_null && binding.binding == RouteParameterBinding::JsonBody {
        read = format!(
            "if {value}_text.trim() == \"null\" {{ {parameter} = null; }} else {{ {read} }}"
        );
    }
    prelude.push(format!(
        "mut {parameter}: {} = {initial}; if request.body().length != 0 {{ {} {read} }}",
        binding.type_name,
        body.text.join(" ")
    ));
    Ok(())
}

/// Decodes the body into a class, or a list of one, through the codec the
/// program declares.
fn push_json_class(
    context: &RouteContext<'_>,
    binding: &PortableRouteParameterBinding,
    parameter: &str,
    prelude: &mut Vec<String>,
    imports: &mut BTreeSet<String>,
) -> Result<(), ArgumentFailure> {
    let element = (binding.type_name.strip_prefix("List<")).and_then(|name| name.strip_suffix('>'));
    let is_list = element.is_some();
    let type_name = element.unwrap_or(&binding.type_name);
    let checked = context.checked;
    // What reads one item of a list whose class has its own codec.
    let mut read_item = None;
    // And what reads one that is not of a class.
    let read_value = match type_name {
        _ if !is_list => None,
        "String" => Some("_text"),
        "Boolean" => Some("_boolean"),
        "Int32" => Some("_int32"),
        "Int64" => Some("_int64"),
        "UInt64" => Some("_uint64"),
        "Float64" => Some("_float64"),
        _ => None,
    };
    let codec = match read_value {
        Some(_) => Ok(BodyCodec::Generated),
        None => body_codec(checked, context.sources, type_name),
    };
    let decode = match codec {
        Ok(BodyCodec::Generated) if read_value.is_some() => {
            read_item = read_value.map(|read| format!("{parameter}_items.{read}()"));
            String::new()
        }
        Ok(BodyCodec::Generated) if is_list => {
            let own = checked.classes.iter().find(|class| class.name == type_name);
            let by_hand = own.is_some_and(|class| {
                class.method("decode_json").is_some() && class.method("__decode_node").is_none()
            });
            read_item = Some(if by_hand {
                format!("{type_name}.decode_json({parameter}_items._value())")
            } else {
                format!(
                    "{type_name}.__decode_node({parameter}_items._document(), {parameter}_items._node())"
                )
            });
            String::new()
        }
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
                "JSON.{}<{type_name}>({parameter}_text, {}())",
                if is_list { "decode_list" } else { "decode" },
                codec.name
            )
        }
        Err(cause) => {
            return Err((
                format!("has type `{type_name}`, {cause}"),
                format!(
                    "declare `share class {type_name}` with public fields and no constructor, or write its `JSONCodec<{type_name}>`"
                ),
            ));
        }
    };
    if read_value.is_none() {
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
    }
    // A codec written by hand can fail with any error, and none of them may
    // reach the client.
    let rejection = Rejection::new(binding, 400, "Invalid JSON request body");
    // Only the rules of `std.data` say what failed: they are written for who
    // sent the values.
    let with_issues = rejection.with("HTTPRequest._issues_of(failed)");
    let failures = format!(
        "catch JsonConversionError(failed) {{ return {with_issues}; }} catch Throwable(_) {{ return {rejection}; }}"
    );
    let Some(read_item) = read_item else {
        prelude.push(format!(
            "mut {parameter}: {}; try {{ {parameter} = {decode}; }} {failures}",
            binding.type_name
        ));
        return Ok(());
    };
    // Each item says what it has wrong, so that the client can correct all.
    imports.insert("import { JsonIssuesError, JsonItems } from std.json;".to_owned());
    prelude.push(format!(
        "mut {parameter}: {list} = List(); mut {parameter}_found: List<String> = List(); \
         try {{ inmut {parameter}_items = JsonItems._read({parameter}_text); \
         while {parameter}_items._has_item() {{ \
         try {{ {parameter}.add({read_item}); }} catch JsonIssuesError(failed) {{ {parameter}_items._fail(failed); }} \
         {parameter}_items._advance(); }} {parameter}_found = {parameter}_items._issues(); }} {failures} \
         if {parameter}_found.length > 0 {{ return {found}; }}",
        list = binding.type_name,
        found = rejection.with(&format!("{parameter}_found")),
    ));
    Ok(())
}

/// The variable that holds the value of a parameter of a route.
fn route_argument(route_index: usize, binding: &PortableRouteParameterBinding) -> String {
    format!("_zirk_route_{route_index}_arg_{}", binding.position)
}

/// A new object of a class that needs nothing to be created.
fn created_object(
    context: &RouteContext<'_>,
    type_name: &str,
    imports: &mut BTreeSet<String>,
) -> Result<String, ArgumentFailure> {
    let class = (context.checked.classes.iter())
        .find(|class| class.name == type_name && class.shared)
        .filter(|class| {
            class.constructors.iter().any(|params| params.is_empty())
                || (class.constructors.is_empty() && class.fields.is_empty())
        });
    let import = class.and_then(|class| class_import(context, class));
    imports.insert(import.ok_or_else(|| {
        (
            format!("has type `{type_name}`, which cannot be created for each request"),
            "declare it as a `share class` with a constructor without parameters".to_owned(),
        )
    })?);
    Ok(format!("{type_name}()"))
}

/// What the constructor without parameters of a class can throw.
fn constructor_effects(context: &RouteContext<'_>, type_name: &str) -> Vec<String> {
    (context.program.classes.iter())
        .find(|class| class.name.name == type_name)
        .and_then(|class| {
            (class.constructors.iter()).find(|constructor| constructor.params.is_empty())
        })
        .and_then(|constructor| constructor.throws.as_ref())
        .map(|throws| {
            let others = throws.union_with.iter().map(|error| error.name.clone());
            std::iter::once(throws.name.clone()).chain(others).collect()
        })
        .unwrap_or_default()
}

/// Reads a form, as its fields or as a class of them.
fn push_form(
    context: &RouteContext<'_>,
    binding: &PortableRouteParameterBinding,
    parameter: &str,
    prelude: &mut Vec<String>,
    imports: &mut BTreeSet<String>,
) -> Result<(), ArgumentFailure> {
    let type_name = &binding.type_name;
    let bad_form = Rejection::new(binding, 400, "Invalid form");
    let bad_media = Rejection::new(binding, 415, "Unsupported media type");
    imports.insert("import { HTTPFormData } from std.http;".to_owned());
    let form = if type_name == "HTTPFormData" {
        parameter.to_owned()
    } else {
        format!("{parameter}_form")
    };
    let read = format!(
        "inmut {parameter}_media = request._media_type(); if {parameter}_media != \"application/x-www-form-urlencoded\" && {parameter}_media != \"multipart/form-data\" {{ return {bad_media}; }} mut {form}: HTTPFormData = HTTPFormData.create(); match request._form_fields() {{ Ok(fields) => {{ {form} = fields; }} Error(failed) => {{ return request._refuse_form(failed, {}); }} }}",
        binding_key(binding)
    );
    if type_name == "HTTPFormData" {
        prelude.push(read);
        return Ok(());
    }
    let checked = context.checked;
    let class = (checked.classes.iter())
        .find(|class| class.name == *type_name && class.shared)
        .filter(|_| {
            matches!(
                body_codec(checked, context.sources, type_name),
                Ok(BodyCodec::Generated)
            )
        });
    let import = class.and_then(|class| class_import(context, class));
    let (Some(class), Some(import)) = (class, import) else {
        return Err((
            format!("has type `{type_name}`, which is not a class of only data"),
            format!(
                "use `HTTPFormData`, or declare `share class {type_name}` with public fields and no constructor"
            ),
        ));
    };
    let mut known = Vec::new();
    for field in class.fields.iter().filter(|field| !field.is_static) {
        let kind = form_kind(checked, field.ty).ok_or_else(|| {
            (
                format!(
                    "has the field `{}` of type `{}`, which a form cannot hold",
                    field.name,
                    checked.describe_type(field.ty)
                ),
                "use text, numbers, booleans, enums without values, or lists of them".to_owned(),
            )
        })?;
        known.push(format!("\"{kind}\""));
        known.push(zirk_string_literal(
            field.json_name.as_deref().unwrap_or(&field.name),
        ));
    }
    imports.insert(import);
    imports.insert("import { JSON } from std.json;".to_owned());
    prelude.push(read);
    let with_issues = bad_form.with("HTTPRequest._issues_of(failed)");
    prelude.push(format!(
        "mut {parameter}: {type_name}; try {{ {parameter} = {type_name}.decode_json(JSON.parse({form}._as_json([{}]))); }} catch JsonConversionError(failed) {{ return {with_issues}; }} catch Throwable(_) {{ return {bad_form}; }}",
        known.join(", ")
    ));
    Ok(())
}

/// Reads the files of a form with one name: exactly one, one or none for a type
/// with `?`, or all of them for a list.
fn push_files(
    context: &RouteContext<'_>,
    binding: &PortableRouteParameterBinding,
    parameter: &str,
    prelude: &mut Vec<String>,
    imports: &mut BTreeSet<String>,
) -> Result<(), ArgumentFailure> {
    const PART: &str = "HTTPMultipartPart";
    if binding.has_default {
        return Err((
            "is a file and has a default value".to_owned(),
            "use `?` for a file that can be missing; a list is empty without files".to_owned(),
        ));
    }
    let declared = &binding.type_name;
    let element = (declared.strip_prefix("List<")).and_then(|name| name.strip_suffix('>'));
    let type_name = element.unwrap_or_else(|| scalar_type(binding));
    let is_optional = declared.ends_with('?');
    let create = |part: &str| match type_name {
        PART => part.to_owned(),
        _ => format!("{type_name}({part})"),
    };
    if type_name != PART {
        let class = (context.checked.classes.iter())
            .find(|class| class.name == type_name && class.shared)
            .filter(|class| {
                (class.constructors.iter().zip(&class.constructor_throws)).any(
                    |(params, throws)| {
                        throws.is_empty()
                            && matches!(params.as_slice(), [only]
                                if context.checked.describe_type(only.ty) == PART)
                    },
                )
            });
        let import = class.and_then(|class| class_import(context, class));
        imports.insert(import.ok_or_else(|| {
            (
                format!("has type `{declared}`, which is not a file of a form"),
                format!(
                    "use `{PART}`, or a `share class` whose constructor receives only one and throws nothing; add `?` or use a list of it"
                ),
            )
        })?);
    }
    imports.insert(format!("import {{ {PART} }} from std.http;"));

    let shown = binding.key.as_deref().unwrap_or(&binding.label);
    let key = binding_key(binding);
    let bad_media = Rejection::new(binding, 415, "Unsupported media type");
    let bad_form = Rejection::new(binding, 400, "Invalid form");
    // None of them, except `required`, says something about a file.
    push_validators(binding, parameter, &bad_form, prelude)?;
    let files = format!("{parameter}_files");
    let mut read = format!(
        "if request._media_type() != \"multipart/form-data\" {{ return {bad_media}; }} match request._form_files({key}) {{ Ok(found) => {{ {files} = found; }} Error(failed) => {{ return request._refuse_form(failed, {key}); }} }}"
    );
    // Without a body there are no files either.
    if is_optional || element.is_some() {
        read = format!("if request._has_body() {{ {read} }}");
    }
    prelude.push(format!("mut {files}: List<{PART}> = List(); {read}"));
    if element.is_some() {
        prelude.push(format!(
            "mut {parameter}: {declared} = List(); for part in {files} {{ {parameter}.add({}); }}",
            create("part")
        ));
        return Ok(());
    }
    let several = Rejection::new(binding, 400, &format!("More than one file: {shown}"))
        .with(&format!("[{key}, \"Type\", \"must be only one file\"]"));
    prelude.push(format!("if {files}.length > 1 {{ return {several}; }}"));
    let value = create(&format!("{files}[0]"));
    prelude.push(if is_optional {
        format!(
            "mut {parameter}: {declared} = null; if {files}.length == 1 {{ {parameter} = {value}; }}"
        )
    } else {
        let missing = Rejection::new(binding, 400, &format!("Missing file: {shown}"))
            .with(&format!("[{key}, \"Required\", \"is required\"]"));
        format!("if {files}.length == 0 {{ return {missing}; }} inmut {parameter}: {declared} = {value};")
    });
    Ok(())
}

/// How `HTTPFormData` writes the text of a field of this type.
fn form_kind(checked: &zirk_sema::CheckedProgram, ty: zirk_sema::Type) -> Option<String> {
    use zirk_sema::Base;
    let list = match ty.base {
        Base::List(id) => Some(checked.list_types[id as usize]),
        Base::Array(id) => Some(checked.array_types[id as usize]),
        _ => None,
    };
    if let Some(element) = list {
        if ty.nullable || matches!(element.base, Base::List(_) | Base::Array(_)) {
            return None;
        }
        return Some(format!("{}[]", form_kind(checked, element)?));
    }
    let shown = checked.describe_type(ty);
    let kind = match shown.trim_end_matches('?') {
        // An empty text is a text, also where there can be none.
        "String" | "Char" => return Some("text".to_owned()),
        "Boolean" => "boolean",
        "Int8" | "Int16" | "Int32" | "Int64" => "integer",
        "UInt8" | "UInt16" | "UInt32" | "UInt64" => "unsigned",
        "Float32" | "Float64" => "number",
        _ if matches!(ty.base, Base::Enum(_)) => "text",
        _ => return None,
    };
    Some(format!("{kind}{}", if ty.nullable { "?" } else { "" }))
}

/// How a JSON body becomes a value of a class.
pub(crate) enum BodyCodec<'a> {
    /// The class asked for a generated codec, or is only data.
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
        return Err(
            "which is neither `Int32`, a class of the program nor a list of one, of text, numbers or `Boolean`",
        );
    };
    let implementing = json_codecs(checked, sources, type_name);
    if implementing.is_empty() && checked.data_classes.contains(type_name) {
        return Ok(BodyCodec::Generated);
    }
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
fn push_json_text(
    binding: &PortableRouteParameterBinding,
    parameter: &str,
    prelude: &mut Vec<String>,
) {
    let bad_text = Rejection::new(binding, 400, "Invalid UTF-8 request body");
    let bad_media = Rejection::new(binding, 415, "Unsupported media type");
    prelude.push(format!(
        "mut {parameter}_content_types: List<String> = List(); match request.header_values(\"content-type\") {{ Ok(values) => {{ {parameter}_content_types = values; }} Error(_) => {{ return {bad_media}; }} }} if {parameter}_content_types.length != 1 {{ return {bad_media}; }}"
    ));
    // `application/json` or `application/*+json`, with or without options.
    prelude.push(format!(
        "inmut {parameter}_media: String = {parameter}_content_types[0].split(\";\")[0].trim().to_lowercase(); if {parameter}_media != \"application/json\" && !({parameter}_media.starts_with(\"application/\") && {parameter}_media.ends_with(\"+json\")) {{ return {bad_media}; }}"
    ));
    prelude.push(format!(
        "mut {parameter}_text: String = \"\"; match request.text_body() {{ Ok(value) => {{ {parameter}_text = value; }} Error(_) => {{ return {bad_text}; }} }}"
    ));
}

/// The body as the client sent it, of any media type.
fn push_body(
    binding: &PortableRouteParameterBinding,
    parameter: &str,
    prelude: &mut Vec<String>,
) -> Result<(), ArgumentFailure> {
    let bad_text = Rejection::new(binding, 400, "Invalid UTF-8 request body");
    let read = match binding.type_name.as_str() {
        "String" => format!(
            "mut {parameter}: String = \"\"; match request.text_body() {{ Ok(value) => {{ {parameter} = value; }} Error(_) => {{ return {bad_text}; }} }}"
        ),
        "Array<Byte>" => format!("inmut {parameter}: Array<Byte> = request.body();"),
        other => {
            return Err((
                format!("has type `{other}`, and the body is read as it was sent"),
                "declare it as `String` or `Array<Byte>`, or read JSON with `json_body`".to_owned(),
            ));
        }
    };
    prelude.push(read);
    Ok(())
}

fn push_json_scalar(
    binding: &PortableRouteParameterBinding,
    parameter: &str,
    prelude: &mut Vec<String>,
) {
    let bad_json = Rejection::new(binding, 400, "Malformed JSON request body");
    let bad_scalar = Rejection::new(binding, 400, "Invalid JSON scalar").with(&format!(
        "[\"\", \"Type\", \"must be an integer between {} and {}\"]",
        i32::MIN,
        i32::MAX
    ));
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
    rejection: &Rejection,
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
        let (check, rule, message) = match validator {
            RouteValidator::Required => continue,
            RouteValidator::MinValue(value) if number => (
                format!("{parameter} < {value}{fraction}"),
                "Min",
                format!("must be at least {value}"),
            ),
            RouteValidator::MaxValue(value) if number => (
                format!("{parameter} > {value}{fraction}"),
                "Max",
                format!("must be at most {value}"),
            ),
            RouteValidator::NonEmpty if text => (
                format!("{parameter}.length == 0"),
                "NotEmpty",
                "must not be empty".to_owned(),
            ),
            RouteValidator::MinLength(value) if text => (
                format!("{parameter}.length < {value}"),
                "Length",
                format!("must have a length of at least {value}"),
            ),
            RouteValidator::MaxLength(value) if text => (
                format!("{parameter}.length > {value}"),
                "Length",
                format!("must have a length of at most {value}"),
            ),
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
        let found = format!("[{}, \"{rule}\", \"{message}\"]", binding_key(binding));
        prelude.push(format!(
            "if {check} {{ return {}; }}",
            rejection.with(&found)
        ));
    }
    Ok(())
}

/// The provider that a class name asks for.
fn find_provider<'a>(
    context: &RouteContext<'a>,
    type_name: &str,
) -> Option<&'a ProviderConstructionStep> {
    context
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
    let provider = find_provider(context, type_name).ok_or_else(missing)?;
    let id = provider.implementation.stable_id();
    let index = *context.indices.get(id).ok_or_else(missing)?;
    if context.value_types.get(id).map(String::as_str) != Some(type_name) {
        return Err(missing());
    }
    if let Some(resource) = transient_resource(
        context.steps,
        context.dependencies,
        context.value_types,
        context.checked,
        provider,
    ) {
        return Err((
            format!("receives the transient `{resource}`, a `Resource` that nothing would close"),
            format!("give `{resource}` the scope `request` or `application`"),
        ));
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

/// The response for an error that says nothing about itself.
const INTERNAL_ERROR: &str = "HTTPResponse.from_text(500, \"Internal Server Error\")";

/// The `catch` clauses that turn errors into a response, which `target`
/// receives: `return` or `name =`.
fn catches(errors: &[ErrorMapping], has_unmapped_error: bool, target: &str) -> String {
    let mut clauses = String::new();
    for mapping in errors {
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
        clauses.push_str(&format!(
            " catch {}({binding}) {{ {target} {response}; }}",
            mapping.type_name
        ));
    }
    // The error itself stays out of the response: its message may carry
    // details that are not meant for the client.
    if has_unmapped_error {
        clauses.push_str(&format!(
            " catch Throwable(_) {{ {target} {INTERNAL_ERROR}; }}"
        ));
    }
    clauses
}

/// Obtains what holds the providers of `request`. With modules, a step of the
/// whole application can have created it before.
fn request_scope(context: &RouteContext<'_>, request: &str) -> String {
    let Some(scope) = &context.request else {
        return String::new();
    };
    let create = format!(
        "{}({})",
        scope.create_name,
        if context.application.is_some() {
            "application"
        } else {
            ""
        }
    );
    let ty = scope.type_name;
    if !context.serves_modules {
        return format!("mut request_scope: {ty} = {create}; ");
    }
    format!(
        "mut request_scope: {ty} = {create}; mut owns_scope: Boolean = true; inmut shared_scope: HTTPRequestScope? = {request}._scope(); if shared_scope != null {{ if shared_scope is {ty} {{ request_scope = shared_scope; owns_scope = false; }} }} if owns_scope {{ {request}._share_scope(request_scope); }} "
    )
}

/// Closes the objects of the request, in the code that created them.
fn close_request(context: &RouteContext<'_>) -> &'static str {
    if context.serves_modules {
        "if owns_scope { request_scope.close(); }"
    } else {
        "request_scope.close();"
    }
}

/// Reads the parameters, calls the handler and gives its answer to the client,
/// in a route without steps.
fn handler_body(
    context: &RouteContext<'_>,
    route: &ResolvedRoute<'_>,
    closes_request: bool,
) -> String {
    let call = format!("{}({})", route.callee, route.arguments.join(", "));
    let mut body = String::new();
    if closes_request {
        body.push_str("mut response: HTTPResponse = HTTPResponse.from_text(500, \"handler cancelled\"); try { ");
    }
    body.push_str(&route.prelude.join(" "));
    body.push_str(&application_steps(context, route, "request"));
    if route.throws {
        if !closes_request {
            body.push_str(&format!("mut response: HTTPResponse = {INTERNAL_ERROR}; "));
        }
        body.push_str(&format!(
            "try {{ {} }}{}",
            answer_of_call(route, &call),
            catches(&route.errors, route.has_unmapped_error, "response =")
        ));
    } else if closes_request {
        body.push_str(&route.statement("response =", &call));
    } else {
        body.push_str(&route.statement("return", &call));
    }
    if closes_request {
        body.push_str(&format!(
            " }} finally {{ {} }} return response;",
            close_request(context)
        ));
    } else if route.throws {
        body.push_str(" return response;");
    }
    body
}

/// Calls a handler that can throw and keeps its answer in `response`.
fn answer_of_call(route: &ResolvedRoute<'_>, call: &str) -> String {
    let statement = route.statement("response =", call);
    match &route.rejects {
        Some(rejects) => format!("try {{ {statement} }} {}", rejects.clause("response")),
        None => statement,
    }
}

/// Rejects the request, before the steps around the call, when a parameter does
/// not follow its rules. The handler has them too, for who calls it directly.
fn check_rules(route: &ResolvedRoute<'_>) -> String {
    let (Some(rules), Some(rejects)) = (&route.rules, &route.rejects) else {
        return String::new();
    };
    format!(
        "mut refused: HTTPResponse? = null; try {{ try {{ {}{rules}({}); }} {} }} catch Throwable(_) {{ refused = {INTERNAL_ERROR}; }} if refused != null {{ return refused; }} ",
        route.create_editors(),
        route.arguments.join(", "),
        rejects.clause("refused")
    )
}

/// Calls the handler, whose parameters were already read, and returns its
/// answer.
fn call_body(route: &ResolvedRoute<'_>) -> String {
    let call = format!("{}({})", route.callee, route.arguments.join(", "));
    if !route.throws {
        return route.statement("return", &call);
    }
    format!(
        "mut response: HTTPResponse = {INTERNAL_ERROR}; try {{ {} }}{} return response;",
        answer_of_call(route, &call),
        catches(&route.errors, route.has_unmapped_error, "response =")
    )
}

/// Runs the steps that the application put around every route, if there are
/// some, and then the ones of the route and its handler. `entered` is the
/// request that the router passed.
fn application_steps(
    context: &RouteContext<'_>,
    route: &ResolvedRoute<'_>,
    entered: &str,
) -> String {
    if !context.serves_modules {
        return String::new();
    }
    // The steps of the route already need the rules, before this.
    let rules = if route.around.is_empty() {
        check_rules(route)
    } else {
        String::new()
    };
    format!(
        "if {entered}._has_route_steps() {{ {rules}return {entered}._around(request, (request_application: HTTPRequest): HTTPResponse => {{ {} }}); }} ",
        around_call(route, "request_application")
    )
}

/// The steps of a route around its handler, which receive the request `first`.
fn around_call(route: &ResolvedRoute<'_>, first: &str) -> String {
    let requests = std::iter::once(first.to_owned())
        .chain((1..=route.around.len()).map(|level| format!("request_around_{level}")))
        .collect::<Vec<_>>();
    run_steps(&route.around, "around", &requests, call_body(route))
}

/// The body that runs `steps`, the first one outermost, and then `inner`.
/// Each step receives the request that the one before passes on: `requests`
/// has their names and, last, the name that `inner` can read.
fn run_steps(steps: &[ResolvedStep], stage: &str, requests: &[String], inner: String) -> String {
    let mut body = inner;
    for (level, step) in steps.iter().enumerate().rev() {
        let call = format!(
            "{}.run({}, HTTPNext.create(({}: HTTPRequest): HTTPResponse => {{ {}._keep_route({}); {body} }}))",
            step.instance,
            requests[level],
            requests[level + 1],
            requests[level + 1],
            requests[level],
        );
        body = if step.errors.any() {
            let response = format!("response_{stage}_{level}");
            format!(
                "mut {response}: HTTPResponse = {INTERNAL_ERROR}; try {{ {response} = {call}; }}{} return {response};",
                step.errors.catches(&format!("{response} =")),
            )
        } else {
            format!("return {call};")
        };
    }
    body
}

/// Runs `body`, which returns, and then closes the objects of the request.
fn closing_request(context: &RouteContext<'_>, body: &str) -> String {
    format!(
        "try {{ {body} }} finally {{ {} }} return HTTPResponse.from_text(500, \"handler cancelled\");",
        close_request(context)
    )
}

/// The body of a route with steps, and the name of the request it receives.
fn steps_body(
    context: &RouteContext<'_>,
    route: &ResolvedRoute<'_>,
    closes_request: bool,
) -> (String, String) {
    // The parameters are read from `request`, the one the last step before
    // them passes on.
    let before = (0..route.before.len())
        .map(|level| format!("request_before_{level}"))
        .chain(std::iter::once("request".to_owned()))
        .collect::<Vec<_>>();
    let inner = format!(
        "{} {}{}{}",
        route.prelude.join(" "),
        if route.around.is_empty() {
            String::new()
        } else {
            check_rules(route)
        },
        application_steps(context, route, &before[0]),
        around_call(route, "request")
    );
    let mut body = run_steps(&route.before, "before", &before, inner);
    if closes_request {
        body = closing_request(context, &body);
    }
    (body, before[0].clone())
}

/// The expression that creates the `HTTPRouteHandler` of one resolved route.
fn route_handler(context: &RouteContext<'_>, route: &ResolvedRoute<'_>) -> String {
    let closes_request = context
        .request
        .as_ref()
        .is_some_and(|scope| scope.holds_resources);
    let (body, request) = if route.has_steps() {
        steps_body(context, route, closes_request)
    } else {
        let body = handler_body(context, route, closes_request);
        (body, "request".to_owned())
    };
    let body = format!("{}{body}", request_scope(context, &request));

    let callback = format!(
        "({request}: HTTPRequest, parameters: HTTPRouteParameters): HTTPResponse => {{ {body} }}"
    );
    // Metadata can come from a package, so it only enters the generated
    // source as encoded text.
    let method = zirk_string_literal(route.method);
    let path = zirk_string_literal(route.path);
    let list = |values: &mut dyn Iterator<Item = String>| {
        format!("[{}]", values.collect::<Vec<_>>().join(", "))
    };
    // A step can protect the route with it, also in a program without modules.
    let described =
        if context.serves_modules || !route.metadata.is_empty() {
            format!(
                "._described({}, {}, {})",
                list(&mut (route.metadata.iter()).map(|(name, _)| zirk_string_literal(name))),
                list(&mut (route.metadata.iter()).map(|(_, values)| list(
                    &mut values.iter().map(|text| zirk_string_literal(text))
                ))),
                context.serves_modules
            )
        } else {
            String::new()
        };
    let described = match &route.receives {
        Some(files) => format!(
            "{described}._receiving([{}], [{}])",
            [
                (!files.on_disk.is_empty()).then_some("HTTPRouteHandler._on_disk()"),
                files.live.as_ref().map(|_| "HTTPRouteHandler._live()"),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", "),
            [&files.on_disk[..], files.live.as_slice()]
                .into_iter()
                .filter(|names| !names.is_empty())
                .map(|names| list(&mut names.iter().map(|name| zirk_string_literal(name))))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        None => described,
    };
    if context
        .application
        .as_ref()
        .is_some_and(|scope| scope.holds_resources)
    {
        format!(
            "HTTPRouteHandler.create_with_lifecycle({method}, {path}, -1, {callback}, (): Void => {{ application.close(); }}){described}"
        )
    } else {
        format!("HTTPRouteHandler.create({method}, {path}, -1, {callback}){described}")
    }
}

pub(crate) fn zirk_string_literal(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 2);
    output.push('"');
    for character in value.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '"' => output.push_str("\\\""),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\0' => output.push_str("\\0"),
            // Braces would otherwise open an interpolation.
            '{' => output.push_str("\\{"),
            '}' => output.push_str("\\}"),
            value => output.push(value),
        }
    }
    output.push('"');
    output
}
