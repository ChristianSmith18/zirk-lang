//! Closed, versioned metadata schemas consumed by compiler-owned graph passes.
//!
//! These records are data only: declaration references identify compiler
//! declarations and are never resolved through runtime strings.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const FRAMEWORK_METADATA_SCHEMA_VERSION: u16 = 1;

/// The fields that a record of this many can have: all of the schema, or the
/// ones before those that are optional.
pub fn framework_metadata_record_fields(
    type_name: &str,
    count: usize,
) -> Option<&'static [(&'static str, &'static str)]> {
    let fields = framework_metadata_record_schema(type_name)?;
    let optional = match type_name {
        "RouteGroupDescriptor" => 1,
        // `status` and `headers` come together.
        "RouteDescriptor" => 2,
        _ => return Some(fields),
    };
    if count + optional == fields.len() {
        return Some(&fields[..count]);
    }
    Some(fields)
}

/// Closed source-level record contracts accepted by framework metadata
/// emission. The field spellings are captured from each materialized record's
/// IR layout and checked before the record can enter a compiler graph.
pub fn framework_metadata_record_schema(
    type_name: &str,
) -> Option<&'static [(&'static str, &'static str)]> {
    Some(match type_name {
        "RouteDescriptor" => &[
            ("method", "String"),
            ("path", "String"),
            ("handler", "String"),
            ("response_type", "String"),
            ("media_types", "String"),
            // The status of what the handler returns, as a decorator reads it
            // from another one, or an empty text for the usual status. Then the
            // name and value of each header, one after the other.
            ("status", "String"),
            ("headers", "Array<String>"),
        ],
        "RouteParameterDescriptor" => &[
            ("parameter", "String"),
            ("position", "String"),
            ("label", "String"),
            ("type_name", "String"),
            ("binding", "String"),
            ("key", "String"),
            ("validators", "Array<String>"),
        ],
        "RouteErrorDescriptor" => &[
            ("error_type", "String"),
            ("status", "Int32"),
            ("public_message", "String"),
        ],
        // A field of type `Class<T>` holds the identity of the class as text.
        "RouteStepDescriptor" => &[
            ("handler", "String"),
            ("step", "String"),
            ("stage", "String"),
            ("order", "Int32"),
        ],
        // What a step reads with `request.route()`, under `name`.
        "RouteMetadataDescriptor" => &[
            ("handler", "String"),
            ("name", "String"),
            ("values", "Array<String>"),
        ],
        // Puts in the program the OpenAPI document of the routes of a module. An
        // empty title or version is the one of the project.
        "RouteDocumentDescriptor" => &[
            ("path", "String"),
            ("title", "String"),
            ("version", "String"),
        ],
        "RouteGroupDescriptor" => &[
            ("controllers", "Array<String>"),
            ("imports", "Array<String>"),
            ("providers", "Array<String>"),
            ("exports", "Array<String>"),
            ("global", "Boolean"),
        ],
        "ProviderDescriptor" => &[
            ("token", "String"),
            ("qualifier", "String"),
            ("implementation", "String"),
            ("factory", "String"),
            ("scope", "String"),
            ("dependencies", "Array<String>"),
        ],
        "ComponentDescriptor" => &[
            ("component", "String"),
            ("template_input", "String"),
            ("bindings", "List<ComponentBinding>"),
        ],
        "ComponentBinding" => &[
            ("template_name", "String"),
            ("member", "String"),
            ("kind", "String"),
        ],
        "PersistenceDescriptor" => &[
            ("entity", "String"),
            ("table", "String"),
            ("fields", "List<PersistenceFieldDescriptor>"),
            ("constraints", "List<PersistenceConstraintDescriptor>"),
        ],
        "PersistenceFieldDescriptor" => &[
            ("field", "String"),
            ("column", "String"),
            ("codec", "String"),
            ("key", "Boolean"),
            ("relation", "String"),
        ],
        "PersistenceConstraintDescriptor" => &[
            ("name", "String"),
            ("kind", "String"),
            ("fields", "Array<String>"),
        ],
        _ => return None,
    })
}

