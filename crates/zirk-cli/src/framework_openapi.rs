//! Deterministic OpenAPI 3.1 emission from checked framework metadata.

use std::collections::BTreeMap;

use crate::framework_routes::{BodyCodec, body_codec, json_codecs};
use crate::zpkg::{
    PortableFrameworkRecord, PortableFrameworkValue, PortableRouteParameterBinding,
    PortableSourceRange,
};
use zirk_ast::Program;
use zirk_decorators::RouteParameterBinding;
use zirk_diagnostics::SourceMap;
use zirk_sema::CheckedProgram;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApiError {
    pub route: String,
    pub type_name: String,
    pub package: String,
    pub source: PortableSourceRange,
}

/// The version of an API that no project gives one.
pub const DEFAULT_API_VERSION: &str = "1.0.0";

/// Produces canonical OpenAPI JSON. The input contains only compiler-checked
/// route records and typed bindings, so output needs no runtime reflection.
pub fn generate(
    records: &[PortableFrameworkRecord],
    bindings: &[PortableRouteParameterBinding],
    title: &str,
) -> Result<String, OpenApiError> {
    generate_document(
        records,
        bindings,
        title,
        DEFAULT_API_VERSION,
        Schemas::default(),
    )
}

/// Like [`generate`], and also describes the classes whose JSON form the
/// compiler generates, since it knows that form exactly.
#[allow(clippy::too_many_arguments)]
pub fn generate_for_program(
    records: &[PortableFrameworkRecord],
    bindings: &[PortableRouteParameterBinding],
    title: &str,
    version: &str,
    program: &Program,
    checked: &CheckedProgram,
    sources: &SourceMap,
) -> Result<String, OpenApiError> {
    let schemas = Schemas {
        program: Some((program, checked, sources)),
        components: BTreeMap::new(),
    };
    generate_document(records, bindings, title, version, schemas)
}

