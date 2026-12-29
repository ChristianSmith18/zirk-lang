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

struct ErrorMapping {
    type_name: String,
    status: u16,
    public_message: String,
}

/// A route with everything the generated table needs.
struct ResolvedRoute<'a> {
    method: &'a str,
    path: &'a str,
    imports: BTreeSet<String>,
    alias: String,
    prelude: Vec<String>,
    arguments: Vec<String>,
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
            Err(failure) => failures.push(failure),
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
) -> Result<ResolvedRoute<'a>, RouteFailure> {
    let fail = |cause: String, help: &str| RouteFailure {
        route: record.target.declaration.clone(),
        cause,
        help: help.to_owned(),
        package: record.target.package.clone(),
        source: record.target_source.clone(),
    };
    if record.target_kind != "function" {
        return Err(fail(
            format!(
                "the route is declared on a {}, and only functions are served",
                record.target_kind
            ),
            "declare the route on a shared function that receives what it needs as parameters",
        ));
    }
    let checked = context.checked;
    let Some(signature) = checked.functions.get(&record.target.declaration) else {
        return Err(fail(
            "its handler function is not part of the program".to_owned(),
            "import the module that declares the handler",
        ));
    };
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
    let returns = checked.describe_type(signature.returns);
    if !returns.ends_with("HTTPResponse") {
        return Err(fail(
            format!("the handler returns `{returns}`"),
            "return `HTTPResponse` from the handler",
        ));
    }

    let thrown = signature
        .throws
        .iter()
        .map(|error| checked.describe_type(*error))
        .collect::<Vec<_>>();
    let errors = resolve_error_mappings(context, record, &thrown, &fail)?;
    let has_unmapped_error = thrown
        .iter()
        .any(|error| !errors.iter().any(|mapping| mapping.type_name == *error));

    let alias = format!("_zirk_framework_route_{index}");
    let mut imports = BTreeSet::new();
    let import_source = handler_import_source(context, record).ok_or_else(|| {
        fail(
            "the generated table cannot import its handler".to_owned(),
            "declare the handler in a module of the program and mark it `share`",
        )
    })?;
    imports.insert(format!(
        "import {{ {} -> {alias} }} from {import_source};",
        record.target.declaration
    ));
    for mapping in &errors {
        let import = checked
            .classes
            .iter()
            .find(|class| class.name == mapping.type_name)
            .and_then(|class| {
                relative_import_path(
                    context.generated_file_name,
                    context.sources.file(class.span.file).name(),
                )
            })
            .ok_or_else(|| {
                fail(
                    format!(
                        "the generated table cannot import its error `{}`",
                        mapping.type_name
                    ),
                    "declare the error in a module of the program and mark it `share`",
                )
            })?;
        imports.insert(format!(
            "import {{ {} }} from \"{import}\";",
            mapping.type_name
        ));
    }

    let mut bindings = context
        .route_parameter_bindings
        .iter()
        .filter(|binding| binding.route.id == record.target.id)
        .collect::<Vec<_>>();
    bindings.sort_by_key(|binding| binding.position);
    let mut prelude = Vec::new();
    let mut arguments = Vec::with_capacity(signature.params.len());
    for (position, parameter) in signature.params.iter().enumerate() {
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
        let value = resolve_argument(context, index, binding, &mut prelude, &mut imports).map_err(
            |(cause, help)| RouteFailure {
                route: record.target.declaration.clone(),
                cause: format!("parameter `{}` {cause}", binding.label),
                help,
                package: record.target.package.clone(),
                source: parameter_source(context, binding)
                    .unwrap_or_else(|| record.target_source.clone()),
            },
        )?;
        arguments.push(value);
    }

    Ok(ResolvedRoute {
        method,
        path,
        imports,
        alias,
        prelude,
        arguments,
        errors,
        throws: !thrown.is_empty(),
        has_unmapped_error,
    })
}

