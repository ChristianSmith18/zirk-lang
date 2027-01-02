//! Project metadata for package-aware frontend loading.
//!
//! `.zkinit` remains a small Zirk-specific declarative surface. This parser is
//! intentionally not the source parser: executable declarations and imports
//! are rejected before module loading begins.

use crate::build_record::{PackageContent, check_built_against, content_of};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use zirk_ast::Program;
use zirk_runtime_core::display::escape_display;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectKind {
    Application,
    Package,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    FilesystemRead,
    FilesystemWrite,
    FilesystemMetadata,
    NetworkConnect,
    NetworkListen,
    NetworkUdpSend,
    NetworkUdpListen,
    NetworkLocalConnect,
    NetworkLocalListen,
    NetworkInspectInterfaces,
    EnvironmentRead,
    EnvironmentListNames,
    SecretsRead,
    ProcessExecute,
    ProcessShell,
    NativeCall,
}

impl Capability {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "filesystem.read" => Self::FilesystemRead,
            "filesystem.write" => Self::FilesystemWrite,
            "filesystem.metadata" => Self::FilesystemMetadata,
            "network.connect" => Self::NetworkConnect,
            "network.listen" => Self::NetworkListen,
            "network.udp.send" => Self::NetworkUdpSend,
            "network.udp.listen" => Self::NetworkUdpListen,
            "network.local.connect" => Self::NetworkLocalConnect,
            "network.local.listen" => Self::NetworkLocalListen,
            "network.inspect_interfaces" => Self::NetworkInspectInterfaces,
            "environment.read" => Self::EnvironmentRead,
            "environment.list_names" => Self::EnvironmentListNames,
            "secrets.read" => Self::SecretsRead,
            "process.execute" => Self::ProcessExecute,
            "process.shell" => Self::ProcessShell,
            "native.call" => Self::NativeCall,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::FilesystemRead => "filesystem.read",
            Self::FilesystemWrite => "filesystem.write",
            Self::FilesystemMetadata => "filesystem.metadata",
            Self::NetworkConnect => "network.connect",
            Self::NetworkListen => "network.listen",
            Self::NetworkUdpSend => "network.udp.send",
            Self::NetworkUdpListen => "network.udp.listen",
            Self::NetworkLocalConnect => "network.local.connect",
            Self::NetworkLocalListen => "network.local.listen",
            Self::NetworkInspectInterfaces => "network.inspect_interfaces",
            Self::EnvironmentRead => "environment.read",
            Self::EnvironmentListNames => "environment.list_names",
            Self::SecretsRead => "secrets.read",
            Self::ProcessExecute => "process.execute",
            Self::ProcessShell => "process.shell",
            Self::NativeCall => "native.call",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManifestSpan {
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManifestSpans {
    pub fields: BTreeMap<String, ManifestSpan>,
    pub dependencies: BTreeMap<String, ManifestSpan>,
    pub dev_dependencies: BTreeMap<String, ManifestSpan>,
    pub globals: BTreeMap<String, ManifestSpan>,
    pub native: BTreeMap<String, ManifestSpan>,
    pub requirements: BTreeMap<Capability, ManifestSpan>,
    pub source_roots: Vec<ManifestSpan>,
    pub build_targets: Vec<ManifestSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalVariable {
    pub type_name: String,
    pub default: Option<String>,
    pub from: Option<PathBuf>,
    pub readonly: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencySource {
    Local(PathBuf),
    Registry(String),
    Git(String),
    Vendored(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub name: String,
    pub constraint: String,
    pub source: DependencySource,
    pub revision: Option<String>,
    pub integrity: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectManifest {
    pub name: String,
    pub version: String,
    pub kind: ProjectKind,
    pub authors: Vec<String>,
    pub description: Option<String>,
    pub license: Option<String>,
    /// Effective source file selected as application entry or package root.
    pub entry: PathBuf,
    /// Public source root for packages; equal to `entry` for the current
    /// package-loading compatibility layer.
    pub package_root: Option<PathBuf>,
    pub source_roots: Vec<PathBuf>,
    pub build_targets: Vec<String>,
    pub dependencies: BTreeMap<String, Dependency>,
    pub dev_dependencies: BTreeMap<String, Dependency>,
    pub globals: BTreeMap<String, GlobalVariable>,
    /// The C files of each library of `native`, in their written order.
    pub native: BTreeMap<String, Vec<PathBuf>>,
    pub requires: std::collections::BTreeSet<Capability>,
    /// The exact resources that `requires` names, which the program asks for
    /// when it starts. Their capabilities are in `requires` too.
    pub resources: BTreeMap<Capability, std::collections::BTreeSet<String>>,
    pub spans: ManifestSpans,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LockedPackage {
    pub name: String,
    pub version: String,
    pub source: String,
    #[serde(default)]
    pub locator: String,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_key_id: Option<String>,
    pub hash: String,
    pub package_root: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lockfile {
    pub packages: BTreeMap<String, LockedPackage>,
}

/// Starts the hash of a package's sources. The hash of an artifact starts with
/// `sha256:`, as did the one of sources before it covered the manifest.
pub(crate) const SOURCE_HASH_PREFIX: &str = "sha256-v2:";

/// Whether `value` is the hash of an artifact or of a package's sources.
pub(crate) fn valid_lock_integrity(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .or_else(|| value.strip_prefix(SOURCE_HASH_PREFIX))
        .is_some_and(|digest| {
            digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

/// Public, deterministic summary used by package inspection and later `.zpkg`
/// writers. It intentionally excludes implementation bodies and private names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageApi {
    pub package: String,
    pub declarations: Vec<String>,
    /// Deterministic hash of this summary. Generated public class members
    /// participate; this is not the future `.zpkg` compatibility analysis.
    pub fingerprint: String,
    pub documentation: Vec<PackageApiDocumentation>,
    pub origins: Vec<PackageApiOrigin>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageApiDocumentation {
    pub declaration: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageApiOrigin {
    pub declaration: String,
    pub generated_file: String,
    pub generated_start: u32,
    pub generated_end: u32,
    pub application_file: String,
    pub application_start: u32,
    pub application_end: u32,
    pub message: String,
}

/// Extends the deterministic declaration summary with source documentation
/// and decorator-origin chains for current source-package inspection.
pub fn package_api_with_metadata(
    package: impl Into<String>,
    program: &Program,
    sources: &zirk_diagnostics::SourceMap,
    decorator_origins: &[zirk_decorators::ExpansionOrigin],
) -> PackageApi {
    let mut api = package_api(package, program);
    for function in program.functions.iter().filter(|function| function.shared) {
        add_package_documentation(
            &mut api.documentation,
            &format!("fn {}", function.name.name),
            function.span,
            sources,
        );
    }
    for class in program.classes.iter().filter(|class| class.shared) {
        add_package_documentation(
            &mut api.documentation,
            &format!("class {}", class.name.name),
            class.span,
            sources,
        );
        for field in class
            .fields
            .iter()
            .filter(|field| field.visibility == zirk_ast::Visibility::Public)
        {
            let declaration = format!(
                "field {}.{}: {} [{} {}{}]",
                class.name.name,
                field.name.name,
                package_type_name(&field.ty),
                field.visibility.as_str(),
                match field.mutability {
                    zirk_ast::Mutability::Mutable => "mut",
                    zirk_ast::Mutability::Immutable => "inmut",
                    zirk_ast::Mutability::Strict => "inmut::strict",
                },
                if field.is_static { " static" } else { "" },
            );
            add_package_documentation(&mut api.documentation, &declaration, field.span, sources);
            append_package_origins(
                &mut api.origins,
                &declaration,
                field.span,
                sources,
                decorator_origins,
            );
        }
        for parameter in class
            .constructors
            .iter()
            .flat_map(|constructor| &constructor.params)
            .filter(|parameter| {
                parameter
                    .promoted
                    .is_some_and(|promoted| promoted.visibility == zirk_ast::Visibility::Public)
            })
        {
            let promoted = parameter.promoted.expect("filtered promoted parameter");
            let declaration = format!(
                "field {}.{}: {} [{} {}]",
                class.name.name,
                parameter.name.name,
                package_type_name(&parameter.ty),
                promoted.visibility.as_str(),
                match promoted.mutability {
                    zirk_ast::Mutability::Mutable => "mut",
                    zirk_ast::Mutability::Immutable => "inmut",
                    zirk_ast::Mutability::Strict => "inmut::strict",
                },
            );
            add_package_documentation(
                &mut api.documentation,
                &declaration,
                parameter.name.span,
                sources,
            );
            append_package_origins(
                &mut api.origins,
                &declaration,
                parameter.name.span,
                sources,
                decorator_origins,
            );
        }
        for method in class
            .methods
            .iter()
            .filter(|method| method.visibility == zirk_ast::Visibility::Public)
        {
            let declaration = format!(
                "method {}.{}({}) -> {}{}{}",
                class.name.name,
                method.name.name,
                package_parameters(&method.params),
                method
                    .return_type
                    .as_ref()
                    .map(package_type_name)
                    .unwrap_or_else(|| "<inferred>".into()),
                if method.is_static { " static" } else { "" },
                method
                    .throws
                    .as_ref()
                    .map(|throws| format!(" throws {}", package_type_name(throws)))
                    .unwrap_or_default(),
            );
            add_package_documentation(&mut api.documentation, &declaration, method.span, sources);
            append_package_origins(
                &mut api.origins,
                &declaration,
                method.span,
                sources,
                decorator_origins,
            );
        }
    }
    api.documentation
        .sort_by(|left, right| left.declaration.cmp(&right.declaration));
    api.origins.sort_by(|left, right| {
        (
            &left.declaration,
            &left.generated_file,
            left.generated_start,
        )
            .cmp(&(
                &right.declaration,
                &right.generated_file,
                right.generated_start,
            ))
    });
    api
}

fn add_package_documentation(
    documentation: &mut Vec<PackageApiDocumentation>,
    declaration: &str,
    span: zirk_diagnostics::Span,
    sources: &zirk_diagnostics::SourceMap,
) {
    let source = sources.file(span.file);
    let prefix = &source.text()[..(span.start as usize).min(source.text().len())];
    let mut lines = Vec::new();
    let mut saw_doc_line = false;
    for line in prefix.lines().rev() {
        let trimmed = line.trim();
        if trimmed.starts_with("///") {
            saw_doc_line = true;
            lines.push(trimmed.trim_start_matches("///").trim().to_owned());
        } else if trimmed.starts_with('@')
            || trimmed.starts_with('#')
            || (trimmed.is_empty() && !saw_doc_line)
        {
            continue;
        } else {
            break;
        }
    }
    if lines.is_empty() {
        return;
    }
    lines.reverse();
    documentation.push(PackageApiDocumentation {
        declaration: declaration.to_owned(),
        text: lines.join("\n"),
    });
}

fn append_package_origins(
    output: &mut Vec<PackageApiOrigin>,
    declaration: &str,
    generated_span: zirk_diagnostics::Span,
    sources: &zirk_diagnostics::SourceMap,
    origins: &[zirk_decorators::ExpansionOrigin],
) {
    let mut pending = origins
        .iter()
        .filter(|origin| {
            origin.generated_file == sources.file(generated_span.file).name()
                && origin.generated_start <= generated_span.start
                && generated_span.start <= origin.generated_end
        })
        .collect::<Vec<_>>();
    pending.sort_by_key(|origin| origin.generated_end.saturating_sub(origin.generated_start));
    let mut visited = std::collections::BTreeSet::new();
    for origin in pending {
        let mut current = Some(origin);
        while let Some(origin) = current {
            let application = origin.application_span;
            let application_file = sources.file(application.file).name();
            let key = (
                origin.generated_file.clone(),
                origin.generated_start,
                origin.generated_end,
                application_file.to_owned(),
                application.start,
                application.end,
            );
            if !visited.insert(key) {
                break;
            }
            output.push(PackageApiOrigin {
                declaration: declaration.to_owned(),
                generated_file: origin.generated_file.clone(),
                generated_start: origin.generated_start,
                generated_end: origin.generated_end,
                application_file: application_file.to_owned(),
                application_start: application.start,
                application_end: application.end,
                message: origin.message.clone(),
            });
            current = origins.iter().find(|parent| {
                parent.generated_file == application_file
                    && parent.generated_start <= application.start
                    && application.start <= parent.generated_end
            });
        }
    }
}

pub fn package_api(package: impl Into<String>, program: &Program) -> PackageApi {
    let mut declarations = Vec::new();
    declarations.extend(
        program
            .functions
            .iter()
            .filter(|decl| decl.shared)
            .map(|decl| format!("fn {}", decl.name.name)),
    );
    for class in program.classes.iter().filter(|decl| decl.shared) {
        declarations.push(format!("class {}", class.name.name));
        for field in class
            .fields
            .iter()
            .filter(|field| field.visibility == zirk_ast::Visibility::Public)
        {
            declarations.push(format!(
                "field {}.{}: {} [{} {}{}]",
                class.name.name,
                field.name.name,
                package_type_name(&field.ty),
                field.visibility.as_str(),
                match field.mutability {
                    zirk_ast::Mutability::Mutable => "mut",
                    zirk_ast::Mutability::Immutable => "inmut",
                    zirk_ast::Mutability::Strict => "inmut::strict",
                },
                if field.is_static { " static" } else { "" },
            ));
        }
        for parameter in class
            .constructors
            .iter()
            .flat_map(|constructor| &constructor.params)
            .filter(|parameter| {
                parameter
                    .promoted
                    .is_some_and(|promoted| promoted.visibility == zirk_ast::Visibility::Public)
            })
        {
            let promoted = parameter.promoted.expect("filtered promoted parameter");
            declarations.push(format!(
                "field {}.{}: {} [{} {}]",
                class.name.name,
                parameter.name.name,
                package_type_name(&parameter.ty),
                promoted.visibility.as_str(),
                match promoted.mutability {
                    zirk_ast::Mutability::Mutable => "mut",
                    zirk_ast::Mutability::Immutable => "inmut",
                    zirk_ast::Mutability::Strict => "inmut::strict",
                },
            ));
        }
        for method in class
            .methods
            .iter()
            .filter(|method| method.visibility == zirk_ast::Visibility::Public)
        {
            declarations.push(format!(
                "method {}.{}({}) -> {}{}{}",
                class.name.name,
                method.name.name,
                package_parameters(&method.params),
                method
                    .return_type
                    .as_ref()
                    .map(package_type_name)
                    .unwrap_or_else(|| "<inferred>".into()),
                if method.is_static { " static" } else { "" },
                method
                    .throws
                    .as_ref()
                    .map(|throws| format!(" throws {}", package_type_name(throws)))
                    .unwrap_or_default(),
            ));
        }
        for constructor in class
            .constructors
            .iter()
            .filter(|constructor| constructor.visibility == zirk_ast::Visibility::Public)
        {
            declarations.push(format!(
                "construct {}({})",
                class.name.name,
                package_parameters(&constructor.params),
            ));
        }
    }
    declarations.extend(
        program
            .enums
            .iter()
            .filter(|decl| decl.shared)
            .map(|decl| format!("enum {}", decl.name.name)),
    );
    declarations.extend(
        program
            .contracts
            .iter()
            .filter(|decl| decl.shared)
            .map(|decl| format!("contract {}", decl.name.name)),
    );
    declarations.extend(
        program
            .type_aliases
            .iter()
            .filter(|decl| decl.shared)
            .map(|decl| format!("type {}", decl.name.name)),
    );
    declarations.extend(
        program
            .module_reexports
            .iter()
            .map(|module| format!("mod {}", module.name.name)),
    );
    declarations.sort();
    let mut fingerprint = Sha256::new();
    fingerprint.update(b"zirk-package-api-v1\0");
    for declaration in &declarations {
        fingerprint.update((declaration.len() as u64).to_le_bytes());
        fingerprint.update(declaration.as_bytes());
    }
    let fingerprint = format!("sha256:{:x}", fingerprint.finalize());
    PackageApi {
        package: package.into(),
        declarations,
        fingerprint,
        documentation: Vec::new(),
        origins: Vec::new(),
    }
}

fn package_parameters(parameters: &[zirk_ast::Param]) -> String {
    parameters
        .iter()
        .map(|parameter| {
            format!(
                "{}{}: {}{}{}",
                if parameter.variadic { "..." } else { "" },
                parameter.name.name,
                package_type_name(&parameter.ty),
                if parameter.optional { "?" } else { "" },
                if parameter.default.is_some() {
                    " = …"
                } else {
                    ""
                },
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn package_type_name(ty: &zirk_ast::TypeRef) -> String {
    let mut name = ty.name.clone();
    if !ty.arguments.is_empty() {
        name.push('<');
        name.push_str(
            &ty.arguments
                .iter()
                .map(package_type_name)
                .collect::<Vec<_>>()
                .join(", "),
        );
        name.push('>');
    }
    if ty.nullable {
        name.push('?');
    }
    if !ty.union_with.is_empty() {
        name.push_str(" | ");
        name.push_str(
            &ty.union_with
                .iter()
                .map(package_type_name)
                .collect::<Vec<_>>()
                .join(" | "),
        );
    }
    if !ty.intersection_with.is_empty() {
        name.push_str(" & ");
        name.push_str(
            &ty.intersection_with
                .iter()
                .map(package_type_name)
                .collect::<Vec<_>>()
                .join(" & "),
        );
    }
    name
}

/// Minimal inspectable package envelope. Creation/publishing remains disabled
/// until reproducible archives and integrity verification are implemented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageArtifactPlan {
    pub manifest: ProjectManifest,
    pub api: PackageApi,
    pub publishable: bool,
}

pub fn artifact_plan(manifest: ProjectManifest, api: PackageApi) -> PackageArtifactPlan {
    PackageArtifactPlan {
        manifest,
        api,
        publishable: false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectError(pub String);

impl std::fmt::Display for ProjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The message may quote names and values from a package.
        zirk_runtime_core::display::write_report(f, &self.0)
    }
}
impl std::error::Error for ProjectError {}

/// Parses and validates the canonical `.zkinit` grammar.
pub fn parse_manifest(text: &str) -> Result<ProjectManifest, ProjectError> {
    // A decoded string could otherwise start a new line of the message.
    crate::manifest_parser::parse_manifest(text)
        .map_err(|error| ProjectError(escape_display(&error.0).into_owned()))
}

/// Formats a project model in the canonical, stable `.zkinit` representation.
pub fn format_manifest(manifest: &ProjectManifest) -> String {
    crate::manifest_parser::format_manifest(manifest)
}

pub fn parse_lockfile(text: &str) -> Result<Lockfile, ProjectError> {
    if text.trim_start().starts_with('{') {
        let document: serde_json::Value = serde_json::from_str(text)
            .map_err(|error| ProjectError(format!("invalid `zirk.lock` JSON: {error}")))?;
        let version = document
            .get("lock_version")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| ProjectError("`zirk.lock` is missing numeric `lock_version`".into()))?;
        if !matches!(version, 2 | 3) {
            return Err(ProjectError(format!(
                "unsupported `zirk.lock` version {version}; expected 2 or 3"
            )));
        }
        let packages = document
            .get("packages")
            .cloned()
            .ok_or_else(|| ProjectError("`zirk.lock` is missing `packages`".into()))?;
        let packages: BTreeMap<String, LockedPackage> = serde_json::from_value(packages)
            .map_err(|error| ProjectError(format!("invalid locked package record: {error}")))?;
        for (name, package) in &packages {
            if name != &package.name {
                return Err(ProjectError(format!(
                    "lock package key `{name}` does not match its logical name `{}`",
                    package.name
                )));
            }
        }
        return Ok(Lockfile { packages });
    }

    Err(ProjectError(
        "`zirk.lock` is not a JSON document; run `zirk install` to write it again".into(),
    ))
}

pub fn format_lockfile(lock: &Lockfile) -> String {
    let value = serde_json::json!({
        "lock_version": 3,
        "packages": lock.packages,
    });
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".into()) + "\n"
}

pub fn dependency_locator(source: &DependencySource) -> String {
    match source {
        DependencySource::Local(path) => format!("path:{}", path.to_string_lossy()),
        DependencySource::Registry(name) => format!("registry:{name}"),
        DependencySource::Git(url) => format!("git+{url}"),
        DependencySource::Vendored(path) => format!("vendored:{}", path.to_string_lossy()),
    }
}

pub(crate) fn canonical_child_without_symlinks(
    base: &Path,
    relative: &Path,
    label: &str,
) -> Result<PathBuf, ProjectError> {
    if relative.is_absolute() {
        return Err(ProjectError(format!("{label} must be a relative path")));
    }
    let mut cursor = base.canonicalize().map_err(|error| {
        ProjectError(format!(
            "could not resolve {label} base `{}`: {error}",
            base.display()
        ))
    })?;
    for component in relative.components() {
        match component {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                return Err(ProjectError(format!("{label} must be project-relative")));
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                cursor.pop();
            }
            std::path::Component::Normal(part) => cursor.push(part),
        }
        if let Ok(metadata) = std::fs::symlink_metadata(&cursor)
            && metadata.file_type().is_symlink()
        {
            return Err(ProjectError(format!(
                "{label} contains symbolic link `{}`",
                cursor.display()
            )));
        }
    }
    cursor.canonicalize().map_err(|error| {
        ProjectError(format!(
            "could not resolve {label} `{}`: {error}",
            relative.display()
        ))
    })
}

/// Resolves the optional source file attached to each custom application
/// global and rejects missing paths or symbolic-link escapes before source
/// loading begins.
pub fn validate_global_type_sources(
    root: &Path,
    manifest: &ProjectManifest,
) -> Result<(), ProjectError> {
    for (name, global) in &manifest.globals {
        let Some(source) = &global.from else {
            continue;
        };
        let path = canonical_child_without_symlinks(
            root,
            source,
            &format!("global `{name}` type source"),
        )?;
        if !path.is_file() {
            return Err(ProjectError(format!(
                "global `{name}` type source `{}` is not a file",
                source.display()
            )));
        }
        let source_text = std::fs::read_to_string(&path).map_err(|error| {
            ProjectError(format!(
                "could not read global `{name}` type source `{}`: {error}",
                source.display()
            ))
        })?;
        let source_file = zirk_diagnostics::SourceFile::new(path.to_string_lossy(), &source_text);
        let mut diagnostics = zirk_diagnostics::DiagnosticSink::new();
        let tokens = zirk_lexer::tokenize(&source_file, &mut diagnostics);
        let program = zirk_parser::parse(&source_file, &tokens, &mut diagnostics);
        if diagnostics.has_errors() {
            return Err(ProjectError(format!(
                "global `{name}` type source `{}` contains invalid Zirk syntax",
                source.display()
            )));
        }
        if !program.body.is_empty() {
            return Err(ProjectError(format!(
                "global `{name}` type source `{}` must not contain executable file-scope statements",
                source.display()
            )));
        }
        let declares_type = program
            .classes
            .iter()
            .any(|declaration| declaration.name.name == global.type_name)
            || program
                .enums
                .iter()
                .any(|declaration| declaration.name.name == global.type_name)
            || program
                .contracts
                .iter()
                .any(|declaration| declaration.name.name == global.type_name)
            || program
                .type_aliases
                .iter()
                .any(|declaration| declaration.name.name == global.type_name);
        if !declares_type {
            return Err(ProjectError(format!(
                "global `{name}` declares type `{}`, but `{}` does not declare that type",
                global.type_name,
                source.display()
            )));
        }
    }
    Ok(())
}

fn version_matches(constraint: &str, version: &str) -> Result<bool, ProjectError> {
    if constraint.is_empty() {
        return Ok(true);
    }
    let version = parse_semver_version(version).ok_or_else(|| {
        ProjectError(format!(
            "package version `{version}` is not valid semantic versioning"
        ))
    })?;
    let requirement = semver::VersionReq::parse(constraint).map_err(|error| {
        ProjectError(format!(
            "invalid version requirement `{constraint}`: {error}"
        ))
    })?;
    Ok(requirement.matches(&version))
}

pub fn lock_version_satisfies(constraint: &str, version: &str) -> Result<bool, ProjectError> {
    version_matches(constraint, version)
}

fn parse_semver_version(value: &str) -> Option<semver::Version> {
    semver::Version::parse(value).ok().or_else(|| {
        let components: Vec<_> = value.split('.').collect();
        match components.as_slice() {
            [major] if major.bytes().all(|byte| byte.is_ascii_digit()) => {
                semver::Version::parse(&format!("{major}.0.0")).ok()
            }
            [major, minor]
                if major.bytes().all(|byte| byte.is_ascii_digit())
                    && minor.bytes().all(|byte| byte.is_ascii_digit()) =>
            {
                semver::Version::parse(&format!("{major}.{minor}.0")).ok()
            }
            _ => None,
        }
    })
}

pub fn discover(start: &Path) -> Option<PathBuf> {
    let absolute_start = if start.is_absolute() {
        start.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(start)
    };
    let mut cursor = if absolute_start.is_dir() {
        absolute_start
    } else {
        absolute_start.parent()?.to_path_buf()
    };
    let start = cursor.clone();
    loop {
        let manifest = cursor.join(".zkinit");
        if manifest.is_file() {
            return (cursor == start || is_from_trusted_owner(&manifest, &start))
                .then_some(manifest);
        }
        if !cursor.pop() {
            return None;
        }
    }
}

/// Whether a manifest found above `start` may govern it. In a shared directory
/// such as `/tmp` another user can leave a manifest above someone else's work.
#[cfg(unix)]
fn is_from_trusted_owner(manifest: &Path, start: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(link), Ok(target), Ok(start)) = (
        std::fs::symlink_metadata(manifest),
        std::fs::metadata(manifest),
        std::fs::metadata(start),
    ) else {
        return false;
    };
    // A link of another user could lead to a file of the current one.
    let user = unsafe { libc::geteuid() };
    [link, target]
        .iter()
        .all(|manifest| is_trusted_owner(manifest.uid(), start.uid(), user))
}

#[cfg(not(unix))]
fn is_from_trusted_owner(_manifest: &Path, _start: &Path) -> bool {
    true
}

/// The administrator, the current user, and whoever owns the directory where
/// the work happens, which covers a checkout mounted into a container.
#[cfg(unix)]
fn is_trusted_owner(manifest: u32, start: u32, user: u32) -> bool {
    manifest == 0 || manifest == user || manifest == start
}

/// The largest manifest that is read. Real ones take a few kilobytes.
pub(crate) const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

/// The user's configuration directory. A relative or empty variable names no
/// directory, because it would load configuration from the working directory.
pub(crate) fn user_config_root() -> Option<PathBuf> {
    config_root(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

fn config_root(
    config: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let absolute =
        |value: Option<std::ffi::OsString>| value.map(PathBuf::from).filter(|p| p.is_absolute());
    absolute(config).or_else(|| absolute(home).map(|home| home.join(".config")))
}

pub fn read_manifest(path: &Path) -> Result<ProjectManifest, ProjectError> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|file| {
            // One more byte than allowed, which the parser then refuses.
            file.take(MAX_MANIFEST_BYTES as u64 + 1)
                .read_to_string(&mut text)
        })
        .map_err(|error| ProjectError(format!("could not read `{}`: {error}", path.display())))?;
    parse_manifest(&text)
}

pub fn read_lockfile(path: &Path) -> Result<Lockfile, ProjectError> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| ProjectError(format!("could not read `{}`: {error}", path.display())))?;
    parse_lockfile(&text)
}

/// Resolves the local and vendored portion of a package graph before source
/// loading. Registry/Git entries deliberately remain transport-neutral here.
pub fn resolve_local_roots(
    root: &Path,
    manifest: &ProjectManifest,
) -> Result<BTreeMap<String, PathBuf>, ProjectError> {
    fn visit(
        root: &Path,
        manifest: &ProjectManifest,
        roots: &mut BTreeMap<String, PathBuf>,
        stack: &mut Vec<String>,
    ) -> Result<(), ProjectError> {
        if let Some(position) = stack.iter().position(|name| name == &manifest.name) {
            let mut cycle = stack[position..].to_vec();
            cycle.push(manifest.name.clone());
            return Err(ProjectError(format!(
                "package dependency cycle: {}",
                cycle.join(" -> ")
            )));
        }
        if roots.contains_key(&manifest.name) {
            return Ok(());
        }
        stack.push(manifest.name.clone());
        roots.insert(manifest.name.clone(), root.join(&manifest.entry));
        for dependency in manifest.dependencies.values() {
            let (DependencySource::Local(path) | DependencySource::Vendored(path)) =
                &dependency.source
            else {
                continue;
            };
            let canonical_dependency_root = canonical_child_without_symlinks(
                root,
                path,
                &format!("local dependency `{}`", dependency.name),
            )?;
            let dependency_manifest = read_manifest(&canonical_dependency_root.join(".zkinit"))?;
            if dependency_manifest.kind != ProjectKind::Package
                || dependency_manifest.name != dependency.name
            {
                return Err(ProjectError(format!(
                    "local dependency `{}` resolves to `{}`; its manifest must declare the same package name and `type: package`",
                    dependency.name, dependency_manifest.name
                )));
            }
            if !version_matches(&dependency.constraint, &dependency_manifest.version)? {
                return Err(ProjectError(format!(
                    "local dependency `{}` has version `{}` which does not satisfy `{}`",
                    dependency.name, dependency_manifest.version, dependency.constraint
                )));
            }
            let package_manifest_path = canonical_child_without_symlinks(
                &canonical_dependency_root,
                Path::new(".zkinit"),
                &format!("local dependency `{}` manifest", dependency.name),
            )?;
            if !package_manifest_path.starts_with(&canonical_dependency_root) {
                return Err(ProjectError(format!(
                    "local dependency `{}` manifest escapes its canonical package root",
                    dependency.name
                )));
            }
            visit(
                &canonical_dependency_root,
                &dependency_manifest,
                roots,
                stack,
            )?;
        }
        stack.pop();
        Ok(())
    }
    let mut roots = BTreeMap::new();
    visit(root, manifest, &mut roots, &mut Vec::new())?;
    Ok(roots)
}

/// Resolves every locked package through its logical name. Remote transports
/// are materialized by `zirk install`; all packages then use the same source
/// import namespace.
pub fn resolve_package_roots(
    root: &Path,
    manifest: &ProjectManifest,
    lock: &Lockfile,
) -> Result<BTreeMap<String, PathBuf>, ProjectError> {
    resolve_package_roots_with_dev(root, manifest, lock, false)
}

/// Resolves the runtime graph and, when requested, the current application's
/// direct development dependencies. Package development dependencies are
/// never inherited while traversing a dependency graph.
pub fn resolve_package_roots_with_dev(
    root: &Path,
    manifest: &ProjectManifest,
    lock: &Lockfile,
    include_root_dev_dependencies: bool,
) -> Result<BTreeMap<String, PathBuf>, ProjectError> {
    resolve_packages_with_dev(root, manifest, lock, include_root_dev_dependencies)
        .map(|resolved| resolved.entries)
}

/// The dependency graph of a project, checked against its lock.
#[derive(Debug, Default)]
pub struct ResolvedPackages {
    /// Package name to its entry module.
    pub entries: BTreeMap<String, PathBuf>,
    /// Package name to the root materialized from its verified `.zpkg`, for
    /// the packages that have one.
    pub artifacts: BTreeMap<String, PathBuf>,
    /// Package name to the directories and the entry that its hash covers, for
    /// the packages that are compiled from their sources.
    pub covered: HashMap<String, Vec<PathBuf>>,
    /// Package name to the content that was resolved for it.
    pub contents: HashMap<String, PackageContent>,
}

pub fn resolve_packages_with_dev(
    root: &Path,
    manifest: &ProjectManifest,
    lock: &Lockfile,
    include_root_dev_dependencies: bool,
) -> Result<ResolvedPackages, ProjectError> {
    #[allow(clippy::too_many_arguments)]
    fn visit(
        root: &Path,
        consumer_root: &Path,
        consumer: &ProjectManifest,
        manifest: &ProjectManifest,
        lock: &Lockfile,
        resolved: &mut ResolvedPackages,
        visited: &mut BTreeSet<PathBuf>,
        include_root_dev_dependencies: bool,
    ) -> Result<(), ProjectError> {
        let mut dependencies: Vec<_> = manifest.dependencies.values().collect();
        if include_root_dev_dependencies {
            dependencies.extend(manifest.dev_dependencies.values());
        }
        for dependency in dependencies {
            // These names identify the application and the standard library,
            // whose authority a package must never take.
            if dependency.name == "local" || dependency.name.starts_with("std.") {
                return Err(ProjectError(format!(
                    "`{}` is a reserved package name",
                    dependency.name
                )));
            }
            let entry = lock.packages.get(&dependency.name).ok_or_else(|| {
                ProjectError(format!(
                    "dependency `{}` is missing from `zirk.lock`",
                    dependency.name
                ))
            })?;
            // An artifact names its own `.zpkg` dependencies relative to where
            // it was built. The consumer declares them, and they are checked
            // under that declaration.
            let declared_by_consumer = resolved.artifacts.values().any(|path| path == root)
                && is_local_artifact(&dependency.source)
                && consumer
                    .dependencies
                    .get(&dependency.name)
                    .is_some_and(|declared| is_local_artifact(&declared.source));
            if !declared_by_consumer {
                validate_locked_dependency(root, consumer_root, dependency, entry)?;
            }
            let resolution_root = if is_artifact_dependency(&dependency.source)
                || matches!(dependency.source, DependencySource::Git(_))
            {
                consumer_root
            } else {
                root
            };
            let package_root = resolved_dependency_root(resolution_root, dependency, entry)
                .ok_or_else(|| {
                    ProjectError(format!(
                        "dependency `{}` has no materialized package identity",
                        dependency.name
                    ))
                })?;
            let canonical_root = match &dependency.source {
                DependencySource::Local(path) | DependencySource::Vendored(path)
                    if path
                        .extension()
                        .is_some_and(|extension| extension == "zpkg") =>
                {
                    package_root.canonicalize().map_err(|error| {
                        ProjectError(format!(
                            "could not resolve materialized artifact dependency `{}`: {error}",
                            package_root.display()
                        ))
                    })?
                }
                DependencySource::Local(path) | DependencySource::Vendored(path) => {
                    canonical_child_without_symlinks(
                        root,
                        path,
                        &format!("dependency `{}` package root", dependency.name),
                    )?
                }
                DependencySource::Registry(_) | DependencySource::Git(_) => {
                    package_root.canonicalize().map_err(|error| {
                        ProjectError(format!(
                            "could not resolve dependency `{}` cache `{}`: {error}",
                            dependency.name,
                            package_root.display()
                        ))
                    })?
                }
            };
            let package_manifest = read_manifest(&canonical_root.join(".zkinit"))?;
            resolved.entries.insert(
                dependency.name.clone(),
                canonical_root.join(&entry.package_root),
            );
            if is_artifact_dependency(&dependency.source) {
                resolved
                    .artifacts
                    .insert(dependency.name.clone(), canonical_root.clone());
            } else {
                resolved.covered.insert(
                    dependency.name.clone(),
                    covered_sources(&canonical_root, &package_manifest),
                );
            }
            if !resolved.contents.contains_key(&dependency.name) {
                let digest =
                    is_artifact_dependency(&dependency.source).then_some(entry.hash.as_str());
                let content = content_of(&canonical_root, &package_manifest, digest)?;
                resolved.contents.insert(dependency.name.clone(), content);
            }
            if visited.insert(canonical_root.clone()) {
                visit(
                    &canonical_root,
                    consumer_root,
                    consumer,
                    &package_manifest,
                    lock,
                    resolved,
                    visited,
                    false,
                )?;
            }
        }
        Ok(())
    }

    let mut resolved = ResolvedPackages::default();
    visit(
        root,
        root,
        manifest,
        manifest,
        lock,
        &mut resolved,
        &mut BTreeSet::new(),
        include_root_dev_dependencies,
    )?;
    for (name, artifact) in &resolved.artifacts {
        check_built_against(name, artifact, &resolved.contents)?;
    }
    Ok(resolved)
}

/// Validates the immutable facts that can be checked before source parsing.
///
/// A lockfile is optional for a project without dependencies. Once present,
/// however, every declared dependency needs one matching record.  Transport
/// fetching is intentionally outside the frontend; this prevents a stale
/// lockfile from being silently ignored while keeping imports transport-free.
/// Returns the materialized package root for a dependency. Local and vendored
/// sources are relative to the consuming project; registry and Git sources are
/// resolved from the deterministic project cache populated by acquisition.
pub fn resolved_dependency_root(
    root: &Path,
    dependency: &Dependency,
    lock: &LockedPackage,
) -> Option<PathBuf> {
    match dependency.source {
        DependencySource::Local(ref path) | DependencySource::Vendored(ref path) => {
            if path
                .extension()
                .is_some_and(|extension| extension == "zpkg")
            {
                let identity = lock.hash.strip_prefix("sha256:")?;
                Some(
                    root.join(".zirk")
                        .join("packages")
                        .join(&dependency.name)
                        .join(&lock.version)
                        .join(identity),
                )
            } else {
                Some(root.join(path))
            }
        }
        DependencySource::Registry(_) | DependencySource::Git(_) => {
            let identity = lock
                .revision
                .as_deref()
                .or_else(|| lock.hash.strip_prefix("sha256:"))?;
            Some(
                root.join(".zirk")
                    .join("packages")
                    .join(&dependency.name)
                    .join(&lock.version)
                    .join(identity),
            )
        }
    }
}

pub fn validate_lockfile(
    root: &Path,
    manifest: &ProjectManifest,
    lock: Option<&Lockfile>,
) -> Result<(), ProjectError> {
    validate_lockfile_with_dev(root, manifest, lock, false)
}

pub fn validate_lockfile_with_dev(
    root: &Path,
    manifest: &ProjectManifest,
    lock: Option<&Lockfile>,
    include_root_dev_dependencies: bool,
) -> Result<(), ProjectError> {
    if manifest.dependencies.is_empty()
        && (!include_root_dev_dependencies || manifest.dev_dependencies.is_empty())
    {
        return Ok(());
    }
    let lock =
        lock.ok_or_else(|| ProjectError("project dependencies require `zirk.lock`".into()))?;
    let mut dependencies: Vec<_> = manifest.dependencies.values().collect();
    if include_root_dev_dependencies {
        dependencies.extend(manifest.dev_dependencies.values());
    }
    for dependency in dependencies {
        let entry = lock.packages.get(&dependency.name).ok_or_else(|| {
            ProjectError(format!(
                "dependency `{}` is missing from `zirk.lock`",
                dependency.name
            ))
        })?;
        validate_locked_dependency(root, root, dependency, entry)?;
    }
    Ok(())
}

/// Whether the package manager materializes this dependency from a `.zpkg` it
/// verifies. Only such a package is built from precompiled files; every other
/// one is compiled from its sources.
pub fn is_artifact_dependency(source: &DependencySource) -> bool {
    matches!(source, DependencySource::Registry(_)) || is_local_artifact(source)
}

fn is_local_artifact(source: &DependencySource) -> bool {
    match source {
        DependencySource::Local(path) | DependencySource::Vendored(path) => path
            .extension()
            .is_some_and(|extension| extension == "zpkg"),
        DependencySource::Registry(_) | DependencySource::Git(_) => false,
    }
}

/// Checks one declared dependency against its lock entry and its files on disk.
/// `root` is the package declaring it, `consumer_root` the project whose cache
/// the package manager fills.
fn validate_locked_dependency(
    root: &Path,
    consumer_root: &Path,
    dependency: &Dependency,
    entry: &LockedPackage,
) -> Result<(), ProjectError> {
    if entry.version.is_empty() || entry.source.is_empty() || entry.hash.is_empty() {
        return Err(ProjectError(format!(
            "lock entry `{}` is incomplete",
            dependency.name
        )));
    }
    let expected_source = match &dependency.source {
        DependencySource::Local(_) => "local",
        DependencySource::Registry(_) => "registry",
        DependencySource::Git(_) => "git",
        DependencySource::Vendored(_) => "vendored",
    };
    if entry.source != expected_source {
        return Err(ProjectError(format!(
            "lock entry `{}` uses `{}` but the manifest declares `{expected_source}`",
            dependency.name, entry.source
        )));
    }
    let expected_locator = dependency_locator(&dependency.source);
    if entry.locator.is_empty() {
        return Err(ProjectError(format!(
            "lock entry `{}` lacks its source locator; run `zirk install` to refresh `zirk.lock`",
            dependency.name
        )));
    }
    if entry.locator != expected_locator {
        return Err(ProjectError(format!(
            "lock entry `{}` uses locator `{}` but the manifest declares `{expected_locator}`",
            dependency.name, entry.locator
        )));
    }
    match &dependency.source {
        DependencySource::Git(_) => {
            let revision = entry.revision.as_deref().ok_or_else(|| {
                ProjectError(format!(
                    "Git lock entry `{}` is missing its immutable revision",
                    dependency.name
                ))
            })?;
            if !matches!(revision.len(), 40 | 64)
                || !revision.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return Err(ProjectError(format!(
                    "Git lock entry `{}` has a non-immutable revision `{revision}`",
                    dependency.name
                )));
            }
        }
        _ if entry.revision.is_some() => {
            return Err(ProjectError(format!(
                "non-Git lock entry `{}` must not contain a Git revision",
                dependency.name
            )));
        }
        _ => {}
    }
    if entry.package_root.is_empty() || Path::new(&entry.package_root).is_absolute() {
        return Err(ProjectError(format!(
            "lock entry `{}` has an invalid package root",
            dependency.name
        )));
    }

    let cache_root = if is_artifact_dependency(&dependency.source)
        || matches!(dependency.source, DependencySource::Git(_))
    {
        consumer_root
    } else {
        root
    };
    if let Some(package_root) = resolved_dependency_root(cache_root, dependency, entry) {
        if let DependencySource::Local(path) | DependencySource::Vendored(path) = &dependency.source
            && path
                .extension()
                .is_some_and(|extension| extension == "zpkg")
        {
            let artifact_path = canonical_child_without_symlinks(
                root,
                path,
                &format!("dependency `{}` artifact", dependency.name),
            )?;
            let artifact = crate::zpkg::read(&artifact_path)?;
            crate::zpkg::verify_payload(&artifact)?;
            if artifact.index.package != dependency.name {
                return Err(ProjectError(format!(
                    "dependency `{}` resolves to artifact package `{}`",
                    dependency.name, artifact.index.package
                )));
            }
            if artifact.index.version != entry.version
                || !version_matches(&dependency.constraint, &entry.version)?
            {
                return Err(ProjectError(format!(
                    "artifact version `{}` for dependency `{}` does not match lock version `{}` or constraint `{}`",
                    artifact.index.version, dependency.name, entry.version, dependency.constraint
                )));
            }
            if entry.hash != artifact.integrity {
                return Err(ProjectError(format!(
                    "artifact for dependency `{}` does not match the integrity hash in `zirk.lock`",
                    dependency.name
                )));
            }
            let manifest_bytes = artifact
                .entries
                .get("manifest.zkinit")
                .ok_or_else(|| ProjectError("`.zpkg` is missing its manifest".into()))?;
            let manifest_text = std::str::from_utf8(manifest_bytes)
                .map_err(|error| ProjectError(format!("`.zpkg` manifest is not UTF-8: {error}")))?;
            let package_manifest = parse_manifest(manifest_text)?;
            if entry.package_root != package_manifest.entry.to_string_lossy() {
                return Err(ProjectError(format!(
                    "lock entry `{}` points at `{}` but the artifact entry is `{}`",
                    dependency.name,
                    entry.package_root,
                    package_manifest.entry.display()
                )));
            }
            if let Some(expected_integrity) = &dependency.integrity
                && expected_integrity != &artifact.integrity
            {
                return Err(ProjectError(format!(
                    "artifact for dependency `{}` differs from the manifest integrity value",
                    dependency.name
                )));
            }
            let materialized_root = package_root.canonicalize().map_err(|error| {
                ProjectError(format!(
                    "could not resolve materialized artifact `{}`: {error}; run `zirk install`",
                    package_root.display()
                ))
            })?;
            crate::zpkg::verify_materialized_api_package(&artifact, &materialized_root)?;
            return Ok(());
        }
        let canonical_root = match &dependency.source {
            DependencySource::Local(path) | DependencySource::Vendored(path) => {
                canonical_child_without_symlinks(
                    root,
                    path,
                    &format!("dependency `{}` package root", dependency.name),
                )?
            }
            DependencySource::Registry(_) | DependencySource::Git(_) => {
                package_root.canonicalize().map_err(|error| {
                    ProjectError(format!(
                        "could not resolve package root `{}`: {error}",
                        package_root.display()
                    ))
                })?
            }
        };
        let package_manifest = read_manifest(&canonical_root.join(".zkinit"))?;
        if package_manifest.name != dependency.name {
            return Err(ProjectError(format!(
                "dependency `{}` resolves to package `{}`",
                dependency.name, package_manifest.name
            )));
        }
        if package_manifest.version != entry.version {
            return Err(ProjectError(format!(
                "dependency `{}` declares version `{}` but the lock selects `{}`",
                dependency.name, package_manifest.version, entry.version
            )));
        }
        if !version_matches(&dependency.constraint, &entry.version)? {
            return Err(ProjectError(format!(
                "locked version `{}` for dependency `{}` does not satisfy `{}`",
                entry.version, dependency.name, dependency.constraint
            )));
        }
        let expected_entry = package_manifest.entry.display().to_string();
        if entry.package_root != expected_entry {
            return Err(ProjectError(format!(
                "lock entry `{}` points at `{}` but the package entry is `{expected_entry}`",
                dependency.name, entry.package_root
            )));
        }
        let canonical_entry = canonical_child_without_symlinks(
            &canonical_root,
            Path::new(&entry.package_root),
            &format!("dependency `{}` entry", dependency.name),
        )?;
        if !canonical_entry.starts_with(&canonical_root) || !canonical_entry.is_file() {
            return Err(ProjectError(format!(
                "package `{}` entry escapes its canonical package root",
                dependency.name
            )));
        }
        let is_registry = matches!(&dependency.source, DependencySource::Registry(_));
        if !is_registry && !entry.hash.starts_with(SOURCE_HASH_PREFIX) {
            return Err(ProjectError(format!(
                "lock entry `{}` does not use a `{SOURCE_HASH_PREFIX}` integrity hash, which also covers the package manifest; run `zirk install` to rewrite `zirk.lock`",
                dependency.name
            )));
        }
        if !valid_lock_integrity(&entry.hash) {
            return Err(ProjectError(format!(
                "lock entry `{}` has an invalid SHA-256 hash",
                dependency.name
            )));
        }
        if let Some(expected_integrity) = &dependency.integrity
            && expected_integrity != &entry.hash
        {
            return Err(ProjectError(format!(
                "lock entry `{}` integrity differs from the manifest locator",
                dependency.name
            )));
        }
        if is_registry {
            crate::packages::verify_locked_registry_package(
                consumer_root,
                dependency,
                entry,
                &canonical_root,
            )?;
            return Ok(());
        }
        let actual_hash = package_integrity_hash(&canonical_root, &package_manifest)?;
        if entry.hash != actual_hash {
            return Err(ProjectError(format!(
                "package `{}` does not match the integrity hash in `zirk.lock`",
                dependency.name
            )));
        }
    }
    Ok(())
}

/// The directories and the entry of a package from which its code may come.
pub(crate) fn covered_sources(root: &Path, manifest: &ProjectManifest) -> Vec<PathBuf> {
    manifest
        .source_roots
        .iter()
        .chain([&manifest.entry])
        .filter_map(|path| root.join(path).canonicalize().ok())
        .collect()
}

/// Returns the deterministic SHA-256 of a package's manifest, its entry, its
/// configured source roots, and the files of its C libraries, after [`SOURCE_HASH_PREFIX`].
/// Paths and bytes are length-delimited so different source trees cannot
/// collide by concatenation. Manifest and lock metadata are checked separately.
pub fn package_integrity_hash(
    root: &Path,
    manifest: &ProjectManifest,
) -> Result<String, ProjectError> {
    package_integrity_hash_with(root, manifest, &crate::c_sources::read(root, manifest)?)
}

/// [`package_integrity_hash`] with the files of C that were read already.
pub(crate) fn package_integrity_hash_with(
    root: &Path,
    manifest: &ProjectManifest,
    c_files: &crate::c_sources::Files,
) -> Result<String, ProjectError> {
    fn collect(
        directory: &Path,
        root: &Path,
        files: &mut Vec<PathBuf>,
    ) -> Result<(), ProjectError> {
        let canonical_directory = directory.canonicalize().map_err(|error| {
            ProjectError(format!(
                "could not resolve package source `{}`: {error}",
                directory.display()
            ))
        })?;
        if !canonical_directory.starts_with(root) {
            return Err(ProjectError(format!(
                "package source `{}` escapes its canonical package root",
                directory.display()
            )));
        }
        let entries = std::fs::read_dir(directory).map_err(|error| {
            ProjectError(format!(
                "could not read package source `{}`: {error}",
                directory.display()
            ))
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| ProjectError(error.to_string()))?;
            let path = entry.path();
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
                ProjectError(format!(
                    "could not inspect package path `{}`: {error}",
                    path.display()
                ))
            })?;
            if metadata.file_type().is_symlink() {
                return Err(ProjectError(format!(
                    "package source contains symlink `{}`; package integrity requires regular files",
                    path.display()
                )));
            }
            if metadata.is_dir() {
                collect(&path, root, files)?;
            } else if metadata.is_file() {
                let relative = path.strip_prefix(root).unwrap_or(&path);
                if relative
                    .extension()
                    .is_some_and(|extension| extension == "zrk")
                {
                    files.push(path);
                }
            }
        }
        Ok(())
    }

    let canonical_root = root.canonicalize().map_err(|error| {
        ProjectError(format!(
            "could not resolve package root `{}`: {error}",
            root.display()
        ))
    })?;
    let mut files = Vec::new();
    for source_root in &manifest.source_roots {
        let source_directory =
            canonical_child_without_symlinks(&canonical_root, source_root, "package source root")?;
        collect(&source_directory, &canonical_root, &mut files)?;
    }
    let required = [
        (Path::new(".zkinit"), "package manifest"),
        (manifest.entry.as_path(), "package entry"),
    ];
    for (path, label) in required {
        files.push(canonical_child_without_symlinks(
            &canonical_root,
            path,
            label,
        )?);
    }
    files.sort();
    files.dedup();
    let mut hasher = Sha256::new();
    hasher.update(b"zirk-package-v2\0");
    let mut add = |name: &str, bytes: &[u8]| {
        hasher.update((name.len() as u64).to_be_bytes());
        hasher.update(name.as_bytes());
        hasher.update((bytes.len() as u64).to_be_bytes());
        hasher.update(bytes);
    };
    for path in files {
        let relative = path
            .strip_prefix(&canonical_root)
            .unwrap_or(&path)
            .to_string_lossy();
        // A lock file is shared between systems, so its hashes are too.
        #[cfg(windows)]
        let relative = relative.replace('\\', "/");
        let bytes = std::fs::read(&path).map_err(|error| {
            ProjectError(format!("could not read `{}`: {error}", path.display()))
        })?;
        add(&relative, &bytes);
    }
    for (name, bytes) in c_files {
        add(name, bytes);
    }
    Ok(format!("{SOURCE_HASH_PREFIX}{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_package_hash_covers_the_manifest_and_an_entry_outside_the_source_roots() {
        let root = std::env::temp_dir().join(format!("zirk-package-hash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        let manifest_path = root.join(".zkinit");
        let text = "project { name: \"acme.a\"; version: \"1.0.0\"; type: package; root: \"entry.zrk\"; }\n";
        std::fs::write(&manifest_path, text).unwrap();
        std::fs::write(root.join("entry.zrk"), "").unwrap();
        std::fs::write(root.join("src/a.zrk"), "").unwrap();
        let hash =
            || package_integrity_hash(&root, &read_manifest(&manifest_path).unwrap()).unwrap();
        let mut seen = BTreeSet::from([hash()]);
        assert!(seen.iter().all(|hash| valid_lock_integrity(hash)));
        assert!(!seen.insert(hash()));
        for (file, contents) in [
            (".zkinit", format!("{text}// changed\n")),
            ("entry.zrk", "// changed\n".into()),
            ("src/a.zrk", "// changed\n".into()),
        ] {
            std::fs::write(root.join(file), contents).unwrap();
            assert!(seen.insert(hash()), "{file}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_manifest_has_a_size_and_a_depth_limit() {
        let project = "project { name: \"a\"; version: \"1.0.0\"; type: package; }\n";
        let large = format!("{project}{}", " ".repeat(MAX_MANIFEST_BYTES));
        assert!(parse_manifest(&large).unwrap_err().0.contains("larger"));
        for open in ["[", "{ a: "] {
            let deep = format!("project {{ name: {}", open.repeat(100_000));
            let error = parse_manifest(&deep).unwrap_err();
            assert!(error.0.contains("nested levels"), "{error}");
        }
    }

    #[test]
    fn manifest_errors_name_the_line_and_column() {
        let error = parse_manifest("project {\n  é: 1; x: 2; x: 3;\n}").unwrap_err();
        assert!(error.0.contains("2:15 (first declared at 2:9)"), "{error}");
    }

    #[test]
    fn a_relative_configuration_directory_is_ignored() {
        let root = std::env::temp_dir();
        let at = |path: &Path| Some(path.as_os_str().to_owned());
        assert_eq!(config_root(at(&root), None), Some(root.clone()));
        for relative in ["", "config"] {
            let relative = Some(std::ffi::OsString::from(relative));
            assert_eq!(config_root(relative.clone(), None), None);
            assert_eq!(config_root(None, relative.clone()), None);
            assert_eq!(config_root(relative, at(&root)), Some(root.join(".config")));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_manifest_above_the_start_needs_a_trusted_owner() {
        assert!(is_trusted_owner(501, 501, 501));
        assert!(is_trusted_owner(0, 501, 501));
        assert!(is_trusted_owner(1000, 1000, 0));
        assert!(!is_trusted_owner(502, 501, 501));
        assert!(!is_trusted_owner(502, 501, 0));
    }

    #[test]
    fn canonical_manifest_parses_all_project_sections_with_spans() {
        let manifest = parse_manifest(
            r#"project {
    name: "acme.api";
    version: "1.2.0";
    type: application;
    authors: ["Acme Engineering"];
    description: "HTTP API";
    license: "MIT";
    entry: "src/server.zrk";
}
source "src";
source "generated";
build_targets { "x86_64-linux"; "aarch64-macos"; }
dependencies {
    acme.http: "^2.1";
    acme.shared: { from: "path:../shared"; }
    acme.crypto: { from: "git+https://code.example/acme/crypto"; rev: "v1.4.2"; }
    acme.private: { from: "registry:company"; version: "^3.0"; }
}
dev_dependencies { acme.testkit: "^0.8"; }
globals {
    request_count: UInt64;
    settings: { type: Settings; from: "src/config.zrk"; readonly: true; }
    retry_limit: { type: UInt32; default: 0; }
}
requires { filesystem.read; network.listen; }
"#,
        )
        .unwrap();

        assert_eq!(manifest.name, "acme.api");
        assert_eq!(manifest.version, "1.2.0");
        assert_eq!(manifest.entry, PathBuf::from("src/server.zrk"));
        assert_eq!(
            manifest.source_roots,
            [PathBuf::from("src"), PathBuf::from("generated")]
        );
        assert_eq!(manifest.build_targets, ["x86_64-linux", "aarch64-macos"]);
        assert_eq!(manifest.dependencies["acme.http"].constraint, "^2.1");
        assert_eq!(
            manifest.dependencies["acme.shared"].source,
            DependencySource::Local("../shared".into())
        );
        assert_eq!(
            manifest.dependencies["acme.crypto"].revision.as_deref(),
            Some("v1.4.2")
        );
        assert!(manifest.dev_dependencies.contains_key("acme.testkit"));
        assert_eq!(manifest.globals["settings"].type_name, "Settings");
        assert!(manifest.globals["settings"].readonly);
        assert_eq!(
            manifest.globals["retry_limit"].default.as_deref(),
            Some("0")
        );
        assert!(manifest.requires.contains(&Capability::FilesystemRead));
        assert!(manifest.requires.contains(&Capability::NetworkListen));
        assert!(manifest.spans.fields.contains_key("project.entry"));
        assert!(manifest.spans.dependencies.contains_key("acme.crypto"));
        assert!(
            manifest
                .spans
                .fields
                .contains_key("dependencies.acme.crypto.rev")
        );
        assert!(manifest.spans.globals.contains_key("settings"));
        assert!(manifest.spans.fields.contains_key("globals.settings.from"));
        assert!(
            manifest
                .spans
                .requirements
                .contains_key(&Capability::NetworkListen)
        );
    }

    #[test]
    fn canonical_manifest_formatting_is_idempotent_and_keeps_ordered_targets() {
        let manifest = parse_manifest(
            r#"project { name: "acme.app"; version: "0.1.0"; type: application; }
build_targets { "aarch64-macos"; "x86_64-linux"; }
dependencies { acme.lib: "^1.0"; }
requires { network.listen; filesystem.read; }
"#,
        )
        .unwrap();
        let formatted = format_manifest(&manifest);
        let reparsed = parse_manifest(&formatted).unwrap();
        assert_eq!(reparsed.name, manifest.name);
        assert_eq!(reparsed.version, manifest.version);
        assert_eq!(reparsed.kind, manifest.kind);
        assert_eq!(reparsed.entry, manifest.entry);
        assert_eq!(reparsed.source_roots, manifest.source_roots);
        assert_eq!(reparsed.build_targets, manifest.build_targets);
        assert_eq!(reparsed.dependencies, manifest.dependencies);
        assert_eq!(reparsed.requires, manifest.requires);
        assert_eq!(format_manifest(&reparsed), formatted);
    }

    #[test]
    fn a_dependency_name_is_never_a_path() {
        let read = |name: &str| {
            parse_manifest(&format!(
                "project {{ name: \"app\"; version: \"0.1.0\"; type: application; }}\ndependencies {{ {}: \"=1.0.0\"; }}\n",
                serde_json::Value::from(name)
            ))
        };
        for name in ["http", "acme.http-client", "acme_models.v2"] {
            assert!(
                read(name).unwrap().dependencies.contains_key(name),
                "{name}"
            );
        }
        for name in [
            "",
            "..",
            "../up",
            "a/../../b",
            "/tmp/x",
            "a\\b",
            "C:x",
            ".git",
            "a..b",
            "-a",
        ] {
            let error = read(name).unwrap_err().to_string();
            assert!(error.contains("dependency name"), "{name:?}: {error}");
        }
    }

    #[test]
    fn canonical_manifest_reports_unknown_capability_and_legacy_permission_syntax() {
        let unknown = "project { name: \"a\"; version: \"0.1.0\"; type: application; }\nrequires { filesystem.read; camera.open; }";
        let error = parse_manifest(unknown).unwrap_err().to_string();
        assert!(error.contains("unknown capability `camera.open`"));
        assert!(error.contains("at 2:"));
        let legacy =
            "project { name: \"a\"; version: \"0.1.0\"; type: application; }\npermissions {}";
        let error = parse_manifest(legacy).unwrap_err().to_string();
        assert!(error.contains("legacy permission syntax was removed"));
        assert!(error.contains("requires"));
        let generators =
            "project { name: \"a\"; version: \"0.1.0\"; type: application; }\ngenerators {}";
        let error = parse_manifest(generators).unwrap_err().to_string();
        assert!(error.contains("`generators` was removed"), "{error}");
        assert!(error.contains("at 2:"), "{error}");
    }

    #[test]
    fn canonical_manifest_reports_type_and_license_fields_at_their_locations() {
        let wrong_type =
            parse_manifest("project {\n name: 42;\n version: \"0.1.0\";\n type: application;\n }")
                .unwrap_err()
                .to_string();
        assert!(wrong_type.contains("`project.name` must be a string"));
        assert!(wrong_type.contains("2:2"));

        let invalid_license = parse_manifest(
            "project {\n name: \"app\";\n version: \"0.1.0\";\n type: application;\n license: \"MIT OR\";\n }",
        )
        .unwrap_err()
        .to_string();
        assert!(invalid_license.contains("project.license"));
        assert!(invalid_license.contains("5:2"));
    }

    #[test]
    fn canonical_manifest_applies_project_type_defaults_and_rejects_incompatible_fields() {
        let application =
            parse_manifest("project { name: \"app\"; version: \"0.1.0\"; type: application; }")
                .unwrap();
        assert_eq!(application.entry, PathBuf::from("src/main.zrk"));
        assert_eq!(application.source_roots, [PathBuf::from("src")]);

        let package =
            parse_manifest("project { name: \"lib\"; version: \"0.1.0\"; type: package; }")
                .unwrap();
        assert_eq!(package.entry, PathBuf::from("src/package.zrk"));
        assert_eq!(package.package_root, Some(PathBuf::from("src/package.zrk")));

        let error = parse_manifest(
            "project { name: \"lib\"; version: \"0.1.0\"; type: package; entry: \"src/main.zrk\"; }",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("project.entry"));
        assert!(error.contains("only valid for an application"));

        let error = parse_manifest(
            "project { name: \"lib\"; version: \"0.1.0\"; type: package; }\nbuild_targets { \"x86_64-linux\"; }",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("build_targets"));
        assert!(error.contains("only valid for applications"));

        let error = parse_manifest(
            "project { name: \"app\"; version: \"0.1.0\"; type: application; entry: \"../outside.zrk\"; }",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("project.entry"));
        assert!(error.contains("project-relative path"));

        let error = parse_manifest(
            "project { name: \"app\"; version: \"0.1.0\"; type: application; }\nbuild_targets { \"wasm32-surprise\"; }",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("unsupported build target"));
    }

    #[test]
    fn git_dependency_revisions_cannot_start_with_a_hyphen() {
        let manifest = r#"project { name: "a"; version: "0.1.0"; type: application; }
dependencies {
    dep: { from: "git+https://example.test/dep"; rev: "release-1"; }
}"#;
        parse_manifest(manifest).unwrap();
        for revision in ["-", "-v", "--help"] {
            let error = parse_manifest(&manifest.replace("release-1", revision))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("Git `dependency.rev` must not start with `-`"),
                "{error}"
            );
            assert!(error.contains("at 3:"), "{error}");
        }
    }

    #[test]
    fn canonical_dependency_errors_point_to_the_offending_field() {
        let error = parse_manifest(
            "project { name: \"a\"; version: \"0.1.0\"; type: application; }\ndependencies {\n dep: { from: \"git+https://example.test/dep\"; version: \"^1\"; }\n}",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("Git locator requires an immutable `dependency.rev`"));
        assert!(error.contains("dependency.from"));

        let error = parse_manifest(
            "project { name: \"a\"; version: \"0.1.0\"; type: application; }\ndependencies {\n dep: { from: 42; }\n}",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("dependency.from` must be a string"));
        assert!(error.contains("at 3:"), "{error}");
    }

    fn locked(name: &str, source: &str, hash: &str) -> String {
        format!(
            "{{\"lock_version\":3,\"packages\":{{\"{name}\":{{\"name\":\"{name}\",\"version\":\"1.0.0\",\"source\":\"{source}\",\"locator\":\"dep\",\"revision\":null,\"hash\":\"{hash}\",\"package_root\":\"src/package.zrk\"}}}}}}"
        )
    }

    #[test]
    fn malformed_lock_integrity_is_rejected_deterministically() {
        for hash in ["-", "sha256:ok", "sha256-v2:ok"] {
            assert!(!valid_lock_integrity(hash), "accepted `{hash}`");
        }
        let text = parse_lockfile("acme.web 1.0 local sha256:ok src/package.zrk").unwrap_err();
        assert!(text.to_string().contains("zirk install"), "{text}");
    }

    #[test]
    fn canonical_lockfile_roundtrips_locator_revision_integrity_and_root() {
        let package = LockedPackage {
            name: "acme.crypto".into(),
            version: "1.4.2".into(),
            source: "git".into(),
            locator: "git+https://code.example/acme/crypto".into(),
            revision: Some("0123456789abcdef0123456789abcdef01234567".into()),
            registry_identity: None,
            signing_key_id: None,
            hash: format!("sha256:{}", "a".repeat(64)),
            package_root: "src/package.zrk".into(),
        };
        let lock = Lockfile {
            packages: [(package.name.clone(), package)].into(),
        };
        let encoded = format_lockfile(&lock);
        let decoded = parse_lockfile(&encoded).unwrap();
        assert_eq!(decoded, lock);
        assert!(encoded.contains("\"lock_version\": 3"));
    }

    #[test]
    fn lockfile_v3_pins_registry_identity_digest_and_signing_key_and_reads_v2() {
        let package = LockedPackage {
            name: "acme.models".into(),
            version: "1.2.3".into(),
            source: "registry".into(),
            locator: "registry:company".into(),
            revision: None,
            registry_identity: Some("https://packages.example.test/zirk".into()),
            signing_key_id: Some("release-2026".into()),
            hash: format!("sha256:{}", "c".repeat(64)),
            package_root: "src/package.zrk".into(),
        };
        let lock = Lockfile {
            packages: [(package.name.clone(), package)].into(),
        };
        let encoded = format_lockfile(&lock);
        assert!(encoded.contains("\"lock_version\": 3"));
        assert!(encoded.contains("\"registry_identity\": \"https://packages.example.test/zirk\""));
        assert!(encoded.contains("\"signing_key_id\": \"release-2026\""));
        assert_eq!(format_lockfile(&parse_lockfile(&encoded).unwrap()), encoded);

        let legacy_v2 = format!(
            "{{\"lock_version\":2,\"packages\":{{\"acme.models\":{{\"name\":\"acme.models\",\"version\":\"1.2.3\",\"source\":\"registry\",\"locator\":\"registry:company\",\"revision\":null,\"hash\":\"sha256:{}\",\"package_root\":\"src/package.zrk\"}}}}}}",
            "d".repeat(64)
        );
        let decoded = parse_lockfile(&legacy_v2).unwrap();
        assert_eq!(decoded.packages["acme.models"].registry_identity, None);
        assert_eq!(decoded.packages["acme.models"].signing_key_id, None);
        assert!(format_lockfile(&decoded).contains("\"lock_version\": 3"));
    }

    #[test]
    fn lockfile_must_cover_each_dependency_with_the_declared_transport() {
        let manifest = parse_manifest(
            "project { name: \"app\"; version: \"1.0.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.web: { from: \"path:dep\"; version: \"^1\"; } }",
        )
        .unwrap();
        let lock = parse_lockfile(&locked("acme.web", "git", "sha256:ok")).unwrap();
        let error = validate_lockfile(Path::new("."), &manifest, Some(&lock)).unwrap_err();
        assert!(error.to_string().contains("manifest declares `local`"));
    }

    #[test]
    fn registry_lock_resolution_uses_the_logical_package_cache_path() {
        let root = std::env::temp_dir().join(format!("zirk-registry-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let staging = root.join("staging-package");
        std::fs::create_dir_all(staging.join("src")).unwrap();
        std::fs::write(
            root.join(".zkinit"),
            "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.web: { from: \"registry:default\"; version: \"^1\"; } }",
        )
        .unwrap();
        std::fs::write(
            staging.join(".zkinit"),
            "project { name: \"acme.web\"; version: \"1.0.0\"; type: package; }",
        )
        .unwrap();
        std::fs::write(staging.join("src/package.zrk"), "package acme.web;").unwrap();
        let dependency_manifest = read_manifest(&staging.join(".zkinit")).unwrap();
        assert!(package_integrity_hash(&staging, &dependency_manifest).is_ok());
        let digest = "a".repeat(64);
        let cached = root.join(".zirk/packages/acme.web/1.0.0").join(&digest);
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        std::fs::rename(&staging, &cached).unwrap();
        let manifest = read_manifest(&root.join(".zkinit")).unwrap();
        let package = LockedPackage {
            name: "acme.web".into(),
            version: "1.0.0".into(),
            source: "registry".into(),
            locator: "registry:default".into(),
            revision: None,
            registry_identity: None,
            signing_key_id: None,
            hash: format!("sha256:{digest}"),
            package_root: "src/package.zrk".into(),
        };
        let lock = Lockfile {
            packages: [(package.name.clone(), package)].into(),
        };
        let dependency = manifest.dependencies.get("acme.web").unwrap();
        let resolved =
            resolved_dependency_root(&root, dependency, &lock.packages["acme.web"]).unwrap();
        assert_eq!(resolved, cached);
        assert_eq!(
            resolved.join(&lock.packages["acme.web"].package_root),
            cached.join("src/package.zrk")
        );
    }

    #[test]
    fn local_package_cycles_report_the_complete_path() {
        let root = std::env::temp_dir().join(format!("zirk-package-cycle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(
            root.join(".zkinit"),
            "project { name: \"a\"; version: \"1.0.0\"; type: package; }\ndependencies { b: { from: \"path:b\"; version: \"^1\"; } }",
        )
        .unwrap();
        std::fs::write(
            root.join("b/.zkinit"),
            "project { name: \"b\"; version: \"1.0.0\"; type: package; }\ndependencies { a: { from: \"path:..\"; version: \"^1\"; } }",
        )
        .unwrap();
        let error =
            resolve_local_roots(&root, &read_manifest(&root.join(".zkinit")).unwrap()).unwrap_err();
        assert!(error.to_string().contains("a -> b -> a"));
    }

    #[test]
    fn public_api_omits_private_declarations() {
        let source = zirk_diagnostics::SourceFile::new(
            "api.zrk",
            "share fn visible(): Void { }\nfn private_helper(): Void { }",
        );
        let mut sink = zirk_diagnostics::DiagnosticSink::new();
        let tokens = zirk_lexer::tokenize(&source, &mut sink);
        let program = zirk_parser::parse(&source, &tokens, &mut sink);
        let api = package_api("acme.api", &program);
        assert_eq!(api.declarations, vec!["fn visible"]);
        assert!(api.fingerprint.starts_with("sha256:"));
    }

    #[test]
    fn public_api_fingerprint_includes_public_class_member_shape() {
        fn compile_api(source_text: &str) -> PackageApi {
            let source = zirk_diagnostics::SourceFile::new("api.zrk", source_text);
            let mut sink = zirk_diagnostics::DiagnosticSink::new();
            let tokens = zirk_lexer::tokenize(&source, &mut sink);
            let program = zirk_parser::parse(&source, &tokens, &mut sink);
            package_api("acme.api", &program)
        }

        let integer = compile_api("share class User { public inmut id: Int32; }");
        let text = compile_api("share class User { public inmut id: String; }");
        assert!(
            integer
                .declarations
                .contains(&"field User.id: Int32 [public inmut]".into())
        );
        assert_ne!(integer.fingerprint, text.fingerprint);
    }

    #[test]
    fn requires_names_exact_resources() {
        let manifest = |requires: &str| {
            parse_manifest(&format!(
                "project {{ name: \"a\"; version: \"0.1.0\"; type: application; }}\nrequires {{ {requires} }}"
            ))
        };
        let parsed = manifest(
            "environment.read: \"PORT\"; environment.read: \"HOST\"; filesystem.read: \"config/app.json\"; network.connect;",
        )
        .unwrap();
        assert!(parsed.requires.contains(&Capability::EnvironmentRead));
        assert_eq!(parsed.resources[&Capability::EnvironmentRead].len(), 2);
        assert!(!parsed.resources.contains_key(&Capability::NetworkConnect));
        let text = format_manifest(&parsed);
        assert!(text.contains("    environment.read: \"HOST\";\n"), "{text}");
        assert_eq!(parse_manifest(&text).unwrap().resources, parsed.resources);

        for folder in ["covers/**", "../covers/**", "/srv/covers/**", "./**"] {
            let parsed = manifest(&format!("filesystem.write: \"{folder}\";")).unwrap();
            assert!(parsed.resources[&Capability::FilesystemWrite].contains(folder));
        }

        for (requires, expected) in [
            ("network.listen: \"somewhere\";", "such as `127.0.0.1:8080`"),
            (
                "network.connect: \"private tcp://10.0.0.1:5432\";",
                "`private tcp://db:5432` for a name",
            ),
            (
                "environment.read: \"A\"; environment.read: \"A\";",
                "duplicate resource",
            ),
            (
                "environment.read; environment.read: \"A\";",
                "with and without a resource",
            ),
            (
                "environment.read: \"A\"; environment.read;",
                "with and without a resource",
            ),
            (
                "environment.read; environment.read;",
                "duplicate capability",
            ),
            ("process.shell: \"ls\";", "cannot name a resource"),
            ("filesystem.read: \"\";", "the path of a file"),
            ("filesystem.write: \"/**\";", "such as `covers/**`"),
            ("filesystem.write: \"C:/**\";", "such as `covers/**`"),
            ("filesystem.write: \"**\";", "such as `covers/**`"),
            ("filesystem.write: \"**/covers\";", "such as `covers/**`"),
            ("filesystem.write: \"covers/**/**\";", "such as `covers/**`"),
        ] {
            let error = manifest(requires).unwrap_err().to_string();
            assert!(error.contains(expected), "{requires}: {error}");
        }
    }

    #[test]
    fn package_artifact_plans_are_inspectable_but_not_publishable() {
        let manifest = parse_manifest("project { name: \"acme.api\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }").unwrap();
        let plan = artifact_plan(
            manifest,
            PackageApi {
                package: "acme.api".into(),
                declarations: vec!["fn visible".into()],
                fingerprint: "sha256:test".into(),
                documentation: Vec::new(),
                origins: Vec::new(),
            },
        );
        assert!(!plan.publishable);
        assert_eq!(plan.api.declarations, vec!["fn visible"]);
    }
}