fn generate_document(
    records: &[PortableFrameworkRecord],
    bindings: &[PortableRouteParameterBinding],
    title: &str,
    version: &str,
    mut schemas: Schemas<'_>,
) -> Result<String, OpenApiError> {
    let mut routes = records
        .iter()
        .filter(|record| record.schema == "route")
        .collect::<Vec<_>>();
    routes.sort_by(|left, right| {
        route_field(left, "path")
            .cmp(route_field(right, "path"))
            .then_with(|| route_field(left, "method").cmp(route_field(right, "method")))
            .then_with(|| left.target.id.cmp(&right.target.id))
    });
    let mut paths = BTreeMap::<String, serde_json::Map<String, serde_json::Value>>::new();
    for route in routes {
        let path = route_field(route, "path");
        let method = route_field(route, "method").to_ascii_lowercase();
        let response_type = route_field(route, "response_type");
        let media_types = route_field(route, "media_types")
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let route_bindings = bindings
            .iter()
            .filter(|binding| binding.route.id == route.target.id)
            .collect::<Vec<_>>();
        let mut parameters = Vec::new();
        let mut request_body = None;
        // A form with files is one body of several parameters.
        let mut form = None;
        let mut files = Vec::new();
        for binding in route_bindings {
            if binding.is_variadic || !binding.binding.is_sent() {
                continue;
            }
            let required =
                !binding.is_optional && !binding.has_default && !binding.type_name.ends_with('?');
            if binding.binding == RouteParameterBinding::Body {
                // The bytes have no schema of their own: the media type says it.
                let content = if binding.type_name.trim_end_matches('?') == "String" {
                    let schema = apply_validators(serde_json::json!({ "type": "string" }), binding);
                    serde_json::json!({ "text/plain": { "schema": schema } })
                } else {
                    serde_json::json!({ "application/octet-stream": {} })
                };
                request_body =
                    Some(serde_json::json!({ "required": required, "content": content }));
                continue;
            }
            if binding.binding == RouteParameterBinding::FormFile {
                let name = binding.key.as_deref().unwrap_or(&binding.label);
                files.push((name, binding.type_name.starts_with("List<"), required));
                continue;
            }
            // A form has no null: without one there is no body.
            let type_name = match binding.binding {
                RouteParameterBinding::FormBody => binding.type_name.trim_end_matches('?'),
                _ => &binding.type_name,
            };
            let schema = schemas
                .schema_for(type_name, Direction::Read)
                .ok_or_else(|| OpenApiError {
                    route: route.target.declaration.clone(),
                    type_name: binding.type_name.clone(),
                    package: route.target.package.clone(),
                    source: route.target_source.clone(),
                })?;
            let schema = apply_validators(schema, binding);
            match binding.binding {
                RouteParameterBinding::Path
                | RouteParameterBinding::Query
                | RouteParameterBinding::Header
                | RouteParameterBinding::Cookie => {
                    let location = match binding.binding {
                        RouteParameterBinding::Path => "path",
                        RouteParameterBinding::Query => "query",
                        RouteParameterBinding::Header => "header",
                        RouteParameterBinding::Cookie => "cookie",
                        _ => unreachable!(),
                    };
                    parameters.push(serde_json::json!({
                        "name": binding.key.as_deref().unwrap_or(&binding.label),
                        "in": location,
                        "required": location == "path" || required,
                        "schema": schema,
                    }));
                }
                RouteParameterBinding::JsonBody => {
                    let content_type = media_types
                        .iter()
                        .find(|media| media.as_str() == "application/json")
                        .cloned()
                        .unwrap_or_else(|| "application/json".to_owned());
                    let mut content = serde_json::Map::new();
                    content.insert(content_type, serde_json::json!({ "schema": schema }));
                    request_body =
                        Some(serde_json::json!({ "required": required, "content": content }));
                }
                RouteParameterBinding::FormBody => form = Some((required, schema)),
                _ => {}
            }
        }
        if form.is_some() || !files.is_empty() {
            request_body = Some(schemas.form_body(form, &files));
        }
        let response_schema = if response_type == "Void" || response_type == "Unit" {
            None
        } else {
            Some(
                schemas
                    .schema_for(response_type, Direction::Write)
                    .ok_or_else(|| OpenApiError {
                        route: route.target.declaration.clone(),
                        type_name: response_type.to_owned(),
                        package: route.target.package.clone(),
                        source: route.target_source.clone(),
                    })?,
            )
        };
        let mut response = serde_json::Map::new();
        response.insert(
            "description".into(),
            serde_json::json!("Successful response"),
        );
        if let Some(schema) = response_schema {
            let mut content = serde_json::Map::new();
            for media_type in &media_types {
                content.insert(media_type.clone(), serde_json::json!({ "schema": schema }));
            }
            response.insert("content".into(), serde_json::Value::Object(content));
        }
        let mut responses = BTreeMap::new();
        let returns_nothing = matches!(
            &route.target_metadata,
            PortableFrameworkValue::Record(fields)
                if matches!(fields.get(2), Some(PortableFrameworkValue::String(name)) if name == "Void")
        );
        let usual = if returns_nothing { 204 } else { 200 };
        let success = crate::frontend::portable_component_field(&route.descriptor, "status")
            .and_then(crate::frontend::portable_framework_string)
            .and_then(|status| status.parse::<i128>().ok())
            .filter(|status| (200..=399).contains(status))
            .unwrap_or(usual);
        responses.insert(success.to_string(), serde_json::Value::Object(response));
        for error in records
            .iter()
            .filter(|record| record.schema == "route_error" && record.target.id == route.target.id)
        {
            let status = route_integer_field(error, "status")
                .and_then(|value| u16::try_from(value).ok())
                .filter(|status| (400..=599).contains(status));
            let Some(status) = status else {
                continue;
            };
            let description = route_field(error, "public_message");
            responses.insert(
                status.to_string(),
                serde_json::json!({ "description": description }),
            );
        }
        let operation = serde_json::json!({
            "operationId": format!("{}_{}", route.target.module.replace('.', "_"), route.target.declaration),
            "parameters": parameters,
            "responses": responses,
        });
        let mut operation = operation.as_object().cloned().unwrap_or_default();
        if let Some(request_body) = request_body {
            operation.insert("requestBody".into(), request_body);
        }
        paths
            .entry(openapi_path(path))
            .or_default()
            .insert(method, serde_json::Value::Object(operation));
    }
    // OpenAPI describes the QUERY method from version 3.2 on.
    let has_query = paths.values().any(|path| path.contains_key("query"));
    let mut document = serde_json::json!({
        "openapi": if has_query { "3.2.0" } else { "3.1.0" },
        "info": { "title": title, "version": version },
        "paths": paths,
    });
    if !schemas.components.is_empty() {
        document["components"] = serde_json::json!({ "schemas": schemas.components });
    }
    serde_json::to_string_pretty(&document).map_err(|_| OpenApiError {
        route: "<document>".into(),
        type_name: "<serialization>".into(),
        package: String::new(),
        source: PortableSourceRange {
            file: "<generated>".into(),
            start: 0,
            end: 0,
            start_line: 0,
            start_column: 0,
        },
    })
}