fn resolve_error_mappings(
    context: &RouteContext<'_>,
    route: &PortableFrameworkRecord,
    thrown: &[String],
    fail: &impl Fn(String, &str) -> RouteFailure,
) -> Result<Vec<ErrorMapping>, RouteFailure> {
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
            status,
            public_message: public_message.to_owned(),
        });
    }
    Ok(mappings)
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
/// first, including the early 400 and 415 responses, go to `prelude`.
fn resolve_argument(
    context: &RouteContext<'_>,
    route_index: usize,
    binding: &PortableRouteParameterBinding,
    prelude: &mut Vec<String>,
    imports: &mut BTreeSet<String>,
) -> Result<String, ArgumentFailure> {
    if binding.is_optional || binding.is_variadic || binding.has_default {
        return Err((
            "is optional, variadic or has a default value".to_owned(),
            "make the parameter required".to_owned(),
        ));
    }
    let parameter = format!("_zirk_route_{route_index}_arg_{}", binding.position);
    match binding.binding {
        RouteParameterBinding::Dependency => return resolve_dependency(context, binding),
        RouteParameterBinding::Path => {
            let bad_request = "HTTPResponse.from_text(400, \"Invalid route parameter\")";
            let key = zirk_string_literal(binding.key.as_deref().unwrap_or(&binding.label));
            match binding.type_name.as_str() {
                "String" => prelude.push(format!(
                    "mut {parameter}: String = parameters.get({key}) ?? \"\";"
                )),
                "Int32" => prelude.push(format!(
                    "mut {parameter}_raw: String = parameters.get({key}) ?? \"\"; mut {parameter}: Int32 = 0; match Int32.parse({parameter}_raw) {{ Ok(value) => {{ {parameter} = value; }} Error(_) => {{ return {bad_request}; }} }}"
                )),
                other => {
                    return Err((
                        format!("has type `{other}`, which cannot be read from the path"),
                        "use `String` or `Int32`".to_owned(),
                    ));
                }
            }
            push_validators(binding, &parameter, bad_request, prelude)?;
        }
        RouteParameterBinding::JsonBody => {
            if binding.type_name != "Int32" {
                return Err((
                    format!(
                        "has type `{}`, which cannot be read from a JSON body",
                        binding.type_name
                    ),
                    "use `Int32`, or read the body from an `HTTPRequest` handler".to_owned(),
                ));
            }
            imports.insert("import { JSON } from std.json;".to_owned());
            push_json_scalar(&parameter, prelude);
            push_validators(
                binding,
                &parameter,
                "HTTPResponse.from_text(400, \"JSON body validation failed\")",
                prelude,
            )?;
        }
        RouteParameterBinding::Query
        | RouteParameterBinding::Header
        | RouteParameterBinding::Cookie => {
            return Err((
                "is bound to the query, a header or a cookie, which are not served yet".to_owned(),
                "bind it to the path or to the JSON body".to_owned(),
            ));
        }
    }
    Ok(parameter)
}

fn push_json_scalar(parameter: &str, prelude: &mut Vec<String>) {
    let bad_text = "HTTPResponse.from_text(400, \"Invalid UTF-8 request body\")";
    let bad_json = "HTTPResponse.from_text(400, \"Malformed JSON request body\")";
    let bad_scalar = "HTTPResponse.from_text(400, \"Invalid JSON scalar\")";
    let bad_media = "HTTPResponse.from_text(415, \"Unsupported media type\")";
    prelude.push(format!(
        "mut {parameter}_content_types: List<String> = List(); match request.header_values(\"content-type\") {{ Ok(values) => {{ {parameter}_content_types = values; }} Error(_) => {{ return {bad_media}; }} }} if {parameter}_content_types.length != 1 || !{parameter}_content_types[0].starts_with(\"application/json\") {{ return {bad_media}; }}"
    ));
    prelude.push(format!(
        "mut {parameter}_text: String = \"\"; match request.text_body() {{ Ok(value) => {{ {parameter}_text = value; }} Error(_) => {{ return {bad_text}; }} }}"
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
    rejection: &str,
    prelude: &mut Vec<String>,
) -> Result<(), ArgumentFailure> {
    for validator in &binding.validators {
        let check = match (validator, binding.type_name.as_str()) {
            (RouteValidator::Required, _) => continue,
            (RouteValidator::MinValue(value), "Int32") => format!("{parameter} < {value}"),
            (RouteValidator::MaxValue(value), "Int32") => format!("{parameter} > {value}"),
            (_, type_name) => {
                return Err((
                    format!("has a validator that does not apply to `{type_name}`"),
                    "use `min` and `max` with `Int32`, and `required` with any type".to_owned(),
                ));
            }
        };
        prelude.push(format!("if {check} {{ return {rejection}; }}"));
    }
    Ok(())
}

fn resolve_dependency(
    context: &RouteContext<'_>,
    binding: &PortableRouteParameterBinding,
) -> Result<String, ArgumentFailure> {
    let type_name = binding.type_name.as_str();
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
    let call = format!("{}({})", route.alias, route.arguments.join(", "));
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
        body.push_str(&format!("try {{ response = {call}; }}"));
        for mapping in &route.errors {
            body.push_str(&format!(
                " catch {}(_) {{ response = HTTPResponse.from_text({}, {}); }}",
                mapping.type_name,
                mapping.status,
                zirk_string_literal(&mapping.public_message)
            ));
        }
        // The error itself stays out of the response: its message may carry
        // details that are not meant for the client.
        if route.has_unmapped_error {
            body.push_str(" catch Throwable(_) { response = HTTPResponse.from_text(500, \"Internal Server Error\"); }");
        }
    } else if closes_request {
        body.push_str(&format!("response = {call};"));
    } else {
        body.push_str(&format!("return {call};"));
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
    let path = zirk_string_literal(&dispatch_path(route.path));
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

/// Rewrites `/items/{id}` as the router's `/items/:id`.
fn dispatch_path(path: &str) -> String {
    path.chars()
        .filter(|character| *character != '}')
        .map(|character| if character == '{' { ':' } else { character })
        .collect()
}