pub fn framework_metadata_schema_record_type(schema: &str) -> Option<&'static str> {
    match schema {
        "route" => Some("RouteDescriptor"),
        "route_parameter" => Some("RouteParameterDescriptor"),
        "route_error" => Some("RouteErrorDescriptor"),
        "route_step" => Some("RouteStepDescriptor"),
        "route_metadata" => Some("RouteMetadataDescriptor"),
        "route_document" => Some("RouteDocumentDescriptor"),
        "route_group" => Some("RouteGroupDescriptor"),
        "provider" => Some("ProviderDescriptor"),
        "component" => Some("ComponentDescriptor"),
        "persistence" => Some("PersistenceDescriptor"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameworkMetadata {
    pub schema_version: u16,
    pub target: DeclarationReference,
    pub descriptor: FrameworkDescriptor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    deny_unknown_fields,
    tag = "kind",
    content = "value",
    rename_all = "snake_case"
)]
pub enum FrameworkDescriptor {
    Route(RouteDescriptor),
    RouteParameter(RouteParameterDescriptor),
    Provider(ProviderDescriptor),
    Component(ComponentDescriptor),
    Persistence(PersistenceDescriptor),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteParameterDescriptor {
    pub parameter: DeclarationReference,
    pub position: u32,
    pub label: String,
    pub type_name: String,
    pub binding: RouteParameterBinding,
    pub key: Option<String>,
    pub validators: Vec<RouteValidator>,
}

/// Closed parameter validators supported by the framework binding contract.
/// They are declarative metadata and do not execute user code.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum RouteValidator {
    Required,
    NonEmpty,
    MinValue(i128),
    MaxValue(i128),
    MinLength(u32),
    MaxLength(u32),
}

/// Parses the closed source spelling accepted by route parameter metadata.
pub fn parse_route_validator(value: &str) -> Result<RouteValidator, MetadataError> {
    match value {
        "required" => Ok(RouteValidator::Required),
        "non_empty" => Ok(RouteValidator::NonEmpty),
        _ => {
            let Some((name, argument)) = value.split_once(':') else {
                return Err(MetadataError::InvalidValue("route parameter validator"));
            };
            match name {
                "min" => argument
                    .parse::<i128>()
                    .map(RouteValidator::MinValue)
                    .map_err(|_| MetadataError::InvalidValue("route validator minimum")),
                "max" => argument
                    .parse::<i128>()
                    .map(RouteValidator::MaxValue)
                    .map_err(|_| MetadataError::InvalidValue("route validator maximum")),
                "min_length" => argument
                    .parse::<u32>()
                    .map(RouteValidator::MinLength)
                    .map_err(|_| MetadataError::InvalidValue("route validator minimum length")),
                "max_length" => argument
                    .parse::<u32>()
                    .map(RouteValidator::MaxLength)
                    .map_err(|_| MetadataError::InvalidValue("route validator maximum length")),
                _ => Err(MetadataError::InvalidValue("route parameter validator")),
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteParameterBinding {
    Path,
    Query,
    Header,
    Cookie,
    JsonBody,
    Dependency,
    /// The fields of a form, as a class or as `HTTPFormData`.
    FormBody,
    /// The body as it was sent, as `String` or `Array<Byte>`.
    Body,
    /// The `HTTPRequest` itself.
    Request,
    /// The address of the client.
    ClientAddress,
    /// An object of the class of the parameter, created for the request.
    Created,
}

impl RouteParameterBinding {
    /// The names that `RouteParameterDescriptor.binding` accepts.
    pub const NAMES: [(&str, Self); 11] = [
        ("path", Self::Path),
        ("query", Self::Query),
        ("header", Self::Header),
        ("cookie", Self::Cookie),
        ("json_body", Self::JsonBody),
        ("form_body", Self::FormBody),
        ("body", Self::Body),
        ("dependency", Self::Dependency),
        ("request", Self::Request),
        ("client_address", Self::ClientAddress),
        ("created", Self::Created),
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        (Self::NAMES.iter()).find_map(|(known, binding)| (*known == name).then_some(*binding))
    }

    /// Whether the value is part of what the client sent.
    pub fn is_sent(self) -> bool {
        matches!(
            self,
            Self::Path
                | Self::Query
                | Self::Header
                | Self::Cookie
                | Self::JsonBody
                | Self::FormBody
                | Self::Body
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeclarationReference {
    package: String,
    module: String,
    declaration: String,
    source_anchor: String,
    visibility: String,
    contract_fingerprint: String,
    id: String,
}

/// Compatibility name for code that treats a compiler reference as an
/// identity token. Construction remains compiler-owned.
pub type DeclarationIdentity = DeclarationReference;

impl DeclarationReference {
    /// Creates a stable reference for use by compiler-owned graph passes.
    /// Language-level decorator code cannot call this constructor.
    pub fn compiler_generated(
        package: impl Into<String>,
        module: impl Into<String>,
        declaration: impl Into<String>,
        source_anchor: impl Into<String>,
        visibility: impl Into<String>,
        contract_fingerprint: impl Into<String>,
    ) -> Self {
        let mut reference = Self {
            package: package.into(),
            module: module.into(),
            declaration: declaration.into(),
            source_anchor: source_anchor.into(),
            visibility: visibility.into(),
            contract_fingerprint: contract_fingerprint.into(),
            id: String::new(),
        };
        reference.id = reference.recompute_id();
        reference
    }

    fn recompute_id(&self) -> String {
        let mut digest = Sha256::new();
        digest.update(b"zirk-framework-declaration-reference-v1\0");
        for value in [
            &self.package,
            &self.module,
            &self.declaration,
            &self.source_anchor,
            &self.visibility,
            &self.contract_fingerprint,
        ] {
            digest.update((value.len() as u64).to_be_bytes());
            digest.update(value.as_bytes());
        }
        format!("sha256:{:x}", digest.finalize())
    }

    /// Human-readable package identity for diagnostics and artifact inspection.
    pub fn package(&self) -> &str {
        &self.package
    }

    pub fn module(&self) -> &str {
        &self.module
    }

    pub fn declaration(&self) -> &str {
        &self.declaration
    }

    pub fn visibility(&self) -> &str {
        &self.visibility
    }

    pub fn source_anchor(&self) -> &str {
        &self.source_anchor
    }

    pub fn contract_fingerprint(&self) -> &str {
        &self.contract_fingerprint
    }

    /// Internal stable key; it is an identity token, not a runtime lookup name.
    pub fn stable_id(&self) -> &str {
        &self.id
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteDescriptor {
    pub method: HttpMethod,
    pub path: String,
    pub handler: DeclarationReference,
    pub response_type: String,
    pub media_types: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Options,
    Head,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderDescriptor {
    pub token: ProviderToken,
    pub qualifier: Option<ProviderQualifier>,
    pub implementation: DeclarationReference,
    pub factory: Option<DeclarationReference>,
    pub scope: ProviderScope,
    pub dependencies: Vec<ProviderDependency>,
}

/// A provider token is a validated type spelling resolved only while building
/// the static graph. It is not retained as a runtime lookup key.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProviderToken(String);

impl ProviderToken {
    pub fn new(value: impl Into<String>) -> Result<Self, MetadataError> {
        let value = value.into();
        if !valid_provider_type_name(&value) {
            return Err(MetadataError::InvalidValue("provider token"));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn valid_provider_type_name(value: &str) -> bool {
    if value.trim().is_empty() || value.chars().any(char::is_whitespace) {
        return false;
    }
    let characters = value.chars().collect::<Vec<_>>();
    let mut position = 0;
    parse_provider_type(&characters, &mut position) && position == characters.len()
}

fn parse_provider_type(characters: &[char], position: &mut usize) -> bool {
    if !characters
        .get(*position)
        .is_some_and(|character| *character == '_' || character.is_alphabetic())
    {
        return false;
    }
    *position += 1;
    while characters
        .get(*position)
        .is_some_and(|character| *character == '_' || character.is_alphanumeric())
    {
        *position += 1;
    }
    loop {
        match characters.get(*position) {
            Some('.') => {
                *position += 1;
                if !parse_provider_type_segment(characters, position) {
                    return false;
                }
            }
            Some(':') if characters.get(*position + 1) == Some(&':') => {
                *position += 2;
                if !parse_provider_type_segment(characters, position) {
                    return false;
                }
            }
            _ => break,
        }
    }
    if characters.get(*position) == Some(&'<') {
        *position += 1;
        if !parse_provider_type(characters, position) {
            return false;
        }
        while characters.get(*position) == Some(&',') {
            *position += 1;
            if !parse_provider_type(characters, position) {
                return false;
            }
        }
        if characters.get(*position) != Some(&'>') {
            return false;
        }
        *position += 1;
    }
    while characters.get(*position) == Some(&'[') && characters.get(*position + 1) == Some(&']') {
        *position += 2;
    }
    if characters.get(*position) == Some(&'?') {
        *position += 1;
    }
    true
}

fn parse_provider_type_segment(characters: &[char], position: &mut usize) -> bool {
    if !characters
        .get(*position)
        .is_some_and(|character| *character == '_' || character.is_alphabetic())
    {
        return false;
    }
    *position += 1;
    while characters
        .get(*position)
        .is_some_and(|character| *character == '_' || character.is_alphanumeric())
    {
        *position += 1;
    }
    true
}

fn provider_token_base(value: &str) -> &str {
    value
        .split_once('<')
        .map_or(value, |(base, _)| base)
        .trim_end_matches('?')
}

/// A compile-time qualifier disambiguates two implementations of the same
/// provider contract. It never participates in runtime member lookup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProviderQualifier(String);

impl ProviderQualifier {
    pub fn new(value: impl Into<String>) -> Result<Self, MetadataError> {
        let value = value.into();
        if value.trim().is_empty() || value.chars().any(char::is_whitespace) {
            return Err(MetadataError::InvalidValue("provider qualifier"));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn validate(&self) -> Result<(), MetadataError> {
        if self.0.trim().is_empty() || self.0.chars().any(char::is_whitespace) {
            Err(MetadataError::InvalidValue("provider qualifier"))
        } else {
            Ok(())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderScope {
    Application,
    Request,
    Transient,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderDependency {
    pub position: u32,
    pub parameter: DeclarationReference,
    pub token: ProviderToken,
    pub qualifier: Option<ProviderQualifier>,
}

/// A statically resolved construction plan. Every step contains a compiler
/// declaration reference so downstream lowering can emit direct calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderPlan {
    pub construction_order: Vec<ProviderConstructionStep>,
    pub dependencies: Vec<ResolvedProviderDependency>,
}

/// Explicit graph-local provider replacements for test construction. The
/// overlay is never written back to production metadata or shared caches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderGraphOverlay {
    replacements: BTreeMap<(String, Option<String>), ProviderDescriptor>,
}

impl ProviderGraphOverlay {
    pub fn replace(&mut self, provider: ProviderDescriptor) -> Result<(), ProviderOverlayError> {
        let key = provider_graph_key(&provider);
        if self.replacements.contains_key(&key) {
            return Err(ProviderOverlayError::DuplicateReplacement {
                token: key.0,
                qualifier: key.1,
            });
        }
        self.replacements.insert(key, provider);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderOverlayError {
    DuplicateReplacement {
        token: String,
        qualifier: Option<String>,
    },
    NoProviderToReplace {
        token: String,
        qualifier: Option<String>,
    },
    InvalidGraph(ProviderGraphError),
}

impl std::fmt::Display for ProviderOverlayError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateReplacement { token, qualifier } => write!(
                formatter,
                "test provider overlay replaces token `{token}` with qualifier {qualifier:?} more than once"
            ),
            Self::NoProviderToReplace { token, qualifier } => write!(
                formatter,
                "test provider overlay has no production provider for token `{token}` with qualifier {qualifier:?}"
            ),
            Self::InvalidGraph(error) => {
                write!(formatter, "test provider overlay graph is invalid: {error}")
            }
        }
    }
}

impl std::error::Error for ProviderOverlayError {}

/// Resolve a test graph by applying an explicit, immutable replacement set to
/// a copy of the production descriptors. The input registry remains intact.
pub fn resolve_provider_graph_with_overlay(
    production: &[ProviderDescriptor],
    overlay: &ProviderGraphOverlay,
) -> Result<ProviderPlan, ProviderOverlayError> {
    let mut test_graph = production.to_vec();
    for (key, replacement) in &overlay.replacements {
        let Some(index) = test_graph
            .iter()
            .position(|provider| provider_graph_key(provider) == *key)
        else {
            return Err(ProviderOverlayError::NoProviderToReplace {
                token: key.0.clone(),
                qualifier: key.1.clone(),
            });
        };
        test_graph[index] = replacement.clone();
    }
    resolve_provider_graph(&test_graph).map_err(ProviderOverlayError::InvalidGraph)
}

fn provider_graph_key(provider: &ProviderDescriptor) -> (String, Option<String>) {
    (
        provider.token.as_str().to_owned(),
        provider
            .qualifier
            .as_ref()
            .map(|qualifier| qualifier.as_str().to_owned()),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderConstructionStep {
    pub implementation: DeclarationReference,
    pub factory: Option<DeclarationReference>,
    pub scope: ProviderScope,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProviderDependency {
    pub consumer: DeclarationReference,
    pub position: u32,
    pub parameter: DeclarationReference,
    pub provider: DeclarationReference,
    pub factory: Option<DeclarationReference>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderGraphError {
    DuplicateProvider {
        implementation: String,
    },
    MissingProvider {
        consumer: String,
        token: String,
        position: u32,
    },
    IncompatibleProviderContract {
        consumer: String,
        token: String,
        position: u32,
    },
    AmbiguousProvider {
        consumer: String,
        token: String,
        position: u32,
    },
    InaccessibleProvider {
        consumer: String,
        provider: String,
    },
    ScopeMismatch {
        consumer: String,
        consumer_scope: ProviderScope,
        provider: String,
        provider_scope: ProviderScope,
    },
    InvalidDependencyPosition {
        consumer: String,
        position: u32,
    },
    DependencyCycle {
        path: Vec<String>,
    },
}

impl std::fmt::Display for ProviderGraphError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateProvider { implementation } => {
                write!(
                    formatter,
                    "provider `{implementation}` is registered more than once"
                )
            }
            Self::MissingProvider {
                consumer,
                token,
                position,
            } => write!(
                formatter,
                "provider `{consumer}` has no provider for dependency token `{token}` at parameter {position}"
            ),
            Self::IncompatibleProviderContract {
                consumer,
                token,
                position,
            } => write!(
                formatter,
                "provider `{consumer}` resolves token `{token}` at parameter {position} with an incompatible generic or effect contract"
            ),
            Self::AmbiguousProvider {
                consumer,
                token,
                position,
            } => write!(
                formatter,
                "provider `{consumer}` has multiple providers for dependency token `{token}` at parameter {position}; add a qualifier"
            ),
            Self::InaccessibleProvider { consumer, provider } => write!(
                formatter,
                "provider `{consumer}` cannot access private provider `{provider}` across a package boundary"
            ),
            Self::ScopeMismatch {
                consumer,
                consumer_scope,
                provider,
                provider_scope,
            } => write!(
                formatter,
                "{consumer_scope:?}-scoped provider `{consumer}` cannot depend on shorter-lived {provider_scope:?}-scoped provider `{provider}`"
            ),
            Self::InvalidDependencyPosition { consumer, position } => write!(
                formatter,
                "provider `{consumer}` declares constructor parameter position {position} more than once"
            ),
            Self::DependencyCycle { path } => {
                write!(
                    formatter,
                    "provider dependency cycle: {}",
                    path.join(" -> ")
                )
            }
        }
    }
}

impl std::error::Error for ProviderGraphError {}

/// Resolves provider dependencies once, at compile time. Token and qualifier
/// matching stops here; the returned plan contains only declaration
/// references and parameter positions for direct factory lowering.
pub fn resolve_provider_graph(
    providers: &[ProviderDescriptor],
) -> Result<ProviderPlan, ProviderGraphError> {
    let mut keys = std::collections::HashSet::new();
    for provider in providers {
        let implementation = &provider.implementation;
        let key = (
            provider.token.as_str().to_owned(),
            provider
                .qualifier
                .as_ref()
                .map(|value| value.as_str().to_owned()),
        );
        if !keys.insert(key) {
            return Err(ProviderGraphError::DuplicateProvider {
                implementation: implementation.declaration().to_owned(),
            });
        }
    }

    let mut resolved = vec![Vec::<usize>::new(); providers.len()];
    let mut calls = Vec::new();
    for (consumer_index, consumer) in providers.iter().enumerate() {
        let mut positions = std::collections::HashSet::new();
        let mut dependencies = consumer.dependencies.iter().collect::<Vec<_>>();
        dependencies.sort_by_key(|dependency| dependency.position);
        for dependency in dependencies {
            if !positions.insert(dependency.position) {
                return Err(ProviderGraphError::InvalidDependencyPosition {
                    consumer: consumer.implementation.declaration().to_owned(),
                    position: dependency.position,
                });
            }
            let candidates = providers
                .iter()
                .enumerate()
                .filter(|(_, candidate)| {
                    provider_token_base(candidate.token.as_str())
                        == provider_token_base(dependency.token.as_str())
                        && dependency
                            .qualifier
                            .as_ref()
                            .is_none_or(|qualifier| candidate.qualifier.as_ref() == Some(qualifier))
                })
                .collect::<Vec<_>>();
            let token = dependency.token.as_str().to_owned();
            let provider_index = match candidates.as_slice() {
                [] => {
                    return Err(ProviderGraphError::MissingProvider {
                        consumer: consumer.implementation.declaration().to_owned(),
                        token,
                        position: dependency.position,
                    });
                }
                [(index, _)] => *index,
                _ => {
                    return Err(ProviderGraphError::AmbiguousProvider {
                        consumer: consumer.implementation.declaration().to_owned(),
                        token,
                        position: dependency.position,
                    });
                }
            };
            let resolved_provider = &providers[provider_index];
            if resolved_provider.token.as_str() != dependency.token.as_str() {
                return Err(ProviderGraphError::IncompatibleProviderContract {
                    consumer: consumer.implementation.declaration().to_owned(),
                    token,
                    position: dependency.position,
                });
            }
            if resolved_provider.implementation.package() != consumer.implementation.package()
                && resolved_provider.implementation.visibility() != "public"
            {
                return Err(ProviderGraphError::InaccessibleProvider {
                    consumer: consumer.implementation.declaration().to_owned(),
                    provider: resolved_provider.implementation.declaration().to_owned(),
                });
            }
            if provider_scope_is_shorter(resolved_provider.scope, consumer.scope) {
                return Err(ProviderGraphError::ScopeMismatch {
                    consumer: consumer.implementation.declaration().to_owned(),
                    consumer_scope: consumer.scope,
                    provider: resolved_provider.implementation.declaration().to_owned(),
                    provider_scope: resolved_provider.scope,
                });
            }
            resolved[consumer_index].push(provider_index);
            calls.push(ResolvedProviderDependency {
                consumer: consumer.implementation.clone(),
                position: dependency.position,
                parameter: dependency.parameter.clone(),
                provider: resolved_provider.implementation.clone(),
                factory: resolved_provider.factory.clone(),
            });
        }
    }

    let mut state = vec![0_u8; providers.len()];
    let mut path = Vec::<usize>::new();
    let mut construction_order = Vec::<usize>::new();
    let mut roots = (0..providers.len()).collect::<Vec<_>>();
    roots.sort_by(|left, right| {
        provider_order_key(&providers[*left]).cmp(&provider_order_key(&providers[*right]))
    });
    for root in roots {
        if state[root] != 0 {
            continue;
        }
        state[root] = 1;
        path.push(root);
        let mut cursors = vec![0_usize];
        while let Some(&current) = path.last() {
            let cursor = cursors.last_mut().expect("each DFS frame has a cursor");
            if let Some(&dependency) = resolved[current].get(*cursor) {
                *cursor += 1;
                match state[dependency] {
                    0 => {
                        state[dependency] = 1;
                        path.push(dependency);
                        cursors.push(0);
                    }
                    1 => {
                        let cycle_start = path
                            .iter()
                            .position(|candidate| *candidate == dependency)
                            .unwrap_or(0);
                        let mut cycle = path[cycle_start..]
                            .iter()
                            .map(|index| providers[*index].implementation.declaration().to_owned())
                            .collect::<Vec<_>>();
                        cycle.push(
                            providers[dependency]
                                .implementation
                                .declaration()
                                .to_owned(),
                        );
                        return Err(ProviderGraphError::DependencyCycle { path: cycle });
                    }
                    _ => {}
                }
            } else {
                state[current] = 2;
                construction_order.push(current);
                path.pop();
                cursors.pop();
            }
        }
    }

    calls.sort_by(|left, right| {
        left.consumer
            .stable_id()
            .cmp(right.consumer.stable_id())
            .then_with(|| left.position.cmp(&right.position))
    });
    Ok(ProviderPlan {
        construction_order: construction_order
            .into_iter()
            .map(|index| ProviderConstructionStep {
                implementation: providers[index].implementation.clone(),
                factory: providers[index].factory.clone(),
                scope: providers[index].scope,
            })
            .collect(),
        dependencies: calls,
    })
}

/// Whether the dependency would end before its consumer. A transient one never
/// does: each consumer receives its own copy and keeps it. It may not capture a
/// request instance, because an application provider can ask for one too.
fn provider_scope_is_shorter(provider: ProviderScope, consumer: ProviderScope) -> bool {
    match consumer {
        ProviderScope::Application | ProviderScope::Transient => provider == ProviderScope::Request,
        ProviderScope::Request => false,
    }
}

fn provider_order_key(provider: &ProviderDescriptor) -> (String, String, String, String, String) {
    (
        provider_token_base(provider.token.as_str()).to_owned(),
        provider.token.as_str().to_owned(),
        provider.implementation.package().to_owned(),
        provider
            .qualifier
            .as_ref()
            .map_or_else(String::new, |qualifier| qualifier.as_str().to_owned()),
        provider.implementation.stable_id().to_owned(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentDescriptor {
    pub component: DeclarationReference,
    pub template_input: String,
    pub bindings: Vec<ComponentBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentBinding {
    pub template_name: String,
    pub member: String,
    pub kind: ComponentBindingKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentBindingKind {
    Text,
    Input,
    Output,
    Event,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersistenceDescriptor {
    pub entity: DeclarationReference,
    pub table: String,
    pub fields: Vec<PersistenceField>,
    pub constraints: Vec<PersistenceConstraint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersistenceField {
    pub field: String,
    pub column: String,
    pub codec: String,
    pub key: bool,
    pub relation: Option<DeclarationReference>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersistenceConstraint {
    pub name: String,
    pub kind: PersistenceConstraintKind,
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersistenceConstraintKind {
    NotNull,
    Unique,
    Index,
}

impl FrameworkMetadata {
    /// Validate the version and the invariants that are independent of a
    /// checked program's declaration/type environment.
    pub fn validate(&self) -> Result<(), MetadataError> {
        if self.schema_version != FRAMEWORK_METADATA_SCHEMA_VERSION {
            return Err(MetadataError::UnsupportedVersion(self.schema_version));
        }
        validate_identity(&self.target)?;
        match &self.descriptor {
            FrameworkDescriptor::Route(route) => {
                validate_identity(&route.handler)?;
                if route.handler.visibility() != "public" {
                    return Err(MetadataError::InvalidValue(
                        "route handler must be publicly accessible",
                    ));
                }
                require_non_empty("route path", &route.path)?;
                require_non_empty("route response type", &route.response_type)?;
                if !route.path.starts_with('/') || route.path.contains("//") {
                    return Err(MetadataError::InvalidValue(
                        "route path must be absolute and normalized",
                    ));
                }
                for media_type in &route.media_types {
                    require_non_empty("route media type", media_type)?;
                }
            }
            FrameworkDescriptor::RouteParameter(parameter) => {
                validate_identity(&parameter.parameter)?;
                require_non_empty("route parameter label", &parameter.label)?;
                require_non_empty("route parameter type", &parameter.type_name)?;
                if let Some(key) = &parameter.key {
                    require_non_empty("route parameter binding key", key)?;
                }
                let mut validators = std::collections::HashSet::new();
                let mut minimum = None;
                let mut maximum = None;
                let mut minimum_length = None;
                let mut maximum_length = None;
                for validator in &parameter.validators {
                    if !validators.insert(validator) {
                        return Err(MetadataError::InvalidValue(
                            "route parameter validators must be unique",
                        ));
                    }
                    match validator {
                        RouteValidator::MinValue(value) => minimum = Some(*value),
                        RouteValidator::MaxValue(value) => maximum = Some(*value),
                        RouteValidator::MinLength(value) => minimum_length = Some(*value),
                        RouteValidator::MaxLength(value) => maximum_length = Some(*value),
                        RouteValidator::NonEmpty | RouteValidator::Required => {}
                    }
                }
                let base_type = parameter.type_name.trim_end_matches('?');
                let numeric = matches!(
                    base_type,
                    "Int8"
                        | "Int16"
                        | "Int32"
                        | "Int64"
                        | "Int128"
                        | "IntSize"
                        | "UInt8"
                        | "UInt16"
                        | "UInt32"
                        | "UInt64"
                        | "UInt128"
                        | "UIntSize"
                        | "Float32"
                        | "Float64"
                        | "Decimal"
                );
                let measurable = base_type == "String"
                    || base_type.starts_with("List<")
                    || base_type.starts_with("Array<");
                if parameter.validators.iter().any(|validator| {
                    matches!(
                        validator,
                        RouteValidator::MinValue(_) | RouteValidator::MaxValue(_)
                    )
                }) && !numeric
                {
                    return Err(MetadataError::InvalidValue(
                        "numeric route validators require a numeric parameter",
                    ));
                }
                if parameter.validators.iter().any(|validator| {
                    matches!(
                        validator,
                        RouteValidator::NonEmpty
                            | RouteValidator::MinLength(_)
                            | RouteValidator::MaxLength(_)
                    )
                }) && !measurable
                {
                    return Err(MetadataError::InvalidValue(
                        "length route validators require a string or collection parameter",
                    ));
                }
                if minimum.zip(maximum).is_some_and(|(min, max)| min > max)
                    || minimum_length
                        .zip(maximum_length)
                        .is_some_and(|(min, max)| min > max)
                {
                    return Err(MetadataError::InvalidValue(
                        "route validator minimum exceeds its maximum",
                    ));
                }
            }
            FrameworkDescriptor::Provider(provider) => {
                ProviderToken::new(provider.token.as_str())?;
                if let Some(qualifier) = &provider.qualifier {
                    qualifier.validate()?;
                }
                validate_identity(&provider.implementation)?;
                if let Some(factory) = &provider.factory {
                    validate_identity(factory)?;
                }
                let mut positions = std::collections::HashSet::new();
                for dependency in &provider.dependencies {
                    validate_identity(&dependency.parameter)?;
                    ProviderToken::new(dependency.token.as_str())?;
                    if let Some(qualifier) = &dependency.qualifier {
                        qualifier.validate()?;
                    }
                    if !positions.insert(dependency.position) {
                        return Err(MetadataError::InvalidValue(
                            "provider dependency positions must be unique",
                        ));
                    }
                }
            }
            FrameworkDescriptor::Component(component) => {
                validate_identity(&component.component)?;
                require_non_empty("template input", &component.template_input)?;
                for binding in &component.bindings {
                    require_non_empty("template binding name", &binding.template_name)?;
                    require_non_empty("component member", &binding.member)?;
                }
            }
            FrameworkDescriptor::Persistence(mapping) => {
                validate_identity(&mapping.entity)?;
                require_non_empty("persistence table", &mapping.table)?;
                if mapping.fields.is_empty() {
                    return Err(MetadataError::InvalidValue(
                        "persistence mapping must contain at least one field",
                    ));
                }
                let mut columns = std::collections::HashSet::new();
                let mut field_names = std::collections::HashSet::new();
                for field in &mapping.fields {
                    require_non_empty("persistence field", &field.field)?;
                    require_non_empty("persistence column", &field.column)?;
                    require_non_empty("persistence codec", &field.codec)?;
                    if !columns.insert(&field.column) {
                        return Err(MetadataError::InvalidValue(
                            "persistence columns must be unique",
                        ));
                    }
                    if !field_names.insert(&field.field) {
                        return Err(MetadataError::InvalidValue(
                            "persistence fields must be unique",
                        ));
                    }
                    if let Some(relation) = &field.relation {
                        validate_identity(relation)?;
                    }
                }
                let mut constraint_names = std::collections::HashSet::new();
                for constraint in &mapping.constraints {
                    require_non_empty("persistence constraint name", &constraint.name)?;
                    if constraint.fields.is_empty() {
                        return Err(MetadataError::InvalidValue(
                            "persistence constraints must reference at least one field",
                        ));
                    }
                    if !constraint_names.insert(&constraint.name) {
                        return Err(MetadataError::InvalidValue(
                            "persistence constraint names must be unique",
                        ));
                    }
                    let mut referenced = std::collections::HashSet::new();
                    for field in &constraint.fields {
                        require_non_empty("persistence constraint field", field)?;
                        if !field_names.contains(field) || !referenced.insert(field) {
                            return Err(MetadataError::InvalidValue(
                                "persistence constraint fields must be mapped and unique",
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn validate_identity(identity: &DeclarationReference) -> Result<(), MetadataError> {
    require_non_empty("package identity", &identity.package)?;
    require_non_empty("module identity", &identity.module)?;
    require_non_empty("declaration identity", &identity.declaration)?;
    require_non_empty("declaration source anchor", &identity.source_anchor)?;
    require_non_empty("declaration visibility", &identity.visibility)?;
    require_non_empty(
        "declaration contract fingerprint",
        &identity.contract_fingerprint,
    )?;
    if identity.id != identity.recompute_id() {
        return Err(MetadataError::InvalidValue(
            "declaration reference integrity fingerprint",
        ));
    }
    Ok(())
}

fn require_non_empty(field: &'static str, value: &str) -> Result<(), MetadataError> {
    if value.trim().is_empty() {
        Err(MetadataError::InvalidValue(field))
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataError {
    UnsupportedVersion(u16),
    InvalidValue(&'static str),
}

impl std::fmt::Display for MetadataError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedVersion(version) => {
                write!(
                    formatter,
                    "unsupported framework metadata version {version}"
                )
            }
            Self::InvalidValue(field) => {
                write!(formatter, "invalid framework metadata value for {field}")
            }
        }
    }
}

impl std::error::Error for MetadataError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(declaration: &str) -> DeclarationReference {
        DeclarationReference::compiler_generated(
            "demo",
            "api",
            declaration,
            format!("demo.api.{declaration}@42"),
            "public",
            "sha256:test-contract",
        )
    }

    fn route_json() -> String {
        serde_json::to_string(&FrameworkMetadata {
            schema_version: FRAMEWORK_METADATA_SCHEMA_VERSION,
            target: reference("Users"),
            descriptor: FrameworkDescriptor::Route(RouteDescriptor {
                method: HttpMethod::Get,
                path: "/users".into(),
                handler: reference("list_users"),
                response_type: "List<User>".into(),
                media_types: vec!["application/json".into()],
            }),
        })
        .unwrap()
    }

    #[test]
    fn provider_tokens_require_well_formed_qualified_and_generic_types() {
        for valid in [
            "Clock",
            "acme.clock::Clock",
            "Repository<User>",
            "Map<String,Array<Clock?>>",
            "User[]?",
        ] {
            assert!(ProviderToken::new(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "",
            "1Clock",
            "Repository<>",
            "Repository<User,,Order>",
            "Repository<User",
            "Repository<User>>",
            "acme..Clock",
            "acme::",
            "Clock[",
            "Clock??",
        ] {
            assert!(ProviderToken::new(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn closed_route_schema_accepts_supported_version_and_rejects_unknown_fields() {
        let json = route_json();
        let parsed: FrameworkMetadata = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.schema_version, FRAMEWORK_METADATA_SCHEMA_VERSION);
        assert!(parsed.validate().is_ok());

        let unknown_required = json.replace(
            "\"response_type\":",
            "\"unrecognized\":true,\"response_type\":",
        );
        assert!(serde_json::from_str::<FrameworkMetadata>(&unknown_required).is_err());
    }

    #[test]
    fn framework_schemas_reject_unsupported_versions_and_invalid_values() {
        let json = route_json();
        let unsupported = json.replace("\"schema_version\":1", "\"schema_version\":2");
        let parsed: FrameworkMetadata = serde_json::from_str(&unsupported).unwrap();
        assert_eq!(parsed.validate(), Err(MetadataError::UnsupportedVersion(2)));

        let invalid_path = json.replace("/users", "users");
        let parsed: FrameworkMetadata = serde_json::from_str(&invalid_path).unwrap();
        assert!(matches!(
            parsed.validate(),
            Err(MetadataError::InvalidValue(_))
        ));
    }

    #[test]
    fn compiler_references_are_stable_opaque_and_contract_bound() {
        let first = reference("list_users");
        let same_declaration = reference("list_users");
        let changed_declaration = reference("create_user");
        let changed_contract = DeclarationReference::compiler_generated(
            "demo",
            "api",
            "list_users",
            "demo.api.list_users@42",
            "public",
            "sha256:changed-generic-and-effect-contract",
        );
        assert_eq!(first.stable_id(), same_declaration.stable_id());
        assert_ne!(first.stable_id(), changed_declaration.stable_id());
        assert_ne!(first.stable_id(), changed_contract.stable_id());
        assert_eq!(first.package(), "demo");
        assert_eq!(first.module(), "api");

        let mut metadata: serde_json::Value = serde_json::from_str(&route_json()).unwrap();
        metadata["target"]["declaration"] = "forged_target".into();
        let tampered: FrameworkMetadata = serde_json::from_value(metadata).unwrap();
        assert!(matches!(
            tampered.validate(),
            Err(MetadataError::InvalidValue(
                "declaration reference integrity fingerprint"
            ))
        ));

        let private_handler = FrameworkMetadata {
            schema_version: FRAMEWORK_METADATA_SCHEMA_VERSION,
            target: reference("Users"),
            descriptor: FrameworkDescriptor::Route(RouteDescriptor {
                method: HttpMethod::Get,
                path: "/users".into(),
                handler: DeclarationReference::compiler_generated(
                    "demo",
                    "api",
                    "private_handler",
                    "demo.api.private_handler@54",
                    "private",
                    "sha256:private-contract",
                ),
                response_type: "List<User>".into(),
                media_types: vec!["application/json".into()],
            }),
        };
        assert_eq!(
            private_handler.validate(),
            Err(MetadataError::InvalidValue(
                "route handler must be publicly accessible"
            ))
        );
    }

    #[test]
    fn each_framework_descriptor_family_is_closed_and_validated() {
        let identity = || reference("Target");
        let descriptors = [
            FrameworkDescriptor::Route(RouteDescriptor {
                method: HttpMethod::Post,
                path: "/items".into(),
                handler: identity(),
                response_type: "Item".into(),
                media_types: vec!["application/json".into()],
            }),
            FrameworkDescriptor::Provider(ProviderDescriptor {
                token: ProviderToken::new("Store").unwrap(),
                qualifier: None,
                implementation: identity(),
                factory: None,
                scope: ProviderScope::Application,
                dependencies: vec![ProviderDependency {
                    position: 0,
                    parameter: reference("clock"),
                    token: ProviderToken::new("Clock").unwrap(),
                    qualifier: None,
                }],
            }),
            FrameworkDescriptor::Component(ComponentDescriptor {
                component: identity(),
                template_input: "templates/app.html".into(),
                bindings: vec![ComponentBinding {
                    template_name: "title".into(),
                    member: "title".into(),
                    kind: ComponentBindingKind::Text,
                }],
            }),
            FrameworkDescriptor::Persistence(PersistenceDescriptor {
                entity: identity(),
                table: "items".into(),
                fields: vec![PersistenceField {
                    field: "id".into(),
                    column: "item_id".into(),
                    codec: "int32".into(),
                    key: true,
                    relation: None,
                }],
                constraints: vec![PersistenceConstraint {
                    name: "item_id_unique".into(),
                    kind: PersistenceConstraintKind::Unique,
                    fields: vec!["id".into()],
                }],
            }),
            FrameworkDescriptor::RouteParameter(RouteParameterDescriptor {
                parameter: identity(),
                position: 0,
                label: "id".into(),
                type_name: "Int32".into(),
                binding: RouteParameterBinding::Path,
                key: Some("id".into()),
                validators: vec![RouteValidator::MinValue(0)],
            }),
        ];
        for descriptor in descriptors {
            let metadata = FrameworkMetadata {
                schema_version: FRAMEWORK_METADATA_SCHEMA_VERSION,
                target: identity(),
                descriptor,
            };
            assert!(metadata.validate().is_ok());
            let encoded = serde_json::to_string(&metadata).unwrap();
            let decoded: FrameworkMetadata = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, metadata);
        }

        let mut unknown = serde_json::json!({
            "schema_version": 1,
            "target": identity(),
            "descriptor": {
                "kind": "provider",
                "value": {
                    "token": "Store",
                    "qualifier": null,
                    "implementation": reference("StoreImpl"),
                    "factory": null,
                    "scope": "application",
                    "dependencies": []
                }
            }
        });
        unknown["descriptor"]["value"]["unexpected_required"] = true.into();
        assert!(serde_json::from_value::<FrameworkMetadata>(unknown).is_err());
    }

    #[test]
    fn route_parameter_validators_are_closed_typed_and_consistent() {
        assert_eq!(
            parse_route_validator("required"),
            Ok(RouteValidator::Required)
        );
        assert_eq!(
            parse_route_validator("min:5"),
            Ok(RouteValidator::MinValue(5))
        );
        assert_eq!(
            parse_route_validator("max_length:32"),
            Ok(RouteValidator::MaxLength(32))
        );
        assert!(parse_route_validator("pattern:.*").is_err());
        assert!(parse_route_validator("min:nope").is_err());

        let parameter = |type_name: &str, validators: Vec<RouteValidator>| FrameworkMetadata {
            schema_version: FRAMEWORK_METADATA_SCHEMA_VERSION,
            target: reference("parameter"),
            descriptor: FrameworkDescriptor::RouteParameter(RouteParameterDescriptor {
                parameter: reference("parameter"),
                position: 0,
                label: "value".into(),
                type_name: type_name.into(),
                binding: RouteParameterBinding::Query,
                key: Some("value".into()),
                validators,
            }),
        };
        assert!(
            parameter(
                "Int32",
                vec![RouteValidator::MinValue(1), RouteValidator::MaxValue(50)]
            )
            .validate()
            .is_ok()
        );
        assert_eq!(
            parameter(
                "Int32",
                vec![RouteValidator::MinValue(51), RouteValidator::MaxValue(50)]
            )
            .validate(),
            Err(MetadataError::InvalidValue(
                "route validator minimum exceeds its maximum"
            ))
        );
        assert_eq!(
            parameter("Int32", vec![RouteValidator::MinLength(2)]).validate(),
            Err(MetadataError::InvalidValue(
                "length route validators require a string or collection parameter"
            ))
        );
    }

    #[test]
    fn provider_graph_inputs_keep_typed_tokens_and_constructor_parameter_identity() {
        let token = ProviderToken::new("Clock").unwrap();
        let qualifier = ProviderQualifier::new("monotonic").unwrap();
        let descriptor = FrameworkMetadata {
            schema_version: FRAMEWORK_METADATA_SCHEMA_VERSION,
            target: reference("SystemClock"),
            descriptor: FrameworkDescriptor::Provider(ProviderDescriptor {
                token: token.clone(),
                qualifier: Some(qualifier.clone()),
                implementation: reference("SystemClock"),
                factory: Some(reference("make_clock")),
                scope: ProviderScope::Application,
                dependencies: vec![ProviderDependency {
                    position: 0,
                    parameter: reference("scheduler"),
                    token: ProviderToken::new("Scheduler").unwrap(),
                    qualifier: None,
                }],
            }),
        };
        descriptor
            .validate()
            .expect("typed provider metadata validates");
        let encoded = serde_json::to_string(&descriptor).unwrap();
        let decoded: FrameworkMetadata = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, descriptor);
        let FrameworkDescriptor::Provider(provider) = decoded.descriptor else {
            panic!("provider descriptor is preserved");
        };
        assert_eq!(provider.token.as_str(), "Clock");
        assert_eq!(provider.qualifier.as_ref().unwrap().as_str(), "monotonic");
        assert_eq!(provider.dependencies[0].position, 0);
        assert_eq!(
            provider.dependencies[0].parameter.declaration(),
            "scheduler"
        );
        assert_eq!(provider.dependencies[0].token.as_str(), "Scheduler");
        assert!(ProviderQualifier::new("invalid qualifier").is_err());

        let mut duplicate_positions = descriptor;
        let FrameworkDescriptor::Provider(provider) = &mut duplicate_positions.descriptor else {
            unreachable!();
        };
        provider.dependencies.push(provider.dependencies[0].clone());
        assert_eq!(
            duplicate_positions.validate(),
            Err(MetadataError::InvalidValue(
                "provider dependency positions must be unique"
            ))
        );
    }

    #[test]
    fn provider_graph_resolves_typed_dependencies_to_direct_declaration_calls() {
        let token = |name: &str| ProviderToken::new(name).unwrap();
        let clock = ProviderDescriptor {
            token: token("Clock"),
            qualifier: None,
            implementation: reference("SystemClock"),
            factory: Some(reference("make_clock")),
            scope: ProviderScope::Application,
            dependencies: Vec::new(),
        };
        let service = ProviderDescriptor {
            token: token("Service"),
            qualifier: None,
            implementation: reference("UserService"),
            factory: None,
            scope: ProviderScope::Request,
            dependencies: vec![ProviderDependency {
                position: 0,
                parameter: reference("clock"),
                token: token("Clock"),
                qualifier: None,
            }],
        };

        let plan = resolve_provider_graph(&[service.clone(), clock.clone()]).unwrap();
        let reversed_plan = resolve_provider_graph(&[clock, service]).unwrap();
        assert_eq!(
            plan, reversed_plan,
            "provider construction order is independent of input traversal order"
        );
        assert_eq!(plan.construction_order.len(), 2);
        assert_eq!(
            plan.construction_order[0].implementation.declaration(),
            "SystemClock",
            "dependencies are constructed before consumers"
        );
        assert_eq!(
            plan.construction_order[1].implementation.declaration(),
            "UserService"
        );
        assert_eq!(
            plan.construction_order[0]
                .factory
                .as_ref()
                .unwrap()
                .declaration(),
            "make_clock"
        );
        assert_eq!(plan.dependencies.len(), 1);
        assert_eq!(plan.dependencies[0].position, 0);
        assert_eq!(plan.dependencies[0].parameter.declaration(), "clock");
        assert_eq!(plan.dependencies[0].provider.declaration(), "SystemClock");
        assert_eq!(
            plan.dependencies[0].provider.stable_id(),
            reference("SystemClock").stable_id(),
            "the runtime plan retains a checked declaration identity, not a name lookup"
        );
    }

    #[test]
    fn provider_graph_reports_missing_ambiguous_inaccessible_and_cyclic_edges() {
        let token = |name: &str| ProviderToken::new(name).unwrap();
        let dependency =
            |token_name: &str, qualifier: Option<ProviderQualifier>| ProviderDependency {
                position: 0,
                parameter: reference("dependency"),
                token: token(token_name),
                qualifier,
            };
        let provider = |token_name: &str,
                        implementation: &str,
                        qualifier: Option<ProviderQualifier>,
                        dependencies: Vec<ProviderDependency>| {
            ProviderDescriptor {
                token: token(token_name),
                qualifier,
                implementation: reference(implementation),
                factory: None,
                scope: ProviderScope::Application,
                dependencies,
            }
        };

        let missing = provider(
            "Service",
            "ServiceImpl",
            None,
            vec![dependency("Clock", None)],
        );
        assert!(matches!(
            resolve_provider_graph(&[missing]),
            Err(ProviderGraphError::MissingProvider { token, position: 0, .. }) if token == "Clock"
        ));

        let ambiguous = provider(
            "Service",
            "ServiceImpl",
            None,
            vec![dependency("Clock", None)],
        );
        let first_clock = provider(
            "Clock",
            "WallClock",
            Some(ProviderQualifier::new("wall").unwrap()),
            Vec::new(),
        );
        let second_clock = provider(
            "Clock",
            "MonotonicClock",
            Some(ProviderQualifier::new("monotonic").unwrap()),
            Vec::new(),
        );
        assert!(matches!(
            resolve_provider_graph(&[ambiguous, first_clock, second_clock]),
            Err(ProviderGraphError::AmbiguousProvider { token, position: 0, .. }) if token == "Clock"
        ));

        let external_token = ProviderToken::new("acme.clock::Clock").unwrap();
        let private_clock = ProviderDescriptor {
            token: external_token.clone(),
            qualifier: None,
            implementation: DeclarationReference::compiler_generated(
                "acme.clock",
                "internal",
                "SystemClock",
                "acme.clock:internal:class:SystemClock@1",
                "private",
                "sha256:clock-impl",
            ),
            factory: None,
            scope: ProviderScope::Application,
            dependencies: Vec::new(),
        };
        let external_consumer = ProviderDescriptor {
            token: token("Service"),
            qualifier: None,
            implementation: DeclarationReference::compiler_generated(
                "acme.service",
                "service",
                "UserService",
                "acme.service:service:class:UserService@1",
                "public",
                "sha256:service",
            ),
            factory: None,
            scope: ProviderScope::Application,
            dependencies: vec![ProviderDependency {
                position: 0,
                parameter: reference("clock"),
                token: external_token,
                qualifier: None,
            }],
        };
        assert!(matches!(
            resolve_provider_graph(&[external_consumer, private_clock]),
            Err(ProviderGraphError::InaccessibleProvider { provider, .. }) if provider == "SystemClock"
        ));

        let generic_consumer = ProviderDescriptor {
            token: token("GenericService"),
            qualifier: None,
            implementation: reference("GenericServiceImpl"),
            factory: None,
            scope: ProviderScope::Application,
            dependencies: vec![ProviderDependency {
                position: 0,
                parameter: reference("repository"),
                token: ProviderToken::new("Repository<User>").unwrap(),
                qualifier: None,
            }],
        };
        let incompatible_repository = ProviderDescriptor {
            token: ProviderToken::new("Repository<Order>").unwrap(),
            qualifier: None,
            implementation: reference("OrderRepository"),
            factory: None,
            scope: ProviderScope::Application,
            dependencies: Vec::new(),
        };
        assert!(matches!(
            resolve_provider_graph(&[generic_consumer, incompatible_repository]),
            Err(ProviderGraphError::IncompatibleProviderContract {
                token,
                position: 0,
                ..
            }) if token == "Repository<User>"
        ));

        let application_consumer = provider(
            "ApplicationService",
            "ApplicationServiceImpl",
            None,
            vec![dependency("RequestContext", None)],
        );
        let request_context = ProviderDescriptor {
            token: token("RequestContext"),
            qualifier: None,
            implementation: reference("RequestContextImpl"),
            factory: None,
            scope: ProviderScope::Request,
            dependencies: Vec::new(),
        };
        assert!(matches!(
            resolve_provider_graph(&[application_consumer, request_context]),
            Err(ProviderGraphError::ScopeMismatch {
                consumer,
                provider,
                ..
            }) if consumer == "ApplicationServiceImpl" && provider == "RequestContextImpl"
        ));

        let short_lived = [
            (ProviderScope::Application, ProviderScope::Request),
            (ProviderScope::Transient, ProviderScope::Request),
        ];
        for (consumer_scope, dependency_scope) in short_lived {
            let mut consumer = provider(
                "Consumer",
                "ConsumerImpl",
                None,
                vec![dependency("Dependency", None)],
            );
            consumer.scope = consumer_scope;
            let mut dependency_provider =
                provider("Dependency", "DependencyImpl", None, Vec::new());
            dependency_provider.scope = dependency_scope;
            assert!(matches!(
                resolve_provider_graph(&[consumer, dependency_provider]),
                Err(ProviderGraphError::ScopeMismatch { .. })
            ));
        }

        let valid_scope_edges = [
            (ProviderScope::Application, ProviderScope::Application),
            (ProviderScope::Application, ProviderScope::Transient),
            (ProviderScope::Request, ProviderScope::Transient),
            (ProviderScope::Request, ProviderScope::Application),
            (ProviderScope::Request, ProviderScope::Request),
            (ProviderScope::Transient, ProviderScope::Application),
            (ProviderScope::Transient, ProviderScope::Transient),
        ];
        for (consumer_scope, dependency_scope) in valid_scope_edges {
            let mut consumer = provider(
                "Consumer",
                "ConsumerImpl",
                None,
                vec![dependency("Dependency", None)],
            );
            consumer.scope = consumer_scope;
            let mut dependency_provider =
                provider("Dependency", "DependencyImpl", None, Vec::new());
            dependency_provider.scope = dependency_scope;
            assert!(resolve_provider_graph(&[consumer, dependency_provider]).is_ok());
        }

        let cycle_a = provider("A", "AImpl", None, vec![dependency("B", None)]);
        let cycle_b = provider("B", "BImpl", None, vec![dependency("A", None)]);
        assert!(matches!(
            resolve_provider_graph(&[cycle_a, cycle_b]),
            Err(ProviderGraphError::DependencyCycle { path })
                if path == ["AImpl", "BImpl", "AImpl"]
        ));
    }

    #[test]
    fn provider_graph_test_overlay_replaces_only_the_isolated_graph() {
        let production_provider = ProviderDescriptor {
            token: ProviderToken::new("Clock").unwrap(),
            qualifier: None,
            implementation: reference("SystemClock"),
            factory: None,
            scope: ProviderScope::Application,
            dependencies: Vec::new(),
        };
        let production = vec![production_provider.clone()];
        let mut overlay = ProviderGraphOverlay::default();
        overlay
            .replace(ProviderDescriptor {
                token: ProviderToken::new("Clock").unwrap(),
                qualifier: None,
                implementation: reference("FakeClock"),
                factory: None,
                scope: ProviderScope::Application,
                dependencies: Vec::new(),
            })
            .unwrap();

        let test_plan = resolve_provider_graph_with_overlay(&production, &overlay).unwrap();
        let production_plan = resolve_provider_graph(&production).unwrap();
        assert_eq!(
            test_plan.construction_order[0].implementation.declaration(),
            "FakeClock"
        );
        assert_eq!(
            production_plan.construction_order[0]
                .implementation
                .declaration(),
            "SystemClock"
        );
        assert_eq!(production, [production_provider]);

        let mut duplicate = overlay.clone();
        assert!(matches!(
            duplicate.replace(ProviderDescriptor {
                token: ProviderToken::new("Clock").unwrap(),
                qualifier: None,
                implementation: reference("OtherFakeClock"),
                factory: None,
                scope: ProviderScope::Application,
                dependencies: Vec::new(),
            }),
            Err(ProviderOverlayError::DuplicateReplacement { .. })
        ));
        assert!(
            resolve_provider_graph_with_overlay(&production, &ProviderGraphOverlay::default())
                .is_ok()
        );
    }
}