fn route_field<'a>(record: &'a PortableFrameworkRecord, name: &str) -> &'a str {
    let PortableFrameworkValue::TypedRecord { fields, .. } = &record.descriptor else {
        return "";
    };
    fields
        .iter()
        .find_map(|(key, value)| {
            if key != name {
                return None;
            }
            match value {
                PortableFrameworkValue::String(value) => Some(value.as_str()),
                _ => None,
            }
        })
        .unwrap_or("")
}

fn route_integer_field(record: &PortableFrameworkRecord, name: &str) -> Option<i128> {
    let PortableFrameworkValue::TypedRecord { fields, .. } = &record.descriptor else {
        return None;
    };
    fields.iter().find_map(|(key, value)| {
        if key != name {
            return None;
        }
        match value {
            PortableFrameworkValue::Integer { value, .. } => value.parse().ok(),
            _ => None,
        }
    })
}

/// Writes `/users/:id` as OpenAPI does, `/users/{id}`.
fn openapi_path(path: &str) -> String {
    let segments: Vec<_> = path
        .split('/')
        .map(
            |segment| match zirk_decorators::framework_route_parameter(segment) {
                Some(name) => format!("{{{name}}}"),
                None => segment.to_owned(),
            },
        )
        .collect();
    segments.join("/")
}

/// A class can have fields that are only read or only written, so the two forms
/// have their own schemas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// What the client sends.
    Read,
    /// What the program answers.
    Write,
}

/// The JSON schemas of the document, with those of classes kept apart so
/// that several routes can share them.
#[derive(Default)]
struct Schemas<'a> {
    program: Option<(&'a Program, &'a CheckedProgram, &'a SourceMap)>,
    components: BTreeMap<String, serde_json::Value>,
}

