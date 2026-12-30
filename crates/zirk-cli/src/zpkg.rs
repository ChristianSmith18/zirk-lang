//! Deterministic, bounded version-1 Zirk package container.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::project::ProjectError;
use zirk_ast::{ClassDecl, ContractDecl, EnumDecl, TypeAliasDecl, TypeParam, TypeRef};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableSourceRange {
    pub file: String,
    pub start: u32,
    pub end: u32,
    /// One-based source coordinates are retained so source-free consumers can
    /// display an origin without having the package source text.
    #[serde(default)]
    pub start_line: u32,
    #[serde(default)]
    pub start_column: u32,
}

const MAGIC: &[u8; 4] = b"ZPKG";
const FORMAT_VERSION: u16 = 1;
const HEADER_BYTES: usize = 4 + 2 + 2 + 8 + 32;
const ROOT_DOMAIN: &[u8] = b"zirk-zpkg-integrity-v1\0";
static NEXT_TEMPORARY_FILE: AtomicU64 = AtomicU64::new(0);

pub use zirk_package_core::{ArtifactEntry, ArtifactIndex, VerifiedArtifact};
pub const MAX_INDEX_BYTES: usize = zirk_package_core::MAX_INDEX_BYTES;
pub const MAX_ENTRIES: usize = zirk_package_core::MAX_ENTRIES;
pub const MAX_ENTRY_BYTES: usize = zirk_package_core::MAX_ENTRY_BYTES;
pub const MAX_TOTAL_BYTES: usize = zirk_package_core::MAX_TOTAL_BYTES;
pub const MAX_PATH_BYTES: usize = zirk_package_core::MAX_PATH_BYTES;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableApi {
    pub schema_version: u16,
    pub package: String,
    pub version: String,
    pub fingerprint: String,
    #[serde(default)]
    pub module_imports: Vec<PortableModuleImport>,
    pub module_reexports: Vec<PortableModuleReexport>,
    pub declarations: Vec<TypedApiDeclaration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ApiShimOriginRange {
    source_file: String,
    start: u32,
    end: u32,
    declaration: String,
    origin_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ImportedDecoratorDiagnosticOrigin {
    generated_file: String,
    generated_start_line: u32,
    generated_end_line: u32,
    message: String,
    location: zirk_diagnostics::Location,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableModuleImport {
    pub source_file: String,
    pub source_kind: String,
    pub source_path: String,
    pub names: Vec<PortableImportName>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableImportName {
    pub name: String,
    pub alias: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableModuleReexport {
    pub name: String,
    pub source_path: String,
    pub source_file: String,
}

#[cfg(feature = "backend")]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableIrEnvelope {
    pub schema_version: u16,
    pub package: String,
    pub version: String,
    pub module: zirk_ir::Module,
    #[serde(default)]
    pub generic_source_files: Vec<PortableGenericSourceFile>,
    #[serde(default)]
    pub generic_templates: Vec<PortableGenericTemplate>,
    #[serde(default)]
    pub exports: Vec<PortableIrExport>,
    #[serde(default)]
    pub dependencies: Vec<PortableIrDependency>,
    /// The hash of the sources this module was compiled from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_fingerprint: Option<String>,
    /// Every dependency, direct and indirect, this module was compiled
    /// against. Absent from artifacts that predate the record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_against: Option<Vec<crate::build_record::BuiltAgainst>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableIrExport {
    pub api_symbol: String,
    pub ir_symbol: String,
    pub abi_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableIrDependency {
    pub package: String,
    pub version: String,
    pub api_fingerprint: String,
    pub exports: Vec<PortableIrExport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableGenericSourceFile {
    pub file_id: u32,
    pub path: String,
    pub length: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableGenericTemplate {
    pub module_path: Vec<String>,
    pub owner: Option<String>,
    pub name: String,
    pub constructor_index: Option<u32>,
    pub source_file: String,
    pub source_file_id: u32,
    pub declaration: PortableGenericDeclaration,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "declaration", rename_all = "snake_case")]
pub enum PortableGenericDeclaration {
    Function(zirk_ast::FnDecl),
    ClassMethod(zirk_ast::MethodDecl),
    Constructor(zirk_ast::ConstructDecl),
    ContractMethod(zirk_ast::MethodDecl),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableDecoratorOrigin {
    pub id: String,
    pub decorator_name: String,
    pub decorator_declaration: PortableSourceRange,
    pub application: PortableSourceRange,
    pub target_identity: String,
    pub target_kind: String,
    pub target_name: String,
    pub phase: String,
    pub operation: String,
    pub generated_range: PortableSourceRange,
    pub original_range: PortableSourceRange,
    pub expansion_round: u32,
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableProvenance {
    pub schema_version: u16,
    pub origins: Vec<PortableDecoratorOrigin>,
}

/// Versioned descriptor section carried by packages that export framework
/// declarations. It is optional when reading older `.zpkg` v1 artifacts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableFrameworkMetadata {
    pub schema_version: u16,
    pub package: String,
    pub records: Vec<PortableFrameworkRecord>,
    #[serde(default)]
    pub component_templates: Vec<PortableComponentTemplateMap>,
    #[serde(default)]
    pub persistence_mappings: Vec<PortablePersistenceMappingMap>,
    #[serde(default)]
    pub generators: Vec<PortableGeneratorIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableGeneratorIdentity {
    pub id: String,
    pub package: String,
    pub version: String,
    pub package_hash: String,
    pub inputs: Vec<String>,
    pub output_root: String,
}

/// Source mapping for a checked generated component view in a portable package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableComponentTemplateMap {
    pub component_reference: String,
    pub template: PortableSourceRange,
    pub generated_file: String,
    pub generated_line: u32,
    pub member: String,
}

/// Source mapping for a checked persistence row adapter in a portable package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortablePersistenceMappingMap {
    pub entity_reference: String,
    pub generated_file: String,
    pub generated_line: u32,
    pub field: String,
    pub source: PortableSourceRange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableFrameworkRecord {
    pub schema: String,
    pub record_type: String,
    pub target: PortableFrameworkReference,
    pub target_kind: String,
    pub target_name: String,
    pub decorator_name: String,
    pub target_source: PortableSourceRange,
    pub application: PortableSourceRange,
    pub descriptor: PortableFrameworkValue,
    pub target_metadata: PortableFrameworkValue,
}

/// Compiler-resolved route binding tied to one route and one typed parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortableRouteParameterBinding {
    pub route: PortableFrameworkReference,
    pub parameter: PortableFrameworkReference,
    pub position: u32,
    pub label: String,
    pub type_name: String,
    pub binding: zirk_decorators::RouteParameterBinding,
    pub key: Option<String>,
    pub validators: Vec<zirk_decorators::RouteValidator>,
    pub is_optional: bool,
    pub is_variadic: bool,
    pub has_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableFrameworkReference {
    pub package: String,
    pub module: String,
    pub declaration: String,
    pub source_anchor: String,
    pub visibility: String,
    pub contract_fingerprint: String,
    pub id: String,
}

/// Portable, heap-free values preserve the nominal type and field labels of
/// compiler-emitted descriptors without serializing interpreter heap IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum PortableFrameworkValue {
    Boolean(bool),
    Integer {
        width: String,
        value: String,
    },
    Float {
        width: String,
        value: String,
    },
    Decimal(String),
    String(String),
    Null,
    Sequence(Vec<PortableFrameworkValue>),
    Record(Vec<PortableFrameworkValue>),
    TypedRecord {
        type_name: String,
        #[serde(default)]
        field_types: Vec<(String, String)>,
        fields: Vec<(String, PortableFrameworkValue)>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableSourceMap {
    pub schema_version: u16,
    pub files: Vec<PortableSourceFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortableSourceFile {
    pub path: String,
    pub length: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedApiDeclaration {
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub module_path: Vec<String>,
    pub visibility: String,
    pub signature: String,
    pub type_parameters: Vec<TypedApiGenericParameter>,
    pub parameters: Vec<TypedApiParameter>,
    pub returns: Option<String>,
    pub throws: Vec<String>,
    pub capabilities: Vec<String>,
    pub mutability: Option<String>,
    pub is_static: bool,
    #[serde(default)]
    pub extends: Option<String>,
    #[serde(default)]
    pub implements: Vec<String>,
    pub members: Vec<TypedApiMember>,
    pub variants: Vec<TypedApiVariant>,
    pub documentation: Option<String>,
    pub source: PortableSourceRange,
    pub generated_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedApiGenericParameter {
    pub name: String,
    pub variance: String,
    pub constraints: Vec<String>,
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedApiParameter {
    pub name: String,
    pub ty: String,
    pub optional: bool,
    pub variadic: bool,
    pub has_default: bool,
    #[serde(default)]
    pub default_value: Option<String>,
    #[serde(default)]
    pub promoted_visibility: Option<String>,
    #[serde(default)]
    pub promoted_mutability: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedApiMember {
    pub kind: String,
    pub name: String,
    pub visibility: String,
    pub signature: String,
    pub parameters: Vec<TypedApiParameter>,
    pub returns: Option<String>,
    pub throws: Vec<String>,
    pub capabilities: Vec<String>,
    pub type_parameters: Vec<TypedApiGenericParameter>,
    pub mutability: Option<String>,
    pub is_static: bool,
    #[serde(default)]
    pub has_default: bool,
    #[serde(default)]
    pub default_value: Option<String>,
    #[serde(default)]
    pub is_abstract: bool,
    #[serde(default)]
    pub is_override: bool,
    #[serde(default)]
    pub is_final: bool,
    #[serde(default)]
    pub constructor_index: Option<u32>,
    pub source: PortableSourceRange,
    pub generated_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedApiVariant {
    pub name: String,
    pub fields: Vec<TypedApiParameter>,
}

pub fn encode(
    package: impl Into<String>,
    version: impl Into<String>,
    entries: BTreeMap<String, (String, Vec<u8>)>,
) -> Result<Vec<u8>, ProjectError> {
    if entries.is_empty() || entries.len() > MAX_ENTRIES {
        return Err(ProjectError("`.zpkg` has an invalid entry count".into()));
    }
    let mut total = 0usize;
    let mut index_entries = Vec::with_capacity(entries.len());
    for (path, (kind, bytes)) in &entries {
        validate_entry_path(path)?;
        validate_entry_kind(kind)?;
        if bytes.len() > MAX_ENTRY_BYTES {
            return Err(ProjectError(format!(
                "`.zpkg` entry `{path}` exceeds the {}-byte limit",
                MAX_ENTRY_BYTES
            )));
        }
        total = total
            .checked_add(bytes.len())
            .filter(|total| *total <= MAX_TOTAL_BYTES)
            .ok_or_else(|| ProjectError("`.zpkg` exceeds the total content limit".into()))?;
        index_entries.push(ArtifactEntry {
            path: path.clone(),
            kind: kind.clone(),
            length: bytes.len() as u64,
            sha256: format!("sha256:{:x}", Sha256::digest(bytes)),
        });
    }
    let index = ArtifactIndex {
        schema_version: FORMAT_VERSION,
        package: package.into(),
        version: version.into(),
        entries: index_entries,
    };
    validate_index(&index)?;
    let index_bytes = serde_json::to_vec(&index)
        .map_err(|error| ProjectError(format!("could not encode `.zpkg` index: {error}")))?;
    if index_bytes.len() > MAX_INDEX_BYTES {
        return Err(ProjectError("`.zpkg` index exceeds the size limit".into()));
    }
    let root = integrity_root(&index_bytes, &entries);
    let total_size = HEADER_BYTES
        .checked_add(index_bytes.len())
        .and_then(|size| size.checked_add(total))
        .ok_or_else(|| ProjectError("`.zpkg` size overflow".into()))?;
    let mut artifact = Vec::with_capacity(total_size);
    artifact.extend_from_slice(MAGIC);
    artifact.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    artifact.extend_from_slice(&0u16.to_le_bytes());
    artifact.extend_from_slice(&(index_bytes.len() as u64).to_le_bytes());
    artifact.extend_from_slice(&root);
    artifact.extend_from_slice(&index_bytes);
    for (_, bytes) in entries.values() {
        artifact.extend_from_slice(bytes);
    }
    Ok(artifact)
}

pub fn decode(bytes: &[u8]) -> Result<VerifiedArtifact, ProjectError> {
    zirk_package_core::decode(bytes).map_err(ProjectError)
}

pub fn read(path: &Path) -> Result<VerifiedArtifact, ProjectError> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        ProjectError(format!(
            "could not inspect package artifact `{}`: {error}",
            path.display()
        ))
    })?;
    let maximum = (MAX_TOTAL_BYTES + MAX_INDEX_BYTES + HEADER_BYTES) as u64;
    if metadata.len() > maximum {
        return Err(ProjectError("`.zpkg` exceeds the total size limit".into()));
    }
    let file = std::fs::File::open(path).map_err(|error| {
        ProjectError(format!(
            "could not open package artifact `{}`: {error}",
            path.display()
        ))
    })?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(maximum + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| ProjectError(format!("could not read `.zpkg`: {error}")))?;
    decode(&bytes)
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), ProjectError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(|error| {
        ProjectError(format!(
            "could not create package output directory: {error}"
        ))
    })?;
    let temporary = parent.join(format!(
        ".zpkg.tmp.{}.{}",
        std::process::id(),
        NEXT_TEMPORARY_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| ProjectError(format!("could not create temporary `.zpkg`: {error}")))?;
    let result = (|| {
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(|error| ProjectError(format!("could not write `.zpkg`: {error}")))?;
        std::fs::rename(&temporary, path)
            .map_err(|error| ProjectError(format!("could not atomically replace `.zpkg`: {error}")))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

pub fn build_portable_api(
    package: &str,
    version: &str,
    frontend: &crate::frontend::FrontendResult,
) -> Result<PortableApi, ProjectError> {
    let summary = crate::project::package_api_with_metadata(
        package,
        &frontend.program,
        &frontend.sources,
        &frontend.decorator_origins,
    );
    let documentation = summary
        .documentation
        .into_iter()
        .map(|item| (item.declaration, item.text))
        .collect::<BTreeMap<_, _>>();
    let mut declarations = Vec::new();
    collect_api_program(
        &frontend.program,
        &frontend.checked,
        &frontend.sources,
        &frontend.decorator_origins,
        &documentation,
        &[],
        &mut declarations,
    );
    let generated_framework_files = frontend
        .component_template_maps
        .iter()
        .map(|mapping| mapping.generated_file.as_str())
        .chain(
            frontend
                .persistence_mapping_maps
                .iter()
                .map(|mapping| mapping.generated_file.as_str()),
        )
        .collect::<std::collections::BTreeSet<_>>();
    for declaration in &mut declarations {
        let Some(relative) = declaration.source.file.strip_prefix(&format!("{package}/")) else {
            continue;
        };
        if !generated_framework_files.contains(relative) {
            continue;
        }
        let Some(module) = relative
            .strip_prefix("src/")
            .and_then(|path| path.strip_suffix(".zrk"))
        else {
            continue;
        };
        declaration.module_path = module.split('/').map(str::to_owned).collect();
    }
    let module_imports = frontend
        .program
        .imports
        .iter()
        .filter_map(|import| {
            let source_file = portable_range(&frontend.sources, import.span).file;
            let source_file = package_relative_api_path(&source_file, package).ok()?;
            let (source_kind, source_path) = match &import.source {
                zirk_ast::ImportSource::Local { path, .. } => ("local", path.clone()),
                zirk_ast::ImportSource::Package { path, .. } => ("package", path.clone()),
            };
            Some(PortableModuleImport {
                source_file,
                source_kind: source_kind.into(),
                source_path,
                names: {
                    let mut names = import
                        .names
                        .iter()
                        .map(|name| PortableImportName {
                            name: name.name.name.clone(),
                            alias: name.alias.as_ref().map(|alias| alias.name.clone()),
                        })
                        .collect::<Vec<_>>();
                    names.sort_by(|left, right| {
                        (&left.name, &left.alias).cmp(&(&right.name, &right.alias))
                    });
                    names
                },
            })
        })
        .collect::<Vec<_>>();
    let mut module_imports = module_imports;
    module_imports.sort_by(|left, right| {
        (
            &left.source_file,
            &left.source_kind,
            &left.source_path,
            &left.names,
        )
            .cmp(&(
                &right.source_file,
                &right.source_kind,
                &right.source_path,
                &right.names,
            ))
    });
    module_imports.dedup();
    let mut module_reexports = frontend
        .program
        .module_reexports
        .iter()
        .filter(|reexport| {
            let source_file = portable_range(&frontend.sources, reexport.span).file;
            source_file.starts_with("local/") || source_file.starts_with(&format!("{package}/"))
        })
        .map(|reexport| {
            let mut source_file = portable_range(&frontend.sources, reexport.span).file;
            source_file = package_relative_api_path(&source_file, package)?;
            Ok(PortableModuleReexport {
                name: reexport.name.name.clone(),
                source_path: reexport.source_path.clone(),
                source_file,
            })
        })
        .collect::<Result<Vec<_>, ProjectError>>()?;
    for generated_file in frontend
        .component_template_maps
        .iter()
        .map(|mapping| mapping.generated_file.as_str())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let Some(mapping) = frontend
            .component_template_maps
            .iter()
            .find(|mapping| mapping.generated_file == generated_file)
        else {
            continue;
        };
        let Some(record) = frontend
            .framework_metadata_graph
            .iter()
            .find(|record| record.target.id == mapping.component_reference)
        else {
            return Err(ProjectError(
                "component template module has no decorated declaration".into(),
            ));
        };
        let module_name = Path::new(generated_file)
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| ProjectError("component template module name is invalid".into()))?
            .to_owned();
        module_reexports.push(PortableModuleReexport {
            name: module_name.clone(),
            source_path: format!("./{module_name}"),
            source_file: package_relative_api_path(&record.target_source.file, package)?,
        });
    }
    for generated_file in frontend
        .persistence_mapping_maps
        .iter()
        .map(|mapping| mapping.generated_file.as_str())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let Some(mapping) = frontend
            .persistence_mapping_maps
            .iter()
            .find(|mapping| mapping.generated_file == generated_file)
        else {
            continue;
        };
        let Some(record) = frontend
            .framework_metadata_graph
            .iter()
            .find(|record| record.target.id == mapping.entity_reference)
        else {
            return Err(ProjectError(
                "persistence mapping module has no decorated declaration".into(),
            ));
        };
        let module_name = Path::new(generated_file)
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| ProjectError("persistence mapping module name is invalid".into()))?
            .to_owned();
        module_reexports.push(PortableModuleReexport {
            name: module_name.clone(),
            source_path: format!("./{module_name}"),
            source_file: package_relative_api_path(&record.target_source.file, package)?,
        });
    }
    module_reexports.sort_by(|left, right| {
        (&left.name, &left.source_file, &left.source_path).cmp(&(
            &right.name,
            &right.source_file,
            &right.source_path,
        ))
    });
    module_reexports.dedup();
    for declaration in &mut declarations {
        declaration.source = remap_api_range(declaration.source.clone(), package);
        for member in &mut declaration.members {
            member.source = remap_api_range(member.source.clone(), package);
        }
    }
    declarations
        .retain(|declaration| package_relative_api_path(&declaration.source.file, package).is_ok());
    declarations.retain(|declaration| {
        if !declaration.module_path.is_empty() {
            return true;
        }
        let relative = package_relative_api_path(&declaration.source.file, package).ok();
        !module_reexports.iter().any(|reexport| {
            relative
                .as_deref()
                .is_some_and(|relative| reexport_target_file(reexport).as_deref() == Some(relative))
        })
    });
    declarations.sort_by(|left, right| {
        (
            &left.kind,
            &left.name,
            &left.module_path,
            &left.source.file,
            left.source.start,
            left.source.end,
        )
            .cmp(&(
                &right.kind,
                &right.name,
                &right.module_path,
                &right.source.file,
                right.source.start,
                right.source.end,
            ))
    });
    declarations.dedup_by(|left, right| {
        left.kind == right.kind
            && left.name == right.name
            && left.module_path == right.module_path
            && left.source == right.source
    });
    for declaration in &mut declarations {
        declaration.members.sort_by(|left, right| {
            (
                &left.kind,
                &left.name,
                left.constructor_index.unwrap_or(u32::MAX),
                &left.signature,
            )
                .cmp(&(
                    &right.kind,
                    &right.name,
                    right.constructor_index.unwrap_or(u32::MAX),
                    &right.signature,
                ))
        });
        declaration
            .variants
            .sort_by(|left, right| left.name.cmp(&right.name));
        declaration.generated_by.sort();
        declaration.generated_by.dedup();
    }
    let fingerprint = typed_api_fingerprint(&module_reexports, &declarations)?;
    Ok(PortableApi {
        schema_version: 1,
        package: package.to_owned(),
        version: version.to_owned(),
        fingerprint,
        module_imports,
        module_reexports,
        declarations,
    })
}

fn package_relative_api_path(path: &str, package: &str) -> Result<String, ProjectError> {
    let relative = path
        .strip_prefix(&format!("{package}/"))
        .or_else(|| path.strip_prefix("local/"))
        .ok_or_else(|| {
            ProjectError(format!(
                "API source path `{path}` is outside package `{package}`"
            ))
        })?;
    validate_entry_path(relative)?;
    if !relative.ends_with(".zrk") {
        return Err(ProjectError(format!(
            "API source path `{relative}` is not a `.zrk` module"
        )));
    }
    Ok(relative.to_owned())
}

fn typed_api_fingerprint(
    module_reexports: &[PortableModuleReexport],
    declarations: &[TypedApiDeclaration],
) -> Result<String, ProjectError> {
    let mut hasher = Sha256::new();
    hasher.update(b"zirk-typed-public-api-v1\0");
    let reexports = serde_json::to_vec(module_reexports)
        .map_err(|error| ProjectError(format!("could not encode typed API: {error}")))?;
    hasher.update((reexports.len() as u64).to_be_bytes());
    hasher.update(reexports);
    for declaration in declarations {
        let mut value = serde_json::to_value(declaration)
            .map_err(|error| ProjectError(format!("could not encode typed API: {error}")))?;
        if let serde_json::Value::Object(fields) = &mut value {
            fields.remove("documentation");
            fields.remove("source");
            fields.remove("generated_by");
        }
        let bytes = serde_json::to_vec(&value)
            .map_err(|error| ProjectError(format!("could not encode typed API: {error}")))?;
        hasher.update((bytes.len() as u64).to_be_bytes());
        hasher.update(bytes);
    }
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

#[doc(hidden)]
pub fn refresh_typed_api_fingerprint(api: &mut PortableApi) -> Result<(), ProjectError> {
    api.fingerprint = typed_api_fingerprint(&api.module_reexports, &api.declarations)?;
    Ok(())
}

#[cfg(feature = "backend")]
fn portable_function_abi_fingerprint(function: &zirk_ir::Function) -> Result<String, ProjectError> {
    let parameters = function
        .params
        .iter()
        .map(|slot| {
            function.slot(*slot).map(|slot| slot.ty).ok_or_else(|| {
                ProjectError(format!(
                    "portable IR function `{}` has an invalid parameter slot",
                    function.name
                ))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let bytes = serde_json::to_vec(&(parameters, function.return_type))
        .map_err(|error| ProjectError(format!("could not encode portable ABI: {error}")))?;
    let mut hasher = Sha256::new();
    hasher.update(b"zirk-portable-function-abi-v1\0");
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

#[cfg(feature = "backend")]
pub(crate) fn build_portable_ir_exports(
    api: &PortableApi,
    module: &zirk_ir::Module,
) -> Result<Vec<PortableIrExport>, ProjectError> {
    let available = module
        .functions
        .iter()
        .map(|function| function.name.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let mut symbols = BTreeMap::<String, String>::new();
    let mut add = |api_symbol: String, package_symbol: String| -> Result<(), ProjectError> {
        let ir_symbol = portable_ir_function_name(&api.package, &package_symbol);
        if !available.contains(ir_symbol.as_str()) {
            return Ok(());
        }
        if let Some(previous) = symbols.insert(api_symbol.clone(), ir_symbol.clone())
            && previous != ir_symbol
        {
            return Err(ProjectError(format!(
                "public API symbol `{api_symbol}` maps to multiple portable IR functions"
            )));
        }
        Ok(())
    };
    for declaration in &api.declarations {
        match declaration.kind.as_str() {
            "function" if declaration.type_parameters.is_empty() => {
                add(declaration.name.clone(), declaration.name.clone())?;
            }
            "class" | "abstract class" => {
                for member in &declaration.members {
                    if member.visibility != "public" || member.is_abstract {
                        continue;
                    }
                    if member.kind == "method" && member.type_parameters.is_empty() {
                        let symbol = if member.is_static {
                            format!("{}$static${}", declaration.name, member.name)
                        } else {
                            format!("{}${}", declaration.name, member.name)
                        };
                        add(symbol.clone(), symbol)?;
                    }
                }
                let mut constructors = declaration
                    .members
                    .iter()
                    .filter(|member| member.kind == "constructor" && member.visibility == "public")
                    .collect::<Vec<_>>();
                constructors.sort_by_key(|member| member.constructor_index);
                for (client_index, member) in constructors.into_iter().enumerate() {
                    if let Some(package_index) = member.constructor_index {
                        add(
                            format!("{}$construct${client_index}", declaration.name),
                            format!("{}$construct${package_index}", declaration.name),
                        )?;
                    }
                }
            }
            _ => {}
        }
    }
    symbols
        .into_iter()
        .map(|(api_symbol, ir_symbol)| {
            let function = module
                .functions
                .iter()
                .find(|function| function.name == ir_symbol)
                .ok_or_else(|| {
                    ProjectError(format!(
                        "portable IR export `{api_symbol}` refers to missing function `{ir_symbol}`"
                    ))
                })?;
            Ok(PortableIrExport {
                api_symbol,
                ir_symbol,
                abi_fingerprint: portable_function_abi_fingerprint(function)?,
            })
        })
        .collect()
}

#[cfg(feature = "backend")]
pub(crate) fn validate_portable_ir_exports(
    module: &zirk_ir::Module,
    exports: &[PortableIrExport],
) -> Result<(), ProjectError> {
    if exports
        .windows(2)
        .any(|pair| pair[0].api_symbol >= pair[1].api_symbol)
    {
        return Err(ProjectError(
            "portable IR export records are not uniquely sorted".into(),
        ));
    }
    let mut ir_symbols = std::collections::BTreeSet::new();
    for export in exports {
        if export.api_symbol.is_empty()
            || export.ir_symbol.is_empty()
            || !is_sha256(&export.abi_fingerprint)
            || !ir_symbols.insert(export.ir_symbol.as_str())
        {
            return Err(ProjectError(
                "portable IR export records contain invalid or duplicate symbols".into(),
            ));
        }
        let function = module
            .functions
            .iter()
            .find(|function| function.name == export.ir_symbol)
            .ok_or_else(|| {
                ProjectError(format!(
                    "portable IR export `{}` refers to missing function `{}`",
                    export.api_symbol, export.ir_symbol
                ))
            })?;
        if portable_function_abi_fingerprint(function)? != export.abi_fingerprint {
            return Err(ProjectError(format!(
                "portable IR export `{}` has a mismatched ABI fingerprint",
                export.api_symbol
            )));
        }
    }
    Ok(())
}

#[cfg_attr(not(feature = "backend"), allow(dead_code))]
pub(crate) fn validate_portable_ir_dependencies(
    package: &str,
    dependencies: &[PortableIrDependency],
) -> Result<(), ProjectError> {
    if dependencies
        .windows(2)
        .any(|pair| pair[0].package >= pair[1].package)
    {
        return Err(ProjectError(
            "portable IR dependencies are not uniquely sorted".into(),
        ));
    }
    for dependency in dependencies {
        if dependency.package.is_empty()
            || dependency.package == package
            || semver::Version::parse(&dependency.version).is_err()
            || !is_sha256(&dependency.api_fingerprint)
        {
            return Err(ProjectError(format!(
                "portable IR dependency `{}` has an invalid package identity",
                dependency.package
            )));
        }
        if dependency
            .exports
            .windows(2)
            .any(|pair| pair[0].api_symbol >= pair[1].api_symbol)
            || dependency.exports.iter().any(|export| {
                export.api_symbol.is_empty()
                    || export.ir_symbol.is_empty()
                    || !is_sha256(&export.abi_fingerprint)
            })
        {
            return Err(ProjectError(format!(
                "portable IR dependency `{}` has invalid API/ABI export records",
                dependency.package
            )));
        }
    }
    Ok(())
}

fn portable_framework_value(
    value: &zirk_decorators::CompileTimeInput,
) -> Result<PortableFrameworkValue, ProjectError> {
    use zirk_decorators::{CompileTimeInput, Value};

    match value {
        CompileTimeInput::String(value) => Ok(PortableFrameworkValue::String(value.clone())),
        CompileTimeInput::Sequence(values) => values
            .iter()
            .map(portable_framework_value)
            .collect::<Result<Vec<_>, _>>()
            .map(PortableFrameworkValue::Sequence),
        CompileTimeInput::Record(values) => values
            .iter()
            .map(portable_framework_value)
            .collect::<Result<Vec<_>, _>>()
            .map(PortableFrameworkValue::Record),
        CompileTimeInput::TypedRecord {
            type_name,
            field_types,
            fields,
            ..
        } => fields
            .iter()
            .map(|(name, value)| Ok((name.clone(), portable_framework_value(value)?)))
            .collect::<Result<Vec<_>, ProjectError>>()
            .map(|fields| PortableFrameworkValue::TypedRecord {
                type_name: type_name.clone(),
                field_types: field_types.clone(),
                fields,
            }),
        CompileTimeInput::Value(Value::Boolean(value)) => {
            Ok(PortableFrameworkValue::Boolean(*value))
        }
        CompileTimeInput::Value(value @ Value::Int(_)) => {
            let (width, number) = value
                .as_signed_integer()
                .map(|(width, number)| (format!("{width:?}"), number.to_string()))
                .or_else(|| {
                    value
                        .as_unsigned_integer()
                        .map(|(width, number)| (format!("{width:?}"), number.to_string()))
                })
                .ok_or_else(|| ProjectError("invalid framework metadata integer".into()))?;
            Ok(PortableFrameworkValue::Integer {
                width,
                value: number,
            })
        }
        CompileTimeInput::Value(Value::Float { width, text }) => {
            Ok(PortableFrameworkValue::Float {
                width: format!("{width:?}"),
                value: text.clone(),
            })
        }
        CompileTimeInput::Value(Value::Decimal(value)) => {
            Ok(PortableFrameworkValue::Decimal(value.clone()))
        }
        CompileTimeInput::Value(Value::Nullable(None)) => Ok(PortableFrameworkValue::Null),
        CompileTimeInput::Value(Value::Nullable(Some(value))) => {
            portable_framework_value(&CompileTimeInput::Value((**value).clone()))
        }
        CompileTimeInput::Value(Value::Void | Value::Never | Value::Heap(_) | Value::Undefined) => {
            Err(ProjectError(
                "framework metadata contains a non-portable interpreter value".into(),
            ))
        }
    }
}

fn portable_framework_source_range(
    sources: &zirk_diagnostics::SourceMap,
    span: zirk_diagnostics::Span,
    root: &Path,
    package: &str,
) -> Result<PortableSourceRange, ProjectError> {
    let source = sources.file(span.file);
    let Some(identity) = source.identity() else {
        return Err(ProjectError(
            "framework metadata source has no package identity".into(),
        ));
    };
    let path = Path::new(source.name()).canonicalize().map_err(|error| {
        ProjectError(format!(
            "could not resolve framework metadata source `{}`: {error}",
            source.name()
        ))
    })?;
    let source_root = if identity.package == "local" {
        root.to_path_buf()
    } else {
        Path::new(&identity.package_root)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(&identity.package_root))
    };
    let source_root = source_root.canonicalize().unwrap_or(source_root);
    let relative = path.strip_prefix(&source_root).map_err(|_| {
        ProjectError(format!(
            "framework metadata source `{}` is outside its declared package root",
            source.name()
        ))
    })?;
    let relative = normalize_relative_path(relative)?
        .to_string_lossy()
        .replace('\\', "/");
    let (start_line, start_column) = source.line_column(span.start);
    Ok(PortableSourceRange {
        file: format!(
            "{}/{relative}",
            if identity.package == "local" {
                package
            } else {
                &identity.package
            }
        ),
        start: span.start,
        end: span.end,
        start_line,
        start_column,
    })
}

fn portable_reference_id(reference: &PortableFrameworkReference) -> String {
    let mut digest = Sha256::new();
    digest.update(b"zirk-framework-declaration-reference-v1\0");
    for value in [
        &reference.package,
        &reference.module,
        &reference.declaration,
        &reference.source_anchor,
        &reference.visibility,
        &reference.contract_fingerprint,
    ] {
        digest.update((value.len() as u64).to_be_bytes());
        digest.update(value.as_bytes());
    }
    format!("sha256:{:x}", digest.finalize())
}

fn build_framework_records(
    sources: &zirk_diagnostics::SourceMap,
    emissions: &[zirk_decorators::TargetMetadataEmission],
    project_root: &Path,
    package: &str,
    include_reachable_packages: bool,
) -> Result<Vec<PortableFrameworkRecord>, ProjectError> {
    let root = project_root.canonicalize().map_err(|error| {
        ProjectError(format!(
            "could not resolve package root `{}`: {error}",
            project_root.display()
        ))
    })?;
    let mut records = Vec::new();
    for emission in emissions {
        let reference_package = emission.target_reference.package();
        if !include_reachable_packages
            && reference_package != "local"
            && reference_package != package
        {
            continue;
        }
        let portable_package = if reference_package == "local" {
            package
        } else {
            reference_package
        };
        let source_anchor = if reference_package == "local" {
            emission
                .target_reference
                .source_anchor()
                .strip_prefix("local:")
                .map(|local_anchor| format!("{package}:{local_anchor}"))
                .ok_or_else(|| {
                    ProjectError(
                        "framework metadata reference has an invalid local source anchor".into(),
                    )
                })?
        } else {
            emission.target_reference.source_anchor().to_owned()
        };
        let mut target = PortableFrameworkReference {
            package: portable_package.to_owned(),
            module: emission.target_reference.module().to_owned(),
            declaration: emission.target_reference.declaration().to_owned(),
            source_anchor,
            visibility: emission.target_reference.visibility().to_owned(),
            contract_fingerprint: emission.target_reference.contract_fingerprint().to_owned(),
            id: String::new(),
        };
        target.id = portable_reference_id(&target);
        records.push(PortableFrameworkRecord {
            schema: emission.schema.clone(),
            record_type: emission.record_type.clone(),
            target,
            target_kind: format!("{:?}", emission.target_kind).to_ascii_lowercase(),
            target_name: emission.target_name.clone(),
            decorator_name: emission.decorator_name.clone(),
            target_source: portable_framework_source_range(
                sources,
                emission.target_span,
                &root,
                package,
            )?,
            application: portable_framework_source_range(
                sources,
                emission.application_span,
                &root,
                package,
            )?,
            descriptor: portable_framework_value(&emission.value)?,
            target_metadata: portable_framework_value(&emission.target_metadata)?,
        });
    }
    records.sort_by(|left, right| {
        (
            &left.target.module,
            left.target_source.start,
            &left.target.id,
            &left.schema,
            left.application.start,
        )
            .cmp(&(
                &right.target.module,
                right.target_source.start,
                &right.target.id,
                &right.schema,
                right.application.start,
            ))
    });
    Ok(records)
}

#[cfg(feature = "backend")]
pub(crate) fn build_portable_framework_records(
    sources: &zirk_diagnostics::SourceMap,
    emissions: &[zirk_decorators::TargetMetadataEmission],
    project_root: &Path,
    package: &str,
) -> Result<Vec<PortableFrameworkRecord>, ProjectError> {
    build_framework_records(sources, emissions, project_root, package, false)
}

pub(crate) fn build_reachable_framework_records(
    sources: &zirk_diagnostics::SourceMap,
    emissions: &[zirk_decorators::TargetMetadataEmission],
    project_root: &Path,
    package: &str,
) -> Result<Vec<PortableFrameworkRecord>, ProjectError> {
    build_framework_records(sources, emissions, project_root, package, true)
}

#[cfg(feature = "backend")]
fn build_portable_framework_metadata(
    frontend: &crate::frontend::FrontendResult,
    project_root: &Path,
    package: &str,
) -> Result<PortableFrameworkMetadata, ProjectError> {
    // Only declared generators are pinned by the lock; a package without them
    // can be created before `zirk install` has written one.
    let generators = if let Some(project) = frontend
        .project
        .as_ref()
        .filter(|project| !project.manifest.generators.is_empty())
    {
        let lock = crate::project::read_lockfile(&project_root.join("zirk.lock"))?;
        crate::project::validate_generators(&project.manifest, &lock, project_root)?
            .into_values()
            .map(|generator| PortableGeneratorIdentity {
                id: generator.declaration.id,
                package: generator.locked_package.name,
                version: generator.locked_package.version,
                package_hash: generator.locked_package.hash,
                inputs: generator
                    .declaration
                    .inputs
                    .iter()
                    .map(|path| path.to_string_lossy().replace('\\', "/"))
                    .collect(),
                output_root: generator
                    .declaration
                    .output_root
                    .to_string_lossy()
                    .replace('\\', "/"),
            })
            .collect()
    } else {
        Vec::new()
    };
    let metadata = PortableFrameworkMetadata {
        schema_version: 2,
        package: package.to_owned(),
        records: build_portable_framework_records(
            &frontend.sources,
            &frontend.framework_metadata,
            project_root,
            package,
        )?,
        component_templates: {
            let mut maps = frontend.component_template_maps.clone();
            maps.sort_by(|left, right| {
                (
                    &left.template.file,
                    left.template.start,
                    &left.component_reference,
                    &left.member,
                )
                    .cmp(&(
                        &right.template.file,
                        right.template.start,
                        &right.component_reference,
                        &right.member,
                    ))
            });
            maps
        },
        persistence_mappings: {
            let mut maps = frontend.persistence_mapping_maps.clone();
            maps.sort_by(|left, right| {
                (
                    &left.generated_file,
                    left.generated_line,
                    &left.entity_reference,
                    &left.field,
                )
                    .cmp(&(
                        &right.generated_file,
                        right.generated_line,
                        &right.entity_reference,
                        &right.field,
                    ))
            });
            maps
        },
        generators,
    };
    validate_portable_framework_metadata(&metadata, package, None)?;
    Ok(metadata)
}

/// What a consumer of the artifact has to know about a dependency named by a
/// path on this machine: only the package's own files travel with it.
fn path_dependency_warning(
    package: &str,
    dependency: &crate::project::Dependency,
) -> Option<String> {
    use crate::project::DependencySource;
    let (DependencySource::Local(path) | DependencySource::Vendored(path)) = &dependency.source
    else {
        return None;
    };
    let name = &dependency.name;
    let locator = crate::project::dependency_locator(&dependency.source);
    Some(
        if path
            .extension()
            .is_some_and(|extension| extension == "zpkg")
        {
            format!(
                "`{package}` names `{name}` as `{locator}`, which is not part of the artifact: a consumer has to declare `{name}` in its own manifest with that same `from`"
            )
        } else {
            format!(
                "`{package}` names `{name}` as `{locator}`, a directory that a consumer of the artifact cannot resolve: name a `.zpkg` of `{name}`, or publish it and declare it from a registry or a Git repository"
            )
        },
    )
}

#[cfg(feature = "backend")]
pub fn create_from_project(root: &Path, output: &Path) -> Result<VerifiedArtifact, ProjectError> {
    let manifest_path = crate::project::discover(root).ok_or_else(|| {
        ProjectError("package creation requires a `.zkinit` project manifest".into())
    })?;
    let project_root = manifest_path.parent().unwrap_or(Path::new("."));
    let manifest = crate::project::read_manifest(&manifest_path)?;
    if manifest.kind != crate::project::ProjectKind::Package {
        return Err(ProjectError(
            "`zirk package create` requires `type: package`".into(),
        ));
    }

    let mut sink = zirk_diagnostics::DiagnosticSink::default();
    let frontend = crate::frontend::run_frontend(project_root, &mut sink).ok_or_else(|| {
        ProjectError(format!(
            "package frontend validation failed:\n{}",
            crate::frontend::render(&sink, false, zirk_diagnostics::Color::Never)
        ))
    })?;
    let mut module = zirk_ir::lower(&frontend.program, &frontend.checked);
    let portable_packages = crate::driver::load_portable_package_links(&frontend.module_roots)
        .map_err(|error| ProjectError(format!("could not load a package dependency: {error}")))?;
    let mut portable_dependencies = Vec::new();
    let mut dependency_links = Vec::new();
    for dependency in manifest.dependencies.values() {
        let Some(package) = portable_packages
            .iter()
            .find(|package| package.package == dependency.name)
        else {
            continue;
        };
        if !crate::project::lock_version_satisfies(&dependency.constraint, &package.version)? {
            return Err(ProjectError(format!(
                "portable dependency `{}` version `{}` does not satisfy `{}`",
                dependency.name, package.version, dependency.constraint
            )));
        }
        portable_dependencies.push(PortableIrDependency {
            package: package.package.clone(),
            version: package.version.clone(),
            api_fingerprint: package.api_fingerprint.clone(),
            exports: package.export_records.clone(),
        });
        dependency_links.push(package);
    }
    portable_dependencies.sort_by(|left, right| left.package.cmp(&right.package));
    crate::driver::wire_portable_package_imports(&mut module, &dependency_links).map_err(
        |error| {
            ProjectError(format!(
                "could not link portable package dependencies: {error}"
            ))
        },
    )?;
    canonicalize_portable_module(&mut module);
    namespace_portable_module(&mut module, &manifest.name)?;
    let (generic_source_files, generic_templates) =
        build_generic_templates(&frontend, project_root)?;
    zirk_ir::verify(&module).map_err(|errors| {
        ProjectError(format!(
            "package portable IR failed verification: {}",
            errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        ))
    })?;

    let api = build_portable_api(&manifest.name, &manifest.version, &frontend)?;
    let exports = build_portable_ir_exports(&api, &module)?;
    // A generator that only runs at build time is not part of the module.
    let build_only = |name: &str| {
        manifest
            .generators
            .values()
            .any(|generator| generator.package == name)
            && !portable_dependencies
                .iter()
                .any(|dependency| dependency.package == name)
    };
    let mut built_against = frontend
        .module_roots
        .contents
        .iter()
        .filter(|(name, _)| !build_only(name))
        .map(|(name, resolved)| crate::build_record::BuiltAgainst {
            package: name.clone(),
            version: resolved.version.clone(),
            content: resolved.content.clone(),
        })
        .collect::<Vec<_>>();
    built_against.sort_by(|left, right| left.package.cmp(&right.package));
    let ir = PortableIrEnvelope {
        schema_version: zirk_package_core::PORTABLE_IR_SCHEMA_VERSION,
        package: manifest.name.clone(),
        version: manifest.version.clone(),
        module,
        generic_source_files,
        generic_templates,
        exports,
        dependencies: portable_dependencies,
        source_fingerprint: Some(crate::build_record::source_fingerprint(
            project_root,
            &manifest,
        )?),
        built_against: Some(built_against),
    };
    let origins = frontend
        .decorator_origins
        .iter()
        .map(|origin| PortableDecoratorOrigin {
            id: origin.id.clone(),
            decorator_name: origin.decorator_name.clone(),
            decorator_declaration: remap_local_range(
                origin.decorator_declaration.clone(),
                &frontend.sources,
                &manifest.name,
            ),
            application: remap_local_range(
                origin.application.clone(),
                &frontend.sources,
                &manifest.name,
            ),
            target_identity: origin.target_identity.clone(),
            target_kind: origin.target_kind.clone(),
            target_name: origin.target_name.clone(),
            phase: origin.phase.clone(),
            operation: origin.operation.clone(),
            generated_range: remap_local_range(
                origin.generated_range.clone(),
                &frontend.sources,
                &manifest.name,
            ),
            original_range: remap_local_range(
                origin.original_range.clone(),
                &frontend.sources,
                &manifest.name,
            ),
            expansion_round: origin.expansion_round,
            parent: origin.parent.clone(),
        })
        .collect::<Vec<_>>();
    validate_provenance(&origins)?;
    let framework_metadata =
        build_portable_framework_metadata(&frontend, project_root, &manifest.name)?;

    let mut artifact_manifest = manifest.clone();
    let runtime_dependencies = ir
        .dependencies
        .iter()
        .map(|dependency| dependency.package.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    for generator in manifest.generators.values() {
        if !runtime_dependencies.contains(generator.package.as_str()) {
            artifact_manifest.dependencies.remove(&generator.package);
        }
    }
    artifact_manifest.generators.clear();
    for warning in artifact_manifest
        .dependencies
        .values()
        .filter_map(|dependency| path_dependency_warning(&manifest.name, dependency))
    {
        eprintln!(
            "warning: {}",
            zirk_runtime_core::display::escape_display(&warning)
        );
    }
    let manifest_bytes = crate::project::format_manifest(&artifact_manifest).into_bytes();
    let api_bytes = serde_json::to_vec(&api)
        .map_err(|error| ProjectError(format!("could not encode public API: {error}")))?;
    let ir_bytes = serde_json::to_vec(&ir)
        .map_err(|error| ProjectError(format!("could not encode portable IR: {error}")))?;
    let provenance = PortableProvenance {
        schema_version: 1,
        origins,
    };
    let provenance_bytes = serde_json::to_vec(&provenance)
        .map_err(|error| ProjectError(format!("could not encode provenance: {error}")))?;
    let framework_metadata_bytes = serde_json::to_vec(&framework_metadata)
        .map_err(|error| ProjectError(format!("could not encode framework metadata: {error}")))?;

    let root = project_root.canonicalize().map_err(|error| {
        ProjectError(format!(
            "could not resolve package root `{}`: {error}",
            project_root.display()
        ))
    })?;
    let mut entries = BTreeMap::new();
    entries.insert(
        "manifest.zkinit".into(),
        ("manifest".into(), manifest_bytes),
    );
    entries.insert("portable.ir.json".into(), ("portable-ir".into(), ir_bytes));
    entries.insert(
        "provenance.json".into(),
        ("provenance".into(), provenance_bytes),
    );
    entries.insert("public.api.json".into(), ("public-api".into(), api_bytes));
    entries.insert(
        "framework-metadata.json".into(),
        ("framework-metadata".into(), framework_metadata_bytes),
    );

    let mut source_files = Vec::new();
    for (file_id, source) in frontend.sources.files() {
        let Some(identity) = source.identity() else {
            continue;
        };
        if identity.package != "local" {
            continue;
        }
        let source_path = Path::new(source.name()).canonicalize().map_err(|error| {
            ProjectError(format!(
                "could not resolve package source `{}`: {error}",
                source.name()
            ))
        })?;
        let relative = source_path.strip_prefix(&root).map_err(|_| {
            ProjectError(format!(
                "package source `{}` is outside its declared root",
                source.name()
            ))
        })?;
        let relative = normalize_relative_path(relative)?;
        if relative
            .extension()
            .is_none_or(|extension| extension != "zrk")
        {
            return Err(ProjectError(format!(
                "package source `{}` is not a `.zrk` file",
                relative.display()
            )));
        }
        let package_path = relative.to_string_lossy().replace('\\', "/");
        let contents = source.text().as_bytes();
        validate_entry_path(&package_path)?;
        source_files.push(PortableSourceFile {
            path: package_path.clone(),
            length: contents.len() as u64,
            sha256: format!("sha256:{:x}", Sha256::digest(contents)),
        });
        let _ = file_id;
    }
    for generated_path in frontend
        .component_template_maps
        .iter()
        .map(|mapping| mapping.generated_file.as_str())
        .chain(
            frontend
                .persistence_mapping_maps
                .iter()
                .map(|mapping| mapping.generated_file.as_str()),
        )
        .collect::<std::collections::BTreeSet<_>>()
    {
        let module_path = Path::new(generated_path)
            .with_extension("")
            .to_string_lossy()
            .replace(['/', '\\'], ".");
        let Some((_, generated_source)) = frontend.sources.files().find(|(_, source)| {
            source.identity().is_some_and(|identity| {
                identity.package == manifest.name && identity.canonical_module_path == module_path
            })
        }) else {
            return Err(ProjectError(format!(
                "framework generator provenance for `{generated_path}` (module `{module_path}`) has no generated source"
            )));
        };
        source_files.push(PortableSourceFile {
            path: generated_path.to_owned(),
            length: generated_source.text().len() as u64,
            sha256: format!(
                "sha256:{:x}",
                Sha256::digest(generated_source.text().as_bytes())
            ),
        });
    }
    if source_files.is_empty() {
        return Err(ProjectError(
            "package has no owned `.zrk` source files".into(),
        ));
    }
    source_files.sort_by(|left, right| left.path.cmp(&right.path));
    let source_map = PortableSourceMap {
        schema_version: 1,
        files: source_files,
    };
    let source_map_bytes = serde_json::to_vec(&source_map)
        .map_err(|error| ProjectError(format!("could not encode source map: {error}")))?;
    entries.insert(
        "source-map.json".into(),
        ("source-map".into(), source_map_bytes),
    );

    collect_package_documentation(&root, &mut entries)?;
    let bytes = encode(manifest.name.clone(), manifest.version.clone(), entries)?;
    write_atomic(output, &bytes)?;
    let artifact = decode(&bytes)?;
    verify_payload(&artifact)?;
    Ok(artifact)
}

#[cfg(feature = "backend")]
fn build_generic_templates(
    frontend: &crate::frontend::FrontendResult,
    project_root: &Path,
) -> Result<(Vec<PortableGenericSourceFile>, Vec<PortableGenericTemplate>), ProjectError> {
    let root = project_root.canonicalize().map_err(|error| {
        ProjectError(format!(
            "could not resolve package root `{}` for generic templates: {error}",
            project_root.display()
        ))
    })?;
    let mut source_paths = BTreeMap::<u32, (String, u64)>::new();
    for (file_id, source) in frontend.sources.files() {
        let Some(identity) = source.identity() else {
            continue;
        };
        if identity.package != "local" {
            continue;
        }
        let path = Path::new(source.name()).canonicalize().map_err(|error| {
            ProjectError(format!(
                "could not resolve package source `{}` for generic templates: {error}",
                source.name()
            ))
        })?;
        let relative = path.strip_prefix(&root).map_err(|_| {
            ProjectError(format!(
                "package source `{}` is outside its declared root",
                source.name()
            ))
        })?;
        let relative = normalize_relative_path(relative)?;
        if relative
            .extension()
            .is_none_or(|extension| extension != "zrk")
        {
            continue;
        }
        source_paths.insert(
            file_id.0,
            (
                relative.to_string_lossy().replace('\\', "/"),
                source.text().len() as u64,
            ),
        );
    }

    let mut templates = Vec::new();
    collect_generic_templates_program(&frontend.program, &[], &source_paths, &mut templates);
    let mut reexport_targets = std::collections::BTreeSet::new();
    for reexport in &frontend.program.module_reexports {
        let Some((source_file, _)) = source_paths.get(&reexport.span.file.0) else {
            continue;
        };
        if let Some(target) = reexport_target_file(&PortableModuleReexport {
            name: reexport.name.name.clone(),
            source_path: reexport.source_path.clone(),
            source_file: source_file.clone(),
        }) {
            reexport_targets.insert(target);
        }
    }
    templates.retain(|template| {
        !template.module_path.is_empty() || !reexport_targets.contains(&template.source_file)
    });
    templates.sort_by(|left, right| {
        (
            &left.module_path,
            &left.owner,
            &left.name,
            &left.source_file,
            left.source_file_id,
            left.constructor_index,
        )
            .cmp(&(
                &right.module_path,
                &right.owner,
                &right.name,
                &right.source_file,
                right.source_file_id,
                right.constructor_index,
            ))
    });
    templates.dedup_by(|left, right| {
        left.module_path == right.module_path
            && left.owner == right.owner
            && left.name == right.name
            && left.source_file == right.source_file
            && left.constructor_index == right.constructor_index
    });

    let used_source_paths = templates
        .iter()
        .map(|template| template.source_file.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let mut ordered_sources = source_paths
        .values()
        .filter(|(path, _)| used_source_paths.contains(path.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    ordered_sources.sort_by(|left, right| left.0.cmp(&right.0));
    ordered_sources.dedup_by(|left, right| left.0 == right.0);
    let canonical_ids = ordered_sources
        .iter()
        .enumerate()
        .map(|(index, (path, _))| (path.clone(), index as u32))
        .collect::<BTreeMap<_, _>>();
    let original_to_canonical = source_paths
        .iter()
        .filter(|(_, (path, _))| used_source_paths.contains(path.as_str()))
        .map(|(original, (path, _))| (*original, canonical_ids[path]))
        .collect::<BTreeMap<_, _>>();
    for template in &mut templates {
        let canonical_id = *original_to_canonical
            .get(&template.source_file_id)
            .ok_or_else(|| {
                ProjectError(format!(
                    "generic template `{}` refers to an unmapped source file",
                    template.name
                ))
            })?;
        remap_generic_template_file_ids(&mut template.declaration, &original_to_canonical)?;
        template.source_file_id = canonical_id;
    }
    templates.sort_by(|left, right| {
        (
            &left.module_path,
            &left.owner,
            &left.name,
            &left.source_file,
            left.source_file_id,
            left.constructor_index,
        )
            .cmp(&(
                &right.module_path,
                &right.owner,
                &right.name,
                &right.source_file,
                right.source_file_id,
                right.constructor_index,
            ))
    });
    templates.dedup_by(|left, right| {
        left.module_path == right.module_path
            && left.owner == right.owner
            && left.name == right.name
            && left.source_file == right.source_file
            && left.source_file_id == right.source_file_id
            && left.constructor_index == right.constructor_index
    });
    let source_files = ordered_sources
        .into_iter()
        .enumerate()
        .map(|(file_id, (path, length))| PortableGenericSourceFile {
            file_id: file_id as u32,
            path,
            length,
        })
        .collect();
    Ok((source_files, templates))
}

#[cfg(feature = "backend")]
fn collect_generic_templates_program(
    program: &zirk_ast::Program,
    module_path: &[String],
    source_paths: &BTreeMap<u32, (String, u64)>,
    output: &mut Vec<PortableGenericTemplate>,
) {
    for function in program
        .functions
        .iter()
        .filter(|function| function.shared && !function.type_params.is_empty())
    {
        let Some((source_file, _)) = source_paths.get(&function.span.file.0) else {
            continue;
        };
        output.push(PortableGenericTemplate {
            module_path: module_path.to_vec(),
            owner: None,
            name: function.name.name.clone(),
            constructor_index: None,
            source_file: source_file.clone(),
            source_file_id: function.span.file.0,
            declaration: PortableGenericDeclaration::Function(function.clone()),
        });
    }
    for class in program.classes.iter().filter(|class| class.shared) {
        collect_class_generic_templates(class, module_path, source_paths, output);
    }
    for contract in program.contracts.iter().filter(|contract| contract.shared) {
        let generic_contract = !contract.type_params.is_empty();
        for method in &contract.methods {
            if method.body.is_none() || (!generic_contract && method.type_params.is_empty()) {
                continue;
            }
            let Some((source_file, _)) = source_paths.get(&method.span.file.0) else {
                continue;
            };
            output.push(PortableGenericTemplate {
                module_path: module_path.to_vec(),
                owner: Some(contract.name.name.clone()),
                name: method.name.name.clone(),
                constructor_index: None,
                source_file: source_file.clone(),
                source_file_id: method.span.file.0,
                declaration: PortableGenericDeclaration::ContractMethod(method.clone()),
            });
        }
    }
    for module in &program.modules {
        let mut nested_path = module_path.to_vec();
        nested_path.push(module.name.name.clone());
        collect_generic_templates_program(&module.body, &nested_path, source_paths, output);
    }
}

#[cfg(feature = "backend")]
fn collect_class_generic_templates(
    class: &zirk_ast::ClassDecl,
    module_path: &[String],
    source_paths: &BTreeMap<u32, (String, u64)>,
    output: &mut Vec<PortableGenericTemplate>,
) {
    let generic_class = !class.type_params.is_empty();
    for method in class.methods.iter().filter(|method| {
        method.visibility == zirk_ast::Visibility::Public
            && method.body.is_some()
            && (generic_class || !method.type_params.is_empty())
    }) {
        let Some((source_file, _)) = source_paths.get(&method.span.file.0) else {
            continue;
        };
        output.push(PortableGenericTemplate {
            module_path: module_path.to_vec(),
            owner: Some(class.name.name.clone()),
            name: method.name.name.clone(),
            constructor_index: None,
            source_file: source_file.clone(),
            source_file_id: method.span.file.0,
            declaration: PortableGenericDeclaration::ClassMethod(method.clone()),
        });
    }
    if generic_class {
        for (index, constructor) in class
            .constructors
            .iter()
            .enumerate()
            .filter(|(_, constructor)| constructor.visibility == zirk_ast::Visibility::Public)
        {
            let Some((source_file, _)) = source_paths.get(&constructor.span.file.0) else {
                continue;
            };
            output.push(PortableGenericTemplate {
                module_path: module_path.to_vec(),
                owner: Some(class.name.name.clone()),
                name: "construct".into(),
                constructor_index: Some(
                    class.constructors[..index]
                        .iter()
                        .filter(|candidate| candidate.visibility == zirk_ast::Visibility::Public)
                        .count() as u32,
                ),
                source_file: source_file.clone(),
                source_file_id: constructor.span.file.0,
                declaration: PortableGenericDeclaration::Constructor(constructor.clone()),
            });
        }
    }
    for nested in &class.nested {
        collect_class_generic_templates(nested, module_path, source_paths, output);
    }
}

fn remap_generic_template_file_ids(
    declaration: &mut PortableGenericDeclaration,
    file_ids: &BTreeMap<u32, u32>,
) -> Result<(), ProjectError> {
    let mut value = serde_json::to_value(&*declaration)
        .map_err(|error| ProjectError(format!("could not encode generic template: {error}")))?;
    fn remap(
        value: &mut serde_json::Value,
        file_ids: &BTreeMap<u32, u32>,
    ) -> Result<(), ProjectError> {
        match value {
            serde_json::Value::Array(values) => {
                for value in values {
                    remap(value, file_ids)?;
                }
            }
            serde_json::Value::Object(fields) => {
                if let Some(file) = fields.get_mut("file")
                    && let Some(original) = file.as_u64()
                {
                    let replacement = file_ids.get(&(original as u32)).ok_or_else(|| {
                        ProjectError(format!(
                            "generic template source file id {original} is outside package"
                        ))
                    })?;
                    *file = serde_json::Value::from(*replacement);
                }
                for value in fields.values_mut() {
                    remap(value, file_ids)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    remap(&mut value, file_ids)?;
    *declaration = serde_json::from_value(value).map_err(|error| {
        ProjectError(format!("could not remap generic template spans: {error}"))
    })?;
    Ok(())
}

pub(crate) fn load_portable_generic_templates(
    program: &mut zirk_ast::Program,
    sources: &mut zirk_diagnostics::SourceMap,
    module_roots: &crate::modules::ModuleRoots,
) -> Result<(), ProjectError> {
    let mut packages = module_roots.precompiled.iter().collect::<Vec<_>>();
    packages.sort_by(|left, right| left.0.cmp(right.0));
    for (package_name, package_root) in packages {
        let sidecar = package_root.join(".zirk/portable.ir.json");
        let bytes = match std::fs::read(&sidecar) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(ProjectError(format!(
                    "could not read portable generic templates for `{package_name}`: {error}"
                )));
            }
        };
        if bytes.len() > MAX_ENTRY_BYTES {
            return Err(ProjectError(format!(
                "portable generic templates for `{package_name}` exceed the 64 MiB limit"
            )));
        }
        let envelope: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
            ProjectError(format!(
                "portable IR for `{package_name}` is invalid: {error}"
            ))
        })?;
        if envelope
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
            != Some(u64::from(zirk_package_core::PORTABLE_IR_SCHEMA_VERSION))
            || envelope.get("package").and_then(serde_json::Value::as_str)
                != Some(package_name.as_str())
        {
            return Err(ProjectError(format!(
                "portable generic template identity or schema does not match `{package_name}`"
            )));
        }
        let templates: Vec<PortableGenericTemplate> = serde_json::from_value(
            envelope
                .get("generic_templates")
                .cloned()
                .unwrap_or_else(|| serde_json::Value::Array(Vec::new())),
        )
        .map_err(|error| {
            ProjectError(format!(
                "portable generic templates for `{package_name}` are invalid: {error}"
            ))
        })?;
        if templates.is_empty() {
            continue;
        }
        let generic_sources: Vec<PortableGenericSourceFile> = serde_json::from_value(
            envelope
                .get("generic_source_files")
                .cloned()
                .unwrap_or_else(|| serde_json::Value::Array(Vec::new())),
        )
        .map_err(|error| {
            ProjectError(format!(
                "portable generic source map for `{package_name}` is invalid: {error}"
            ))
        })?;
        let mut file_ids = BTreeMap::new();
        let mut source_paths = BTreeMap::new();
        for source in generic_sources {
            validate_entry_path(&source.path)?;
            if !source.path.ends_with(".zrk")
                || source.length > MAX_ENTRY_BYTES as u64
                || file_ids.contains_key(&source.file_id)
                || source_paths.contains_key(&source.path)
            {
                return Err(ProjectError(format!(
                    "portable generic source map for `{package_name}` contains an invalid or duplicate file"
                )));
            }
            let runtime_id = sources
                .files()
                .find_map(|(file_id, _)| {
                    generic_template_source_matches(
                        sources,
                        file_id,
                        package_name,
                        &source.path,
                    )
                    .then_some(file_id.0)
                })
                .ok_or_else(|| {
                    ProjectError(format!(
                        "portable generic template source `{}` has no loaded API module in `{package_name}`",
                        source.path
                    ))
                })?;
            file_ids.insert(source.file_id, runtime_id);
            source_paths.insert(source.path, (source.file_id, source.length));
        }
        for mut template in templates {
            let Some((expected_file_id, _)) = source_paths.get(&template.source_file) else {
                return Err(ProjectError(format!(
                    "generic template `{}` refers to a source file outside `{package_name}`",
                    template.name
                )));
            };
            if expected_file_id != &template.source_file_id {
                return Err(ProjectError(format!(
                    "generic template `{}` has a mismatched source identity",
                    template.name
                )));
            }
            remap_generic_template_file_ids(&mut template.declaration, &file_ids)?;
            if !replace_generic_template(program, sources, package_name, &template) {
                return Err(ProjectError(format!(
                    "generic template `{}` has no matching public API declaration in `{package_name}`",
                    template.name
                )));
            }
        }
    }
    Ok(())
}

fn generic_template_source_matches(
    sources: &zirk_diagnostics::SourceMap,
    file: zirk_diagnostics::FileId,
    package: &str,
    relative: &str,
) -> bool {
    let source = sources.file(file);
    let Some(identity) = source.identity() else {
        return false;
    };
    if identity.package != package {
        return false;
    }
    Path::new(source.name()).ends_with(Path::new(relative))
}

fn replace_generic_template(
    program: &mut zirk_ast::Program,
    sources: &zirk_diagnostics::SourceMap,
    package: &str,
    template: &PortableGenericTemplate,
) -> bool {
    let mut replaced = false;
    fn replace_program(
        program: &mut zirk_ast::Program,
        sources: &zirk_diagnostics::SourceMap,
        package: &str,
        template: &PortableGenericTemplate,
        replaced: &mut bool,
    ) {
        match &template.declaration {
            PortableGenericDeclaration::Function(declaration) => {
                for function in &mut program.functions {
                    if function.name.name == template.name
                        && generic_template_source_matches(
                            sources,
                            function.span.file,
                            package,
                            &template.source_file,
                        )
                    {
                        *function = declaration.clone();
                        *replaced = true;
                    }
                }
            }
            PortableGenericDeclaration::ClassMethod(declaration) => {
                replace_class_method(
                    &mut program.classes,
                    sources,
                    package,
                    template,
                    declaration,
                    replaced,
                );
            }
            PortableGenericDeclaration::Constructor(declaration) => {
                if let Some(index) = template.constructor_index {
                    replace_class_constructor(
                        &mut program.classes,
                        sources,
                        package,
                        template,
                        declaration,
                        index as usize,
                        replaced,
                    );
                }
            }
            PortableGenericDeclaration::ContractMethod(declaration) => {
                for contract in &mut program.contracts {
                    if contract.name.name != template.owner.as_deref().unwrap_or_default()
                        || !generic_template_source_matches(
                            sources,
                            contract.span.file,
                            package,
                            &template.source_file,
                        )
                    {
                        continue;
                    }
                    for method in &mut contract.methods {
                        if method.name.name == template.name {
                            *method = declaration.clone();
                            *replaced = true;
                        }
                    }
                }
            }
        }
        for module in &mut program.modules {
            replace_program(&mut module.body, sources, package, template, replaced);
        }
    }
    replace_program(program, sources, package, template, &mut replaced);
    replaced
}

fn replace_class_method(
    classes: &mut [zirk_ast::ClassDecl],
    sources: &zirk_diagnostics::SourceMap,
    package: &str,
    template: &PortableGenericTemplate,
    declaration: &zirk_ast::MethodDecl,
    replaced: &mut bool,
) {
    for class in classes {
        if class.name.name == template.owner.as_deref().unwrap_or_default()
            && generic_template_source_matches(
                sources,
                class.span.file,
                package,
                &template.source_file,
            )
        {
            for method in &mut class.methods {
                if method.name.name == template.name {
                    *method = declaration.clone();
                    *replaced = true;
                }
            }
        }
        replace_class_method(
            &mut class.nested,
            sources,
            package,
            template,
            declaration,
            replaced,
        );
    }
}

fn replace_class_constructor(
    classes: &mut [zirk_ast::ClassDecl],
    sources: &zirk_diagnostics::SourceMap,
    package: &str,
    template: &PortableGenericTemplate,
    declaration: &zirk_ast::ConstructDecl,
    index: usize,
    replaced: &mut bool,
) {
    for class in classes {
        if class.name.name == template.owner.as_deref().unwrap_or_default()
            && generic_template_source_matches(
                sources,
                class.span.file,
                package,
                &template.source_file,
            )
            && let Some(constructor) = class.constructors.get_mut(index)
        {
            *constructor = declaration.clone();
            *replaced = true;
        }
        replace_class_constructor(
            &mut class.nested,
            sources,
            package,
            template,
            declaration,
            index,
            replaced,
        );
    }
}

#[cfg(feature = "backend")]
fn namespace_portable_module(
    module: &mut zirk_ir::Module,
    package: &str,
) -> Result<(), ProjectError> {
    module
        .functions
        .retain(|function| function.name != "$zirk.entry");
    let symbols = module
        .functions
        .iter()
        .map(|function| {
            (
                function.name.clone(),
                portable_ir_function_name(package, &function.name),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut value = serde_json::to_value(&*module)
        .map_err(|error| ProjectError(format!("could not prepare package IR symbols: {error}")))?;
    rewrite_ir_symbol_values(&mut value, &symbols);
    *module = serde_json::from_value(value)
        .map_err(|error| ProjectError(format!("could not namespace package IR: {error}")))?;
    Ok(())
}

#[cfg(feature = "backend")]
pub(crate) fn portable_ir_function_name(package: &str, function: &str) -> String {
    let package = package
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    format!("_zpkg_{package}${function}")
}

#[cfg(feature = "backend")]
pub(crate) fn rewrite_ir_symbol_values(
    value: &mut serde_json::Value,
    symbols: &BTreeMap<String, String>,
) {
    match value {
        serde_json::Value::String(text) => {
            if let Some(replacement) = symbols.get(text) {
                *text = replacement.clone();
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                rewrite_ir_symbol_values(value, symbols);
            }
        }
        serde_json::Value::Object(fields) => {
            for (key, value) in fields {
                // A `binding` names a host operation, which keeps its name even
                // when a library function shares it.
                if !matches!(key.as_str(), "strings" | "externs" | "binding") {
                    rewrite_ir_symbol_values(value, symbols);
                }
            }
        }
        _ => {}
    }
}

#[cfg(feature = "backend")]
#[cfg(feature = "backend")]
fn canonicalize_portable_module(module: &mut zirk_ir::Module) {
    // Lowering may visit independent declarations and intern literals through
    // hash-backed compiler indexes. Function and string table order is not
    // semantically significant, but serializing that iteration order would
    // make identical package roots produce different artifacts.
    let mut strings = module
        .strings
        .iter()
        .cloned()
        .enumerate()
        .collect::<Vec<_>>();
    strings.sort_by(|left, right| left.1.cmp(&right.1));
    let mut remap = vec![zirk_ir::StringId(0); strings.len()];
    for (new_index, (old_index, _)) in strings.iter().enumerate() {
        remap[*old_index] = zirk_ir::StringId(new_index as u32);
    }
    module.strings = strings.into_iter().map(|(_, value)| value).collect();
    for function in &mut module.functions {
        for block in &mut function.blocks {
            for instruction in &mut block.instructions {
                match &mut instruction.kind {
                    zirk_ir::InstKind::ConstString(id) | zirk_ir::InstKind::ConstChar(id) => {
                        if let Some(canonical) = remap.get(id.0 as usize) {
                            *id = *canonical;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    module
        .functions
        .sort_by(|left, right| left.name.cmp(&right.name));
}

pub fn verify_payload(artifact: &VerifiedArtifact) -> Result<(), ProjectError> {
    if let Some(entry) = artifact
        .index
        .entries
        .iter()
        .find(|entry| entry.kind == "source" || entry.path.starts_with("sources/"))
    {
        return Err(ProjectError(format!(
            "`.zpkg` v1 must not contain source payload `{}`",
            entry.path
        )));
    }
    let get = |path: &str| {
        artifact
            .entries
            .get(path)
            .map(Vec::as_slice)
            .ok_or_else(|| ProjectError(format!("`.zpkg` is missing required entry `{path}`")))
    };
    let manifest_text = std::str::from_utf8(get("manifest.zkinit")?)
        .map_err(|error| ProjectError(format!("`.zpkg` manifest is not UTF-8: {error}")))?;
    let manifest = crate::project::parse_manifest(manifest_text)?;
    if manifest.kind != crate::project::ProjectKind::Package
        || manifest.name != artifact.index.package
        || manifest.version != artifact.index.version
    {
        return Err(ProjectError(
            "`.zpkg` manifest identity/version differs from its index".into(),
        ));
    }
    let api: PortableApi = serde_json::from_slice(get("public.api.json")?)
        .map_err(|error| ProjectError(format!("invalid `.zpkg` public API: {error}")))?;
    if api.schema_version != 1
        || api.package != artifact.index.package
        || api.version != artifact.index.version
        || !is_sha256(&api.fingerprint)
    {
        return Err(ProjectError(
            "`.zpkg` public API identity or schema is unsupported".into(),
        ));
    }
    let ir_header: serde_json::Value = serde_json::from_slice(get("portable.ir.json")?)
        .map_err(|error| ProjectError(format!("invalid `.zpkg` portable IR: {error}")))?;
    if ir_header
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        != Some(u64::from(zirk_package_core::PORTABLE_IR_SCHEMA_VERSION))
        || ir_header.get("package").and_then(serde_json::Value::as_str)
            != Some(artifact.index.package.as_str())
        || ir_header.get("version").and_then(serde_json::Value::as_str)
            != Some(artifact.index.version.as_str())
        || !ir_header
            .get("module")
            .is_some_and(serde_json::Value::is_object)
    {
        return Err(ProjectError(
            "`.zpkg` portable IR identity or schema is unsupported; build the package again with this version of Zirk".into(),
        ));
    }
    let generic_sources_value = ir_header
        .get("generic_source_files")
        .cloned()
        .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
    let generic_templates_value = ir_header
        .get("generic_templates")
        .cloned()
        .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
    #[cfg(feature = "backend")]
    {
        let ir: PortableIrEnvelope = serde_json::from_value(ir_header).map_err(|error| {
            ProjectError(format!("invalid `.zpkg` portable IR schema: {error}"))
        })?;
        zirk_ir::verify(&ir.module).map_err(|errors| {
            ProjectError(format!(
                "`.zpkg` portable IR failed verification: {}",
                errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            ))
        })?;
        validate_portable_ir_exports(&ir.module, &ir.exports)?;
        validate_portable_ir_dependencies(&ir.package, &ir.dependencies)?;
        if build_portable_ir_exports(&api, &ir.module)? != ir.exports {
            return Err(ProjectError(
                "`.zpkg` portable IR exports differ from the typed public API".into(),
            ));
        }
    }
    let source_map: PortableSourceMap = serde_json::from_slice(get("source-map.json")?)
        .map_err(|error| ProjectError(format!("invalid `.zpkg` source map: {error}")))?;
    if source_map.schema_version != 1 {
        return Err(ProjectError("unsupported `.zpkg` source-map schema".into()));
    }
    validate_source_map(&source_map, artifact)?;
    let source_paths = source_map
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    if let Some(bytes) = artifact.entries.get("framework-metadata.json") {
        let metadata: PortableFrameworkMetadata =
            serde_json::from_slice(bytes).map_err(|error| {
                ProjectError(format!("invalid `.zpkg` framework metadata: {error}"))
            })?;
        validate_portable_framework_metadata(
            &metadata,
            &artifact.index.package,
            Some(&source_paths),
        )?;
    }
    let generic_sources: Vec<PortableGenericSourceFile> =
        serde_json::from_value(generic_sources_value).map_err(|error| {
            ProjectError(format!("invalid `.zpkg` generic source map: {error}"))
        })?;
    let generic_templates: Vec<PortableGenericTemplate> =
        serde_json::from_value(generic_templates_value)
            .map_err(|error| ProjectError(format!("invalid `.zpkg` generic templates: {error}")))?;
    validate_portable_generic_templates(
        &generic_sources,
        &generic_templates,
        &source_map,
        &source_paths,
    )?;
    for reexport in &api.module_reexports {
        validate_entry_path(&reexport.source_file)?;
        if !source_paths.contains(reexport.source_file.as_str())
            || !valid_zirk_identifier(&reexport.name)
            || !valid_import_source_path("local", &reexport.source_path)
            || !local_import_stays_in_package(&reexport.source_file, &reexport.source_path)
        {
            return Err(ProjectError(format!(
                "`.zpkg` API module re-export `{}` has an invalid source",
                reexport.name
            )));
        }
    }
    if api.module_reexports.windows(2).any(|items| {
        (&items[0].name, &items[0].source_file, &items[0].source_path)
            >= (&items[1].name, &items[1].source_file, &items[1].source_path)
    }) {
        return Err(ProjectError(
            "`.zpkg` API module re-exports are not uniquely sorted".into(),
        ));
    }
    let mut previous_import = None;
    for import in &api.module_imports {
        validate_entry_path(&import.source_file)?;
        if !source_paths.contains(import.source_file.as_str()) {
            return Err(ProjectError(format!(
                "`.zpkg` API import from `{}` refers to an unmapped source file",
                import.source_file
            )));
        }
        let key = (
            import.source_file.as_str(),
            import.source_kind.as_str(),
            import.source_path.as_str(),
            &import.names,
        );
        if previous_import
            .as_ref()
            .is_some_and(|previous| previous >= &key)
        {
            return Err(ProjectError(
                "`.zpkg` API module imports are not uniquely sorted".into(),
            ));
        }
        previous_import = Some(key);
        if import
            .names
            .windows(2)
            .any(|names| (&names[0].name, &names[0].alias) >= (&names[1].name, &names[1].alias))
        {
            return Err(ProjectError(
                "`.zpkg` API import names are not uniquely sorted".into(),
            ));
        }
        if !matches!(import.source_kind.as_str(), "local" | "package")
            || import.names.is_empty()
            || !valid_import_source_path(&import.source_kind, &import.source_path)
            || (import.source_kind == "local"
                && !local_import_stays_in_package(&import.source_file, &import.source_path))
        {
            return Err(ProjectError(format!(
                "`.zpkg` API import from `{}` to `{}` (kind `{}`) has an invalid source",
                import.source_file, import.source_path, import.source_kind
            )));
        }
        let mut bound_names = std::collections::BTreeSet::new();
        for name in &import.names {
            if !valid_zirk_identifier(&name.name)
                || name
                    .alias
                    .as_deref()
                    .is_some_and(|alias| !valid_zirk_identifier(alias))
                || !bound_names.insert(name.alias.as_deref().unwrap_or(&name.name))
            {
                return Err(ProjectError(format!(
                    "`.zpkg` API import from `{}` has an invalid or duplicate name",
                    import.source_file
                )));
            }
        }
    }
    for declaration in &api.declarations {
        validate_api_range(&declaration.source, &api.package, &source_paths)?;
        for member in &declaration.members {
            validate_api_range(&member.source, &api.package, &source_paths)?;
        }
    }
    let provenance: PortableProvenance = serde_json::from_slice(get("provenance.json")?)
        .map_err(|error| ProjectError(format!("invalid `.zpkg` provenance: {error}")))?;
    if provenance.schema_version != 1 {
        return Err(ProjectError("unsupported `.zpkg` provenance schema".into()));
    }
    validate_provenance(&provenance.origins)?;
    for origin in &provenance.origins {
        for range in [
            &origin.decorator_declaration,
            &origin.application,
            &origin.generated_range,
            &origin.original_range,
        ] {
            validate_api_range(range, &api.package, &source_paths)?;
        }
    }
    let origin_ids = provenance
        .origins
        .iter()
        .map(|origin| origin.id.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    for declaration in &api.declarations {
        for id in &declaration.generated_by {
            if !origin_ids.contains(id.as_str()) {
                return Err(ProjectError(format!(
                    "`.zpkg` API declaration `{}` references missing provenance `{id}`",
                    declaration.name
                )));
            }
        }
        for member in &declaration.members {
            for id in &member.generated_by {
                if !origin_ids.contains(id.as_str()) {
                    return Err(ProjectError(format!(
                        "`.zpkg` API member `{}.{}` references missing provenance `{id}`",
                        declaration.name, member.name
                    )));
                }
            }
        }
    }
    if typed_api_fingerprint(&api.module_reexports, &api.declarations)? != api.fingerprint {
        return Err(ProjectError(
            "`.zpkg` public API fingerprint does not match its typed declarations".into(),
        ));
    }
    Ok(())
}

fn validate_api_range(
    range: &PortableSourceRange,
    package: &str,
    source_paths: &std::collections::BTreeSet<&str>,
) -> Result<(), ProjectError> {
    let relative = range
        .file
        .strip_prefix(&format!("{package}/"))
        .ok_or_else(|| {
            ProjectError(format!(
                "`.zpkg` source range `{}` is outside package `{package}`",
                range.file
            ))
        })?;
    if range.start > range.end || !source_paths.contains(relative) {
        return Err(ProjectError(format!(
            "`.zpkg` source range `{}` does not resolve in source-map metadata",
            range.file
        )));
    }
    Ok(())
}

/// Whether text from a package can only name a declaration or a type when it is
/// placed in generated source: it cannot end a statement, open a block, a
/// string or a comment, or start another line.
pub(crate) fn is_source_reference_text(value: &str) -> bool {
    value.chars().all(|character| {
        character.is_alphanumeric()
            || matches!(character, '_' | '-' | ' ')
            || "$.:,?&|<>()[]".contains(character)
    })
}

fn validate_portable_framework_metadata(
    metadata: &PortableFrameworkMetadata,
    package: &str,
    source_paths: Option<&std::collections::BTreeSet<&str>>,
) -> Result<(), ProjectError> {
    if !matches!(metadata.schema_version, 1 | 2) || metadata.package != package {
        return Err(ProjectError(
            "`.zpkg` framework metadata identity or schema is unsupported".into(),
        ));
    }
    let mut previous = None;
    for record in &metadata.records {
        if metadata.schema_version >= 2 {
            validate_portable_framework_descriptor(record)?;
        }
        let reference = &record.target;
        if reference.package != package
            || reference.module.is_empty()
            || reference.declaration.is_empty()
            || !is_source_reference_text(&reference.module)
            || !is_source_reference_text(&reference.declaration)
            || reference.source_anchor.is_empty()
            || !matches!(
                reference.visibility.as_str(),
                "public" | "private" | "internal"
            )
            || !is_sha256(&reference.contract_fingerprint)
            || portable_reference_id(reference) != reference.id
            || record.schema.is_empty()
            || record.record_type.is_empty()
            || record.target_name.is_empty()
            || record.decorator_name.is_empty()
            || !matches!(
                record.target_kind.as_str(),
                "class" | "attribute" | "function" | "method" | "parameter"
            )
        {
            return Err(ProjectError(
                "`.zpkg` framework metadata contains an invalid declaration reference".into(),
            ));
        }
        for range in [&record.target_source, &record.application] {
            validate_entry_path(range.file.strip_prefix(&format!("{package}/")).ok_or_else(
                || ProjectError("`.zpkg` framework metadata source is outside its package".into()),
            )?)?;
            if range.start > range.end
                || source_paths.is_some_and(|paths| {
                    !paths.contains(
                        range
                            .file
                            .strip_prefix(&format!("{package}/"))
                            .unwrap_or(""),
                    )
                })
            {
                return Err(ProjectError(
                    "`.zpkg` framework metadata source range is invalid".into(),
                ));
            }
        }
        let key = (
            &reference.module,
            record.target_source.start,
            &reference.id,
            &record.schema,
            record.application.start,
        );
        if previous.is_some_and(|previous| previous >= key) {
            return Err(ProjectError(
                "`.zpkg` framework metadata records are not uniquely sorted".into(),
            ));
        }
        previous = Some(key);
    }
    let component_references = metadata
        .records
        .iter()
        .filter(|record| record.schema == "component")
        .map(|record| record.target.id.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let mut previous_map = None;
    for mapping in &metadata.component_templates {
        validate_entry_path(
            mapping
                .template
                .file
                .strip_prefix(&format!("{package}/"))
                .ok_or_else(|| {
                    ProjectError("`.zpkg` component template is outside its package".into())
                })?,
        )?;
        validate_entry_path(&mapping.generated_file)?;
        if !component_references.contains(mapping.component_reference.as_str())
            || !mapping.generated_file.ends_with(".zrk")
            || mapping.template.start > mapping.template.end
            || mapping.generated_line == 0
            || mapping.member.is_empty()
        {
            return Err(ProjectError(
                "`.zpkg` component template provenance is invalid".into(),
            ));
        }
        let key = (
            mapping.template.file.as_str(),
            mapping.template.start,
            mapping.component_reference.as_str(),
            mapping.member.as_str(),
        );
        if previous_map.is_some_and(|previous| previous >= key) {
            return Err(ProjectError(
                "`.zpkg` component template provenance is not uniquely sorted".into(),
            ));
        }
        previous_map = Some(key);
    }
    let persistence_references = metadata
        .records
        .iter()
        .filter(|record| record.schema == "persistence")
        .map(|record| record.target.id.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let mut previous_persistence_map = None;
    for mapping in &metadata.persistence_mappings {
        validate_entry_path(&mapping.generated_file)?;
        let source_file = mapping
            .source
            .file
            .strip_prefix(&format!("{package}/"))
            .ok_or_else(|| {
                ProjectError("`.zpkg` persistence mapping source is outside its package".into())
            })?;
        validate_entry_path(source_file)?;
        if !persistence_references.contains(mapping.entity_reference.as_str())
            || !mapping.generated_file.ends_with(".zrk")
            || mapping.generated_line == 0
            || !valid_zirk_identifier(&mapping.field)
            || mapping.source.start > mapping.source.end
            || source_paths.is_some_and(|paths| {
                !paths.contains(source_file) || !paths.contains(mapping.generated_file.as_str())
            })
        {
            return Err(ProjectError(
                "`.zpkg` persistence mapping provenance is invalid".into(),
            ));
        }
        let key = (
            mapping.generated_file.as_str(),
            mapping.generated_line,
            mapping.entity_reference.as_str(),
            mapping.field.as_str(),
        );
        if previous_persistence_map.is_some_and(|previous| previous >= key) {
            return Err(ProjectError(
                "`.zpkg` persistence mapping provenance is not uniquely sorted".into(),
            ));
        }
        previous_persistence_map = Some(key);
    }
    let mut previous_generator = None;
    for generator in &metadata.generators {
        if generator.id.is_empty()
            || generator.package.is_empty()
            || generator.version.is_empty()
            || !is_sha256(&generator.package_hash)
            || generator.inputs.is_empty()
        {
            return Err(ProjectError("`.zpkg` generator identity is invalid".into()));
        }
        for input in &generator.inputs {
            validate_entry_path(input)?;
        }
        validate_entry_path(&generator.output_root)?;
        let key = (&generator.id, &generator.package, &generator.version);
        if previous_generator.is_some_and(|previous| previous >= key) {
            return Err(ProjectError(
                "`.zpkg` generator identities are not uniquely sorted".into(),
            ));
        }
        previous_generator = Some(key);
    }
    Ok(())
}

fn validate_portable_framework_descriptor(
    record: &PortableFrameworkRecord,
) -> Result<(), ProjectError> {
    let expected_type = zirk_decorators::framework_metadata_schema_record_type(&record.schema)
        .ok_or_else(|| {
            ProjectError(format!(
                "unknown portable framework schema `{}`",
                record.schema
            ))
        })?;
    let PortableFrameworkValue::TypedRecord {
        type_name,
        field_types,
        fields,
    } = &record.descriptor
    else {
        return Err(ProjectError(
            "portable framework descriptor is not a typed record".into(),
        ));
    };
    if type_name != expected_type {
        return Err(ProjectError(format!(
            "portable framework schema `{}` requires `{expected_type}`",
            record.schema
        )));
    }
    let schema = zirk_decorators::framework_metadata_record_schema(type_name)
        .ok_or_else(|| ProjectError(format!("unknown portable framework record `{type_name}`")))?;
    let actual_fields = field_types
        .iter()
        .map(|(name, ty)| (name.as_str(), ty.as_str()))
        .collect::<Vec<_>>();
    if actual_fields != schema {
        return Err(ProjectError(format!(
            "portable framework descriptor `{type_name}` has incompatible declared field types"
        )));
    }
    if fields.len() != schema.len()
        || fields
            .iter()
            .zip(schema)
            .any(|((name, value), (expected, ty))| {
                name != expected || !portable_value_matches_framework_type(value, ty)
            })
    {
        return Err(ProjectError(format!(
            "portable framework descriptor `{type_name}` has incompatible fields"
        )));
    }
    Ok(())
}

fn portable_value_matches_framework_type(value: &PortableFrameworkValue, expected: &str) -> bool {
    match expected {
        "String" => matches!(value, PortableFrameworkValue::String(_)),
        "Boolean" => matches!(value, PortableFrameworkValue::Boolean(_)),
        "Int32" => {
            matches!(value, PortableFrameworkValue::Integer { width, .. } if width == "Int32")
        }
        _ => {
            for collection in ["Array<", "List<"] {
                if let Some(element_type) = expected
                    .strip_prefix(collection)
                    .and_then(|rest| rest.strip_suffix('>'))
                {
                    return matches!(value, PortableFrameworkValue::Sequence(values)
                        if values.iter().all(|item| portable_value_matches_framework_type(item, element_type)));
                }
            }
            let Some(expected_record) = zirk_decorators::framework_metadata_record_schema(expected)
            else {
                return false;
            };
            let PortableFrameworkValue::TypedRecord {
                type_name,
                field_types,
                fields,
            } = value
            else {
                return false;
            };
            if type_name != expected
                || field_types.len() != expected_record.len()
                || fields.len() != expected_record.len()
            {
                return false;
            }
            expected_record.iter().all(|(name, ty)| {
                field_types
                    .iter()
                    .any(|(field, declared)| field == name && declared == ty)
                    && fields.iter().any(|(field, actual)| {
                        field == name && portable_value_matches_framework_type(actual, ty)
                    })
            })
        }
    }
}

pub(crate) fn load_reachable_framework_metadata(
    sources: &zirk_diagnostics::SourceMap,
    precompiled: &HashMap<String, PathBuf>,
) -> Result<Vec<PortableFrameworkRecord>, ProjectError> {
    let reachable = sources
        .files()
        .filter_map(|(_, source)| source.identity())
        .filter(|identity| identity.package != "local" && !identity.package.starts_with("std."))
        .map(|identity| identity.package.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let mut records = Vec::new();
    for package in reachable {
        let Some(root) = precompiled.get(&package) else {
            continue;
        };
        let sidecar = root.join(".zirk/framework-metadata.json");
        let bytes = match std::fs::read(&sidecar) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(ProjectError(format!(
                    "could not read framework metadata for package `{package}` from `{}`: {error}",
                    sidecar.display()
                )));
            }
        };
        let metadata: PortableFrameworkMetadata =
            serde_json::from_slice(&bytes).map_err(|error| {
                ProjectError(format!(
                    "invalid framework metadata for package `{package}`: {error}"
                ))
            })?;
        validate_portable_framework_metadata(&metadata, &package, None)?;
        records.extend(metadata.records);
    }
    records.sort_by(|left, right| {
        (
            &left.target.package,
            &left.target.module,
            left.target_source.start,
            &left.target.id,
            &left.schema,
            left.application.start,
        )
            .cmp(&(
                &right.target.package,
                &right.target.module,
                right.target_source.start,
                &right.target.id,
                &right.schema,
                right.application.start,
            ))
    });
    Ok(records)
}

pub(crate) fn validate_framework_metadata_graph(
    records: &[PortableFrameworkRecord],
) -> Result<(), ProjectError> {
    let mut keys = std::collections::BTreeMap::<String, &PortableFrameworkRecord>::new();
    for record in records {
        let field = |name: &str| match &record.descriptor {
            PortableFrameworkValue::TypedRecord { fields, .. } => {
                fields.iter().find_map(|(field, value)| {
                    (field == name).then_some(match value {
                        PortableFrameworkValue::String(value) => Some(value.as_str()),
                        _ => None,
                    })
                })?
            }
            _ => None,
        };
        let integer_field = |name: &str| match &record.descriptor {
            PortableFrameworkValue::TypedRecord { fields, .. } => {
                fields.iter().find_map(|(key, value)| {
                    (key == name).then(|| match value {
                        PortableFrameworkValue::Integer { value, .. } => value.parse::<i128>().ok(),
                        _ => None,
                    })?
                })
            }
            _ => None,
        };
        let key = match record.schema.as_str() {
            "route" => {
                let method = field("method").ok_or_else(|| {
                    ProjectError("portable route metadata is missing its method".into())
                })?;
                let path = field("path").ok_or_else(|| {
                    ProjectError("portable route metadata is missing its path".into())
                })?;
                if !matches!(record.target_kind.as_str(), "function" | "method") {
                    return Err(ProjectError(format!(
                        "framework route `{}` at {}:{} must decorate a function or method",
                        record.target_name, record.application.file, record.application.start
                    )));
                }
                let method = method.to_ascii_uppercase();
                if !matches!(
                    method.as_str(),
                    "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS" | "HEAD"
                ) {
                    return Err(ProjectError(format!(
                        "unsupported framework route method `{method}` for `{}` at {}:{}",
                        record.target_name, record.application.file, record.application.start
                    )));
                }
                let Some(path) = zirk_decorators::normalize_framework_route_path(path) else {
                    return Err(ProjectError(format!(
                        "invalid framework route `{method} {path}` at {}:{}",
                        record.application.file, record.application.start
                    )));
                };
                let handler = field("handler").ok_or_else(|| {
                    ProjectError("portable route metadata is missing its handler".into())
                })?;
                if handler != record.target.declaration {
                    return Err(ProjectError(format!(
                        "framework route handler `{handler}` does not match decorated declaration `{}` at {}:{}",
                        record.target.declaration,
                        record.application.file,
                        record.application.start
                    )));
                }
                let response_type = field("response_type").ok_or_else(|| {
                    ProjectError("portable route metadata is missing its response contract".into())
                })?;
                let target_type = match &record.target_metadata {
                    PortableFrameworkValue::Record(fields) => match fields.get(2) {
                        Some(PortableFrameworkValue::String(value)) => value.as_str(),
                        _ => "",
                    },
                    _ => "",
                };
                // Framework handlers may return the HTTP transport wrapper
                // while declaring a separate typed body contract for schema
                // generation. Other handler return types remain exact.
                if zirk_ast::declared_name(target_type) != "HTTPResponse"
                    && response_type != target_type
                {
                    return Err(ProjectError(format!(
                        "framework route `{}` declares response `{response_type}` but its handler returns `{target_type}` at {}:{}",
                        record.target_name, record.application.file, record.application.start
                    )));
                }
                let media_types = field("media_types").ok_or_else(|| {
                    ProjectError("portable route metadata is missing media types".into())
                })?;
                if media_types.split(',').any(|media| {
                    let media = media.trim();
                    let Some((kind, subtype)) = media.split_once('/') else {
                        return true;
                    };
                    kind.is_empty()
                        || subtype.is_empty()
                        || kind.chars().any(|character| {
                            !(character.is_ascii_alphanumeric() || "!#$&^_.+-*".contains(character))
                        })
                        || subtype.chars().any(|character| {
                            !(character.is_ascii_alphanumeric() || "!#$&^_.+-*".contains(character))
                        })
                }) {
                    return Err(ProjectError(format!(
                        "framework route `{}` declares invalid media types `{media_types}` at {}:{}",
                        record.target_name, record.application.file, record.application.start
                    )));
                }
                let pattern = zirk_decorators::framework_route_pattern_key(&path)
                    .expect("validated framework route path has a dispatch pattern");
                Some(format!("route {method} {pattern}"))
            }
            "route_error" => {
                let error_type = field("error_type").ok_or_else(|| {
                    ProjectError("portable route error metadata is missing its error type".into())
                })?;
                let status = integer_field("status")
                    .filter(|status| (400..=599).contains(status))
                    .ok_or_else(|| {
                        ProjectError(
                            "portable route error status must be between 400 and 599".into(),
                        )
                    })?;
                let public_message = field("public_message").ok_or_else(|| {
                    ProjectError(
                        "portable route error metadata is missing its public message".into(),
                    )
                })?;
                if !matches!(record.target_kind.as_str(), "function" | "method")
                    || public_message.is_empty()
                    || public_message.len() > 256
                    || public_message.chars().any(char::is_control)
                    || !records.iter().any(|candidate| {
                        candidate.schema == "route" && candidate.target.id == record.target.id
                    })
                {
                    return Err(ProjectError(format!(
                        "portable route error mapping `{error_type}` with status {status} is invalid or has no route target at {}:{}",
                        record.application.file, record.application.start
                    )));
                }
                Some(format!("route error {} {error_type}", record.target.id))
            }
            "provider" => field("token").map(|token| {
                format!(
                    "provider {token} qualifier {}",
                    field("qualifier").unwrap_or("")
                )
            }),
            "component" => field("component").map(|component| format!("component {component}")),
            "persistence" => field("table").map(|table| format!("persistence table {table}")),
            _ => None,
        };
        let Some(key) = key else {
            continue;
        };
        if let Some(previous) = keys.get(&key) {
            return Err(ProjectError(format!(
                "duplicate framework metadata key `{key}`: `{}` at {}:{} (application {}:{}) conflicts with `{}` at {}:{} (application {}:{})",
                previous.target_name,
                previous.target_source.file,
                previous.target_source.start,
                previous.application.file,
                previous.application.start,
                record.target_name,
                record.target_source.file,
                record.target_source.start,
                record.application.file,
                record.application.start
            )));
        }
        keys.insert(key, record);
    }
    let _ = validate_portable_route_parameter_bindings(records)?;
    Ok(())
}

pub(crate) fn build_portable_route_parameter_bindings(
    records: &[PortableFrameworkRecord],
) -> Result<Vec<PortableRouteParameterBinding>, ProjectError> {
    validate_portable_route_parameter_bindings(records)
}

fn validate_portable_route_parameter_bindings(
    records: &[PortableFrameworkRecord],
) -> Result<Vec<PortableRouteParameterBinding>, ProjectError> {
    let mut positions = std::collections::BTreeSet::new();
    let mut bindings = Vec::new();
    for record in records
        .iter()
        .filter(|record| record.schema == "route_parameter")
    {
        let field = |name: &str| portable_typed_record_field(Some(&record.descriptor), name);
        if record.target_kind != "parameter" {
            return Err(ProjectError(format!(
                "route parameter binding `{}` at {}:{} must decorate one parameter",
                record.target_name, record.application.file, record.application.start
            )));
        }
        let parameter = portable_string(field("parameter"), "route parameter")?;
        let label = portable_string(field("label"), "route parameter label")?;
        let type_name = portable_string(field("type_name"), "route parameter type")?;
        let binding = portable_string(field("binding"), "route parameter binding")?;
        let key = portable_string(field("key"), "route parameter key")?;
        let validators = match field("validators") {
            Some(PortableFrameworkValue::Sequence(values)) => values
                .iter()
                .map(|value| match value {
                    PortableFrameworkValue::String(value) => {
                        zirk_decorators::parse_route_validator(value)
                            .map_err(|error| ProjectError(error.to_string()))
                    }
                    _ => Err(ProjectError(
                        "route parameter validators must be strings".into(),
                    )),
                })
                .collect::<Result<Vec<_>, _>>()?,
            _ => {
                return Err(ProjectError(
                    "route parameter metadata is missing its validators".into(),
                ));
            }
        };
        let position = portable_string(field("position"), "route parameter position")?
            .parse::<u32>()
            .map_err(|_| {
                ProjectError("route parameter position is not a non-negative integer".into())
            })?;
        let target = match &record.target_metadata {
            PortableFrameworkValue::Record(fields) => fields,
            _ => {
                return Err(ProjectError(format!(
                    "route parameter `{}` has no typed target snapshot",
                    record.target_name
                )));
            }
        };
        let target_name = target
            .first()
            .and_then(|value| match value {
                PortableFrameworkValue::String(value) => Some(value.as_str()),
                _ => None,
            })
            .unwrap_or("");
        let target_type = target
            .get(2)
            .and_then(|value| match value {
                PortableFrameworkValue::String(value) => Some(value.as_str()),
                _ => None,
            })
            .unwrap_or("");
        let target_position = target.get(9).and_then(|value| match value {
            PortableFrameworkValue::String(value) => value.parse::<u32>().ok(),
            _ => None,
        });
        let parameter_snapshot = target
            .get(16)
            .and_then(|value| match value {
                PortableFrameworkValue::Sequence(values) => values.get(position as usize),
                _ => None,
            })
            .and_then(|value| match value {
                PortableFrameworkValue::Record(fields) => Some(fields),
                _ => None,
            })
            .ok_or_else(|| {
                ProjectError(format!(
                    "route parameter `{}` refers to unavailable position {position}",
                    record.target_name
                ))
            })?;
        let parameter_flags = [5, 6, 7].map(|index| {
            parameter_snapshot
                .get(index)
                .and_then(|value| match value {
                    PortableFrameworkValue::Boolean(value) => Some(*value),
                    _ => None,
                })
                .unwrap_or(false)
        });
        let snapshot_name = parameter_snapshot
            .first()
            .and_then(|value| match value {
                PortableFrameworkValue::String(value) => Some(value.as_str()),
                _ => None,
            })
            .unwrap_or("");
        let snapshot_type = parameter_snapshot
            .get(1)
            .and_then(|value| match value {
                PortableFrameworkValue::String(value) => Some(value.as_str()),
                _ => None,
            })
            .unwrap_or("");
        if parameter != target_name
            || label != snapshot_name
            || type_name != target_type
            || snapshot_name != target_name
            || snapshot_type != target_type
            || target_position != Some(position)
        {
            return Err(ProjectError(format!(
                "route parameter binding `{}` at {}:{} does not match target position, label, and type metadata",
                record.target_name, record.application.file, record.application.start
            )));
        }
        if !matches!(
            binding,
            "path" | "query" | "header" | "cookie" | "json_body" | "dependency"
        ) {
            return Err(ProjectError(format!(
                "route parameter `{}` declares unsupported binding `{binding}`",
                record.target_name
            )));
        }
        if matches!(binding, "path" | "query" | "header" | "cookie") && key.is_empty() {
            return Err(ProjectError(format!(
                "route parameter `{}` requires a non-empty `{binding}` binding key",
                record.target_name
            )));
        }
        let typed_binding = match binding {
            "path" => zirk_decorators::RouteParameterBinding::Path,
            "query" => zirk_decorators::RouteParameterBinding::Query,
            "header" => zirk_decorators::RouteParameterBinding::Header,
            "cookie" => zirk_decorators::RouteParameterBinding::Cookie,
            "json_body" => zirk_decorators::RouteParameterBinding::JsonBody,
            "dependency" => zirk_decorators::RouteParameterBinding::Dependency,
            _ => unreachable!("unsupported route binding was rejected above"),
        };
        let typed_descriptor = zirk_decorators::FrameworkMetadata {
            schema_version: zirk_decorators::FRAMEWORK_METADATA_SCHEMA_VERSION,
            target: portable_declaration_reference(&record.target)?,
            descriptor: zirk_decorators::FrameworkDescriptor::RouteParameter(
                zirk_decorators::RouteParameterDescriptor {
                    parameter: portable_declaration_reference(&record.target)?,
                    position,
                    label: label.to_owned(),
                    type_name: type_name.to_owned(),
                    binding: typed_binding,
                    key: (!key.is_empty()).then(|| key.to_owned()),
                    validators,
                },
            ),
        };
        typed_descriptor
            .validate()
            .map_err(|error| ProjectError(error.to_string()))?;
        let route = records
            .iter()
            .filter(|candidate| {
                candidate.schema == "route"
                    && candidate.target_source.file == record.target_source.file
                    && candidate.target_source.start <= record.target_source.start
                    && candidate.target_source.end >= record.target_source.end
            })
            .min_by_key(|candidate| {
                candidate
                    .target_source
                    .end
                    .saturating_sub(candidate.target_source.start)
            })
            .ok_or_else(|| {
                ProjectError(format!(
                    "route parameter `{}` at {}:{} is not contained by a decorated route handler",
                    record.target_name, record.application.file, record.application.start
                ))
            })?;
        let route_path = portable_typed_record_field(Some(&route.descriptor), "path")
            .and_then(|value| match value {
                PortableFrameworkValue::String(value) => Some(value.as_str()),
                _ => None,
            })
            .ok_or_else(|| ProjectError("route descriptor is missing its path".into()))?;
        if binding == "path" && !route_path.contains(&format!("{{{key}}}")) {
            return Err(ProjectError(format!(
                "path parameter `{key}` for route `{}` is not present in `{route_path}`",
                route.target_name
            )));
        }
        let route_key = format!("{}:{}:{}", route.target.package, route.target.id, position);
        if !positions.insert(route_key) {
            return Err(ProjectError(format!(
                "route `{}` binds parameter position {position} more than once",
                route.target_name
            )));
        }
        if binding == "dependency" {
            let candidates = records
                .iter()
                .filter(|candidate| candidate.schema == "provider")
                .filter_map(|candidate| {
                    let token = portable_typed_record_field(Some(&candidate.descriptor), "token")
                        .and_then(|value| match value {
                        PortableFrameworkValue::String(value) => Some(value.as_str()),
                        _ => None,
                    })?;
                    (token.split('<').next() == type_name.split('<').next())
                        .then_some((token, candidate))
                })
                .collect::<Vec<_>>();
            match candidates.as_slice() {
                [] => {
                    return Err(ProjectError(format!(
                        "route `{}` has no provider for dependency parameter `{label}: {type_name}`",
                        route.target_name
                    )));
                }
                [(token, _)] if *token == type_name => {}
                [(token, _)] => {
                    return Err(ProjectError(format!(
                        "route dependency parameter `{label}` expects `{type_name}` but provider token is `{token}`"
                    )));
                }
                _ => {
                    return Err(ProjectError(format!(
                        "route `{}` has ambiguous providers for dependency parameter `{label}: {type_name}`",
                        route.target_name
                    )));
                }
            }
        }
        bindings.push(PortableRouteParameterBinding {
            route: route.target.clone(),
            parameter: record.target.clone(),
            position,
            label: label.to_owned(),
            type_name: type_name.to_owned(),
            binding: typed_binding,
            key: (!key.is_empty()).then(|| key.to_owned()),
            validators: match &typed_descriptor.descriptor {
                zirk_decorators::FrameworkDescriptor::RouteParameter(parameter) => {
                    parameter.validators.clone()
                }
                _ => unreachable!(),
            },
            is_optional: parameter_flags[0],
            is_variadic: parameter_flags[1],
            has_default: parameter_flags[2],
        });
    }
    bindings.sort_by(|left, right| {
        left.route
            .id
            .cmp(&right.route.id)
            .then_with(|| left.position.cmp(&right.position))
    });
    Ok(bindings)
}

pub(crate) fn resolve_framework_provider_graph(
    records: &[PortableFrameworkRecord],
) -> Result<zirk_decorators::ProviderPlan, ProjectError> {
    let provider_records = records
        .iter()
        .filter(|record| record.schema == "provider")
        .collect::<Vec<_>>();
    let mut providers = Vec::with_capacity(provider_records.len());
    for record in &provider_records {
        let field = |name: &str| portable_typed_record_field(Some(&record.descriptor), name);
        let token = portable_string(field("token"), "provider token")?;
        let qualifier = match portable_string(field("qualifier"), "provider qualifier")? {
            "" => None,
            value => Some(
                zirk_decorators::ProviderQualifier::new(value)
                    .map_err(|error| ProjectError(error.to_string()))?,
            ),
        };
        let scope = match portable_string(field("scope"), "provider scope")? {
            "application" => zirk_decorators::ProviderScope::Application,
            "request" => zirk_decorators::ProviderScope::Request,
            "transient" => zirk_decorators::ProviderScope::Transient,
            other => {
                return Err(ProjectError(format!(
                    "provider `{}` declares unsupported scope `{other}`",
                    record.target_name
                )));
            }
        };
        let implementation = portable_declaration_reference(&record.target)?;
        let factory_name = portable_string(field("factory"), "provider factory")?;
        let factory = if factory_name.is_empty() {
            None
        } else {
            let candidate = provider_records.iter().find(|candidate| {
                candidate.target.package == record.target.package
                    && candidate.target.module == record.target.module
                    && candidate.target.declaration == factory_name
            });
            Some(portable_declaration_reference(
                &candidate
                    .ok_or_else(|| {
                        ProjectError(format!(
                            "provider `{}` references unavailable factory `{factory_name}` in package metadata",
                            record.target_name
                        ))
                    })?
                    .target,
            )?)
        };
        let dependencies = portable_provider_dependencies(record, field("dependencies"))?;
        providers.push(zirk_decorators::ProviderDescriptor {
            token: zirk_decorators::ProviderToken::new(token)
                .map_err(|error| ProjectError(error.to_string()))?,
            qualifier,
            implementation,
            factory,
            scope,
            dependencies,
        });
    }
    zirk_decorators::resolve_provider_graph(&providers)
        .map_err(|error| ProjectError(error.to_string()))
}

fn portable_typed_record_field<'a>(
    value: Option<&'a PortableFrameworkValue>,
    name: &str,
) -> Option<&'a PortableFrameworkValue> {
    let PortableFrameworkValue::TypedRecord { fields, .. } = value? else {
        return None;
    };
    fields
        .iter()
        .find_map(|(field, value)| (field == name).then_some(value))
}

fn portable_string<'a>(
    value: Option<&'a PortableFrameworkValue>,
    field: &str,
) -> Result<&'a str, ProjectError> {
    match value {
        Some(PortableFrameworkValue::String(value)) => Ok(value),
        _ => Err(ProjectError(format!(
            "portable provider metadata is missing string field `{field}`"
        ))),
    }
}

fn portable_declaration_reference(
    reference: &PortableFrameworkReference,
) -> Result<zirk_decorators::DeclarationReference, ProjectError> {
    let decoded = zirk_decorators::DeclarationReference::compiler_generated(
        reference.package.clone(),
        reference.module.clone(),
        reference.declaration.clone(),
        reference.source_anchor.clone(),
        reference.visibility.clone(),
        reference.contract_fingerprint.clone(),
    );
    if decoded.stable_id() != reference.id {
        return Err(ProjectError(format!(
            "portable framework reference for `{}` failed integrity validation",
            reference.declaration
        )));
    }
    Ok(decoded)
}

fn portable_provider_dependencies(
    provider: &PortableFrameworkRecord,
    value: Option<&PortableFrameworkValue>,
) -> Result<Vec<zirk_decorators::ProviderDependency>, ProjectError> {
    let values = match value {
        Some(PortableFrameworkValue::Sequence(values)) => values.as_slice(),
        Some(PortableFrameworkValue::String(value)) if value.is_empty() => &[],
        _ => {
            return Err(ProjectError(format!(
                "provider `{}` dependencies must be a sequence of typed provider tokens",
                provider.target_name
            )));
        }
    };
    let target_metadata = match &provider.target_metadata {
        PortableFrameworkValue::Record(fields) => fields,
        _ => {
            return Err(ProjectError(format!(
                "provider `{}` has no typed target snapshot",
                provider.target_name
            )));
        }
    };
    let parameters = match target_metadata.get(16) {
        Some(PortableFrameworkValue::Sequence(parameters)) => parameters,
        _ => {
            return Err(ProjectError(format!(
                "provider `{}` target snapshot has no parameter list",
                provider.target_name
            )));
        }
    };
    if values.len() > parameters.len() {
        return Err(ProjectError(format!(
            "provider `{}` declares {} dependencies for {} typed parameters",
            provider.target_name,
            values.len(),
            parameters.len()
        )));
    }
    for (position, parameter) in parameters.iter().enumerate().skip(values.len()) {
        let PortableFrameworkValue::Record(fields) = parameter else {
            return Err(ProjectError(format!(
                "provider `{}` parameter {position} has malformed target metadata",
                provider.target_name
            )));
        };
        let can_be_omitted = [5, 6, 7].into_iter().any(|index| {
            matches!(
                fields.get(index),
                Some(PortableFrameworkValue::Boolean(true))
            )
        });
        if !can_be_omitted {
            let name = fields
                .first()
                .and_then(|value| match value {
                    PortableFrameworkValue::String(name) => Some(name.as_str()),
                    _ => None,
                })
                .unwrap_or("<unknown>");
            return Err(ProjectError(format!(
                "provider `{}` has required parameter `{name}` at position {position} without a typed provider dependency",
                provider.target_name
            )));
        }
    }
    values
        .iter()
        .enumerate()
        .map(|(position, value)| {
            let token = match value {
                PortableFrameworkValue::String(token) => token.as_str(),
                _ => {
                    return Err(ProjectError(format!(
                        "provider `{}` dependency at position {position} is not a token string",
                        provider.target_name
                    )));
                }
            };
            let parameter_fields = match &parameters[position] {
                PortableFrameworkValue::Record(fields) if fields.len() >= 2 => fields,
                _ => {
                    return Err(ProjectError(format!(
                        "provider `{}` parameter {position} has malformed target metadata",
                        provider.target_name
                    )));
                }
            };
            let parameter_name = portable_string(parameter_fields.first(), "parameter name")?;
            let type_name = portable_string(parameter_fields.get(1), "parameter type")?;
            if token != type_name {
                return Err(ProjectError(format!(
                    "provider `{}` parameter `{parameter_name}` has type `{type_name}` but declares dependency token `{token}`",
                    provider.target_name
                )));
            }
            let parameter = zirk_decorators::DeclarationReference::compiler_generated(
                provider.target.package.clone(),
                provider.target.module.clone(),
                format!("{}::{parameter_name}", provider.target.declaration),
                format!("{}:parameter:{position}", provider.target.source_anchor),
                "private",
                format!("sha256:{:x}", Sha256::digest(type_name.as_bytes())),
            );
            Ok(zirk_decorators::ProviderDependency {
                position: u32::try_from(position).map_err(|_| {
                    ProjectError("provider dependency position exceeds the supported range".into())
                })?,
                parameter,
                token: zirk_decorators::ProviderToken::new(token)
                    .map_err(|error| ProjectError(error.to_string()))?,
                qualifier: None,
            })
        })
        .collect()
}

fn valid_zirk_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    chars
        .next()
        .is_some_and(|first| first == '_' || first.is_alphabetic())
        && chars.all(|character| character == '_' || character.is_alphanumeric())
}

fn valid_import_source_path(kind: &str, path: &str) -> bool {
    if path.is_empty() || path.contains(['\\', '\0']) {
        return false;
    }
    match kind {
        "local" => {
            let parsed = Path::new(path);
            !path.contains(':')
                && !parsed.is_absolute()
                && parsed.components().all(|component| {
                    matches!(
                        component,
                        Component::Normal(_) | Component::CurDir | Component::ParentDir
                    )
                })
                && parsed
                    .components()
                    .any(|component| matches!(component, Component::Normal(_)))
        }
        "package" => {
            let mut parts = path.split("::");
            let package = parts.next().unwrap_or_default();
            let module = parts.next();
            parts.next().is_none()
                && package.split('.').all(valid_zirk_identifier)
                && module.is_none_or(|module| {
                    !module.is_empty() && module.split('.').all(valid_zirk_identifier)
                })
        }
        _ => false,
    }
}

fn local_import_stays_in_package(source_file: &str, path: &str) -> bool {
    let mut depth = Path::new(source_file)
        .parent()
        .map(|parent| {
            parent
                .components()
                .filter(|component| matches!(component, Component::Normal(_)))
                .count()
        })
        .unwrap_or_default();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    depth > 0
}

fn validate_source_map(
    source_map: &PortableSourceMap,
    artifact: &VerifiedArtifact,
) -> Result<(), ProjectError> {
    if source_map.files.is_empty() {
        return Err(ProjectError("`.zpkg` source map is empty".into()));
    }
    let mut previous: Option<&str> = None;
    for file in &source_map.files {
        validate_entry_path(&file.path)?;
        if file.path.starts_with("sources/") || !file.path.ends_with(".zrk") {
            return Err(ProjectError(format!(
                "`.zpkg` source map path `{}` is not a normalized source identity",
                file.path
            )));
        }
        if previous.is_some_and(|previous| previous >= file.path.as_str()) {
            return Err(ProjectError(
                "`.zpkg` source map is not uniquely sorted".into(),
            ));
        }
        if !is_sha256(&file.sha256) {
            return Err(ProjectError(format!(
                "`.zpkg` source map has an invalid digest for `{}`",
                file.path
            )));
        }
        previous = Some(&file.path);
    }
    for entry in &artifact.index.entries {
        if entry.kind == "source" || entry.path.starts_with("sources/") {
            return Err(ProjectError(format!(
                "`.zpkg` must not contain source payload `{}`",
                entry.path
            )));
        }
    }
    Ok(())
}

fn validate_portable_generic_templates(
    generic_sources: &[PortableGenericSourceFile],
    templates: &[PortableGenericTemplate],
    source_map: &PortableSourceMap,
    source_paths: &std::collections::BTreeSet<&str>,
) -> Result<(), ProjectError> {
    let source_lengths = source_map
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.length))
        .collect::<BTreeMap<_, _>>();
    let mut files = BTreeMap::<u32, (&str, u64)>::new();
    let mut previous_path: Option<&str> = None;
    for (index, source) in generic_sources.iter().enumerate() {
        validate_entry_path(&source.path)?;
        if !source.path.ends_with(".zrk")
            || !source_paths.contains(source.path.as_str())
            || source.length > MAX_ENTRY_BYTES as u64
            || source.file_id != index as u32
            || previous_path.is_some_and(|previous| previous >= source.path.as_str())
            || source_lengths.get(source.path.as_str()) != Some(&source.length)
        {
            return Err(ProjectError(format!(
                "`.zpkg` generic source map has an invalid identity for `{}`",
                source.path
            )));
        }
        files.insert(source.file_id, (&source.path, source.length));
        previous_path = Some(&source.path);
    }
    if templates.is_empty() != generic_sources.is_empty() {
        return Err(ProjectError(
            "`.zpkg` generic source map and template list must either both be empty or both be populated".into(),
        ));
    }
    let mut previous_key = None;
    for template in templates {
        let Some((source_file, _)) = files.get(&template.source_file_id) else {
            return Err(ProjectError(format!(
                "`.zpkg` generic template `{}` refers to an unmapped file id",
                template.name
            )));
        };
        if *source_file != template.source_file
            || !source_paths.contains(template.source_file.as_str())
            || template.name.is_empty()
            || template
                .module_path
                .iter()
                .any(|part| part.is_empty() || part.contains(['/', '\\', ':']))
        {
            return Err(ProjectError(format!(
                "`.zpkg` generic template `{}` has an invalid source or module identity",
                template.name
            )));
        }
        let key = (
            &template.module_path,
            &template.owner,
            &template.name,
            &template.source_file,
            template.source_file_id,
            template.constructor_index,
        );
        if previous_key
            .as_ref()
            .is_some_and(|previous| previous >= &key)
        {
            return Err(ProjectError(
                "`.zpkg` generic templates are not uniquely sorted".into(),
            ));
        }
        previous_key = Some(key);
        match &template.declaration {
            PortableGenericDeclaration::Function(function)
                if function.name.name == template.name
                    && template.owner.is_none()
                    && template.constructor_index.is_none()
                    && !function.type_params.is_empty() => {}
            PortableGenericDeclaration::ClassMethod(method)
                if method.name.name == template.name
                    && template.owner.is_some()
                    && template.constructor_index.is_none()
                    && method.body.is_some() => {}
            PortableGenericDeclaration::Constructor(_)
                if template.name == "construct"
                    && template.owner.is_some()
                    && template.constructor_index.is_some() => {}
            PortableGenericDeclaration::ContractMethod(method)
                if method.name.name == template.name
                    && template.owner.is_some()
                    && template.constructor_index.is_none()
                    && method.body.is_some() => {}
            _ => {
                return Err(ProjectError(format!(
                    "`.zpkg` generic template `{}` has an invalid declaration shape",
                    template.name
                )));
            }
        }
        let ast = serde_json::to_value(&template.declaration).map_err(|error| {
            ProjectError(format!(
                "could not inspect `.zpkg` generic template: {error}"
            ))
        })?;
        validate_generic_template_spans(&ast, &files)?;
    }
    Ok(())
}

fn validate_generic_template_spans(
    value: &serde_json::Value,
    files: &BTreeMap<u32, (&str, u64)>,
) -> Result<(), ProjectError> {
    match value {
        serde_json::Value::Array(values) => {
            for value in values {
                validate_generic_template_spans(value, files)?;
            }
        }
        serde_json::Value::Object(fields) => {
            if let Some(file) = fields.get("file").and_then(serde_json::Value::as_u64) {
                let Some((path, length)) = files.get(&(file as u32)) else {
                    return Err(ProjectError(format!(
                        "`.zpkg` generic template span refers to unknown file id {file}"
                    )));
                };
                let start = fields
                    .get("start")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| {
                        ProjectError("`.zpkg` generic template span has no start offset".into())
                    })?;
                let end = fields
                    .get("end")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or_else(|| {
                        ProjectError("`.zpkg` generic template span has no end offset".into())
                    })?;
                if start > end || end > *length {
                    return Err(ProjectError(format!(
                        "`.zpkg` generic template span exceeds source-map file `{path}`"
                    )));
                }
            }
            for value in fields.values() {
                validate_generic_template_spans(value, files)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_provenance(origins: &[PortableDecoratorOrigin]) -> Result<(), ProjectError> {
    let mut by_id = HashMap::with_capacity(origins.len());
    for origin in origins {
        if !is_sha256(&origin.id) || by_id.insert(origin.id.as_str(), origin).is_some() {
            return Err(ProjectError(
                "`.zpkg` provenance has an invalid or duplicate origin id".into(),
            ));
        }
        if origin.decorator_name.is_empty()
            || origin.target_identity.is_empty()
            || origin.target_name.is_empty()
            || origin.operation.is_empty()
            || !matches!(
                origin.target_kind.as_str(),
                "class" | "attribute" | "function" | "method" | "parameter"
            )
            || origin.phase.is_empty()
        {
            return Err(ProjectError(
                "`.zpkg` provenance contains incomplete origin metadata".into(),
            ));
        }
        for range in [
            &origin.decorator_declaration,
            &origin.application,
            &origin.generated_range,
            &origin.original_range,
        ] {
            validate_entry_path(&range.file)?;
            if range.start > range.end {
                return Err(ProjectError("`.zpkg` provenance range is inverted".into()));
            }
        }
    }
    for origin in origins {
        if origin
            .parent
            .as_ref()
            .is_some_and(|parent| !by_id.contains_key(parent.as_str()) || parent == &origin.id)
        {
            return Err(ProjectError(format!(
                "`.zpkg` provenance `{}` refers to a missing parent",
                origin.id
            )));
        }
    }
    zirk_package_core::validate_provenance_chains(
        origins.iter().map(|origin| origin.id.as_str()),
        |id| {
            let origin = by_id.get(id)?;
            Some((origin.parent.as_deref(), origin.expansion_round))
        },
    )
    .map_err(ProjectError)
}

fn is_sha256(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The path of `source` below `root`. The two may be spelled differently for
/// the same place, such as with and without the verbatim prefix of Windows.
#[cfg(feature = "backend")]
fn path_below(source: &str, root: &str) -> Option<String> {
    let (source, root) = (Path::new(source), Path::new(root));
    let relative = match source.strip_prefix(root) {
        Ok(relative) => relative.to_path_buf(),
        Err(_) => source
            .canonicalize()
            .ok()?
            .strip_prefix(root.canonicalize().ok()?)
            .ok()?
            .to_path_buf(),
    };
    Some(relative.to_string_lossy().replace('\\', "/"))
}

#[cfg(feature = "backend")]
fn remap_local_range(
    range: zirk_decorators::PortableSourceRange,
    sources: &zirk_diagnostics::SourceMap,
    package: &str,
) -> PortableSourceRange {
    let mut start_line = 0;
    let mut start_column = 0;
    for (file_id, source) in sources.files() {
        let Some(identity) = source.identity() else {
            continue;
        };
        if identity.package != package
            && !(identity.package == "local" && range.file.starts_with("local/"))
        {
            continue;
        }
        let Some(relative) = path_below(source.name(), &identity.package_root) else {
            continue;
        };
        let expected = format!("{package}/{relative}");
        let local_relative = range.file.strip_prefix("local/");
        if range.file == expected || local_relative == Some(relative.as_str()) {
            (start_line, start_column) = sources.file(file_id).line_column(range.start);
            break;
        }
    }
    let mut range = PortableSourceRange {
        file: range.file,
        start: range.start,
        end: range.end,
        start_line,
        start_column,
    };
    if let Some(path) = range.file.strip_prefix("local/") {
        range.file = format!("{package}/{path}");
    }
    range
}

fn normalize_relative_path(path: &Path) -> Result<PathBuf, ProjectError> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            _ => {
                return Err(ProjectError(
                    "package source path is not package-relative".into(),
                ));
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(ProjectError("package source path is empty".into()));
    }
    Ok(normalized)
}

/// What `path` itself is, if it exists. A link is refused: it could publish a
/// file from outside the package.
#[cfg(feature = "backend")]
fn documentation_kind(path: &Path) -> Result<Option<std::fs::FileType>, ProjectError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(ProjectError(format!(
            "package documentation `{}` is a symbolic link; replace it with a copy of the file",
            path.display()
        ))),
        Ok(metadata) => Ok(Some(metadata.file_type())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ProjectError(format!(
            "could not inspect package documentation: {error}"
        ))),
    }
}

#[cfg(feature = "backend")]
fn collect_package_documentation(
    root: &Path,
    entries: &mut BTreeMap<String, (String, Vec<u8>)>,
) -> Result<(), ProjectError> {
    fn read_file(
        root: &Path,
        path: &Path,
        entries: &mut BTreeMap<String, (String, Vec<u8>)>,
    ) -> Result<(), ProjectError> {
        let relative = path
            .strip_prefix(root)
            .map_err(|_| ProjectError("documentation path escaped package root".into()))?;
        let relative = normalize_relative_path(relative)?;
        let package_path = format!("docs/{}", relative.display());
        validate_entry_path(&package_path)?;
        let bytes = std::fs::read(path).map_err(|error| {
            ProjectError(format!("could not read package documentation: {error}"))
        })?;
        entries.insert(package_path, ("documentation".into(), bytes));
        Ok(())
    }
    fn read_tree(
        root: &Path,
        directory: &Path,
        entries: &mut BTreeMap<String, (String, Vec<u8>)>,
    ) -> Result<(), ProjectError> {
        if documentation_kind(directory)?.is_none() {
            return Ok(());
        }
        let mut stack = vec![directory.to_path_buf()];
        while let Some(current) = stack.pop() {
            for item in std::fs::read_dir(&current).map_err(|error| {
                ProjectError(format!("could not inspect package documentation: {error}"))
            })? {
                let item = item.map_err(|error| {
                    ProjectError(format!("could not inspect package documentation: {error}"))
                })?;
                let kind = item.file_type().map_err(|error| {
                    ProjectError(format!("could not inspect package documentation: {error}"))
                })?;
                if kind.is_symlink() {
                    return Err(ProjectError(
                        "package documentation cannot contain symbolic links".into(),
                    ));
                }
                if kind.is_dir() {
                    stack.push(item.path());
                } else if kind.is_file() {
                    read_file(root, &item.path(), entries)?;
                }
            }
        }
        Ok(())
    }
    read_tree(root, &root.join("docs"), entries)?;
    for name in ["README.md", "LICENSE", "LICENSE.md", "COPYING"] {
        let path = root.join(name);
        if documentation_kind(&path)?.is_some_and(|kind| kind.is_file()) {
            let bytes = std::fs::read(&path).map_err(|error| {
                ProjectError(format!("could not read package documentation: {error}"))
            })?;
            entries.insert(name.to_owned(), ("documentation".into(), bytes));
        }
    }
    Ok(())
}

fn collect_api_program(
    program: &zirk_ast::Program,
    checked: &zirk_sema::CheckedProgram,
    sources: &zirk_diagnostics::SourceMap,
    origins: &[zirk_decorators::ExpansionOrigin],
    documentation: &BTreeMap<String, String>,
    module_path: &[String],
    output: &mut Vec<TypedApiDeclaration>,
) {
    for function in program.functions.iter().filter(|function| function.shared) {
        let Some(signature) = checked.functions.get(&function.name.name) else {
            continue;
        };
        let parameters = signature
            .params
            .iter()
            .enumerate()
            .map(|(index, parameter)| TypedApiParameter {
                name: function
                    .params
                    .get(index)
                    .map_or_else(|| parameter.name.clone(), |source| source.name.name.clone()),
                ty: checked.describe_type(parameter.ty),
                optional: function
                    .params
                    .get(index)
                    .is_some_and(|source| source.optional),
                variadic: parameter.variadic,
                has_default: parameter.has_default,
                default_value: function
                    .params
                    .get(index)
                    .and_then(|source| source.default.as_ref())
                    .and_then(portable_literal_expr),
                promoted_visibility: None,
                promoted_mutability: None,
            })
            .collect::<Vec<_>>();
        let type_parameters =
            api_checked_type_parameters(&function.type_params, &signature.type_params, checked);
        let returns = checked.describe_type(signature.returns);
        let throws = signature
            .throws
            .iter()
            .map(|ty| checked.describe_type(*ty))
            .collect::<Vec<_>>();
        let capabilities = checked
            .callable_capability_effects
            .get(&function.name.span)
            .map(|effects| effects.iter().cloned().collect())
            .unwrap_or_default();
        let signature_text = format!(
            "fn {}{}({}) -> {}{}",
            function.name.name,
            api_generic_suffix(&type_parameters),
            api_parameters_text(&parameters),
            returns,
            api_throws_suffix(&throws),
        );
        output.push(TypedApiDeclaration {
            kind: "function".into(),
            name: function.name.name.clone(),
            module_path: module_path.to_vec(),
            visibility: "public".into(),
            signature: signature_text,
            type_parameters,
            parameters,
            returns: Some(returns),
            throws,
            capabilities,
            mutability: None,
            is_static: false,
            extends: None,
            implements: Vec::new(),
            members: Vec::new(),
            variants: Vec::new(),
            documentation: documentation
                .get(&format!("fn {}", function.name.name))
                .cloned()
                .or_else(|| doc_comment(sources, function.span)),
            source: portable_range(sources, function.span),
            generated_by: origins_for_span(sources, origins, function.span),
        });
    }
    for class in program.classes.iter().filter(|class| class.shared) {
        output.push(api_class(
            class,
            checked,
            sources,
            origins,
            documentation,
            module_path,
        ));
        for nested in &class.nested {
            if nested.shared {
                output.push(api_class(
                    nested,
                    checked,
                    sources,
                    origins,
                    documentation,
                    module_path,
                ));
            }
        }
    }
    for contract in program.contracts.iter().filter(|contract| contract.shared) {
        output.push(api_contract(
            contract,
            checked,
            sources,
            origins,
            documentation,
            module_path,
        ));
    }
    for enumeration in program
        .enums
        .iter()
        .filter(|enumeration| enumeration.shared)
    {
        output.push(api_enum(
            enumeration,
            sources,
            origins,
            documentation,
            module_path,
        ));
    }
    for alias in program.type_aliases.iter().filter(|alias| alias.shared) {
        output.push(api_alias(
            alias,
            sources,
            origins,
            documentation,
            module_path,
        ));
    }
    for module in &program.modules {
        let mut nested_path = module_path.to_vec();
        nested_path.push(module.name.name.clone());
        collect_api_program(
            &module.body,
            checked,
            sources,
            origins,
            documentation,
            &nested_path,
            output,
        );
    }
}

fn api_class(
    class: &ClassDecl,
    checked: &zirk_sema::CheckedProgram,
    sources: &zirk_diagnostics::SourceMap,
    origins: &[zirk_decorators::ExpansionOrigin],
    documentation: &BTreeMap<String, String>,
    module_path: &[String],
) -> TypedApiDeclaration {
    let mut members = Vec::new();
    let checked_class = checked.classes.iter().find(|info| info.span == class.span);
    for field in class
        .fields
        .iter()
        .filter(|field| field.visibility == zirk_ast::Visibility::Public)
    {
        let field_info = checked_class.and_then(|info| {
            info.fields
                .iter()
                .find(|candidate| candidate.span == field.span && candidate.name == field.name.name)
        });
        let ty = field_info.map_or_else(
            || type_ref_text(&field.ty),
            |info| checked.describe_type(info.ty),
        );
        let mutability = field_info.map_or(field.mutability, |info| info.mutability);
        members.push(TypedApiMember {
            kind: "field".into(),
            name: field.name.name.clone(),
            visibility: field.visibility.as_str().into(),
            signature: format!(
                "{}{}: {}",
                if field.is_static { "static " } else { "" },
                field.name.name,
                ty
            ),
            parameters: Vec::new(),
            returns: Some(ty),
            throws: Vec::new(),
            capabilities: Vec::new(),
            type_parameters: Vec::new(),
            mutability: Some(
                match mutability {
                    zirk_ast::Mutability::Mutable => "mutable",
                    zirk_ast::Mutability::Immutable => "immutable",
                    zirk_ast::Mutability::Strict => "strict",
                }
                .into(),
            ),
            is_static: field.is_static,
            has_default: field.default.is_some(),
            default_value: field.default.as_ref().and_then(portable_literal_expr),
            is_abstract: false,
            is_override: false,
            is_final: false,
            constructor_index: None,
            source: portable_range(sources, field.span),
            generated_by: origins_for_span(sources, origins, field.span),
        });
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
        let field_info = checked_class.and_then(|info| {
            info.fields.iter().find(|candidate| {
                candidate.span == parameter.name.span && candidate.name == parameter.name.name
            })
        });
        let ty = field_info.map_or_else(
            || type_ref_text(&parameter.ty),
            |info| checked.describe_type(info.ty),
        );
        let mutability = field_info.map_or(promoted.mutability, |info| info.mutability);
        members.push(TypedApiMember {
            kind: "field".into(),
            name: parameter.name.name.clone(),
            visibility: promoted.visibility.as_str().into(),
            signature: format!("{}: {ty}", parameter.name.name),
            parameters: Vec::new(),
            returns: Some(ty),
            throws: Vec::new(),
            capabilities: Vec::new(),
            type_parameters: Vec::new(),
            mutability: Some(
                match mutability {
                    zirk_ast::Mutability::Mutable => "mutable",
                    zirk_ast::Mutability::Immutable => "immutable",
                    zirk_ast::Mutability::Strict => "strict",
                }
                .into(),
            ),
            is_static: false,
            has_default: false,
            default_value: None,
            is_abstract: false,
            is_override: false,
            is_final: false,
            constructor_index: None,
            source: portable_range(sources, parameter.name.span),
            generated_by: origins_for_span(sources, origins, parameter.name.span),
        });
    }
    for method in class
        .methods
        .iter()
        .filter(|method| method.visibility == zirk_ast::Visibility::Public)
    {
        let method_info = checked_class.and_then(|info| {
            info.methods.iter().find(|candidate| {
                candidate.span == method.span && candidate.name == method.name.name
            })
        });
        let parameters = method_info.map_or_else(
            || api_source_parameters(&method.params),
            |info| api_resolved_parameters(&method.params, &info.params, checked),
        );
        let throws: Vec<String> = method_info.map_or_else(
            || {
                method
                    .throws
                    .as_ref()
                    .map(|ty| type_ref_text(ty).split(" | ").map(str::to_owned).collect())
                    .unwrap_or_default()
            },
            |info| {
                info.throws
                    .iter()
                    .map(|ty| checked.describe_type(*ty))
                    .collect()
            },
        );
        let returns = method_info.map_or_else(
            || method.return_type.as_ref().map(type_ref_text),
            |info| Some(checked.describe_type(info.returns)),
        );
        let capabilities = checked
            .callable_capability_effects
            .get(&method.span)
            .map(|effects| effects.iter().cloned().collect())
            .unwrap_or_default();
        members.push(TypedApiMember {
            kind: "method".into(),
            name: method.name.name.clone(),
            visibility: method.visibility.as_str().into(),
            signature: format!(
                "{}fn {}{}({}) -> {}{}",
                if method.is_static { "static " } else { "" },
                method.name.name,
                api_generic_suffix(&method_info.map_or_else(
                    || api_type_parameters(&method.type_params),
                    |info| {
                        api_checked_type_parameters(&method.type_params, &info.type_params, checked)
                    },
                )),
                api_parameters_text(&parameters),
                returns.clone().unwrap_or_else(|| "<inferred>".into()),
                api_throws_suffix(&throws),
            ),
            parameters,
            returns,
            throws,
            capabilities,
            type_parameters: method_info.map_or_else(
                || api_type_parameters(&method.type_params),
                |info| api_checked_type_parameters(&method.type_params, &info.type_params, checked),
            ),
            mutability: None,
            is_static: method.is_static,
            has_default: false,
            default_value: None,
            is_abstract: method.is_abstract || method.body.is_none(),
            is_override: method.is_override,
            is_final: method.is_final,
            constructor_index: None,
            source: portable_range(sources, method.span),
            generated_by: origins_for_span(sources, origins, method.span),
        });
    }
    for constructor in class
        .constructors
        .iter()
        .filter(|constructor| constructor.visibility == zirk_ast::Visibility::Public)
    {
        let constructor_index = class
            .constructors
            .iter()
            .position(|candidate| candidate.span == constructor.span);
        let parameters = constructor_index
            .and_then(|index| checked_class.and_then(|info| info.constructors.get(index)))
            .map_or_else(
                || api_source_parameters(&constructor.params),
                |infos| api_resolved_parameters(&constructor.params, infos, checked),
            );
        let throws: Vec<String> = constructor_index
            .and_then(|index| checked_class.and_then(|info| info.constructor_throws.get(index)))
            .map(|infos| infos.iter().map(|ty| checked.describe_type(*ty)).collect())
            .unwrap_or_default();
        let capabilities = checked
            .callable_capability_effects
            .get(&constructor.span)
            .map(|effects| effects.iter().cloned().collect())
            .unwrap_or_default();
        members.push(TypedApiMember {
            kind: "constructor".into(),
            name: "construct".into(),
            visibility: constructor.visibility.as_str().into(),
            signature: format!(
                "construct({}){}",
                api_parameters_text(&parameters),
                api_throws_suffix(&throws)
            ),
            parameters,
            returns: Some(class.name.name.clone()),
            throws,
            capabilities,
            type_parameters: Vec::new(),
            mutability: None,
            is_static: false,
            has_default: false,
            default_value: None,
            is_abstract: false,
            is_override: false,
            is_final: false,
            constructor_index: constructor_index.map(|index| index as u32),
            source: portable_range(sources, constructor.span),
            generated_by: origins_for_span(sources, origins, constructor.span),
        });
    }
    let type_parameters = checked_class.map_or_else(
        || api_type_parameters(&class.type_params),
        |info| api_checked_type_parameters(&class.type_params, &info.type_params, checked),
    );
    TypedApiDeclaration {
        kind: "class".into(),
        name: class.name.name.clone(),
        module_path: module_path.to_vec(),
        visibility: "public".into(),
        signature: format!(
            "{}{} {}{}",
            class.kind.as_str(),
            if class.is_final { " final" } else { "" },
            class.name.name,
            api_generic_suffix(&type_parameters)
        ),
        type_parameters,
        parameters: Vec::new(),
        returns: None,
        throws: Vec::new(),
        capabilities: Vec::new(),
        mutability: None,
        is_static: false,
        extends: class.extends.as_ref().map(|base| base.name.clone()),
        implements: class.implements.iter().map(type_ref_text).collect(),
        members,
        variants: Vec::new(),
        documentation: documentation
            .get(&format!("class {}", class.name.name))
            .cloned()
            .or_else(|| doc_comment(sources, class.span)),
        source: portable_range(sources, class.span),
        generated_by: origins_for_span(sources, origins, class.span),
    }
}

fn api_contract(
    contract: &ContractDecl,
    checked: &zirk_sema::CheckedProgram,
    sources: &zirk_diagnostics::SourceMap,
    origins: &[zirk_decorators::ExpansionOrigin],
    documentation: &BTreeMap<String, String>,
    module_path: &[String],
) -> TypedApiDeclaration {
    let mut members = Vec::new();
    let checked_contract = checked
        .contracts
        .iter()
        .find(|info| info.span == contract.span);
    for property in &contract.properties {
        let property_info = checked_contract.and_then(|info| {
            info.properties.iter().find(|candidate| {
                candidate.span == property.span && candidate.name == property.name.name
            })
        });
        let ty = property_info.map_or_else(
            || type_ref_text(&property.ty),
            |info| checked.describe_type(info.ty),
        );
        let mutability = property_info.map_or(property.mutability, |info| info.mutability);
        members.push(TypedApiMember {
            kind: "property".into(),
            name: property.name.name.clone(),
            visibility: "public".into(),
            signature: format!("{}: {ty}", property.name.name),
            parameters: Vec::new(),
            returns: Some(ty),
            throws: Vec::new(),
            capabilities: Vec::new(),
            type_parameters: Vec::new(),
            mutability: Some(
                match mutability {
                    zirk_ast::Mutability::Mutable => "mutable",
                    zirk_ast::Mutability::Immutable => "immutable",
                    zirk_ast::Mutability::Strict => "strict",
                }
                .into(),
            ),
            is_static: false,
            has_default: false,
            default_value: None,
            is_abstract: false,
            is_override: false,
            is_final: false,
            constructor_index: None,
            source: portable_range(sources, property.span),
            generated_by: origins_for_span(sources, origins, property.span),
        });
    }
    for method in &contract.methods {
        let method_info = checked_contract.and_then(|info| {
            info.methods.iter().find(|candidate| {
                candidate.span == method.span && candidate.name == method.name.name
            })
        });
        let parameters = method_info.map_or_else(
            || api_source_parameters(&method.params),
            |info| api_resolved_parameters(&method.params, &info.params, checked),
        );
        let throws: Vec<String> = method_info.map_or_else(
            || {
                method
                    .throws
                    .as_ref()
                    .map(|ty| type_ref_text(ty).split(" | ").map(str::to_owned).collect())
                    .unwrap_or_default()
            },
            |info| {
                info.throws
                    .iter()
                    .map(|ty| checked.describe_type(*ty))
                    .collect()
            },
        );
        let returns = method_info.map_or_else(
            || method.return_type.as_ref().map(type_ref_text),
            |info| Some(checked.describe_type(info.returns)),
        );
        let capabilities = checked
            .callable_capability_effects
            .get(&method.span)
            .map(|effects| effects.iter().cloned().collect())
            .unwrap_or_default();
        members.push(TypedApiMember {
            kind: "method".into(),
            name: method.name.name.clone(),
            visibility: "public".into(),
            signature: format!(
                "fn {}{}({}) -> {}{}",
                method.name.name,
                api_generic_suffix(&method_info.map_or_else(
                    || api_type_parameters(&method.type_params),
                    |info| {
                        api_checked_type_parameters(&method.type_params, &info.type_params, checked)
                    },
                )),
                api_parameters_text(&parameters),
                returns.clone().unwrap_or_else(|| "<inferred>".into()),
                api_throws_suffix(&throws),
            ),
            parameters,
            returns,
            throws,
            capabilities,
            type_parameters: method_info.map_or_else(
                || api_type_parameters(&method.type_params),
                |info| api_checked_type_parameters(&method.type_params, &info.type_params, checked),
            ),
            mutability: None,
            is_static: method.is_static,
            has_default: false,
            default_value: None,
            is_abstract: false,
            is_override: false,
            is_final: false,
            constructor_index: None,
            source: portable_range(sources, method.span),
            generated_by: origins_for_span(sources, origins, method.span),
        });
    }
    let type_parameters = checked_contract.map_or_else(
        || api_type_parameters(&contract.type_params),
        |info| api_checked_type_parameters(&contract.type_params, &info.type_params, checked),
    );
    TypedApiDeclaration {
        kind: contract.kind.as_str().into(),
        name: contract.name.name.clone(),
        module_path: module_path.to_vec(),
        visibility: "public".into(),
        signature: format!(
            "{} {}{}",
            contract.kind.as_str(),
            contract.name.name,
            api_generic_suffix(&type_parameters)
        ),
        type_parameters,
        parameters: Vec::new(),
        returns: None,
        throws: Vec::new(),
        capabilities: Vec::new(),
        mutability: None,
        is_static: false,
        extends: None,
        implements: contract.implements.iter().map(type_ref_text).collect(),
        members,
        variants: Vec::new(),
        documentation: documentation
            .get(&format!("class {}", contract.name.name))
            .cloned()
            .or_else(|| doc_comment(sources, contract.span)),
        source: portable_range(sources, contract.span),
        generated_by: origins_for_span(sources, origins, contract.span),
    }
}

fn api_enum(
    enumeration: &EnumDecl,
    sources: &zirk_diagnostics::SourceMap,
    origins: &[zirk_decorators::ExpansionOrigin],
    documentation: &BTreeMap<String, String>,
    module_path: &[String],
) -> TypedApiDeclaration {
    let type_parameters = api_type_parameters(&enumeration.type_params);
    let variants = enumeration
        .variants
        .iter()
        .map(|variant| TypedApiVariant {
            name: variant.name.name.clone(),
            fields: variant
                .associated
                .iter()
                .map(|field| TypedApiParameter {
                    name: field.name.name.clone(),
                    ty: type_ref_text(&field.ty),
                    optional: false,
                    variadic: false,
                    has_default: false,
                    default_value: None,
                    promoted_visibility: None,
                    promoted_mutability: None,
                })
                .collect(),
        })
        .collect();
    TypedApiDeclaration {
        kind: "enum".into(),
        name: enumeration.name.name.clone(),
        module_path: module_path.to_vec(),
        visibility: "public".into(),
        signature: format!(
            "enum {}{}",
            enumeration.name.name,
            api_generic_suffix(&type_parameters)
        ),
        type_parameters,
        parameters: Vec::new(),
        returns: None,
        throws: Vec::new(),
        capabilities: Vec::new(),
        mutability: None,
        is_static: false,
        extends: None,
        implements: Vec::new(),
        members: Vec::new(),
        variants,
        documentation: documentation
            .get(&format!("enum {}", enumeration.name.name))
            .cloned()
            .or_else(|| doc_comment(sources, enumeration.span)),
        source: portable_range(sources, enumeration.span),
        generated_by: origins_for_span(sources, origins, enumeration.span),
    }
}

fn api_alias(
    alias: &TypeAliasDecl,
    sources: &zirk_diagnostics::SourceMap,
    origins: &[zirk_decorators::ExpansionOrigin],
    documentation: &BTreeMap<String, String>,
    module_path: &[String],
) -> TypedApiDeclaration {
    let type_parameters = api_type_parameters(&alias.type_params);
    TypedApiDeclaration {
        kind: "type".into(),
        name: alias.name.name.clone(),
        module_path: module_path.to_vec(),
        visibility: "public".into(),
        signature: format!(
            "type {}{} = {}",
            alias.name.name,
            api_generic_suffix(&type_parameters),
            type_ref_text(&alias.target)
        ),
        type_parameters,
        parameters: Vec::new(),
        returns: Some(type_ref_text(&alias.target)),
        throws: Vec::new(),
        capabilities: Vec::new(),
        mutability: None,
        is_static: false,
        extends: None,
        implements: Vec::new(),
        members: Vec::new(),
        variants: Vec::new(),
        documentation: documentation
            .get(&format!("type {}", alias.name.name))
            .cloned()
            .or_else(|| doc_comment(sources, alias.span)),
        source: portable_range(sources, alias.span),
        generated_by: origins_for_span(sources, origins, alias.span),
    }
}

fn api_source_parameters(parameters: &[zirk_ast::Param]) -> Vec<TypedApiParameter> {
    parameters
        .iter()
        .map(|parameter| TypedApiParameter {
            name: parameter.name.name.clone(),
            ty: type_ref_text(&parameter.ty),
            optional: parameter.optional,
            variadic: parameter.variadic,
            has_default: parameter.default.is_some(),
            default_value: parameter.default.as_ref().and_then(portable_literal_expr),
            promoted_visibility: parameter
                .promoted
                .map(|promoted| promoted.visibility.as_str().into()),
            promoted_mutability: parameter.promoted.map(|promoted| {
                match promoted.mutability {
                    zirk_ast::Mutability::Mutable => "mutable",
                    zirk_ast::Mutability::Immutable => "immutable",
                    zirk_ast::Mutability::Strict => "strict",
                }
                .into()
            }),
        })
        .collect()
}

fn api_resolved_parameters(
    source: &[zirk_ast::Param],
    checked: &[zirk_sema::ParamInfo],
    program: &zirk_sema::CheckedProgram,
) -> Vec<TypedApiParameter> {
    checked
        .iter()
        .enumerate()
        .map(|(index, parameter)| {
            let source_parameter = source.get(index);
            TypedApiParameter {
                name: source_parameter
                    .map_or_else(|| parameter.name.clone(), |source| source.name.name.clone()),
                ty: program.describe_type(parameter.ty),
                optional: source_parameter.is_some_and(|source| source.optional),
                variadic: parameter.variadic,
                has_default: parameter.has_default,
                default_value: source_parameter
                    .and_then(|source| source.default.as_ref())
                    .and_then(portable_literal_expr),
                promoted_visibility: source_parameter
                    .and_then(|source| source.promoted)
                    .map(|promoted| promoted.visibility.as_str().into()),
                promoted_mutability: source_parameter.and_then(|source| source.promoted).map(
                    |promoted| {
                        match promoted.mutability {
                            zirk_ast::Mutability::Mutable => "mutable",
                            zirk_ast::Mutability::Immutable => "immutable",
                            zirk_ast::Mutability::Strict => "strict",
                        }
                        .into()
                    },
                ),
            }
        })
        .collect()
}

fn portable_literal_expr(expression: &zirk_ast::Expr) -> Option<String> {
    Some(match expression {
        zirk_ast::Expr::Int(value) => value.value.to_string(),
        zirk_ast::Expr::Float(value) => {
            let mut literal = value.text.clone();
            if let Some(width) = &value.width {
                literal.push_str(width);
            }
            literal
        }
        zirk_ast::Expr::Duration(value) => format!("{}ns", value.nanos),
        zirk_ast::Expr::Bool(value) => value.value.to_string(),
        zirk_ast::Expr::Null(_) => "null".into(),
        zirk_ast::Expr::Str(value) => crate::component_templates::zirk_string_literal(&value.value),
        zirk_ast::Expr::Char(value) => {
            let escaped = value
                .value
                .replace('\\', "\\\\")
                .replace('\'', "\\'")
                .replace('\n', "\\n")
                .replace('\r', "\\r")
                .replace('\t', "\\t");
            format!("'{escaped}'")
        }
        zirk_ast::Expr::Unary(unary)
            if matches!(unary.op, zirk_ast::UnaryOp::Neg)
                && matches!(
                    &*unary.operand,
                    zirk_ast::Expr::Int(_) | zirk_ast::Expr::Float(_)
                ) =>
        {
            format!("-{}", portable_literal_expr(&unary.operand)?)
        }
        _ => return None,
    })
}

fn api_type_parameters(parameters: &[TypeParam]) -> Vec<TypedApiGenericParameter> {
    parameters
        .iter()
        .map(|parameter| TypedApiGenericParameter {
            name: parameter.name.name.clone(),
            variance: match parameter.variance {
                zirk_ast::Variance::Invariant => "invariant",
                zirk_ast::Variance::In => "in",
                zirk_ast::Variance::Out => "out",
            }
            .into(),
            constraints: parameter.constraints.iter().map(type_ref_text).collect(),
            default: parameter.default.as_ref().map(type_ref_text),
        })
        .collect()
}

fn api_checked_type_parameters(
    source: &[TypeParam],
    checked_ids: &[u32],
    program: &zirk_sema::CheckedProgram,
) -> Vec<TypedApiGenericParameter> {
    if checked_ids.is_empty() {
        return api_type_parameters(source);
    }
    checked_ids
        .iter()
        .enumerate()
        .filter_map(|(index, id)| {
            let info = program.type_params.get(*id as usize)?;
            let source_parameter = source.get(index);
            Some(TypedApiGenericParameter {
                name: info.name.clone(),
                variance: match info.variance {
                    zirk_ast::Variance::Invariant => "invariant",
                    zirk_ast::Variance::In => "in",
                    zirk_ast::Variance::Out => "out",
                }
                .into(),
                constraints: info
                    .constraints
                    .iter()
                    .map(|ty| program.describe_type(*ty))
                    .collect(),
                default: info
                    .default
                    .map(|ty| program.describe_type(ty))
                    .or_else(|| {
                        source_parameter
                            .and_then(|parameter| parameter.default.as_ref().map(type_ref_text))
                    }),
            })
        })
        .collect()
}

fn api_generic_suffix(parameters: &[TypedApiGenericParameter]) -> String {
    if parameters.is_empty() {
        return String::new();
    }
    format!(
        "<{}>",
        parameters
            .iter()
            .map(|parameter| {
                let constraints = if parameter.constraints.is_empty() {
                    String::new()
                } else {
                    format!(" from {}", parameter.constraints.join(" & "))
                };
                let default = parameter
                    .default
                    .as_ref()
                    .map(|value| format!(" = {value}"))
                    .unwrap_or_default();
                format!(
                    "{}{}{}{}",
                    parameter.variance_prefix(),
                    parameter.name,
                    constraints,
                    default
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    )
}

impl TypedApiGenericParameter {
    fn variance_prefix(&self) -> &'static str {
        match self.variance.as_str() {
            "in" => "in ",
            "out" => "out ",
            _ => "",
        }
    }
}

fn api_parameters_text(parameters: &[TypedApiParameter]) -> String {
    parameters
        .iter()
        .map(|parameter| {
            format!(
                "{}{}: {}{}{}",
                if parameter.variadic { "..." } else { "" },
                parameter.name,
                parameter.ty,
                if parameter.optional { "?" } else { "" },
                if parameter.has_default { " = …" } else { "" },
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn api_throws_suffix(throws: &[String]) -> String {
    if throws.is_empty() {
        String::new()
    } else {
        format!(" throws {}", throws.join(" | "))
    }
}

fn type_ref_text(reference: &TypeRef) -> String {
    let mut value = reference.name.clone();
    if !reference.arguments.is_empty() {
        value.push('<');
        value.push_str(
            &reference
                .arguments
                .iter()
                .map(type_ref_text)
                .collect::<Vec<_>>()
                .join(", "),
        );
        value.push('>');
    }
    if reference.nullable {
        value.push('?');
    }
    if !reference.union_with.is_empty() {
        value.push_str(" | ");
        value.push_str(
            &reference
                .union_with
                .iter()
                .map(type_ref_text)
                .collect::<Vec<_>>()
                .join(" | "),
        );
    }
    if !reference.intersection_with.is_empty() {
        value.push_str(" & ");
        value.push_str(
            &reference
                .intersection_with
                .iter()
                .map(type_ref_text)
                .collect::<Vec<_>>()
                .join(" & "),
        );
    }
    value
}

fn origins_for_span(
    sources: &zirk_diagnostics::SourceMap,
    origins: &[zirk_decorators::ExpansionOrigin],
    span: zirk_diagnostics::Span,
) -> Vec<String> {
    let file = portable_range(sources, span).file;
    origins
        .iter()
        .filter(|origin| {
            origin.generated_range.file == file
                && origin.generated_range.start <= span.start
                && span.start <= origin.generated_range.end
        })
        .map(|origin| origin.id.clone())
        .collect()
}

fn portable_range(
    sources: &zirk_diagnostics::SourceMap,
    span: zirk_diagnostics::Span,
) -> PortableSourceRange {
    let source = sources.file(span.file);
    let file = source.identity().map_or_else(
        || source.name().replace('\\', "/"),
        |identity| {
            let source_path = Path::new(source.name()).canonicalize();
            let package_root = Path::new(&identity.package_root).canonicalize();
            if let (Ok(source_path), Ok(package_root)) = (source_path, package_root)
                && let Ok(relative) = source_path.strip_prefix(package_root)
            {
                let relative = relative.to_string_lossy().replace('\\', "/");
                if !relative.is_empty()
                    && relative
                        .split('/')
                        .all(|part| !part.is_empty() && part != "." && part != "..")
                {
                    return format!("{}/{relative}", identity.package);
                }
            }
            let module = identity
                .canonical_module_path
                .split('.')
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>();
            if module.is_empty() || module.iter().any(|part| part.contains(['/', '\\', ':'])) {
                format!("{}/<entry>.zrk", identity.package)
            } else {
                format!("{}/{}.zrk", identity.package, module.join("/"))
            }
        },
    );
    PortableSourceRange {
        file,
        start: span.start,
        end: span.end,
        start_line: source.line_column(span.start).0,
        start_column: source.line_column(span.start).1,
    }
}

fn remap_api_range(mut range: PortableSourceRange, package: &str) -> PortableSourceRange {
    if let Some(path) = range.file.strip_prefix("local/") {
        range.file = format!("{package}/{path}");
    }
    range
}

fn doc_comment(
    sources: &zirk_diagnostics::SourceMap,
    span: zirk_diagnostics::Span,
) -> Option<String> {
    let source = sources.file(span.file).text();
    let prefix = &source[..(span.start as usize).min(source.len())];
    let mut lines = Vec::new();
    let mut found = false;
    for line in prefix.lines().rev() {
        let line = line.trim();
        if line.starts_with("///") {
            found = true;
            lines.push(line.trim_start_matches("///").trim().to_owned());
        } else if line.is_empty() && !found || line.starts_with('@') || line.starts_with('#') {
            continue;
        } else {
            break;
        }
    }
    if !found {
        return None;
    }
    lines.reverse();
    Some(lines.join("\n"))
}

pub fn materialize_api_package(
    artifact: &VerifiedArtifact,
    destination: &Path,
) -> Result<(), ProjectError> {
    std::fs::create_dir_all(destination)
        .map_err(|error| ProjectError(format!("could not create package cache: {error}")))?;
    verify_payload(artifact)?;
    let manifest = artifact
        .entries
        .get("manifest.zkinit")
        .ok_or_else(|| ProjectError("`.zpkg` is missing its manifest".into()))?;
    write_cache_file(destination, ".zkinit", manifest)?;

    let api: PortableApi = serde_json::from_slice(&artifact.entries["public.api.json"])
        .map_err(|error| ProjectError(format!("invalid `.zpkg` public API: {error}")))?;
    let source_map: PortableSourceMap =
        serde_json::from_slice(&artifact.entries["source-map.json"])
            .map_err(|error| ProjectError(format!("invalid `.zpkg` source map: {error}")))?;
    let provenance = artifact
        .entries
        .get("provenance.json")
        .ok_or_else(|| ProjectError("`.zpkg` is missing decorator provenance".into()))?;
    let provenance_value: PortableProvenance = serde_json::from_slice(provenance)
        .map_err(|error| ProjectError(format!("invalid `.zpkg` provenance: {error}")))?;
    if provenance_value.schema_version != 1 {
        return Err(ProjectError("unsupported `.zpkg` provenance schema".into()));
    }
    let shims = generate_api_shims(&api, &source_map)?;
    for (relative, contents) in shims {
        write_cache_file(destination, &relative, contents.as_bytes())?;
    }
    write_cache_file(
        destination,
        ".zirk/portable.ir.json",
        &artifact.entries["portable.ir.json"],
    )?;
    write_cache_file(
        destination,
        ".zirk/public.api.json",
        &artifact.entries["public.api.json"],
    )?;
    if let Some(metadata) = artifact.entries.get("framework-metadata.json") {
        write_cache_file(destination, ".zirk/framework-metadata.json", metadata)?;
    }
    write_cache_file(
        destination,
        ".zirk/source-map.json",
        &artifact.entries["source-map.json"],
    )?;
    write_cache_file(destination, ".zirk/provenance.json", provenance)?;
    Ok(())
}

fn write_cache_file(root: &Path, relative: &str, contents: &[u8]) -> Result<(), ProjectError> {
    validate_entry_path(relative)?;
    let target = root.join(relative);
    let parent = target
        .parent()
        .ok_or_else(|| ProjectError("invalid generated package API path".into()))?;
    std::fs::create_dir_all(parent)
        .map_err(|error| ProjectError(format!("could not create package cache: {error}")))?;
    std::fs::write(&target, contents)
        .map_err(|error| ProjectError(format!("could not write generated package API: {error}")))
}

pub fn verify_materialized_api_package(
    artifact: &VerifiedArtifact,
    destination: &Path,
) -> Result<(), ProjectError> {
    let manifest = artifact
        .entries
        .get("manifest.zkinit")
        .ok_or_else(|| ProjectError("`.zpkg` is missing its manifest".into()))?;
    if std::fs::read(destination.join(".zkinit")).ok().as_deref() != Some(manifest.as_slice()) {
        return Err(ProjectError(
            "materialized `.zpkg` manifest differs from the verified artifact".into(),
        ));
    }
    let api: PortableApi = serde_json::from_slice(&artifact.entries["public.api.json"])
        .map_err(|error| ProjectError(format!("invalid `.zpkg` public API: {error}")))?;
    let source_map: PortableSourceMap =
        serde_json::from_slice(&artifact.entries["source-map.json"])
            .map_err(|error| ProjectError(format!("invalid `.zpkg` source map: {error}")))?;
    for entry in ["source-map.json", "provenance.json"] {
        let expected = artifact
            .entries
            .get(entry)
            .ok_or_else(|| ProjectError(format!("`.zpkg` is missing `{entry}`")))?;
        let relative = format!(".zirk/{entry}");
        if std::fs::read(destination.join(&relative)).ok().as_deref() != Some(expected.as_slice()) {
            return Err(ProjectError(format!(
                "materialized package metadata `{relative}` differs from the verified artifact"
            )));
        }
    }
    let expected_shims = generate_api_shims(&api, &source_map)?;
    let mut actual = std::collections::BTreeSet::new();
    for (relative, contents) in &expected_shims {
        actual.insert(relative.clone());
        if std::fs::read(destination.join(relative)).ok().as_deref() != Some(contents.as_bytes()) {
            return Err(ProjectError(format!(
                "generated package API module `{relative}` differs from the verified artifact"
            )));
        }
    }
    if std::fs::read(destination.join(".zirk/portable.ir.json"))
        .ok()
        .as_deref()
        != artifact.entries.get("portable.ir.json").map(Vec::as_slice)
        || std::fs::read(destination.join(".zirk/public.api.json"))
            .ok()
            .as_deref()
            != artifact.entries.get("public.api.json").map(Vec::as_slice)
    {
        return Err(ProjectError(
            "materialized package IR/API differs from the verified artifact".into(),
        ));
    }
    if std::fs::read(destination.join(".zirk/framework-metadata.json"))
        .ok()
        .as_deref()
        != artifact
            .entries
            .get("framework-metadata.json")
            .map(Vec::as_slice)
    {
        return Err(ProjectError(
            "materialized package framework metadata differs from the verified artifact".into(),
        ));
    }
    let mut discovered = std::collections::BTreeSet::new();
    if destination.exists() {
        let mut stack = vec![destination.to_path_buf()];
        while let Some(directory) = stack.pop() {
            for entry in std::fs::read_dir(&directory).map_err(|error| {
                ProjectError(format!("could not inspect materialized package: {error}"))
            })? {
                let entry = entry.map_err(|error| {
                    ProjectError(format!("could not inspect materialized package: {error}"))
                })?;
                let kind = entry.file_type().map_err(|error| {
                    ProjectError(format!("could not inspect materialized package: {error}"))
                })?;
                if kind.is_symlink() {
                    return Err(ProjectError(
                        "materialized package cache contains a symbolic link".into(),
                    ));
                }
                if kind.is_dir() {
                    stack.push(entry.path());
                } else if kind.is_file()
                    && entry
                        .path()
                        .starts_with(destination.join(".zirk").as_path())
                {
                    // The compiler-owned artifact sidecar is not an API source module.
                } else if kind.is_file()
                    && entry
                        .path()
                        .extension()
                        .is_some_and(|extension| extension == "zrk")
                {
                    let relative = entry
                        .path()
                        .strip_prefix(destination)
                        .map_err(|_| {
                            ProjectError("materialized source escaped package cache".into())
                        })?
                        .to_string_lossy()
                        .replace('\\', "/");
                    discovered.insert(relative);
                }
            }
        }
    }
    if actual != discovered {
        return Err(ProjectError(
            "generated package API module set differs from the verified artifact".into(),
        ));
    }
    Ok(())
}

fn generate_api_shims(
    api: &PortableApi,
    source_map: &PortableSourceMap,
) -> Result<BTreeMap<String, String>, ProjectError> {
    let api = serde_json::from_value(
        serde_json::to_value(api)
            .map_err(|error| ProjectError(format!("could not encode portable API: {error}")))?,
    )
    .map_err(|error| ProjectError(format!("could not decode portable API: {error}")))?;
    let source_map = serde_json::from_value(
        serde_json::to_value(source_map)
            .map_err(|error| ProjectError(format!("could not encode source map: {error}")))?,
    )
    .map_err(|error| ProjectError(format!("could not decode source map: {error}")))?;
    zirk_package_core::api::generate_api_shims(&api, &source_map)
        .map_err(|error| ProjectError(error.0))
}

fn generate_api_shims_with_origins(
    api: &PortableApi,
    source_map: &PortableSourceMap,
) -> Result<(BTreeMap<String, String>, Vec<ApiShimOriginRange>), ProjectError> {
    let mut modules = source_map
        .files
        .iter()
        .map(|file| {
            let mut text = format!("package {};\n", api.package);
            for import in api
                .module_imports
                .iter()
                .filter(|import| import.source_file == file.path)
            {
                let names = import
                    .names
                    .iter()
                    .map(|name| match &name.alias {
                        Some(alias) => format!("{} -> {alias}", name.name),
                        None => name.name.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let source = match import.source_kind.as_str() {
                    "local" => serde_json::to_string(&import.source_path).map_err(|error| {
                        ProjectError(format!("could not encode local import path: {error}"))
                    })?,
                    "package" => import.source_path.clone(),
                    _ => {
                        return Err(ProjectError(format!(
                            "unsupported API import kind `{}`",
                            import.source_kind
                        )));
                    }
                };
                text.push_str(&format!("import {{ {names} }} from {source};\n"));
            }
            for reexport in api
                .module_reexports
                .iter()
                .filter(|reexport| reexport.source_file == file.path)
            {
                let quoted = serde_json::to_string(&reexport.source_path).map_err(|error| {
                    ProjectError(format!("could not encode package module path: {error}"))
                })?;
                text.push_str(&format!("share mod {} from {quoted};\n", reexport.name));
            }
            Ok((file.path.clone(), text))
        })
        .collect::<Result<BTreeMap<_, _>, ProjectError>>()?;

    let mut origin_ranges = Vec::new();
    for declaration in &api.declarations {
        let relative = package_relative_api_path(&declaration.source.file, &api.package)?;
        let module = modules.get_mut(&relative).ok_or_else(|| {
            ProjectError(format!(
                "API declaration `{}` refers to missing source-map file `{relative}`",
                declaration.name
            ))
        })?;
        let mut path = declaration.module_path.clone();
        if let Some(name) = path.first()
            && api.module_reexports.iter().any(|reexport| {
                reexport.name == *name
                    && reexport_target_file(reexport).as_deref() == Some(&relative)
            })
        {
            path.remove(0);
        }
        let mut declaration_text = render_api_declaration(declaration)?;
        for name in path.iter().rev() {
            declaration_text = format!("share mod {name} {{\n{declaration_text}}}\n");
        }
        let start = module.len() as u32;
        module.push_str(&declaration_text);
        let end = module.len() as u32;
        let mut origin_ids = declaration.generated_by.clone();
        origin_ids.extend(
            declaration
                .members
                .iter()
                .flat_map(|member| member.generated_by.iter().cloned()),
        );
        origin_ids.sort();
        origin_ids.dedup();
        if !origin_ids.is_empty() {
            origin_ranges.push(ApiShimOriginRange {
                source_file: relative,
                start,
                end,
                declaration: format!("{} `{}`", declaration.kind, declaration.name),
                origin_ids,
            });
        }
    }
    Ok((modules, origin_ranges))
}

pub(crate) fn attach_imported_decorator_origins(
    module_roots: &crate::modules::ModuleRoots,
    sources: &zirk_diagnostics::SourceMap,
    sink: &mut zirk_diagnostics::DiagnosticSink,
) -> Result<(), ProjectError> {
    let mut mappings = Vec::new();
    let mut packages = module_roots.precompiled.iter().collect::<Vec<_>>();
    packages.sort_by(|left, right| left.0.cmp(right.0));
    for (package, package_base) in packages {
        let metadata_root = package_base.join(".zirk");
        let api_path = metadata_root.join("public.api.json");
        if !api_path.is_file() {
            continue;
        }
        let read_metadata = |name: &str| -> Result<Vec<u8>, ProjectError> {
            std::fs::read(metadata_root.join(name)).map_err(|error| {
                ProjectError(format!(
                    "could not read imported package metadata `{}`: {error}",
                    metadata_root.join(name).display()
                ))
            })
        };
        let api: PortableApi = serde_json::from_slice(&read_metadata("public.api.json")?)
            .map_err(|error| ProjectError(format!("invalid imported package API: {error}")))?;
        let provenance: PortableProvenance =
            serde_json::from_slice(&read_metadata("provenance.json")?).map_err(|error| {
                ProjectError(format!("invalid imported package provenance: {error}"))
            })?;
        let source_map: PortableSourceMap =
            serde_json::from_slice(&read_metadata("source-map.json")?).map_err(|error| {
                ProjectError(format!("invalid imported package source map: {error}"))
            })?;
        if api.package != *package
            || provenance.schema_version != 1
            || source_map.schema_version != 1
        {
            return Err(ProjectError(format!(
                "imported package `{package}` metadata identity or schema is invalid"
            )));
        }
        validate_provenance(&provenance.origins)?;
        let origin_by_id = provenance
            .origins
            .iter()
            .map(|origin| (origin.id.as_str(), origin))
            .collect::<std::collections::BTreeMap<_, _>>();
        let manifest = crate::project::read_manifest(&package_base.join(".zkinit"))?;
        if manifest.name != *package || manifest.version != api.version {
            return Err(ProjectError(format!(
                "imported package `{package}` manifest does not match its API metadata"
            )));
        }
        let (_, shim_ranges) = generate_api_shims_with_origins(&api, &source_map)?;
        for range in shim_ranges {
            let shim_path = package_base.join(&range.source_file);
            let shim_path = std::fs::canonicalize(&shim_path).unwrap_or(shim_path);
            let Some((file_id, source)) = sources.files().find(|(_, source)| {
                std::fs::canonicalize(source.name())
                    .map(|path| path == shim_path)
                    .unwrap_or_else(|_| Path::new(source.name()) == shim_path)
            }) else {
                continue;
            };
            let (generated_start_line, _) = source.line_column(range.start);
            let (generated_end_line, _) = source.line_column(range.end);
            let mut pending = range.origin_ids.clone();
            let mut visited = std::collections::BTreeSet::new();
            while let Some(origin_id) = pending.pop() {
                if !visited.insert(origin_id.clone()) {
                    continue;
                }
                let Some(origin) = origin_by_id.get(origin_id.as_str()).copied() else {
                    return Err(ProjectError(format!(
                        "imported package `{package}` API references missing provenance `{origin_id}`"
                    )));
                };
                if let Some(parent) = &origin.parent {
                    pending.push(parent.clone());
                }
                let source_file = origin
                    .application
                    .file
                    .strip_prefix(&format!("{package}/"))
                    .unwrap_or(&origin.application.file);
                let logical_uri = format!(
                    "zirk-package://{}/{}/{}",
                    package,
                    manifest.version,
                    source_file.trim_start_matches('/')
                );
                let (line, column) =
                    if origin.application.start_line > 0 && origin.application.start_column > 0 {
                        (
                            origin.application.start_line,
                            origin.application.start_column,
                        )
                    } else {
                        (1, origin.application.start.saturating_add(1))
                    };
                let mut message = format!(
                    "{} is generated by `@{}` on {} `{}` in package `{}`",
                    range.declaration,
                    origin.decorator_name,
                    origin.target_kind,
                    origin.target_name,
                    package
                );
                if origin.application.start_line == 0 {
                    message.push_str(&format!(
                        " at byte offset {} (line data is unavailable in this artifact)",
                        origin.application.start
                    ));
                }
                mappings.push(ImportedDecoratorDiagnosticOrigin {
                    generated_file: source.name().to_owned(),
                    generated_start_line,
                    generated_end_line,
                    message,
                    location: zirk_diagnostics::Location::new(logical_uri, line, column),
                });
            }
            let _ = file_id;
        }
    }

    sink.update_diagnostics(|diagnostic| {
        let Some(location) = diagnostic.location.as_ref() else {
            return;
        };
        for mapping in &mappings {
            if location.file == mapping.generated_file
                && (mapping.generated_start_line..=mapping.generated_end_line)
                    .contains(&location.line)
                && !diagnostic
                    .related
                    .iter()
                    .any(|related| related.location == mapping.location)
            {
                diagnostic.related.push(zirk_diagnostics::RelatedLocation {
                    message: mapping.message.clone(),
                    location: mapping.location.clone(),
                    snippet: None,
                });
            }
        }
    });
    Ok(())
}

fn reexport_target_file(reexport: &PortableModuleReexport) -> Option<String> {
    let mut target = reexport.source_path.trim_start_matches("./").to_owned();
    if target.ends_with(".zrk") {
        target.truncate(target.len() - 4);
    }
    let target = Path::new(&reexport.source_file)
        .parent()?
        .join(format!("{target}.zrk"));
    normalize_relative_path(&target)
        .ok()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
}

fn render_api_declaration(declaration: &TypedApiDeclaration) -> Result<String, ProjectError> {
    let mut out = String::new();
    if let Some(documentation) = &declaration.documentation {
        for line in documentation.lines() {
            out.push_str("/// ");
            out.push_str(line);
            out.push('\n');
        }
    }
    match declaration.kind.as_str() {
        "function" => {
            let return_type = api_type_syntax(declaration.returns.as_deref().unwrap_or("Void"));
            out.push_str(&format!(
                "share fn {}{}({}): {}{} {}\n",
                declaration.name,
                api_generic_suffix(&declaration.type_parameters),
                render_api_parameters(&declaration.parameters)?,
                return_type,
                api_throws_suffix(&declaration.throws),
                api_stub_body(&return_type),
            ));
        }
        "class" | "abstract class" => {
            let is_final = declaration.signature.starts_with("class final ");
            let mut header = if is_final {
                format!("final class {}", declaration.name)
            } else if declaration.kind == "abstract class" {
                format!("abstract class {}", declaration.name)
            } else {
                format!("class {}", declaration.name)
            };
            header.push_str(&api_generic_suffix(&declaration.type_parameters));
            if let Some(base) = &declaration.extends {
                header.push_str(" extends ");
                header.push_str(base);
            }
            if !declaration.implements.is_empty() {
                header.push_str(" implements ");
                header.push_str(&declaration.implements.join(", "));
            }
            out.push_str(&format!("share {header} {{\n"));
            for member in &declaration.members {
                match member.kind.as_str() {
                    "field" => {
                        let is_promoted_constructor_field =
                            declaration.members.iter().any(|candidate| {
                                candidate.kind == "constructor"
                                    && candidate.parameters.iter().any(|parameter| {
                                        parameter.name == member.name
                                            && parameter.promoted_visibility.is_some()
                                    })
                            });
                        if is_promoted_constructor_field {
                            continue;
                        }
                        let ty = api_type_syntax(member.returns.as_deref().unwrap_or("Dynamic"));
                        let default = if member.has_default {
                            let value = member.default_value.as_deref().ok_or_else(|| {
                                ProjectError(format!(
                                    "public API default for field `{}.{}` is not a portable literal",
                                    declaration.name, member.name
                                ))
                            })?;
                            format!(" = {value}")
                        } else {
                            String::new()
                        };
                        out.push_str(&format!(
                            "    {}{}{}{}: {}{};\n",
                            api_visibility(&member.visibility),
                            if member.is_static { "static " } else { "" },
                            api_mutability(member.mutability.as_deref()),
                            member.name,
                            ty,
                            default,
                        ));
                    }
                    "constructor" => {
                        out.push_str(&format!(
                            "    {}construct({}){} {}\n",
                            api_visibility(&member.visibility),
                            render_api_parameters(&member.parameters)?,
                            api_throws_suffix(&member.throws),
                            api_stub_body("Void"),
                        ));
                    }
                    "method" => {
                        let return_type =
                            api_type_syntax(member.returns.as_deref().unwrap_or("Void"));
                        if member.is_abstract {
                            out.push_str(&format!(
                                "    {}{}abstract {}{}{}({}): {}{};\n",
                                api_visibility(&member.visibility),
                                if member.is_static { "static " } else { "" },
                                if member.is_final { "final " } else { "" },
                                member.name,
                                api_generic_suffix(&member.type_parameters),
                                render_api_parameters(&member.parameters)?,
                                return_type,
                                api_throws_suffix(&member.throws),
                            ));
                            continue;
                        }
                        if member.is_override {
                            out.push_str("    #override\n");
                        }
                        out.push_str(&format!(
                            "    {}{}{}{}{}({}): {}{} {}\n",
                            api_visibility(&member.visibility),
                            if member.is_static { "static " } else { "" },
                            if member.is_final { "final " } else { "" },
                            member.name,
                            api_generic_suffix(&member.type_parameters),
                            render_api_parameters(&member.parameters)?,
                            return_type,
                            api_throws_suffix(&member.throws),
                            api_stub_body(&return_type),
                        ));
                    }
                    _ => {}
                }
            }
            out.push_str("}\n");
        }
        "contract" | "trait" => {
            let mut header = format!("{} {}", declaration.kind, declaration.name);
            header.push_str(&api_generic_suffix(&declaration.type_parameters));
            if !declaration.implements.is_empty() {
                header.push_str(" implements ");
                header.push_str(&declaration.implements.join(", "));
            }
            out.push_str(&format!("share {header} {{\n"));
            for member in &declaration.members {
                match member.kind.as_str() {
                    "property" => out.push_str(&format!(
                        "    {}{}{}: {};\n",
                        api_visibility(&member.visibility),
                        api_mutability(member.mutability.as_deref()),
                        member.name,
                        api_type_syntax(member.returns.as_deref().unwrap_or("Dynamic")),
                    )),
                    "method" => {
                        let return_type =
                            api_type_syntax(member.returns.as_deref().unwrap_or("Void"));
                        out.push_str(&format!(
                            "    {}{}{}({}): {}{};\n",
                            api_visibility(&member.visibility),
                            member.name,
                            api_generic_suffix(&member.type_parameters),
                            render_api_parameters(&member.parameters)?,
                            return_type,
                            api_throws_suffix(&member.throws),
                        ));
                    }
                    _ => {}
                }
            }
            out.push_str("}\n");
        }
        "enum" => {
            out.push_str(&format!(
                "share enum {}{} {{\n",
                declaration.name,
                api_generic_suffix(&declaration.type_parameters)
            ));
            for variant in &declaration.variants {
                out.push_str(&format!("    {}", variant.name));
                if !variant.fields.is_empty() {
                    out.push_str(&format!("({})", render_api_parameters(&variant.fields)?));
                }
                out.push_str(",\n");
            }
            out.push_str("}\n");
        }
        "type" => {
            let target = declaration.returns.as_deref().ok_or_else(|| {
                ProjectError(format!(
                    "API alias `{}` has no target type",
                    declaration.name
                ))
            })?;
            out.push_str(&format!(
                "share type {}{} = {};\n",
                declaration.name,
                api_generic_suffix(&declaration.type_parameters),
                target
            ));
        }
        kind => {
            return Err(ProjectError(format!(
                "unsupported public API declaration kind `{kind}`"
            )));
        }
    }
    Ok(out)
}

fn render_api_parameters(parameters: &[TypedApiParameter]) -> Result<String, ProjectError> {
    parameters
        .iter()
        .map(|parameter| {
            let default = if parameter.has_default {
                format!(
                    " = {}",
                    parameter.default_value.as_deref().ok_or_else(|| {
                        ProjectError(format!(
                            "public API default for parameter `{}` is not a portable literal",
                            parameter.name
                        ))
                    })?
                )
            } else {
                String::new()
            };
            Ok(format!(
                "{}{}{}{}{}: {}{}",
                parameter
                    .promoted_visibility
                    .as_deref()
                    .map(api_visibility)
                    .unwrap_or(""),
                match parameter.promoted_mutability.as_deref() {
                    Some("mutable") => "mut ",
                    Some("strict") => "inmut::strict ",
                    _ => "",
                },
                if parameter.variadic { "..." } else { "" },
                parameter.name,
                if parameter.optional { "?" } else { "" },
                api_type_syntax(&parameter.ty),
                default,
            ))
        })
        .collect::<Result<Vec<_>, ProjectError>>()
        .map(|parameters| parameters.join(", "))
}

fn api_type_syntax(ty: &str) -> String {
    let trimmed = ty.trim();
    if trimmed.starts_with('(') && trimmed.contains("=>") {
        format!("Fn{trimmed}")
    } else {
        ty.to_owned()
    }
}

fn api_stub_body(return_type: &str) -> &'static str {
    if return_type == "Void" {
        "{}"
    } else {
        "{ return fatalError(\"unlinked package API stub\"); }"
    }
}

fn api_visibility(visibility: &str) -> &'static str {
    match visibility {
        "private" => "private ",
        "protected" => "protected ",
        _ => "",
    }
}

fn api_mutability(mutability: Option<&str>) -> &'static str {
    match mutability {
        Some("immutable") => "inmut ",
        Some("strict") => "inmut::strict ",
        Some("mutable") => "mut ",
        _ => "",
    }
}

fn validate_index(index: &ArtifactIndex) -> Result<(), ProjectError> {
    if index.schema_version != FORMAT_VERSION {
        return Err(ProjectError(format!(
            "unsupported `.zpkg` index schema {}; this compiler supports {FORMAT_VERSION}",
            index.schema_version
        )));
    }
    if index.package.is_empty() || index.version.is_empty() {
        return Err(ProjectError(
            "`.zpkg` package identity is incomplete".into(),
        ));
    }
    if index.entries.is_empty() || index.entries.len() > MAX_ENTRIES {
        return Err(ProjectError("`.zpkg` has an invalid entry count".into()));
    }
    let mut previous: Option<&str> = None;
    for entry in &index.entries {
        validate_entry_path(&entry.path)?;
        validate_entry_kind(&entry.kind)?;
        if previous.is_some_and(|previous| previous >= entry.path.as_str()) {
            return Err(ProjectError(
                "`.zpkg` entries are not uniquely sorted by path".into(),
            ));
        }
        if !is_sha256(&entry.sha256) {
            return Err(ProjectError(format!(
                "`.zpkg` entry `{}` has an invalid digest",
                entry.path
            )));
        }
        previous = Some(&entry.path);
    }
    Ok(())
}

fn validate_entry_path(path: &str) -> Result<(), ProjectError> {
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path.contains(':')
    {
        return Err(ProjectError(format!(
            "`.zpkg` contains an invalid entry path `{path}`"
        )));
    }
    let parsed = Path::new(path);
    if parsed
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(ProjectError(format!(
            "`.zpkg` entry path `{path}` is not normalized"
        )));
    }
    Ok(())
}

fn validate_entry_kind(kind: &str) -> Result<(), ProjectError> {
    if !matches!(
        kind,
        "manifest"
            | "public-api"
            | "portable-ir"
            | "source-map"
            | "provenance"
            | "framework-metadata"
            | "documentation"
            | "license"
    ) {
        return Err(ProjectError(format!(
            "`.zpkg` contains unsupported required entry kind `{kind}`"
        )));
    }
    Ok(())
}

fn integrity_root(index_bytes: &[u8], entries: &BTreeMap<String, (String, Vec<u8>)>) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(ROOT_DOMAIN);
    digest.update((index_bytes.len() as u64).to_be_bytes());
    digest.update(index_bytes);
    for (path, (_, content)) in entries {
        digest.update((path.len() as u64).to_be_bytes());
        digest.update(path.as_bytes());
        digest.update((content.len() as u64).to_be_bytes());
        digest.update(content);
    }
    digest.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_portable_string_default_keeps_its_braces_as_text() {
        let literal = zirk_ast::Expr::Str(zirk_ast::StrLit {
            value: "{name}".into(),
            span: zirk_diagnostics::Span::new(0, 0),
        });
        assert_eq!(portable_literal_expr(&literal).unwrap(), r#""\{name\}""#);
    }

    fn entries() -> BTreeMap<String, (String, Vec<u8>)> {
        [
            ("manifest.zkinit", "manifest", b"project".to_vec()),
            ("portable.ir.json", "portable-ir", b"{}".to_vec()),
            (
                "provenance.json",
                "provenance",
                br#"{"schema_version":1,"origins":[]}"#.to_vec(),
            ),
            ("public.api.json", "public-api", b"{}".to_vec()),
            ("source-map.json", "source-map", b"[]".to_vec()),
        ]
        .into_iter()
        .map(|(path, kind, bytes)| (path.into(), (kind.into(), bytes)))
        .collect()
    }

    #[test]
    fn v1_roundtrips_with_deterministic_bytes_and_integrity() {
        let entries = entries();
        let first = encode("acme.demo", "1.2.3", entries.clone()).unwrap();
        let second = encode("acme.demo", "1.2.3", entries).unwrap();
        assert_eq!(first, second);
        let decoded = decode(&first).unwrap();
        assert_eq!(decoded.index.package, "acme.demo");
        assert_eq!(decoded.integrity.len(), 71);
        assert_eq!(decoded.entries["portable.ir.json"], b"{}");
    }

    #[test]
    fn v1_minimal_fixture_matches_the_documented_golden_bytes() {
        let artifact = encode("acme.demo", "1.2.3", entries()).unwrap();
        assert_eq!(artifact.len(), 872);
        assert_eq!(
            format!("sha256:{:x}", Sha256::digest(&artifact)),
            "sha256:7627e254b67ae2e1e1d2ed1bad91861feec2566a03547c816249af674960b34c"
        );
        let decoded = decode(&artifact).unwrap();
        assert_eq!(
            decoded.integrity,
            "sha256:5df3be8e88c003424c8f562f6d666b20285bd91a881a185cdb2145c31bd72fbe"
        );
    }

    #[test]
    fn tampering_truncation_and_trailing_bytes_are_rejected() {
        let mut bytes = encode("acme.demo", "1.2.3", entries()).unwrap();
        let index_length = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
        bytes[HEADER_BYTES + index_length] ^= 1;
        assert!(decode(&bytes).unwrap_err().0.contains("SHA-256"));
        let valid = encode("acme.demo", "1.2.3", entries()).unwrap();
        assert!(decode(&valid[..valid.len() - 1]).is_err());
        let mut trailing = valid;
        trailing.push(0);
        assert!(decode(&trailing).unwrap_err().0.contains("trailing"));
    }

    #[test]
    fn invalid_paths_and_entry_kinds_fail_before_encoding() {
        let mut traversal_entries = entries();
        traversal_entries.insert("../escape.zrk".into(), ("source".into(), b"x".to_vec()));
        assert!(
            encode("acme.demo", "1.2.3", traversal_entries)
                .unwrap_err()
                .0
                .contains("normalized")
        );
        let mut unknown_entries = entries();
        unknown_entries.insert("z.unknown".into(), ("unknown".into(), b"x".to_vec()));
        assert!(
            encode("acme.demo", "1.2.3", unknown_entries)
                .unwrap_err()
                .0
                .contains("unsupported")
        );
    }

    fn replace_index(bytes: &[u8], mutate: impl FnOnce(&mut ArtifactIndex)) -> Vec<u8> {
        let decoded = decode(bytes).unwrap();
        let index_length = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
        let mut index: ArtifactIndex =
            serde_json::from_slice(&bytes[HEADER_BYTES..HEADER_BYTES + index_length]).unwrap();
        mutate(&mut index);
        let index_bytes = serde_json::to_vec(&index).unwrap();
        let entries = index
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.path.clone(),
                    (
                        entry.kind.clone(),
                        decoded
                            .entries
                            .get(&entry.path)
                            .cloned()
                            .unwrap_or_default(),
                    ),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let root = integrity_root(&index_bytes, &entries);
        let mut rebuilt = bytes[..HEADER_BYTES].to_vec();
        rebuilt[8..16].copy_from_slice(&(index_bytes.len() as u64).to_le_bytes());
        rebuilt[16..48].copy_from_slice(&root);
        rebuilt.extend_from_slice(&index_bytes);
        rebuilt.extend_from_slice(&bytes[HEADER_BYTES + index_length..]);
        rebuilt
    }

    #[test]
    fn decoder_rejects_duplicate_paths_and_oversized_entry_before_payload_reads() {
        let valid = encode("acme.demo", "1.2.3", entries()).unwrap();
        let duplicate = replace_index(&valid, |index| {
            index.entries[1].path = index.entries[0].path.clone();
        });
        assert!(
            decode(&duplicate)
                .unwrap_err()
                .0
                .contains("uniquely sorted")
        );

        let oversized = replace_index(&valid, |index| {
            index.entries[0].length = MAX_ENTRY_BYTES as u64 + 1;
        });
        assert!(
            decode(&oversized)
                .unwrap_err()
                .0
                .contains("exceeds the 67108864-byte limit")
        );
    }

    #[test]
    fn decoder_rejects_wrong_required_kinds_and_unsupported_index_schema() {
        let valid = encode("acme.demo", "1.2.3", entries()).unwrap();
        let wrong_kind = replace_index(&valid, |index| {
            index
                .entries
                .iter_mut()
                .find(|entry| entry.path == "manifest.zkinit")
                .unwrap()
                .kind = "documentation".into();
        });
        assert!(
            decode(&wrong_kind)
                .unwrap_err()
                .0
                .contains("must have kind")
        );

        let unsupported_schema = replace_index(&valid, |index| index.schema_version = 2);
        assert_eq!(
            decode(&unsupported_schema).unwrap_err().0,
            "unsupported `.zpkg` index schema 2; this compiler supports 1"
        );
    }

    fn provenance_origin(id: String, parent: Option<String>) -> PortableDecoratorOrigin {
        let range = || PortableSourceRange {
            file: "acme.demo/src/main.zrk".into(),
            start: 0,
            end: 1,
            start_line: 1,
            start_column: 1,
        };
        PortableDecoratorOrigin {
            id,
            decorator_name: "Trace".into(),
            decorator_declaration: range(),
            application: range(),
            target_identity: "function:f".into(),
            target_kind: "function".into(),
            target_name: "f".into(),
            phase: "Around".into(),
            operation: "Around".into(),
            generated_range: range(),
            original_range: range(),
            expansion_round: 1,
            parent,
        }
    }

    #[test]
    fn provenance_checks_the_edge_into_an_already_validated_chain() {
        let mut origins = Vec::new();
        for i in 0..4096usize {
            let parent = i.checked_sub(1).map(|p| format!("sha256:{p:064x}"));
            origins.push(provenance_origin(format!("sha256:{i:064x}"), parent));
        }
        validate_provenance(&origins).unwrap();
        origins.last_mut().unwrap().expansion_round = 0;
        assert_eq!(
            validate_provenance(&origins).unwrap_err().0,
            "`.zpkg` provenance parent round follows its child"
        );
    }

    #[test]
    fn provenance_rejects_parent_cycles_and_non_sha256_ids() {
        let first_id = format!("sha256:{}", "a".repeat(64));
        let second_id = format!("sha256:{}", "b".repeat(64));
        let origin = |id, parent| provenance_origin(id, Some(parent));
        assert!(
            validate_provenance(&[
                origin(first_id.clone(), second_id.clone()),
                origin(second_id, first_id),
            ])
            .unwrap_err()
            .0
            .contains("parent cycle")
        );
        let mut invalid = origin(format!("sha256:{}", "G".repeat(64)), "unused".into());
        invalid.parent = None;
        assert!(
            validate_provenance(&[invalid])
                .unwrap_err()
                .0
                .contains("origin id")
        );
    }

    #[test]
    fn failed_atomic_replacement_preserves_destination_and_removes_temporary_file() {
        let root = std::env::temp_dir().join(format!(
            "zirk-zpkg-atomic-{}-{}",
            std::process::id(),
            NEXT_TEMPORARY_FILE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let destination = root.join("package.zpkg");
        std::fs::create_dir(&destination).unwrap();
        std::fs::write(destination.join("keep"), b"existing").unwrap();
        assert!(write_atomic(&destination, b"replacement").is_err());
        assert_eq!(
            std::fs::read(destination.join("keep")).unwrap(),
            b"existing"
        );
        let leftovers = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".zpkg.tmp.")
            })
            .count();
        assert_eq!(leftovers, 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(all(feature = "backend", unix))]
    #[test]
    fn package_documentation_never_follows_a_link() {
        let root = std::env::temp_dir().join(format!(
            "zirk-zpkg-docs-{}-{}",
            std::process::id(),
            NEXT_TEMPORARY_FILE.fetch_add(1, Ordering::Relaxed)
        ));
        let package = root.join("package");
        std::fs::create_dir_all(package.join("docs")).unwrap();
        std::fs::create_dir_all(root.join("outside")).unwrap();
        std::fs::write(root.join("outside/private"), "private").unwrap();
        std::fs::write(package.join("README.md"), "readme").unwrap();
        std::fs::write(package.join("docs/guide.md"), "guide").unwrap();
        let mut entries = BTreeMap::new();
        collect_package_documentation(&package, &mut entries).unwrap();
        assert_eq!(
            entries.keys().collect::<Vec<_>>(),
            ["README.md", "docs/docs/guide.md"]
        );

        for (name, target) in [("LICENSE", "outside/private"), ("docs", "outside")] {
            let _ = std::fs::remove_dir_all(package.join(name));
            std::os::unix::fs::symlink(root.join(target), package.join(name)).unwrap();
            let mut entries = BTreeMap::new();
            let error = collect_package_documentation(&package, &mut entries)
                .unwrap_err()
                .to_string();
            assert!(error.contains("symbolic link"), "{name}: {error}");
            std::fs::remove_file(package.join(name)).unwrap();
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn text_placed_in_generated_source_can_only_name_things() {
        for name in [
            "User",
            "User.save(String, Int32?)",
            "models.user-row",
            "Año",
            "List<A> | B",
        ] {
            assert!(is_source_reference_text(name), "{name}");
        }
        for text in [
            "a;b",
            "a{b",
            "a}b",
            "a\nb",
            "a\"b",
            "a/*b",
            "a//b",
            "a=b",
            "a\u{2028}b",
        ] {
            assert!(!is_source_reference_text(text), "{text:?}");
        }
    }

    #[cfg(feature = "backend")]
    #[test]
    fn package_creation_is_portable_and_preserves_generated_public_api() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);

        fn fixture(label: &str) -> PathBuf {
            let root = std::env::temp_dir().join(format!(
                "zirk-zpkg-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(root.join("src")).unwrap();
            std::fs::write(
                root.join(".zkinit"),
                "project { name: \"acme.models\"; version: \"1.2.3\"; type: package; }\n",
            )
            .unwrap();
            std::fs::write(
                root.join("zirk.lock"),
                crate::project::format_lockfile(&crate::project::Lockfile {
                    packages: Default::default(),
                }),
            )
            .unwrap();
            let mut source = include_str!("../../../demo/50-decorador-clase.zrk")
                .replace("\r\n", "\n")
                .replace("@WithId\nclass User", "@WithId\nshare class User");
            source.push_str(
                r#"
                class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
                fn no_dependencies(): Array<String> { return []; }
                fn dec HealthProvider() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor("Health", "", target.name, "", "application", no_dependencies())); } _ => {} } } }
                @HealthProvider share fn health(): String { return "ok"; }
                "#,
            );
            std::fs::write(root.join("src/package.zrk"), source).unwrap();
            root
        }

        let first_root = fixture("first");
        let second_root = fixture("second");
        let first_path = first_root.join("out.zpkg");
        let second_path = second_root.join("out.zpkg");
        let first = create_from_project(&first_root, &first_path).unwrap();
        let second = create_from_project(&second_root, &second_path).unwrap();
        verify_payload(&first).unwrap();
        verify_payload(&second).unwrap();
        let first_bytes = std::fs::read(&first_path).unwrap();
        let second_bytes = std::fs::read(&second_path).unwrap();
        if first_bytes != second_bytes {
            let differing_entry = first
                .entries
                .iter()
                .find(|(path, bytes)| second.entries.get(*path) != Some(*bytes))
                .map(|(path, _)| path.as_str())
                .unwrap_or("artifact index or entry set");
            if differing_entry == "portable.ir.json" {
                let left = std::str::from_utf8(&first.entries[differing_entry]).unwrap();
                let right = std::str::from_utf8(&second.entries[differing_entry]).unwrap();
                let offset = left
                    .bytes()
                    .zip(right.bytes())
                    .position(|(left, right)| left != right)
                    .unwrap_or(left.len().min(right.len()));
                let start = offset.saturating_sub(80);
                panic!(
                    "checkout roots changed `.zpkg` entry `{differing_entry}` at byte {offset}: left={} right={}",
                    String::from_utf8_lossy(
                        &left.as_bytes()[start..(offset + 160).min(left.len())]
                    ),
                    String::from_utf8_lossy(
                        &right.as_bytes()[start..(offset + 160).min(right.len())]
                    )
                );
            }
            panic!("checkout roots changed `.zpkg` entry `{differing_entry}`");
        }
        let api: PortableApi = serde_json::from_slice(&first.entries["public.api.json"]).unwrap();
        let user = api
            .declarations
            .iter()
            .find(|declaration| declaration.name == "User")
            .unwrap();
        assert!(user.members.iter().any(|member| member.name == "id"));
        assert!(user.members.iter().any(|member| member.name == "route"));
        assert!(
            user.members
                .iter()
                .any(|member| !member.generated_by.is_empty())
        );
        let provenance: PortableProvenance =
            serde_json::from_slice(&first.entries["provenance.json"]).unwrap();
        assert_eq!(provenance.schema_version, 1);
        assert!(!provenance.origins.is_empty());
        let framework_metadata: PortableFrameworkMetadata =
            serde_json::from_slice(&first.entries["framework-metadata.json"]).unwrap();
        assert_eq!(framework_metadata.schema_version, 2);
        assert_eq!(framework_metadata.package, "acme.models");
        assert_eq!(framework_metadata.records.len(), 1);
        assert_eq!(framework_metadata.records[0].schema, "provider");
        let PortableFrameworkValue::TypedRecord { field_types, .. } =
            &framework_metadata.records[0].descriptor
        else {
            panic!("provider metadata descriptor is not a typed record");
        };
        assert_eq!(
            field_types
                .last()
                .map(|(name, ty)| (name.as_str(), ty.as_str())),
            Some(("dependencies", "Array<String>"))
        );
        assert_eq!(framework_metadata.records[0].target.package, "acme.models");
        let materialized = first_root.join("cache");
        std::fs::create_dir_all(materialized.join(".zirk")).unwrap();
        std::fs::write(
            materialized.join(".zirk/framework-metadata.json"),
            &first.entries["framework-metadata.json"],
        )
        .unwrap();
        let mut sources = zirk_diagnostics::SourceMap::new();
        let mut client_source = zirk_diagnostics::SourceFile::new(
            first_root.join("client.zrk").display().to_string(),
            "",
        );
        client_source.set_identity(zirk_diagnostics::SourceIdentity {
            package: "acme.models".into(),
            canonical_module_path: "client".into(),
            written_path: first_root.join("client.zrk").display().to_string(),
            package_root: materialized.display().to_string(),
        });
        sources.add(client_source);
        let package_graph = load_reachable_framework_metadata(
            &sources,
            &HashMap::from([("acme.models".to_owned(), materialized)]),
        )
        .unwrap();
        assert_eq!(package_graph.len(), 1);
        assert_eq!(
            package_graph[0].target.id,
            framework_metadata.records[0].target.id
        );
        let bytes = first_bytes;
        assert!(
            !bytes
                .windows(first_root.as_os_str().len())
                .any(|window| window == first_root.as_os_str().as_encoded_bytes())
        );
        std::fs::remove_dir_all(first_root).unwrap();
        std::fs::remove_dir_all(second_root).unwrap();
    }
}