impl Schemas<'_> {
    fn schema_for(&mut self, type_name: &str, direction: Direction) -> Option<serde_json::Value> {
        let (base, nullable) = type_name
            .strip_suffix('?')
            .map_or((type_name, false), |base| (base, true));
        let mut schema = match base {
            "String" | "Char" => serde_json::json!({ "type": "string" }),
            "Boolean" => serde_json::json!({ "type": "boolean" }),
            "Byte" | "UInt8" => {
                serde_json::json!({ "type": "integer", "format": "int32", "minimum": 0, "maximum": 255 })
            }
            "Int8" => {
                serde_json::json!({ "type": "integer", "format": "int32", "minimum": -128, "maximum": 127 })
            }
            "Int16" => serde_json::json!({ "type": "integer", "format": "int32" }),
            "Int32" => serde_json::json!({ "type": "integer", "format": "int32" }),
            "UInt16" | "UInt32" => {
                serde_json::json!({ "type": "integer", "format": "int64", "minimum": 0 })
            }
            "Int64" => serde_json::json!({ "type": "integer", "format": "int64" }),
            "UInt64" => serde_json::json!({ "type": "integer", "format": "int64", "minimum": 0 }),
            "Float32" => serde_json::json!({ "type": "number", "format": "float" }),
            "Float64" => serde_json::json!({ "type": "number", "format": "double" }),
            "List" | "Array" => return None,
            _ => {
                let element = (["List<", "Array<"].iter())
                    .find_map(|container| base.strip_prefix(container)?.strip_suffix('>'));
                match element {
                    Some(element) => {
                        serde_json::json!({ "type": "array", "items": self.schema_for(element, direction)? })
                    }
                    None => self.class_schema(base, direction)?,
                }
            }
        };
        if nullable {
            schema = serde_json::json!({ "anyOf": [schema, { "type": "null" }] });
        }
        Some(schema)
    }

    /// The body of a form: the schema of its texts, and the name of each file
    /// with whether it is a list and whether it is required.
    fn form_body(
        &self,
        form: Option<(bool, serde_json::Value)>,
        files: &[(&str, bool, bool)],
    ) -> serde_json::Value {
        let (texts_required, texts) = form.unzip();
        if files.is_empty() {
            return serde_json::json!({
                "required": texts_required,
                "content": {
                    "application/x-www-form-urlencoded": { "schema": texts },
                    "multipart/form-data": { "schema": texts },
                },
            });
        }
        // The fields of the class go beside the files: a strict class would
        // refuse them if the schema only referred to it.
        let mut schema = texts
            .as_ref()
            .and_then(|texts| texts["$ref"].as_str()?.rsplit('/').next())
            .and_then(|component| self.components.get(component))
            .cloned()
            .or(texts)
            .unwrap_or_else(|| serde_json::json!({ "type": "object" }));
        let mut required = match schema["required"].take() {
            serde_json::Value::Array(names) if texts_required == Some(true) => names,
            _ => Vec::new(),
        };
        for (name, is_list, is_required) in files {
            let file = serde_json::json!({ "type": "string", "format": "binary" });
            schema["properties"][*name] = match is_list {
                true => serde_json::json!({ "type": "array", "items": file }),
                false => file,
            };
            if *is_required && !is_list {
                required.push(serde_json::json!(name));
            }
        }
        let is_needed = texts_required == Some(true) || !required.is_empty();
        if let Some(schema) = schema.as_object_mut() {
            schema.remove("required");
            if !required.is_empty() {
                schema.insert("required".into(), serde_json::Value::Array(required));
            }
        }
        serde_json::json!({
            "required": is_needed,
            "content": { "multipart/form-data": { "schema": schema } },
        })
    }

    /// A reference to the schema of a class with a generated codec, or of one
    /// without a codec, whose public fields are its JSON form. A codec written
    /// by hand can use any form, so its class has no schema.
    fn class_schema(&mut self, name: &str, direction: Direction) -> Option<serde_json::Value> {
        let (program, checked, sources) = self.program?;
        // A case of an enum is its name.
        if let Some(choice) = checked.enums.iter().find(|choice| choice.name == name) {
            if (choice.variants.iter()).any(|variant| !variant.associated.is_empty()) {
                return None;
            }
            let names: Vec<_> = choice
                .variants
                .iter()
                .map(|variant| &variant.name)
                .collect();
            return Some(serde_json::json!({ "type": "string", "enum": names }));
        }
        let class = checked.classes.iter().find(|class| class.name == name)?;
        if !json_codecs(checked, sources, name).is_empty()
            && !matches!(body_codec(checked, sources, name), Ok(BodyCodec::Generated))
        {
            return None;
        }
        let in_document = (program.classes.iter())
            .find(|class| class.name.name == name)
            .map(|class| zirk_sema::document_fields(program, class))
            .unwrap_or_default();
        // The dollar of a name of a package is not for a document.
        let mut component = name.replace('$', ".");
        if direction == Direction::Read && reads_another_form(program, checked, name) {
            component.push_str("Input");
            while checked.classes.iter().any(|class| class.name == component) {
                component.push('_');
            }
        }
        let reference = serde_json::json!({ "$ref": format!("#/components/schemas/{component}") });
        if self.components.contains_key(&component) {
            return Some(reference);
        }
        // Registered first, so a class that contains itself ends here.
        self.components
            .insert(component.clone(), serde_json::Value::Null);
        let mut properties = serde_json::Map::new();
        let mut required = Vec::new();
        for field in class
            .fields
            .iter()
            .filter(|field| !field.is_static && field.visibility == zirk_ast::Visibility::Public)
        {
            let known = (in_document.fields.iter()).find(|known| known.field == field.name);
            let takes_part = known.is_none_or(|known| match direction {
                Direction::Read => known.read,
                Direction::Write => known.written,
            });
            if !takes_part {
                continue;
            }
            let in_document = known.map_or(&field.name, |known| &known.name);
            let schema = self.schema_for(&checked.describe_type(field.ty), direction)?;
            properties.insert(in_document.clone(), schema);
            if field.default.is_none() {
                required.push(in_document.clone());
            }
        }
        if direction == Direction::Write {
            for (in_document, method) in &in_document.methods {
                let returns = class.method(method)?.returns;
                let schema = self.schema_for(&checked.describe_type(returns), direction)?;
                properties.insert(in_document.clone(), schema);
                required.push(in_document.clone());
            }
        }
        let mut schema = serde_json::json!({
            "type": "object",
            "properties": properties,
            "required": required,
        });
        if direction == Direction::Read && in_document.is_strict {
            schema["additionalProperties"] = serde_json::json!(false);
        }
        self.components.insert(component, schema);
        Some(reference)
    }
}

/// Whether a class, or one that it holds, is not read as it is written.
fn reads_another_form(program: &Program, checked: &CheckedProgram, name: &str) -> bool {
    let mut pending = vec![name];
    let mut seen = Vec::new();
    while let Some(name) = pending.pop() {
        if seen.contains(&name) {
            continue;
        }
        seen.push(name);
        if let Some(class) = program.classes.iter().find(|class| class.name.name == name) {
            let known = zirk_sema::document_fields(program, class);
            if known.is_strict
                || !known.methods.is_empty()
                || known.fields.iter().any(|field| field.read != field.written)
            {
                return true;
            }
        }
        let fields = (checked.classes.iter())
            .filter(|class| class.name == name)
            .flat_map(|class| &class.fields);
        for field in fields {
            let mut ty = field.ty;
            loop {
                ty = match ty.base {
                    zirk_sema::Base::List(id) => checked.list_types[id as usize],
                    zirk_sema::Base::Array(id) => checked.array_types[id as usize],
                    _ => break,
                };
            }
            if let zirk_sema::Base::Class(id) = ty.base {
                pending.push(&checked.classes[id as usize].name);
            }
        }
    }
    false
}

fn apply_validators(
    mut schema: serde_json::Value,
    binding: &PortableRouteParameterBinding,
) -> serde_json::Value {
    if schema.get("type").is_none()
        && let Some(target) = schema
            .get_mut("anyOf")
            .and_then(serde_json::Value::as_array_mut)
            .and_then(|items| items.first_mut())
    {
        apply_constraints(target, binding);
        return schema;
    }
    apply_constraints(&mut schema, binding);
    schema
}

fn apply_constraints(target: &mut serde_json::Value, binding: &PortableRouteParameterBinding) {
    for validator in &binding.validators {
        match validator {
            zirk_decorators::RouteValidator::MinValue(value) => {
                target["minimum"] = serde_json::json!(value);
            }
            zirk_decorators::RouteValidator::MaxValue(value) => {
                target["maximum"] = serde_json::json!(value);
            }
            zirk_decorators::RouteValidator::MinLength(value) => {
                target["minLength"] = serde_json::json!(value);
            }
            zirk_decorators::RouteValidator::MaxLength(value) => {
                target["maxLength"] = serde_json::json!(value);
            }
            zirk_decorators::RouteValidator::NonEmpty => {
                target["minLength"] = serde_json::json!(1);
            }
            zirk_decorators::RouteValidator::Required => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zpkg::{PortableFrameworkReference, PortableSourceRange};

    fn reference(declaration: &str, id: &str) -> PortableFrameworkReference {
        PortableFrameworkReference {
            package: "demo".into(),
            module: "api".into(),
            declaration: declaration.into(),
            source_anchor: format!("api:{declaration}"),
            visibility: "share".into(),
            contract_fingerprint: "sha256:test".into(),
            id: id.into(),
        }
    }

    fn route(response_type: &str) -> PortableFrameworkRecord {
        PortableFrameworkRecord {
            schema: "route".into(),
            record_type: "RouteDescriptor".into(),
            target: reference("get_user", "route-1"),
            target_kind: "function".into(),
            target_name: "get_user".into(),
            decorator_name: "Route".into(),
            target_source: PortableSourceRange {
                file: "src/api.zrk".into(),
                start: 100,
                end: 180,
                start_line: 0,
                start_column: 0,
            },
            application: PortableSourceRange {
                file: "src/api.zrk".into(),
                start: 100,
                end: 120,
                start_line: 0,
                start_column: 0,
            },
            descriptor: PortableFrameworkValue::TypedRecord {
                type_name: "RouteDescriptor".into(),
                field_types: vec![
                    ("method".into(), "String".into()),
                    ("path".into(), "String".into()),
                    ("handler".into(), "String".into()),
                    ("response_type".into(), "String".into()),
                    ("media_types".into(), "String".into()),
                ],
                fields: vec![
                    (
                        "method".into(),
                        PortableFrameworkValue::String("GET".into()),
                    ),
                    (
                        "path".into(),
                        PortableFrameworkValue::String("/users/:id".into()),
                    ),
                    (
                        "handler".into(),
                        PortableFrameworkValue::String("get_user".into()),
                    ),
                    (
                        "response_type".into(),
                        PortableFrameworkValue::String(response_type.into()),
                    ),
                    (
                        "media_types".into(),
                        PortableFrameworkValue::String("application/json".into()),
                    ),
                ],
            },
            target_metadata: PortableFrameworkValue::Null,
        }
    }

    fn binding(type_name: &str) -> PortableRouteParameterBinding {
        PortableRouteParameterBinding {
            route: reference("get_user", "route-1"),
            parameter: reference("id", "parameter-1"),
            position: 0,
            label: "id".into(),
            type_name: type_name.into(),
            binding: RouteParameterBinding::Path,
            key: Some("id".into()),
            validators: vec![zirk_decorators::RouteValidator::MinValue(1)],
            is_optional: false,
            is_variadic: false,
            has_default: false,
        }
    }

    #[test]
    fn emits_deterministic_openapi_paths_parameters_validators_and_response_schemas() {
        let records = vec![route("String")];
        let bindings = vec![binding("Int32")];
        let first = generate(&records, &bindings, "User API").unwrap();
        let second = generate(&records, &bindings, "User API").unwrap();
        assert_eq!(first, second);
        let document: serde_json::Value = serde_json::from_str(&first).unwrap();
        assert_eq!(document["openapi"], "3.1.0");
        assert_eq!(
            document["paths"]["/users/{id}"]["get"]["parameters"][0]["required"],
            true
        );
        assert_eq!(
            document["paths"]["/users/{id}"]["get"]["parameters"][0]["schema"]["minimum"],
            1
        );
        assert_eq!(
            document["paths"]["/users/{id}"]["get"]["responses"]["200"]["content"]["application/json"]
                ["schema"]["type"],
            "string"
        );
    }

    #[test]
    fn a_query_route_needs_the_version_that_describes_it() {
        let mut route = route("String");
        let PortableFrameworkValue::TypedRecord { fields, .. } = &mut route.descriptor else {
            unreachable!()
        };
        fields[0].1 = PortableFrameworkValue::String("QUERY".into());
        let text = generate(&[route], &[binding("Int32")], "User API").unwrap();
        let document: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(document["openapi"], "3.2.0");
        assert!(document["paths"]["/users/{id}"]["query"].is_object());
    }

    #[test]
    fn unsupported_types_report_the_route_source_range() {
        let error = generate(&[route("Void")], &[binding("User")], "User API").unwrap_err();
        assert_eq!(error.type_name, "User");
        assert_eq!(error.route, "get_user");
        assert_eq!(error.source.file, "src/api.zrk");
        assert_eq!(error.source.start, 100);
    }
}
