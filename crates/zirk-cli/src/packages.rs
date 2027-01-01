//! Dependency acquisition and lockfile updates.
//!
//! Package directories contain source and manifests only. Installation reads
//! metadata and files; it never invokes Zirk package code.

use crate::build_record::{PackageContent, check_built_against, content_of};
use std::collections::HashMap;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use base64::Engine as _;
use ring::rand::SecureRandom as _;
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

use crate::project::{
    self, Dependency, DependencySource, LockedPackage, Lockfile, ProjectError, ProjectKind,
    ProjectManifest,
};
use crate::registry::{self, RegistryTrustConfig};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedPackage {
    pub package: String,
    pub version: String,
    pub artifact_digest: String,
    pub signing_key_id: String,
    pub registry_identity: String,
}

#[derive(Default)]
struct Resolver {
    project_root: PathBuf,
    old_lock: BTreeMap<String, LockedPackage>,
    new_lock: BTreeMap<String, LockedPackage>,
    visited: BTreeSet<String>,
    registries: BTreeMap<String, String>,
    registry_trust: RegistryTrustConfig,
    registry_bindings: BTreeMap<String, (String, String, Option<String>)>,
    update: bool,
    warnings: Vec<String>,
    /// The capabilities each resolved package declares.
    requires: BTreeMap<String, BTreeSet<project::Capability>>,
    /// The package whose dependencies are being resolved.
    importer: Importer,
    /// The origin of the next manifest to resolve.
    origin: Origin,
    /// Who first asked for each package.
    requests: BTreeMap<String, Request>,
    /// The content resolved for each package, and where each artifact is.
    contents: HashMap<String, PackageContent>,
    artifacts: BTreeMap<String, PathBuf>,
}

#[derive(Default, Clone)]
struct Importer {
    name: String,
    /// The relative paths an artifact declares are those of its build.
    is_artifact: bool,
    origin: Origin,
}

/// Where the manifest being resolved came from, which limits what it can name.
#[derive(Default, Clone)]
struct Origin {
    /// The root of the acquired package its paths must stay in. `None` for
    /// the project and the packages it names by path.
    boundary: Option<PathBuf>,
    /// It came over the network, so it cannot name a repository on this host.
    network: bool,
}

struct Request {
    importer: String,
    revision: Option<String>,
    /// The directory or file a path or vendored request named.
    path: Option<PathBuf>,
}

/// Resolves runtime and root development dependencies, then atomically writes
/// `zirk.lock`. Dependencies declared by packages are runtime-only; their
/// `dev_dependencies` are never inherited by consumers.
pub fn install_current_project(update: bool) -> Result<Lockfile, ProjectError> {
    let manifest_path = project::discover(Path::new("."))
        .ok_or_else(|| ProjectError("could not find a `.zkinit` project manifest".into()))?;
    let root = manifest_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    install_project(root, update)
}

pub fn install_project(root: &Path, update: bool) -> Result<Lockfile, ProjectError> {
    let root = root.canonicalize().map_err(|error| {
        ProjectError(format!(
            "could not resolve project root `{}`: {error}",
            root.display()
        ))
    })?;
    let manifest = project::read_manifest(&root.join(".zkinit"))?;
    let resolution = resolve_project(&root, &manifest, update)?;
    for warning in &resolution.warnings {
        eprintln!(
            "warning: {}",
            zirk_runtime_core::display::escape_display(warning)
        );
    }
    let lock = resolution.lock;
    let lock_path = root.join("zirk.lock");
    let encoded = project::format_lockfile(&lock);
    if !lock_path.exists() || fs::read_to_string(&lock_path).ok().as_deref() != Some(&encoded) {
        atomic_write(&lock_path, encoded.as_bytes())?;
    }
    Ok(lock)
}

/// A dependency graph resolved for a manifest; nothing is written.
pub(crate) struct Resolution {
    pub lock: Lockfile,
    pub requires: BTreeMap<String, BTreeSet<project::Capability>>,
    /// For the caller to show.
    pub warnings: Vec<String>,
}

/// Resolves `manifest` as the manifest of the project at `root`, keeping the
/// pins of its lockfile unless `update` is set.
pub(crate) fn resolve_project(
    root: &Path,
    manifest: &ProjectManifest,
    update: bool,
) -> Result<Resolution, ProjectError> {
    let lock_path = root.join("zirk.lock");
    let old_lock = if lock_path.is_file() {
        project::read_lockfile(&lock_path)?.packages
    } else {
        BTreeMap::new()
    };
    let mut resolver = Resolver {
        project_root: root.to_path_buf(),
        old_lock,
        new_lock: BTreeMap::new(),
        visited: BTreeSet::new(),
        registries: read_registry_config()?,
        registry_trust: read_registry_trust()?,
        registry_bindings: BTreeMap::new(),
        update,
        warnings: Vec::new(),
        requires: BTreeMap::new(),
        importer: Importer::default(),
        origin: Origin::default(),
        requests: BTreeMap::new(),
        contents: HashMap::new(),
        artifacts: BTreeMap::new(),
    };

    resolver.resolve_dependencies(root, manifest, true, false)?;
    for (name, artifact) in &resolver.artifacts {
        check_built_against(name, artifact, &resolver.contents)?;
    }
    Ok(Resolution {
        lock: Lockfile {
            packages: resolver.new_lock,
        },
        requires: resolver.requires,
        warnings: resolver.warnings,
    })
}

#[cfg(feature = "backend")]
pub fn publish_current_project(
    registry_name: &str,
    signing_key_id: &str,
    credential_path: &Path,
) -> Result<PublishedPackage, ProjectError> {
    let manifest_path = project::discover(Path::new("."))
        .ok_or_else(|| ProjectError("could not find a `.zkinit` package project".into()))?;
    let root = manifest_path.parent().unwrap_or(Path::new("."));
    publish_project(root, registry_name, signing_key_id, credential_path)
}

#[cfg(feature = "backend")]
pub fn publish_project(
    root: &Path,
    registry_name: &str,
    signing_key_id: &str,
    credential_path: &Path,
) -> Result<PublishedPackage, ProjectError> {
    let root = root.canonicalize().map_err(|error| {
        ProjectError(format!(
            "could not resolve package project `{}`: {error}",
            root.display()
        ))
    })?;
    let manifest = project::read_manifest(&root.join(".zkinit"))?;
    if manifest.kind != ProjectKind::Package {
        return Err(ProjectError(
            "`zirk publish` requires a package project (`type: package`)".into(),
        ));
    }
    let configured = read_registry_config()?;
    let endpoint = configured
        .get(registry_name)
        .ok_or_else(|| ProjectError(format!("registry `{registry_name}` is not configured")))?;
    let trust_config = read_registry_trust()?;
    trust_config.validate()?;
    let trust = trust_config.registry(registry_name).ok_or_else(|| {
        ProjectError(format!(
            "registry `{registry_name}` has no trust policy; configure `registry-trust.json`"
        ))
    })?;
    let registry_identity = registry::normalize_registry_identity(endpoint)?;
    if trust.identity != registry_identity {
        return Err(ProjectError(format!(
            "registry `{registry_name}` endpoint does not match its trusted identity"
        )));
    }
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let trusted_key =
        trust_config.trusted_key(&registry_identity, signing_key_id, &manifest.name, now_unix)?;

    let temporary = unique_publish_directory()?;
    let result = (|| {
        let artifact_path = temporary.join("package.zpkg");
        let artifact = crate::zpkg::create_from_project(&root, &artifact_path)?;
        if artifact.index.package != manifest.name || artifact.index.version != manifest.version {
            return Err(ProjectError(
                "created `.zpkg` identity differs from the package manifest".into(),
            ));
        }
        crate::zpkg::verify_payload(&artifact)?;
        let artifact_bytes = fs::read(&artifact_path)
            .map_err(|error| ProjectError(format!("could not read built `.zpkg`: {error}")))?;
        let artifact_digest = raw_artifact_digest(&artifact_bytes);
        let envelope = registry::FileSigningCredential::new(credential_path).sign(
            &registry_identity,
            &manifest.name,
            &manifest.version,
            &artifact_digest,
            signing_key_id,
        )?;
        let public_key = base64::engine::general_purpose::STANDARD
            .decode(&trusted_key.public_key)
            .map_err(|_| ProjectError("trusted registry public key is malformed".into()))?;
        envelope.verify_signature(&public_key)?;
        let envelope_bytes = serde_json::to_vec(&envelope).map_err(|error| {
            ProjectError(format!("could not encode signature envelope: {error}"))
        })?;
        let relative = registry_package_relative_path(&manifest.name, &manifest.version)?;
        publish_registry_record(
            endpoint,
            registry_name,
            &registry_identity,
            &trust_config,
            now_unix,
            &relative,
            &artifact_bytes,
            &envelope_bytes,
            &artifact_digest,
            &manifest.name,
            &manifest.version,
            &temporary,
        )?;
        Ok(PublishedPackage {
            package: manifest.name.clone(),
            version: manifest.version.clone(),
            artifact_digest,
            signing_key_id: signing_key_id.to_owned(),
            registry_identity: registry_identity.clone(),
        })
    })();
    let _ = fs::remove_dir_all(&temporary);
    result
}

/// Changes the yank state of an immutable HTTPS registry release. The
/// registry authenticates the configured credential provider; this client
/// verifies the current signed release before sending metadata-only mutation
/// and checks that the response preserves the signed artifact identity.
pub fn set_registry_yanked(
    registry_name: &str,
    package: &str,
    version: &str,
    yanked: bool,
) -> Result<registry::RegistryReleaseV1, ProjectError> {
    let configured = read_registry_config()?;
    let endpoint = configured
        .get(registry_name)
        .ok_or_else(|| ProjectError(format!("registry `{registry_name}` is not configured")))?;
    if !crate::registry_http::is_https_endpoint(endpoint) {
        return Err(ProjectError(
            "yank and unyank require a configured HTTPS registry".into(),
        ));
    }
    let identity = registry::normalize_registry_identity(endpoint)?;
    let trust_config = read_registry_trust()?;
    trust_config.validate()?;
    let trust = trust_config.registry(registry_name).ok_or_else(|| {
        ProjectError(format!(
            "registry `{registry_name}` has no trust policy; configure `registry-trust.json`"
        ))
    })?;
    if trust.identity != identity {
        return Err(ProjectError(format!(
            "registry `{registry_name}` endpoint does not match its trusted identity"
        )));
    }
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let client = crate::registry_http::RegistryHttpClient::new(
        endpoint,
        registry_name,
        crate::registry_http::configured_credential_provider(registry_name)?,
    )?;
    set_registry_yanked_with_client(
        &client,
        &trust_config,
        &identity,
        package,
        version,
        yanked,
        now_unix,
    )
}

fn set_registry_yanked_with_client(
    client: &crate::registry_http::RegistryHttpClient,
    trust_config: &RegistryTrustConfig,
    identity: &str,
    package: &str,
    version: &str,
    yanked: bool,
    now_unix: u64,
) -> Result<registry::RegistryReleaseV1, ProjectError> {
    registry_package_base_relative_path(package)?;
    let version = semver::Version::parse(version)
        .map_err(|_| ProjectError(format!("invalid package version `{version}`")))?
        .to_string();
    let package_segment = crate::registry_http::encode_path_segment(package);
    let version_segment = crate::registry_http::encode_path_segment(&version);
    let route = format!("v1/packages/{package_segment}/{version_segment}");
    let current = client.metadata(&route, true)?;
    if current.status != 200 {
        return Err(crate::registry_http::protocol_error(
            current.status,
            &current.body,
        ));
    }
    let current: registry::RegistryReleaseV1 = serde_json::from_slice(&current.body)
        .map_err(|_| ProjectError("HTTPS registry release metadata is malformed".into()))?;
    current.validate()?;
    verify_yank_release(
        &current,
        identity,
        package,
        &version,
        trust_config,
        now_unix,
    )?;

    let body = serde_json::to_vec(&registry::RegistryYankRequestV1 {
        schema_version: 1,
        yanked,
    })
    .map_err(|_| ProjectError("could not encode HTTPS registry yank request".into()))?;
    let response = client.request(
        "PUT",
        &format!("{route}/yank"),
        Some(&body),
        registry::MAX_REGISTRY_METADATA_BYTES,
        true,
    )?;
    if response.status != 200 {
        return Err(crate::registry_http::protocol_error(
            response.status,
            &response.body,
        ));
    }
    let updated: registry::RegistryReleaseV1 = serde_json::from_slice(&response.body)
        .map_err(|_| ProjectError("HTTPS registry yank response is malformed".into()))?;
    updated.validate()?;
    verify_yank_release(
        &updated,
        identity,
        package,
        &version,
        trust_config,
        now_unix,
    )?;
    if updated.signature != current.signature || updated.artifact_size != current.artifact_size {
        return Err(ProjectError(
            "HTTPS registry yank response changed immutable release metadata".into(),
        ));
    }
    if updated.yanked != yanked {
        return Err(ProjectError(
            "HTTPS registry yank response does not match the requested state".into(),
        ));
    }
    Ok(updated)
}

fn verify_yank_release(
    release: &registry::RegistryReleaseV1,
    identity: &str,
    package: &str,
    version: &str,
    trust_config: &RegistryTrustConfig,
    now_unix: u64,
) -> Result<(), ProjectError> {
    let signature = &release.signature;
    if signature.registry_identity != identity
        || signature.package != package
        || signature.version != version
    {
        return Err(ProjectError(
            "HTTPS registry release identity does not match the yank request".into(),
        ));
    }
    let key = trust_config.trusted_key(identity, &signature.signing_key_id, package, now_unix)?;
    let public_key = base64::engine::general_purpose::STANDARD
        .decode(&key.public_key)
        .map_err(|_| ProjectError("trusted registry public key is malformed".into()))?;
    signature.verify_signature(&public_key)
}

fn https_locked_release_is_yanked(
    endpoint: &str,
    registry_name: &str,
    package: &str,
    version: &str,
    identity: &str,
    trust_config: &RegistryTrustConfig,
    now_unix: u64,
) -> Result<bool, ProjectError> {
    use crate::registry_http::{RegistryHttpClient, configured_credential_provider};

    let client = RegistryHttpClient::new(
        endpoint,
        registry_name,
        configured_credential_provider(registry_name)?,
    )?;
    let route = format!(
        "v1/packages/{}/versions",
        crate::registry_http::encode_path_segment(package)
    );
    let response = client.metadata(&route, true)?;
    if response.status != 200 {
        return Err(crate::registry_http::protocol_error(
            response.status,
            &response.body,
        ));
    }
    let index: registry::RegistryIndexV1 = serde_json::from_slice(&response.body)
        .map_err(|_| ProjectError("HTTPS registry package index is malformed".into()))?;
    index.validate()?;
    if index.package != package {
        return Err(ProjectError(
            "HTTPS registry package index identity does not match the dependency".into(),
        ));
    }
    let release = index
        .releases
        .iter()
        .find(|release| release.signature.version == version)
        .ok_or_else(|| {
            ProjectError(format!(
                "HTTPS registry index no longer lists locked package `{package}@{version}`"
            ))
        })?;
    verify_yank_release(release, identity, package, version, trust_config, now_unix)?;
    Ok(release.yanked)
}

fn unique_publish_directory() -> Result<PathBuf, ProjectError> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zirk-publish-{}-{nonce}", std::process::id()));
    // It will hold unpublished sources and a copy of the registry.
    #[cfg(unix)]
    let builder = {
        let mut builder = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = fs::DirBuilder::new();
    builder.create(&path).map_err(|error| {
        ProjectError(format!("could not create publication workspace: {error}"))
    })?;
    Ok(path)
}

fn registry_package_relative_path(package: &str, version: &str) -> Result<PathBuf, ProjectError> {
    let version = semver::Version::parse(version)
        .map_err(|error| ProjectError(format!("invalid package version `{version}`: {error}")))?;
    let mut relative = registry_package_base_relative_path(package)?;
    relative.push(version.to_string());
    Ok(relative)
}

fn registry_package_base_relative_path(package: &str) -> Result<PathBuf, ProjectError> {
    let mut relative = PathBuf::from("packages");
    for component in package.split('.') {
        if component.is_empty()
            || !component
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(ProjectError(format!(
                "package name `{package}` is not safe for registry storage"
            )));
        }
        relative.push(component);
    }
    Ok(relative)
}

#[allow(clippy::too_many_arguments)] // Keep the signed publication identity inputs explicit at this trust boundary.
fn publish_https_registry_record(
    endpoint: &str,
    registry_name: &str,
    registry_identity: &str,
    artifact_bytes: &[u8],
    envelope_bytes: &[u8],
    artifact_digest: &str,
    package: &str,
    version: &str,
) -> Result<(), ProjectError> {
    use crate::registry_http::{RegistryHttpClient, configured_credential_provider};

    let client = RegistryHttpClient::new(
        endpoint,
        registry_name,
        configured_credential_provider(registry_name)?,
    )?;
    publish_https_registry_record_with_client(
        &client,
        registry_identity,
        artifact_bytes,
        envelope_bytes,
        artifact_digest,
        package,
        version,
    )
}

#[allow(clippy::too_many_arguments)]
fn publish_https_registry_record_with_client(
    client: &crate::registry_http::RegistryHttpClient,
    registry_identity: &str,
    artifact_bytes: &[u8],
    envelope_bytes: &[u8],
    artifact_digest: &str,
    package: &str,
    version: &str,
) -> Result<(), ProjectError> {
    if artifact_bytes.is_empty()
        || artifact_bytes.len() as u64 > crate::registry::MAX_REGISTRY_ARTIFACT_BYTES
    {
        return Err(ProjectError(
            "`.zpkg` artifact exceeds the HTTPS registry size limit".into(),
        ));
    }
    let envelope: registry::SignatureEnvelope = serde_json::from_slice(envelope_bytes)
        .map_err(|_| ProjectError("publication signature envelope is malformed".into()))?;
    envelope.validate()?;
    if envelope.registry_identity != registry_identity
        || envelope.package != package
        || envelope.version != version
        || envelope.artifact_digest != artifact_digest
        || raw_artifact_digest(artifact_bytes) != artifact_digest
    {
        return Err(ProjectError(
            "publication identity or artifact digest does not match its signature".into(),
        ));
    }

    let package_segment = crate::registry_http::encode_path_segment(package);
    let version_segment = crate::registry_http::encode_path_segment(version);
    let base_route = format!("v1/packages/{package_segment}/{version_segment}");
    let mut idempotency_bytes = [0_u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut idempotency_bytes)
        .map_err(|_| ProjectError("could not create registry idempotency token".into()))?;
    let idempotency_key = idempotency_bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    idempotency_bytes.zeroize();
    let publish_body = serde_json::to_vec(&registry::RegistryPublishRequestV1 {
        schema_version: 1,
        signature: envelope.clone(),
        artifact_size: artifact_bytes.len() as u64,
        idempotency_key,
    })
    .map_err(|_| ProjectError("could not encode HTTPS registry publication request".into()))?;
    let begin = client.request(
        "POST",
        &format!("{base_route}/publication"),
        Some(&publish_body),
        crate::registry::MAX_REGISTRY_METADATA_BYTES,
        true,
    )?;
    if !matches!(begin.status, 200 | 201) {
        return Err(crate::registry_http::protocol_error(
            begin.status,
            &begin.body,
        ));
    }
    let upload: registry::RegistryUploadV1 = serde_json::from_slice(&begin.body)
        .map_err(|_| ProjectError("HTTPS registry upload response is malformed".into()))?;
    upload.validate()?;
    if upload.already_committed {
        let current = client.metadata(&base_route, true)?;
        if current.status != 200 {
            return Err(crate::registry_http::protocol_error(
                current.status,
                &current.body,
            ));
        }
        let release: registry::RegistryReleaseV1 = serde_json::from_slice(&current.body)
            .map_err(|_| ProjectError("HTTPS registry release metadata is malformed".into()))?;
        release.validate()?;
        return verify_published_release(&release, &envelope, artifact_bytes.len() as u64);
    }

    let uploaded = client.request(
        "PUT",
        &format!(
            "v1/uploads/{}/artifact",
            crate::registry_http::encode_path_segment(&upload.upload_id)
        ),
        Some(artifact_bytes),
        crate::registry::MAX_REGISTRY_ARTIFACT_BYTES as usize,
        true,
    )?;
    if uploaded.status != 204 {
        return Err(crate::registry_http::protocol_error(
            uploaded.status,
            &uploaded.body,
        ));
    }
    let committed = client.request(
        "POST",
        &format!(
            "v1/uploads/{}/commit",
            crate::registry_http::encode_path_segment(&upload.upload_id)
        ),
        Some(&[]),
        crate::registry::MAX_REGISTRY_METADATA_BYTES,
        true,
    )?;
    if committed.status != 200 {
        return Err(crate::registry_http::protocol_error(
            committed.status,
            &committed.body,
        ));
    }
    let release: registry::RegistryReleaseV1 = serde_json::from_slice(&committed.body)
        .map_err(|_| ProjectError("HTTPS registry commit response is malformed".into()))?;
    release.validate()?;
    verify_published_release(&release, &envelope, artifact_bytes.len() as u64)
}

fn verify_published_release(
    release: &registry::RegistryReleaseV1,
    expected: &registry::SignatureEnvelope,
    expected_size: u64,
) -> Result<(), ProjectError> {
    if release.signature != *expected || release.artifact_size != expected_size || release.yanked {
        return Err(ProjectError(
            "HTTPS registry committed metadata that differs from the immutable publication".into(),
        ));
    }
    Ok(())
}

// Keep the trust and immutable-version binding inputs separate and visible at
// this security boundary rather than hiding them in an opaque context object.
#[allow(clippy::too_many_arguments)]
fn publish_registry_record(
    endpoint: &str,
    registry_name: &str,
    registry_identity: &str,
    trust_config: &RegistryTrustConfig,
    now_unix: u64,
    relative: &Path,
    artifact_bytes: &[u8],
    envelope_bytes: &[u8],
    artifact_digest: &str,
    package: &str,
    version: &str,
    temporary: &Path,
) -> Result<(), ProjectError> {
    if crate::registry_http::is_https_endpoint(endpoint) {
        return publish_https_registry_record(
            endpoint,
            registry_name,
            registry_identity,
            artifact_bytes,
            envelope_bytes,
            artifact_digest,
            package,
            version,
        );
    }
    if let Some(root) = local_registry_path(endpoint)
        && !is_git_repository(&root)
    {
        return publish_local_record(
            &root,
            relative,
            artifact_bytes,
            envelope_bytes,
            artifact_digest,
            registry_identity,
            trust_config,
            now_unix,
            package,
            version,
        );
    }

    let checkout = temporary.join("registry");
    clone_registry_for_publication(endpoint, &checkout)?;
    // Whoever writes to the registry could commit a link in place of any of
    // these directories.
    let stage_root = ensure_registry_directory(&checkout, Path::new(".staging"))?;
    if let Some(parent) = relative.parent() {
        ensure_registry_directory(&checkout, parent)?;
    }
    let final_path = checkout.join(relative);
    match fs::symlink_metadata(&final_path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            return Err(ProjectError(
                "registry version path is not a regular directory".into(),
            ));
        }
        Ok(_) => {
            return verify_idempotent_publication(
                &final_path,
                artifact_digest,
                registry_identity,
                trust_config,
                now_unix,
                package,
                version,
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(ProjectError(
                "could not inspect registry version path".into(),
            ));
        }
    }
    let stage = stage_root.join(format!(
        "{}-{}-{}",
        std::process::id(),
        package.replace('.', "_"),
        version
    ));
    write_registry_stage(&stage, artifact_bytes, envelope_bytes)?;
    fs::rename(&stage, &final_path).map_err(|_| {
        ProjectError("registry version already exists or staged finalization failed".into())
    })?;
    let relative = relative.to_string_lossy().replace('\\', "/");
    run_git_publish(&checkout, &relative)?;
    Ok(())
}

fn local_registry_path(endpoint: &str) -> Option<PathBuf> {
    if Path::new(endpoint).is_absolute() {
        return Some(PathBuf::from(endpoint));
    }
    let url = url::Url::parse(endpoint).ok()?;
    (url.scheme() == "file")
        .then(|| url.to_file_path().ok())
        .flatten()
}

fn is_git_repository(path: &Path) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--is-bare-repository"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn ensure_local_registry_root(root: &Path) -> Result<PathBuf, ProjectError> {
    if let Ok(metadata) = fs::symlink_metadata(root)
        && metadata.file_type().is_symlink()
    {
        return Err(ProjectError(
            "local registry root must not be a symbolic link".into(),
        ));
    }
    fs::create_dir_all(root)
        .map_err(|error| ProjectError(format!("could not create local registry: {error}")))?;
    let canonical = root
        .canonicalize()
        .map_err(|error| ProjectError(format!("could not resolve local registry: {error}")))?;
    if !canonical.is_dir() {
        return Err(ProjectError(
            "local registry root is not a directory".into(),
        ));
    }
    Ok(canonical)
}

fn ensure_registry_directory(root: &Path, relative: &Path) -> Result<PathBuf, ProjectError> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(ProjectError(
                "registry path contains an invalid component".into(),
            ));
        };
        let next = current.join(name);
        match fs::symlink_metadata(&next) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(ProjectError(
                    "registry path contains a symbolic link".into(),
                ));
            }
            Ok(metadata) if metadata.is_dir() => current = next,
            Ok(_) => {
                return Err(ProjectError(
                    "registry path component is not a directory".into(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&next).map_err(|error| {
                    ProjectError(format!("could not create registry namespace: {error}"))
                })?;
                current = next;
            }
            Err(error) => {
                return Err(ProjectError(format!(
                    "could not inspect registry path: {error}"
                )));
            }
        }
    }
    Ok(current)
}

// Each binding is checked or recorded independently during local publication;
// keep those security-relevant inputs explicit at this boundary.
#[allow(clippy::too_many_arguments)]
fn publish_local_record(
    root: &Path,
    relative: &Path,
    artifact_bytes: &[u8],
    envelope_bytes: &[u8],
    artifact_digest: &str,
    registry_identity: &str,
    trust_config: &RegistryTrustConfig,
    now_unix: u64,
    package: &str,
    version: &str,
) -> Result<(), ProjectError> {
    let registry_root = ensure_local_registry_root(root)?;
    let final_path = registry_root.join(relative);
    if let Some(parent) = relative.parent() {
        ensure_registry_directory(&registry_root, parent)?;
    }
    match fs::symlink_metadata(&final_path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            return Err(ProjectError(
                "registry version path is not a regular directory".into(),
            ));
        }
        Ok(_) => {
            return verify_idempotent_publication(
                &final_path,
                artifact_digest,
                registry_identity,
                trust_config,
                now_unix,
                package,
                version,
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => {
            return Err(ProjectError(
                "could not inspect registry version path".into(),
            ));
        }
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let stage_root = ensure_registry_directory(&registry_root, Path::new(".staging"))?;
    let stage = stage_root.join(format!("{}-{nonce}", std::process::id()));
    write_registry_stage(&stage, artifact_bytes, envelope_bytes)?;
    if let Ok(metadata) = fs::symlink_metadata(&final_path)
        && (metadata.file_type().is_symlink() || !metadata.is_dir())
    {
        let _ = fs::remove_dir_all(&stage);
        return Err(ProjectError(
            "registry version path is not a regular directory".into(),
        ));
    }
    match fs::rename(&stage, &final_path) {
        Ok(()) => Ok(()),
        Err(_) if final_path.exists() => {
            let _ = fs::remove_dir_all(&stage);
            verify_idempotent_publication(
                &final_path,
                artifact_digest,
                registry_identity,
                trust_config,
                now_unix,
                package,
                version,
            )
        }
        Err(_) => {
            let _ = fs::remove_dir_all(&stage);
            Err(ProjectError(
                "could not atomically finalize registry publication".into(),
            ))
        }
    }
}

fn write_registry_stage(
    stage: &Path,
    artifact_bytes: &[u8],
    envelope_bytes: &[u8],
) -> Result<(), ProjectError> {
    fs::create_dir_all(stage).map_err(|error| {
        ProjectError(format!("could not create registry staging area: {error}"))
    })?;
    let result = (|| {
        fs::write(stage.join("artifact.zpkg"), artifact_bytes)
            .map_err(|_| ProjectError("could not stage package artifact".into()))?;
        fs::write(stage.join("signature.json"), envelope_bytes)
            .map_err(|_| ProjectError("could not stage package signature".into()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(stage);
    }
    result
}

/// Reads one file of a registry checkout or directory, whose contents are not
/// verified yet: only a regular file within the limit of the HTTPS client.
fn read_registry_file(path: &Path, limit: u64) -> Result<Vec<u8>, ()> {
    let is_file = fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file());
    if !is_file {
        return Err(());
    }
    let mut bytes = Vec::new();
    let file = fs::File::open(path).map_err(|_| ())?;
    std::io::Read::read_to_end(&mut std::io::Read::take(file, limit + 1), &mut bytes)
        .map_err(|_| ())?;
    (bytes.len() as u64 <= limit).then_some(bytes).ok_or(())
}

fn verify_idempotent_publication(
    existing: &Path,
    artifact_digest: &str,
    registry_identity: &str,
    trust_config: &RegistryTrustConfig,
    now_unix: u64,
    package: &str,
    version: &str,
) -> Result<(), ProjectError> {
    let artifact_bytes = read_registry_file(
        &existing.join("artifact.zpkg"),
        registry::MAX_REGISTRY_ARTIFACT_BYTES,
    )
    .map_err(|_| ProjectError("existing registry artifact is missing".into()))?;
    if raw_artifact_digest(&artifact_bytes) != artifact_digest {
        return Err(ProjectError(format!(
            "immutable registry version `{package}@{version}` already exists with different artifact bytes"
        )));
    }
    let envelope: registry::SignatureEnvelope = serde_json::from_slice(
        &read_registry_file(
            &existing.join("signature.json"),
            registry::MAX_REGISTRY_METADATA_BYTES as u64,
        )
        .map_err(|_| ProjectError("existing registry signature is missing".into()))?,
    )
    .map_err(|_| ProjectError("existing registry signature is malformed".into()))?;
    envelope.validate()?;
    if envelope.registry_identity != registry_identity
        || envelope.package != package
        || envelope.version != version
        || envelope.artifact_digest != artifact_digest
    {
        return Err(ProjectError(format!(
            "immutable registry version `{package}@{version}` has a mismatched signature envelope"
        )));
    }
    let key = trust_config.trusted_key(
        registry_identity,
        &envelope.signing_key_id,
        package,
        now_unix,
    )?;
    let public_key = base64::engine::general_purpose::STANDARD
        .decode(&key.public_key)
        .map_err(|_| ProjectError("trusted registry public key is malformed".into()))?;
    envelope.verify_signature(&public_key)?;
    let artifact = crate::zpkg::decode(&artifact_bytes)?;
    crate::zpkg::verify_payload(&artifact)?;
    if artifact.index.package == package && artifact.index.version == version {
        return Ok(());
    }
    Err(ProjectError(format!(
        "immutable registry version `{package}@{version}` already exists with different artifact bytes"
    )))
}

fn raw_artifact_digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn run_git_publish(checkout: &Path, relative: &str) -> Result<(), ProjectError> {
    let add = git_publish_command()
        .arg("-C")
        .arg(checkout)
        .args(["add", "--", relative])
        .output()
        .map_err(|_| ProjectError("could not start Git for registry publication".into()))?;
    if !add.status.success() {
        return Err(ProjectError(
            "Git could not stage registry publication".into(),
        ));
    }
    let commit = git_publish_command()
        .arg("-C")
        .arg(checkout)
        .args([
            "-c",
            "user.name=Zirk Registry Publisher",
            "-c",
            "user.email=zirk-publisher@invalid",
        ])
        .args([
            "commit",
            "--quiet",
            "-m",
            "publish immutable package version",
        ])
        .output()
        .map_err(|_| ProjectError("could not start Git for registry publication".into()))?;
    if !commit.status.success() {
        return Err(ProjectError(
            "Git could not commit registry publication".into(),
        ));
    }
    let branch = git_publish_command()
        .arg("-C")
        .arg(checkout)
        .args(["symbolic-ref", "--short", "HEAD"])
        .output()
        .map_err(|_| ProjectError("could not identify registry branch".into()))?;
    if !branch.status.success() {
        return Err(ProjectError(
            "registry checkout is not on a publishable branch".into(),
        ));
    }
    let branch = String::from_utf8(branch.stdout)
        .map_err(|_| ProjectError("registry branch name is invalid".into()))?
        .trim()
        .to_owned();
    let refspec = format!("HEAD:refs/heads/{branch}");
    let push = git_publish_command()
        .arg("-C")
        .arg(checkout)
        .args(["push", "--atomic", "origin", &refspec])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| ProjectError("could not start Git for registry publication".into()))?;
    if !push.status.success() {
        return Err(ProjectError(
            "registry rejected atomic publication; verify remote availability and write access"
                .into(),
        ));
    }
    Ok(())
}

fn git_publish_command() -> Command {
    let mut command = Command::new("git");
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

impl Resolver {
    fn resolve_dependencies(
        &mut self,
        importer_root: &Path,
        manifest: &ProjectManifest,
        include_root_dev_dependencies: bool,
        importer_is_artifact: bool,
    ) -> Result<(), ProjectError> {
        let build_only_generators = if !importer_is_artifact {
            BTreeSet::new()
        } else {
            portable_runtime_dependencies(importer_root)
                .map(|runtime_dependencies| {
                    manifest
                        .generators
                        .values()
                        .map(|generator| generator.package.as_str())
                        .filter(|package| !runtime_dependencies.contains(*package))
                        .collect()
                })
                .unwrap_or_default()
        };
        let importer = Importer {
            name: manifest.name.clone(),
            is_artifact: importer_is_artifact,
            origin: self.origin.clone(),
        };
        let dev_dependencies = include_root_dev_dependencies
            .then(|| manifest.dev_dependencies.values())
            .into_iter()
            .flatten();
        for dependency in manifest
            .dependencies
            .values()
            .filter(|dependency| !build_only_generators.contains(dependency.name.as_str()))
            .chain(dev_dependencies)
        {
            self.importer = importer.clone();
            self.resolve_one(importer_root, dependency)?;
        }
        Ok(())
    }

    fn resolve_one(
        &mut self,
        importer_root: &Path,
        dependency: &Dependency,
    ) -> Result<(), ProjectError> {
        self.check_artifact_directory(importer_root, dependency)?;
        let locator = project::dependency_locator(&dependency.source);
        if let Some(existing) = self.new_lock.get(&dependency.name).cloned() {
            return self.check_same_request(importer_root, dependency, &locator, &existing);
        }

        self.check_source(importer_root, dependency)?;
        let (package_root, revision) = self.materialize(importer_root, dependency)?;
        let package_manifest = project::read_manifest(&package_root.join(".zkinit"))?;
        if package_manifest.kind != ProjectKind::Package {
            return Err(ProjectError(format!(
                "dependency `{}` resolves to an application; dependency manifests must use `type: package`",
                dependency.name
            )));
        }
        if package_manifest.name != dependency.name {
            return Err(ProjectError(format!(
                "dependency `{}` resolves to package `{}`",
                dependency.name, package_manifest.name
            )));
        }
        if !project::lock_version_satisfies(&dependency.constraint, &package_manifest.version)? {
            return Err(ProjectError(format!(
                "package `{}` version `{}` does not satisfy `{}`",
                dependency.name, package_manifest.version, dependency.constraint
            )));
        }
        let (registry_identity, signing_key_id, registry_digest) = self
            .registry_bindings
            .remove(&dependency.name)
            .map_or((None, None, None), |(identity, key_id, digest)| {
                (Some(identity), Some(key_id), digest)
            });
        let integrity = if let Some(digest) = registry_digest {
            digest
        } else if let Some(path) = local_artifact_path(&dependency.source) {
            let artifact_path = resolve_local_path(importer_root, path, &dependency.name)?;
            crate::zpkg::read(&artifact_path)?.integrity
        } else {
            project::package_integrity_hash(&package_root, &package_manifest)?
        };
        if let Some(expected) = &dependency.integrity
            && expected != &integrity
        {
            return Err(ProjectError(format!(
                "dependency `{}` does not match its declared integrity value",
                dependency.name
            )));
        }
        let package = LockedPackage {
            name: dependency.name.clone(),
            version: package_manifest.version.clone(),
            source: source_kind(&dependency.source).into(),
            locator,
            revision,
            registry_identity,
            signing_key_id,
            hash: integrity,
            package_root: package_manifest.entry.to_string_lossy().into_owned(),
        };
        self.new_lock
            .insert(dependency.name.clone(), package.clone());
        let artifact = project::is_artifact_dependency(&dependency.source);
        let content = content_of(
            &package_root,
            &package_manifest,
            artifact.then_some(package.hash.as_str()),
        )?;
        self.contents.insert(dependency.name.clone(), content);
        if artifact {
            self.artifacts
                .insert(dependency.name.clone(), package_root.clone());
        }
        let path = match &dependency.source {
            DependencySource::Local(path) | DependencySource::Vendored(path) => {
                Some(resolve_local_path(importer_root, path, &dependency.name)?)
            }
            DependencySource::Git(_) | DependencySource::Registry(_) => None,
        };
        self.requests.insert(
            dependency.name.clone(),
            Request {
                importer: self.importer.name.clone(),
                revision: dependency.revision.clone(),
                path,
            },
        );
        self.requires
            .insert(dependency.name.clone(), package_manifest.requires.clone());

        if self.visited.insert(dependency.name.clone()) {
            self.origin = self.origin_of(dependency, &package_root, artifact);
            self.resolve_dependencies(&package_root, &package_manifest, false, artifact)?;
        }
        Ok(())
    }

    /// The origin of a package the current importer names.
    fn origin_of(&self, dependency: &Dependency, root: &Path, artifact: bool) -> Origin {
        let importer = &self.importer.origin;
        let (acquired, network) = match &dependency.source {
            DependencySource::Local(_) | DependencySource::Vendored(_) => (artifact, false),
            DependencySource::Git(repository) => (true, !is_local_repository(repository)),
            DependencySource::Registry(registry) => (
                true,
                self.registries
                    .get(registry)
                    .is_none_or(|endpoint| local_registry_path(endpoint).is_none()),
            ),
        };
        Origin {
            boundary: if acquired {
                Some(root.to_path_buf())
            } else {
                importer.boundary.clone()
            },
            network: importer.network || network,
        }
    }

    /// Refuses a source an acquired package may not name: a path outside its
    /// own files, or a repository on this host.
    fn check_source(
        &self,
        importer_root: &Path,
        dependency: &Dependency,
    ) -> Result<(), ProjectError> {
        let origin = &self.importer.origin;
        let refused = match &dependency.source {
            DependencySource::Local(path) | DependencySource::Vendored(path) => {
                match &origin.boundary {
                    None => false,
                    Some(boundary) => {
                        let boundary = boundary.canonicalize().map_err(|error| {
                            ProjectError(format!("could not resolve package root: {error}"))
                        })?;
                        !resolve_local_path(importer_root, path, &dependency.name)?
                            .starts_with(boundary)
                    }
                }
            }
            DependencySource::Git(repository) => origin.network && is_local_repository(repository),
            DependencySource::Registry(_) => false,
        };
        if refused {
            return Err(ProjectError(format!(
                "package `{}` names dependency `{}` at `{}`, which is outside the package; a package that was not written in this project can only name its own files or a remote source",
                self.importer.name,
                dependency.name,
                project::dependency_locator(&dependency.source)
            )));
        }
        Ok(())
    }

    /// A directory named by an artifact is read from the artifact's own files,
    /// whoever else declares the package. Stops here when it is not there,
    /// since building the project would.
    fn check_artifact_directory(
        &self,
        importer_root: &Path,
        dependency: &Dependency,
    ) -> Result<(), ProjectError> {
        let (DependencySource::Local(path) | DependencySource::Vendored(path)) = &dependency.source
        else {
            return Ok(());
        };
        if !self.importer.is_artifact
            || path
                .extension()
                .is_some_and(|extension| extension == "zpkg")
            || project::canonical_child_without_symlinks(importer_root, path, "dependency")
                .is_ok_and(|root| root.join(".zkinit").is_file())
        {
            return Ok(());
        }
        let importer = &self.importer.name;
        let name = &dependency.name;
        Err(ProjectError(format!(
            "package `{importer}` names `{name}` as `{}`, a directory that cannot be resolved from its artifact; use a build of `{importer}` that names `{name}` as a `.zpkg`, a registry or a Git repository",
            project::dependency_locator(&dependency.source)
        )))
    }

    /// A second request for a package must name what the first one did.
    fn check_same_request(
        &self,
        importer_root: &Path,
        dependency: &Dependency,
        locator: &str,
        existing: &LockedPackage,
    ) -> Result<(), ProjectError> {
        let name = &dependency.name;
        let importer = &self.importer.name;
        let first = self.requests.get(name);
        let first_importer = first.map_or("the project", |request| request.importer.as_str());
        if existing.locator != locator
            || !project::lock_version_satisfies(&dependency.constraint, &existing.version)?
        {
            return Err(ProjectError(format!(
                "dependency `{name}` is required with incompatible sources or versions in the locked graph: `{first_importer}` selected {} {}, `{importer}` asks for {locator} {}",
                existing.locator, existing.version, dependency.constraint
            )));
        }
        if let Some(expected) = &dependency.integrity
            && expected != &existing.hash
        {
            return Err(ProjectError(format!(
                "dependency `{name}` as selected for `{first_importer}` does not match the integrity value `{importer}` declares"
            )));
        }
        match &dependency.source {
            DependencySource::Git(repository) => {
                let Some(revision) = &dependency.revision else {
                    return Ok(());
                };
                let first_revision = first.and_then(|request| request.revision.as_deref());
                if first_revision == Some(revision) {
                    return Ok(());
                }
                let commit = self.git_commit(repository, revision)?;
                let first_commit = match first_revision {
                    Some(first_revision) => self.git_commit(repository, first_revision)?,
                    None => existing.revision.clone().unwrap_or_default(),
                };
                if commit != first_commit {
                    return Err(ProjectError(format!(
                        "dependency `{name}` is required at two revisions: `{first_importer}` asks for `{}` (commit {first_commit}), `{importer}` asks for `{revision}` (commit {commit})",
                        first_revision.unwrap_or("the locked revision")
                    )));
                }
            }
            DependencySource::Local(path) | DependencySource::Vendored(path) => {
                let Some(first_path) = first.and_then(|request| request.path.as_ref()) else {
                    return Ok(());
                };
                if !self.importer.is_artifact
                    && resolve_local_path(importer_root, path, name)? != *first_path
                {
                    return Err(ProjectError(format!(
                        "dependency `{name}` is required from two places: `{first_importer}` and `{importer}` name different paths"
                    )));
                }
            }
            DependencySource::Registry(_) => {}
        }
        Ok(())
    }

    /// The commit a revision of a repository names.
    fn git_commit(&self, repository: &str, revision: &str) -> Result<String, ProjectError> {
        let (checkout, commit) = self.checkout_git(repository, revision)?;
        let _ = fs::remove_dir_all(checkout);
        Ok(commit)
    }

    fn materialize(
        &mut self,
        importer_root: &Path,
        dependency: &Dependency,
    ) -> Result<(PathBuf, Option<String>), ProjectError> {
        match &dependency.source {
            DependencySource::Local(path) | DependencySource::Vendored(path) => {
                let root = resolve_local_path(importer_root, path, &dependency.name)?;
                if path
                    .extension()
                    .is_some_and(|extension| extension == "zpkg")
                {
                    let artifact = crate::zpkg::read(&root)?;
                    crate::zpkg::verify_payload(&artifact)?;
                    if artifact.index.package != dependency.name {
                        return Err(ProjectError(format!(
                            "dependency `{}` resolves to artifact package `{}`",
                            dependency.name, artifact.index.package
                        )));
                    }
                    let identity = artifact.integrity.strip_prefix("sha256:").ok_or_else(|| {
                        ProjectError("`.zpkg` integrity value is malformed".into())
                    })?;
                    let destination = package_cache_path(
                        &self.project_root,
                        &dependency.name,
                        &artifact.index.version,
                        identity,
                    );
                    if destination.exists() {
                        crate::zpkg::verify_materialized_api_package(&artifact, &destination)?;
                    } else {
                        if let Some(parent) = destination.parent() {
                            fs::create_dir_all(parent).map_err(|error| {
                                ProjectError(format!("could not create package cache: {error}"))
                            })?;
                        }
                        let stage = destination.with_file_name(format!(
                            "stage-{}-{}",
                            dependency.name,
                            std::process::id()
                        ));
                        if stage.exists() {
                            return Err(ProjectError(format!(
                                "staging path `{}` already exists; inspect the incomplete cache before retrying",
                                stage.display()
                            )));
                        }
                        crate::zpkg::materialize_api_package(&artifact, &stage)?;
                        crate::zpkg::verify_materialized_api_package(&artifact, &stage)?;
                        fs::rename(&stage, &destination).map_err(|error| {
                            let _ = fs::remove_dir_all(&stage);
                            ProjectError(format!(
                                "could not commit verified package cache: {error}"
                            ))
                        })?;
                    }
                    let cached = destination.canonicalize().map_err(|error| {
                        ProjectError(format!("could not resolve package cache: {error}"))
                    })?;
                    Ok((cached, None))
                } else {
                    Ok((root, None))
                }
            }
            DependencySource::Git(repository) => self.materialize_git(dependency, repository),
            DependencySource::Registry(registry) => self.materialize_registry(dependency, registry),
        }
    }

    fn materialize_git(
        &mut self,
        dependency: &Dependency,
        repository: &str,
    ) -> Result<(PathBuf, Option<String>), ProjectError> {
        if !self.update
            && let Some(old) = self.old_lock.get(&dependency.name)
            && old.locator == project::dependency_locator(&dependency.source)
            && project::lock_version_satisfies(&dependency.constraint, &old.version)?
            && let Some(revision) = old.revision.as_deref()
        {
            let cached =
                package_cache_path(&self.project_root, &dependency.name, &old.version, revision);
            if verify_cached_package(&cached, dependency, old).is_ok() {
                return Ok((cached, Some(revision.into())));
            }
            return self.clone_git_revision(dependency, repository, revision, Some(old));
        }

        let revision = dependency.revision.as_deref().ok_or_else(|| {
            ProjectError(format!(
                "Git dependency `{}` needs an explicit `rev` before `zirk install`",
                dependency.name
            ))
        })?;
        self.clone_git_revision(dependency, repository, revision, None)
    }

    fn clone_git_revision(
        &self,
        dependency: &Dependency,
        repository: &str,
        requested_revision: &str,
        locked: Option<&LockedPackage>,
    ) -> Result<(PathBuf, Option<String>), ProjectError> {
        let (staged_repo, revision) = self.checkout_git(repository, requested_revision)?;
        if let Some(lock) = locked
            && let Err(error) = verify_locked_checkout(&staged_repo, &revision, dependency, lock)
        {
            let _ = fs::remove_dir_all(&staged_repo);
            return Err(error);
        }
        self.install_git_checkout(dependency, &staged_repo, revision)
    }

    /// Clones `repository` at `requested_revision` and returns the checkout
    /// with the commit it resolved to.
    fn checkout_git(
        &self,
        repository: &str,
        requested_revision: &str,
    ) -> Result<(PathBuf, String), ProjectError> {
        if requested_revision.starts_with('-') {
            return Err(ProjectError("Git revision must not start with `-`".into()));
        }
        let cache_parent = self
            .project_root
            .join(".zirk/git")
            .join(stable_hash(repository));
        fs::create_dir_all(&cache_parent).map_err(|error| {
            ProjectError(format!("could not create Git cache directory: {error}"))
        })?;
        let staged_repo = cache_parent.join(format!("clone-{}", std::process::id()));
        if staged_repo.exists() {
            fs::remove_dir_all(&staged_repo).map_err(|error| {
                ProjectError(format!("could not clear temporary Git checkout: {error}"))
            })?;
        }
        git_command()
            .args(["clone", "--quiet", "--no-checkout", "--", repository])
            .arg(git_path(&staged_repo))
            .stdout(Stdio::null())
            .output()
            .map_err(|error| ProjectError(format!("could not start Git: {error}")))
            .and_then(|output| git_result(output, "clone dependency repository"))?;
        git_command()
            .arg("-C")
            .arg(git_path(&staged_repo))
            // A lock made on one platform must verify on another.
            .args(["-c", "core.autocrlf=false"])
            .args(["checkout", "--quiet", "--detach"])
            .arg(git_commit_name(requested_revision))
            .stdout(Stdio::null())
            .output()
            .map_err(|error| ProjectError(format!("could not start Git: {error}")))
            .and_then(|output| git_result(output, "checkout requested dependency revision"))?;
        let revision = git_command()
            .arg("-C")
            .arg(git_path(&staged_repo))
            .args(["rev-parse", "HEAD"])
            .output()
            .map_err(|error| ProjectError(format!("could not start Git: {error}")))
            .and_then(|output| git_stdout(output, "resolve immutable dependency revision"))?;
        Ok((staged_repo, revision))
    }

    fn install_git_checkout(
        &self,
        dependency: &Dependency,
        staged_repo: &Path,
        revision: String,
    ) -> Result<(PathBuf, Option<String>), ProjectError> {
        let root = &self.project_root;
        let git_manifest = project::read_manifest(&staged_repo.join(".zkinit"))?;
        if git_manifest.kind != ProjectKind::Package || git_manifest.name != dependency.name {
            return Err(ProjectError(format!(
                "Git repository for `{}` must contain a package manifest with the same logical name",
                dependency.name
            )));
        }
        if !project::lock_version_satisfies(&dependency.constraint, &git_manifest.version)? {
            return Err(ProjectError(format!(
                "Git package `{}` version `{}` does not satisfy `{}`",
                dependency.name, git_manifest.version, dependency.constraint
            )));
        }
        let destination =
            package_cache_path(root, &dependency.name, &git_manifest.version, &revision);
        let package_root = install_cached_tree(staged_repo, &destination, &dependency.name)?;
        let _ = fs::remove_dir_all(staged_repo);
        Ok((package_root, Some(revision)))
    }

    fn materialize_registry(
        &mut self,
        dependency: &Dependency,
        registry: &str,
    ) -> Result<(PathBuf, Option<String>), ProjectError> {
        let trust = self
            .registry_trust
            .registry(registry)
            .cloned()
            .ok_or_else(|| {
                ProjectError(format!(
                    "registry `{registry}` has no trust policy; configure `registry-trust.json`"
                ))
            })?;
        self.registry_trust.validate()?;
        let configured_endpoint = self
            .registries
            .get(registry)
            .ok_or_else(|| ProjectError(format!("registry `{registry}` is not configured")))?;
        let configured_identity = registry::normalize_registry_identity(configured_endpoint)?;
        if trust.identity != configured_identity {
            return Err(ProjectError(format!(
                "registry `{registry}` endpoint does not match its trusted identity"
            )));
        }
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let old_lock = self.old_lock.get(&dependency.name).cloned();
        let locked_key = if !self.update {
            old_lock
                .as_ref()
                .and_then(|lock| lock.signing_key_id.as_deref())
        } else {
            None
        };
        let locked_digest = if !self.update {
            old_lock.as_ref().map(|lock| lock.hash.as_str())
        } else {
            None
        };
        let locked_version = if !self.update {
            old_lock.as_ref().map(|lock| lock.version.as_str())
        } else {
            None
        };
        if let Some(old) = old_lock.as_ref().filter(|_| !self.update) {
            if old.locator != project::dependency_locator(&dependency.source) {
                return Err(ProjectError(format!(
                    "registry source for `{}` changed; run `zirk install --update`",
                    dependency.name
                )));
            }
            if old.registry_identity.as_deref() != Some(trust.identity.as_str()) {
                return Err(ProjectError(format!(
                    "registry trust for `{}` changed; run `zirk install --update`",
                    dependency.name
                )));
            }
            let key_id = locked_key.ok_or_else(|| {
                ProjectError(format!(
                    "registry lock entry `{}` lacks signature trust metadata; run `zirk install --update`",
                    dependency.name
                ))
            })?;
            registry::validate_lock_binding(old, &trust.identity, key_id).map_err(|error| {
                ProjectError(format!(
                    "registry trust for `{}` changed; run `zirk install --update`: {error}",
                    dependency.name
                ))
            })?;
            self.registry_trust
                .trusted_key(&trust.identity, key_id, &dependency.name, now_unix)
                .map_err(|error| {
                    ProjectError(format!(
                        "locked signing key for `{}` is no longer trusted; run `zirk install --update`: {error}",
                        dependency.name
                    ))
                })?;
            if !project::lock_version_satisfies(&dependency.constraint, &old.version)? {
                return Err(ProjectError(format!(
                    "locked version `{}` of `{}` no longer satisfies the manifest; run `zirk install --update`",
                    old.version, dependency.name
                )));
            }
            let digest = old.hash.strip_prefix("sha256:").ok_or_else(|| {
                ProjectError(format!(
                    "registry lock entry `{}` has a malformed digest",
                    dependency.name
                ))
            })?;
            let cached =
                package_cache_path(&self.project_root, &dependency.name, &old.version, digest);
            if verify_registry_cache(
                &cached,
                &self.registry_trust,
                &trust.identity,
                &dependency.name,
                &old.version,
                locked_key,
                locked_digest,
                now_unix,
            )
            .is_ok()
            {
                if crate::registry_http::is_https_endpoint(configured_endpoint) {
                    match https_locked_release_is_yanked(
                        configured_endpoint,
                        registry,
                        &dependency.name,
                        &old.version,
                        &trust.identity,
                        &self.registry_trust,
                        now_unix,
                    ) {
                        Ok(true) => self.warnings.push(format!(
                            "locked package `{}@{}` is yanked; the verified lock remains reproducible. Run `zirk update` after selecting a non-yanked compatible version, or ask the registry publisher to unyank it",
                            dependency.name, old.version
                        )),
                        Ok(false) => {}
                        Err(_) => self.warnings.push(format!(
                            "could not refresh yank status for cached `{}@{}`; using its verified lock entry",
                            dependency.name, old.version
                        )),
                    }
                }
                self.registry_bindings.insert(
                    dependency.name.clone(),
                    (
                        trust.identity.clone(),
                        locked_key
                            .expect("validated lock has a signing key")
                            .to_owned(),
                        locked_digest.map(str::to_owned),
                    ),
                );
                return Ok((cached, old.revision.clone()));
            }
        }

        if crate::registry_http::is_https_endpoint(configured_endpoint) {
            return self.materialize_https_registry(
                dependency,
                registry,
                trust,
                now_unix,
                locked_key.map(str::to_owned),
                locked_digest.map(str::to_owned),
                locked_version.map(str::to_owned),
            );
        }

        let registry_root = self.registry_root(registry)?;
        let versions_path =
            registry_root.join(registry_package_base_relative_path(&dependency.name)?);
        let entries = fs::read_dir(&versions_path).map_err(|error| {
            ProjectError(format!(
                "registry `{registry}` has no package `{}`: {error}",
                dependency.name
            ))
        })?;
        let mut candidates = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| ProjectError(error.to_string()))?;
            if !entry
                .file_type()
                .map_err(|error| ProjectError(error.to_string()))?
                .is_dir()
            {
                continue;
            }
            let version_text = entry.file_name().to_string_lossy().into_owned();
            let version = match semver::Version::parse(&version_text) {
                Ok(version) if version.to_string() == version_text => version,
                _ => continue,
            };
            if !project::lock_version_satisfies(&dependency.constraint, &version_text)? {
                continue;
            }
            if let Some(locked) = locked_version
                && locked != version_text
            {
                continue;
            }
            candidates.push((version, entry.path()));
        }
        candidates.sort_by(|left, right| right.0.cmp(&left.0));
        let (version, source) = candidates.into_iter().next().ok_or_else(|| {
            ProjectError(format!(
                "registry `{registry}` has no version of `{}` satisfying `{}`",
                dependency.name, dependency.constraint
            ))
        })?;

        let cached_version = version.to_string();

        let artifact_bytes = read_registry_file(&source.join("artifact.zpkg"), registry::MAX_REGISTRY_ARTIFACT_BYTES).map_err(|_| {
            ProjectError(format!(
                "registry artifact for `{}@{cached_version}` is missing or is not a file within the size limit",
                dependency.name
            ))
        })?;
        let envelope_bytes = read_registry_file(&source.join("signature.json"), registry::MAX_REGISTRY_METADATA_BYTES as u64).map_err(|_| {
            ProjectError(format!(
                "registry signature for `{}@{cached_version}` is missing or is not a file within the size limit",
                dependency.name
            ))
        })?;
        let (artifact, artifact_digest, key_id) = verify_signed_registry_artifact(
            &artifact_bytes,
            &envelope_bytes,
            &self.registry_trust,
            &trust.identity,
            &dependency.name,
            &cached_version,
            locked_key,
            now_unix,
        )?;
        if let Some(expected) = locked_digest
            && expected != artifact_digest
        {
            return Err(ProjectError(format!(
                "registry artifact `{}` does not match its locked digest; run `zirk install --update`",
                dependency.name
            )));
        }
        self.registry_bindings.insert(
            dependency.name.clone(),
            (
                trust.identity.clone(),
                key_id,
                Some(artifact_digest.clone()),
            ),
        );

        let package_manifest = crate::project::parse_manifest(
            std::str::from_utf8(&artifact.entries["manifest.zkinit"])
                .map_err(|_| ProjectError("`.zpkg` manifest is not UTF-8".into()))?,
        )?;
        if artifact.index.version != version.to_string()
            || package_manifest.version != version.to_string()
            || package_manifest.name != dependency.name
        {
            return Err(ProjectError(format!(
                "registry package `{}` artifact identity/version does not match its registry path",
                dependency.name
            )));
        }
        let destination = package_cache_path(
            &self.project_root,
            &dependency.name,
            &cached_version,
            artifact_digest.trim_start_matches("sha256:"),
        );
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                ProjectError(format!("could not create verified registry cache: {error}"))
            })?;
        }
        let stage =
            destination.with_file_name(format!("stage-{}-{}", dependency.name, std::process::id()));
        if stage.exists() {
            return Err(ProjectError(format!(
                "registry cache staging path `{}` already exists",
                stage.display()
            )));
        }
        fs::create_dir_all(&stage).map_err(|error| {
            ProjectError(format!(
                "could not stage verified registry artifact: {error}"
            ))
        })?;
        let stage_result = (|| {
            fs::write(stage.join("artifact.zpkg"), &artifact_bytes)
                .map_err(|_| ProjectError("could not cache verified `.zpkg` bytes".into()))?;
            fs::write(stage.join("signature.json"), &envelope_bytes)
                .map_err(|_| ProjectError("could not cache verified signature envelope".into()))?;
            crate::zpkg::materialize_api_package(&artifact, &stage)?;
            crate::zpkg::verify_materialized_api_package(&artifact, &stage)?;
            Ok(())
        })();
        if let Err(error) = stage_result {
            let _ = fs::remove_dir_all(&stage);
            return Err(error);
        }
        if destination.exists() {
            fs::remove_dir_all(&destination).map_err(|error| {
                ProjectError(format!("could not replace corrupt registry cache: {error}"))
            })?;
        }
        fs::rename(&stage, &destination).map_err(|error| {
            let _ = fs::remove_dir_all(&stage);
            ProjectError(format!("could not commit verified registry cache: {error}"))
        })?;
        Ok((destination, None))
    }

    #[allow(clippy::too_many_arguments)]
    fn materialize_https_registry(
        &mut self,
        dependency: &Dependency,
        registry_name: &str,
        trust: crate::registry::RegistryTrust,
        now_unix: u64,
        locked_key: Option<String>,
        locked_digest: Option<String>,
        locked_version: Option<String>,
    ) -> Result<(PathBuf, Option<String>), ProjectError> {
        use crate::registry_http::{RegistryHttpClient, configured_credential_provider};

        let endpoint = self
            .registries
            .get(registry_name)
            .ok_or_else(|| ProjectError(format!("registry `{registry_name}` is not configured")))?;
        let credentials = configured_credential_provider(registry_name)?;
        let client = RegistryHttpClient::new(endpoint, registry_name, credentials)?;
        self.materialize_https_registry_with_client(
            dependency,
            registry_name,
            trust,
            now_unix,
            locked_key,
            locked_digest,
            locked_version,
            &client,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn materialize_https_registry_with_client(
        &mut self,
        dependency: &Dependency,
        registry_name: &str,
        trust: crate::registry::RegistryTrust,
        now_unix: u64,
        locked_key: Option<String>,
        locked_digest: Option<String>,
        locked_version: Option<String>,
        client: &crate::registry_http::RegistryHttpClient,
    ) -> Result<(PathBuf, Option<String>), ProjectError> {
        let package_segment = crate::registry_http::encode_path_segment(&dependency.name);
        let index_route = format!("v1/packages/{package_segment}/versions");
        let response = client.metadata(&index_route, true)?;
        if response.status != 200 {
            return Err(crate::registry_http::protocol_error(
                response.status,
                &response.body,
            ));
        }
        let index: crate::registry::RegistryIndexV1 = serde_json::from_slice(&response.body)
            .map_err(|_| ProjectError("HTTPS registry package index is malformed".into()))?;
        index.validate()?;
        if index.package != dependency.name {
            return Err(ProjectError(
                "HTTPS registry package index identity does not match the dependency".into(),
            ));
        }

        let release = select_https_release(
            index.releases,
            dependency,
            registry_name,
            locked_version.as_deref(),
        )?;
        if release.yanked {
            self.warnings.push(format!(
                "locked package `{}@{}` is yanked; the verified lock remains reproducible. Run `zirk update` after selecting a non-yanked compatible version, or ask the registry publisher to unyank it",
                dependency.name, release.signature.version
            ));
        }
        let version = release.signature.version.clone();
        if release.signature.registry_identity != trust.identity
            || release.signature.package != dependency.name
        {
            return Err(ProjectError(
                "HTTPS registry release identity does not match the configured trust policy".into(),
            ));
        }
        let artifact_route = format!(
            "v1/packages/{package_segment}/{}/artifact",
            crate::registry_http::encode_path_segment(&version)
        );
        let artifact_response = client.request(
            "GET",
            &artifact_route,
            None,
            crate::registry::MAX_REGISTRY_ARTIFACT_BYTES as usize,
            true,
        )?;
        if artifact_response.status != 200 {
            return Err(crate::registry_http::protocol_error(
                artifact_response.status,
                &artifact_response.body,
            ));
        }
        if artifact_response.body.len() as u64 != release.artifact_size {
            return Err(ProjectError(
                "HTTPS registry artifact size does not match its release metadata".into(),
            ));
        }
        let envelope_bytes = serde_json::to_vec(&release.signature)
            .map_err(|_| ProjectError("could not encode registry release signature".into()))?;
        let (artifact, artifact_digest, key_id) = verify_signed_registry_artifact(
            &artifact_response.body,
            &envelope_bytes,
            &self.registry_trust,
            &trust.identity,
            &dependency.name,
            &version,
            locked_key.as_deref(),
            now_unix,
        )?;
        if locked_digest
            .as_deref()
            .is_some_and(|expected| expected != artifact_digest)
        {
            return Err(ProjectError(format!(
                "HTTPS registry artifact `{}` does not match its locked digest; run `zirk install --update`",
                dependency.name
            )));
        }
        self.registry_bindings.insert(
            dependency.name.clone(),
            (
                trust.identity.clone(),
                key_id.clone(),
                Some(artifact_digest.clone()),
            ),
        );
        let package_manifest = crate::project::parse_manifest(
            std::str::from_utf8(&artifact.entries["manifest.zkinit"])
                .map_err(|_| ProjectError("`.zpkg` manifest is not UTF-8".into()))?,
        )?;
        if artifact.index.version != version
            || package_manifest.version != version
            || package_manifest.name != dependency.name
        {
            return Err(ProjectError(
                "HTTPS registry package artifact identity/version does not match its signed release".into(),
            ));
        }
        let destination = package_cache_path(
            &self.project_root,
            &dependency.name,
            &version,
            artifact_digest.trim_start_matches("sha256:"),
        );
        if destination.exists()
            && verify_registry_cache(
                &destination,
                &self.registry_trust,
                &trust.identity,
                &dependency.name,
                &version,
                Some(&key_id),
                Some(&artifact_digest),
                now_unix,
            )
            .is_ok()
        {
            return Ok((destination, None));
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                ProjectError(format!("could not create verified registry cache: {error}"))
            })?;
        }
        let stage = destination.with_file_name(format!(
            "stage-{}-{}-https",
            dependency.name,
            std::process::id()
        ));
        if stage.exists() {
            return Err(ProjectError(
                "HTTPS registry cache staging path already exists".into(),
            ));
        }
        fs::create_dir_all(&stage)
            .map_err(|_| ProjectError("could not stage verified HTTPS registry artifact".into()))?;
        let stage_result = (|| {
            fs::write(stage.join("artifact.zpkg"), &artifact_response.body)
                .map_err(|_| ProjectError("could not cache verified `.zpkg` bytes".into()))?;
            fs::write(stage.join("signature.json"), &envelope_bytes)
                .map_err(|_| ProjectError("could not cache verified signature envelope".into()))?;
            crate::zpkg::materialize_api_package(&artifact, &stage)?;
            crate::zpkg::verify_materialized_api_package(&artifact, &stage)?;
            Ok(())
        })();
        if let Err(error) = stage_result {
            let _ = fs::remove_dir_all(&stage);
            return Err(error);
        }
        if destination.exists() {
            fs::remove_dir_all(&destination).map_err(|_| {
                ProjectError("could not replace corrupt HTTPS registry cache".into())
            })?;
        }
        fs::rename(&stage, &destination).map_err(|_| {
            let _ = fs::remove_dir_all(&stage);
            ProjectError("could not commit verified HTTPS registry cache".into())
        })?;
        Ok((destination, None))
    }

    fn registry_root(&mut self, registry: &str) -> Result<PathBuf, ProjectError> {
        let configured = self.registries.get(registry).ok_or_else(|| {
            ProjectError(format!(
                "registry `{registry}` is not configured; add it to `~/.config/zirk/registries.conf`"
            ))
        })?;
        if let Some(local_path) = local_registry_path(configured)
            && !is_git_repository(&local_path)
        {
            if !local_path.is_dir() {
                return Err(ProjectError(format!(
                    "local registry `{registry}` is not a directory"
                )));
            }
            return local_path.canonicalize().map_err(|error| {
                ProjectError(format!("could not resolve registry `{registry}`: {error}"))
            });
        }
        let cache = self
            .project_root
            .join(".zirk/registries")
            .join(registry)
            .join(stable_hash(configured));
        if self.update && cache.exists() {
            let suffix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let refreshed = cache.with_file_name(format!("refresh-{suffix}"));
            let _ = fs::remove_dir_all(&refreshed);
            clone_repository(configured, &refreshed, "refresh registry")?;
            let old = cache.with_file_name(format!("old-{suffix}"));
            fs::rename(&cache, &old).map_err(|error| {
                ProjectError(format!("could not rotate registry cache: {error}"))
            })?;
            fs::rename(&refreshed, &cache).map_err(|error| {
                ProjectError(format!(
                    "could not install refreshed registry cache: {error}"
                ))
            })?;
        } else if !cache.exists() {
            if let Some(parent) = cache.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    ProjectError(format!("could not create registry cache: {error}"))
                })?;
            }
            clone_repository(configured, &cache, "clone registry")?;
        }
        cache.canonicalize().map_err(|error| {
            ProjectError(format!(
                "could not resolve registry cache `{}`: {error}",
                cache.display()
            ))
        })
    }
}

/// A verified artifact's portable IR lists the packages needed at runtime.
/// Locked generator packages absent from that list were build-only inputs and
/// must not be resolved again when a consumer installs the produced artifact.
/// A source package resolves every declared dependency.
fn portable_runtime_dependencies(importer_root: &Path) -> Option<BTreeSet<String>> {
    let bytes = fs::read(importer_root.join(".zirk/portable.ir.json")).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let dependencies = value.get("dependencies")?.as_array()?;
    Some(
        dependencies
            .iter()
            .filter_map(|dependency| dependency.get("package")?.as_str())
            .map(str::to_owned)
            .collect(),
    )
}

fn select_https_release(
    releases: Vec<registry::RegistryReleaseV1>,
    dependency: &Dependency,
    registry_name: &str,
    locked_version: Option<&str>,
) -> Result<registry::RegistryReleaseV1, ProjectError> {
    let matching_yanked = releases
        .iter()
        .filter(|release| {
            release.yanked
                && locked_version.is_none()
                && project::lock_version_satisfies(
                    &dependency.constraint,
                    &release.signature.version,
                )
                .unwrap_or(false)
        })
        .map(|release| release.signature.version.clone())
        .collect::<Vec<_>>();
    let mut candidates = releases
        .into_iter()
        .filter_map(|release| {
            let version = semver::Version::parse(&release.signature.version).ok()?;
            if locked_version.is_some_and(|locked| locked != release.signature.version)
                || (release.yanked && locked_version.is_none())
            {
                return None;
            }
            project::lock_version_satisfies(&dependency.constraint, &release.signature.version)
                .ok()
                .filter(|matches| *matches)
                .map(|_| (version, release))
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| right.0.cmp(&left.0));
    candidates
        .into_iter()
        .next()
        .map(|(_, release)| release)
        .ok_or_else(|| {
            if matching_yanked.is_empty() {
                ProjectError(format!(
                    "HTTPS registry `{registry_name}` has no non-yanked version of `{}` satisfying `{}`; publish or select a compatible non-yanked version",
                    dependency.name, dependency.constraint
                ))
            } else {
                ProjectError(format!(
                    "HTTPS registry `{registry_name}` has no non-yanked version of `{}` satisfying `{}`; matching yanked versions: {}. Run `zirk update` after selecting another compatible version, or ask the publisher to unyank one",
                    dependency.name,
                    dependency.constraint,
                    matching_yanked.join(", ")
                ))
            }
        })
}

// The independent identity, lock-key, and time inputs are deliberately
// explicit so reviewers can audit the signature binding before decoding.
#[allow(clippy::too_many_arguments)]
fn verify_signed_registry_artifact(
    artifact_bytes: &[u8],
    envelope_bytes: &[u8],
    trust_config: &RegistryTrustConfig,
    registry_identity: &str,
    package: &str,
    version: &str,
    expected_key_id: Option<&str>,
    now_unix: u64,
) -> Result<(crate::zpkg::VerifiedArtifact, String, String), ProjectError> {
    let envelope: registry::SignatureEnvelope = serde_json::from_slice(envelope_bytes)
        .map_err(|_| ProjectError("registry signature envelope is malformed".into()))?;
    envelope.validate()?;
    let digest = raw_artifact_digest(artifact_bytes);
    if envelope.registry_identity != registry_identity
        || envelope.package != package
        || envelope.version != version
        || envelope.artifact_digest != digest
    {
        return Err(ProjectError(format!(
            "registry signature for `{package}@{version}` does not match its identity or artifact bytes"
        )));
    }
    if let Some(expected) = expected_key_id
        && envelope.signing_key_id != expected
    {
        return Err(ProjectError(format!(
            "registry artifact `{package}@{version}` uses signing key `{}` instead of locked key `{expected}`",
            envelope.signing_key_id
        )));
    }
    let key = trust_config.trusted_key(
        registry_identity,
        &envelope.signing_key_id,
        package,
        now_unix,
    )?;
    let public_key = base64::engine::general_purpose::STANDARD
        .decode(&key.public_key)
        .map_err(|_| ProjectError("trusted registry public key is malformed".into()))?;
    envelope.verify_signature(&public_key)?;

    // Signature and trust are checked before decoding any `.zpkg` structure.
    let artifact = crate::zpkg::decode(artifact_bytes)?;
    crate::zpkg::verify_payload(&artifact)?;
    if artifact.index.package != package || artifact.index.version != version {
        return Err(ProjectError(format!(
            "verified `.zpkg` identity does not match registry path `{package}@{version}`"
        )));
    }
    Ok((artifact, digest, envelope.signing_key_id))
}

// Cache revalidation repeats each registry, package, version, key, digest, and
// time binding; keep them visible rather than combine them into a loose tuple.
#[allow(clippy::too_many_arguments)]
fn verify_registry_cache(
    cache: &Path,
    trust_config: &RegistryTrustConfig,
    registry_identity: &str,
    package: &str,
    version: &str,
    expected_key_id: Option<&str>,
    expected_digest: Option<&str>,
    now_unix: u64,
) -> Result<(), ProjectError> {
    let artifact_bytes = fs::read(cache.join("artifact.zpkg"))
        .map_err(|_| ProjectError("cached registry artifact is missing".into()))?;
    let envelope_bytes = fs::read(cache.join("signature.json"))
        .map_err(|_| ProjectError("cached registry signature is missing".into()))?;
    let (artifact, digest, _) = verify_signed_registry_artifact(
        &artifact_bytes,
        &envelope_bytes,
        trust_config,
        registry_identity,
        package,
        version,
        expected_key_id,
        now_unix,
    )?;
    if expected_digest.is_some_and(|expected| expected != digest) {
        return Err(ProjectError(
            "cached registry artifact does not match the lock digest".into(),
        ));
    }
    crate::zpkg::verify_materialized_api_package(&artifact, cache)
}

pub(crate) fn verify_locked_registry_package(
    project_root: &Path,
    dependency: &Dependency,
    lock: &LockedPackage,
    package_root: &Path,
) -> Result<(), ProjectError> {
    let DependencySource::Registry(registry_name) = &dependency.source else {
        return Err(ProjectError(
            "registry lock verification received a non-registry dependency".into(),
        ));
    };
    let registries = read_registry_config()?;
    let endpoint = registries
        .get(registry_name)
        .ok_or_else(|| ProjectError(format!("registry `{registry_name}` is not configured")))?;
    let identity = registry::normalize_registry_identity(endpoint)?;
    let trust_config = read_registry_trust()?;
    let key_id = lock.signing_key_id.as_deref().ok_or_else(|| {
        ProjectError(format!(
            "registry lock entry `{}` lacks its signing key ID",
            dependency.name
        ))
    })?;
    registry::validate_lock_binding(lock, &identity, key_id)?;
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    trust_config.trusted_key(&identity, key_id, &dependency.name, now_unix)?;
    let digest = lock.hash.strip_prefix("sha256:").ok_or_else(|| {
        ProjectError(format!(
            "registry lock entry `{}` has a malformed artifact digest",
            dependency.name
        ))
    })?;
    let cache = package_cache_path(project_root, &dependency.name, &lock.version, digest);
    let canonical_cache = cache.canonicalize().map_err(|error| {
        ProjectError(format!(
            "could not resolve verified registry cache: {error}"
        ))
    })?;
    let canonical_package_root = package_root.canonicalize().map_err(|error| {
        ProjectError(format!("could not resolve registry package root: {error}"))
    })?;
    if canonical_cache != canonical_package_root {
        return Err(ProjectError(
            "registry package root does not match its locked artifact cache".into(),
        ));
    }
    verify_registry_cache(
        &cache,
        &trust_config,
        &identity,
        &dependency.name,
        &lock.version,
        Some(key_id),
        Some(&lock.hash),
        now_unix,
    )
}

fn is_local_repository(repository: &str) -> bool {
    repository.starts_with("file:")
}

fn local_artifact_path(source: &DependencySource) -> Option<&Path> {
    match source {
        DependencySource::Local(path) | DependencySource::Vendored(path)
            if path
                .extension()
                .is_some_and(|extension| extension == "zpkg") =>
        {
            Some(path)
        }
        _ => None,
    }
}

fn resolve_local_path(base: &Path, relative: &Path, name: &str) -> Result<PathBuf, ProjectError> {
    project::canonical_child_without_symlinks(base, relative, &format!("local dependency `{name}`"))
}

fn source_kind(source: &DependencySource) -> &'static str {
    match source {
        DependencySource::Local(_) => "local",
        DependencySource::Registry(_) => "registry",
        DependencySource::Git(_) => "git",
        DependencySource::Vendored(_) => "vendored",
    }
}

fn package_cache_path(root: &Path, name: &str, version: &str, identity: &str) -> PathBuf {
    root.join(".zirk/packages")
        .join(name)
        .join(version)
        .join(identity)
}

fn verify_cached_package(
    root: &Path,
    dependency: &Dependency,
    lock: &LockedPackage,
) -> Result<(), ProjectError> {
    let manifest = project::read_manifest(&root.join(".zkinit"))?;
    if manifest.name != dependency.name || manifest.version != lock.version {
        return Err(ProjectError(format!(
            "cached package `{}` does not match the lock identity",
            dependency.name
        )));
    }
    let hash = project::package_integrity_hash(root, &manifest)?;
    if lock.hash != hash {
        return Err(ProjectError(format!(
            "cached package `{}` does not match the locked integrity value",
            dependency.name
        )));
    }
    Ok(())
}

/// Requires a new checkout to hold exactly the commit and sources in the lock.
fn verify_locked_checkout(
    checkout: &Path,
    revision: &str,
    dependency: &Dependency,
    lock: &LockedPackage,
) -> Result<(), ProjectError> {
    // A lock from before the hash covered the manifest is rewritten; its commit
    // already fixes the contents of this checkout.
    let outdated = !lock.hash.starts_with(project::SOURCE_HASH_PREFIX);
    let matches = lock
        .revision
        .as_deref()
        .is_some_and(|locked| locked.eq_ignore_ascii_case(revision))
        && (outdated || verify_cached_package(checkout, dependency, lock).is_ok());
    if matches {
        return Ok(());
    }
    Err(ProjectError(format!(
        "Git repository for `{}` does not match the commit and integrity value in `zirk.lock`; the lock and the package cache were not changed. If you trust the new contents, run `zirk install --update`",
        dependency.name
    )))
}

/// Names a full object id as a commit object, because Git gives a branch with
/// the same name priority over the bare id.
fn git_commit_name(revision: &str) -> String {
    if matches!(revision.len(), 40 | 64) && revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        format!("{revision}^{{commit}}")
    } else {
        revision.to_owned()
    }
}

fn install_cached_tree(
    source: &Path,
    destination: &Path,
    package: &str,
) -> Result<PathBuf, ProjectError> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| ProjectError(format!("could not create package cache: {error}")))?;
    }
    let stage = destination.with_file_name(format!("stage-{}-{}", package, std::process::id()));
    if stage.exists() {
        return Err(ProjectError(format!(
            "staging path `{}` already exists; remove that incomplete cache entry before installing",
            stage.display()
        )));
    }
    copy_tree_without_symlinks(source, &stage)?;
    if destination.exists() {
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let backup = destination.with_file_name(format!(
            "backup-{}-{}-{suffix}",
            package,
            std::process::id()
        ));
        fs::rename(destination, &backup).map_err(|error| {
            ProjectError(format!("could not preserve stale package cache: {error}"))
        })?;
    }
    fs::rename(&stage, destination)
        .map_err(|error| ProjectError(format!("could not commit package cache: {error}")))?;
    destination.canonicalize().map_err(|error| {
        ProjectError(format!(
            "could not resolve installed package cache: {error}"
        ))
    })
}

fn copy_tree_without_symlinks(source: &Path, destination: &Path) -> Result<(), ProjectError> {
    fs::create_dir_all(destination).map_err(|error| {
        ProjectError(format!(
            "could not create package staging directory: {error}"
        ))
    })?;
    for entry in fs::read_dir(source)
        .map_err(|error| ProjectError(format!("could not read package source: {error}")))?
    {
        let entry = entry.map_err(|error| ProjectError(error.to_string()))?;
        let file_type = entry
            .file_type()
            .map_err(|error| ProjectError(error.to_string()))?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let from = entry.path();
        let to = destination.join(name);
        if file_type.is_symlink() {
            return Err(ProjectError(format!(
                "package source contains symbolic link `{}`",
                from.display()
            )));
        }
        if file_type.is_dir() {
            copy_tree_without_symlinks(&from, &to)?;
        } else if file_type.is_file() {
            fs::copy(&from, &to).map_err(|error| {
                ProjectError(format!(
                    "could not copy package file `{}`: {error}",
                    from.display()
                ))
            })?;
        }
    }
    Ok(())
}

fn read_registry_config() -> Result<BTreeMap<String, String>, ProjectError> {
    let Some(config_root) = project::user_config_root() else {
        return Ok(BTreeMap::new());
    };
    let path = config_root.join("zirk/registries.conf");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => {
            return Err(ProjectError(format!(
                "could not read registry configuration `{}`: {error}",
                path.display()
            )));
        }
    };
    let mut registries = BTreeMap::new();
    for (line_number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, value) = line.split_once('=').ok_or_else(|| {
            ProjectError(format!(
                "invalid registry configuration at {}:{}; expected `name = \"url\"`",
                path.display(),
                line_number + 1
            ))
        })?;
        let name = name.trim();
        let value = value.trim().trim_matches('"');
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            || value.is_empty()
            || registries
                .insert(name.to_owned(), value.to_owned())
                .is_some()
        {
            return Err(ProjectError(format!(
                "invalid or duplicate registry entry `{name}` at {}:{}",
                path.display(),
                line_number + 1
            )));
        }
    }
    Ok(registries)
}

fn read_registry_trust() -> Result<RegistryTrustConfig, ProjectError> {
    let Some(config_root) = project::user_config_root() else {
        return Ok(RegistryTrustConfig::default());
    };
    let path = config_root.join("zirk/registry-trust.json");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RegistryTrustConfig::default());
        }
        Err(_) => {
            return Err(ProjectError(
                "could not read registry trust configuration".into(),
            ));
        }
    };
    let config: RegistryTrustConfig = serde_json::from_str(&text)
        .map_err(|_| ProjectError("registry trust configuration is malformed".into()))?;
    config.validate()?;
    Ok(config)
}

fn clone_repository(url: &str, destination: &Path, action: &str) -> Result<(), ProjectError> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| ProjectError(format!("could not create Git cache: {error}")))?;
    }
    let output = git_command()
        .args(["clone", "--quiet", "--", url])
        .arg(git_path(destination))
        .stdout(Stdio::null())
        .output()
        .map_err(|error| ProjectError(format!("could not start Git: {error}")))?;
    git_result(output, action)
}

fn clone_registry_for_publication(url: &str, destination: &Path) -> Result<(), ProjectError> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            ProjectError(format!("could not create publication workspace: {error}"))
        })?;
    }
    let output = git_publish_command()
        .args(["clone", "--quiet", "--", url])
        .arg(git_path(destination))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| ProjectError("could not start Git for registry publication".into()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(ProjectError(
            "Git could not access the configured registry for publication".into(),
        ))
    }
}

/// Git for Windows cannot create a work tree under a verbatim (`\\?\`) path,
/// which is what `canonicalize` returns there.
fn git_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(text) = path.to_str() {
        if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{share}"));
        }
        if let Some(local) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(local);
        }
    }
    path.to_path_buf()
}

fn git_command() -> Command {
    let mut command = Command::new("git");
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    #[cfg(unix)]
    command.env("GIT_CONFIG_GLOBAL", "/dev/null");
    command
}

fn git_result(output: std::process::Output, action: &str) -> Result<(), ProjectError> {
    if output.status.success() {
        Ok(())
    } else {
        Err(ProjectError(format!(
            "Git could not {action}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

fn git_stdout(output: std::process::Output, action: &str) -> Result<String, ProjectError> {
    if !output.status.success() {
        return Err(ProjectError(format!(
            "Git could not {action}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    String::from_utf8(output.stdout)
        .map(|value| value.trim().to_owned())
        .map_err(|error| ProjectError(format!("Git returned an invalid revision: {error}")))
}

fn stable_hash(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

fn atomic_write(path: &Path, contents: &[u8]) -> Result<(), ProjectError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| ProjectError(format!("could not create lockfile directory: {error}")))?;
    let temp = path.with_file_name(format!("zirk.lock.tmp.{}", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|error| ProjectError(format!("could not create temporary lockfile: {error}")))?;
    use std::io::Write;
    file.write_all(contents)
        .and_then(|_| file.sync_all())
        .map_err(|error| ProjectError(format!("could not write temporary lockfile: {error}")))?;
    fs::rename(&temp, path).map_err(|error| {
        let _ = fs::remove_file(&temp);
        ProjectError(format!("could not atomically update `zirk.lock`: {error}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn registry_files_must_be_regular_and_bounded() {
        let directory = unique_publish_directory().unwrap();
        let file = directory.join("file");
        let link = directory.join("link");
        fs::write(&file, b"four").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert_eq!(read_registry_file(&file, 4), Ok(b"four".to_vec()));
        assert_eq!(read_registry_file(&file, 3), Err(()));
        assert_eq!(read_registry_file(&link, 4), Err(()));
        assert_eq!(read_registry_file(Path::new("/dev/zero"), 4), Err(()));
        fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_publication_workspace_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let path = unique_publish_directory().unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        fs::remove_dir(&path).unwrap();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn a_package_from_the_network_cannot_name_a_repository_on_this_host() {
        let dependency = |source| Dependency {
            name: "acme.other".into(),
            source,
            constraint: String::new(),
            revision: Some("v1".into()),
            integrity: None,
        };
        let local = dependency(DependencySource::Git("file:///srv/other".into()));
        let mut resolver = Resolver::default();
        assert!(resolver.check_source(Path::new("."), &local).is_ok());

        let remote = dependency(DependencySource::Git("https://code.example/a".into()));
        resolver.importer.origin = resolver.origin_of(&remote, Path::new("."), false);
        assert!(resolver.check_source(Path::new("."), &local).is_err());
        assert!(resolver.check_source(Path::new("."), &remote).is_ok());
        // What it names by path inherits that.
        let nested = dependency(DependencySource::Local("nested".into()));
        resolver.importer.origin = resolver.origin_of(&nested, Path::new("."), false);
        assert!(resolver.check_source(Path::new("."), &local).is_err());
    }
    use ring::signature::KeyPair as _;

    fn package(root: &Path, name: &str, version: &str) {
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join(".zkinit"),
            format!(
                "project {{ name: \"{name}\"; version: \"{version}\"; type: package; root: \"src/package.zrk\"; }}\nsource \"src\";\n"
            ),
        )
        .unwrap();
        fs::write(
            root.join("src/package.zrk"),
            format!("package {name};\nshare class Api {{ }}\n"),
        )
        .unwrap();
    }

    fn fixture_key() -> (ring::signature::Ed25519KeyPair, String) {
        let pkcs8 =
            ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                .unwrap();
        let key = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let public = base64::engine::general_purpose::STANDARD.encode(key.public_key().as_ref());
        (key, public)
    }

    fn file_url(path: &Path) -> String {
        let path = path.display().to_string().replace('\\', "/");
        format!("file:///{}", path.trim_start_matches('/'))
    }

    #[test]
    fn https_yank_and_unyank_are_authorized_idempotent_and_preserve_signed_artifact() {
        use std::io::{BufRead, BufReader, Read, Write};

        const TOKEN: &str = "SENTINEL_YANK_TOKEN_91C4";
        struct Credentials;
        impl crate::registry_http::CredentialProvider for Credentials {
            fn bearer_token(
                &self,
                _registry_identity: &str,
            ) -> Result<Option<crate::registry_http::SecretToken>, ProjectError> {
                crate::registry_http::SecretToken::new(TOKEN.to_owned()).map(Some)
            }
        }
        type TlsStream = tokio_rustls::rustls::StreamOwned<
            tokio_rustls::rustls::ServerConnection,
            std::net::TcpStream,
        >;
        fn accept_tls(listener: &std::net::TcpListener) -> BufReader<TlsStream> {
            let (socket, _) = listener.accept().unwrap();
            let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
            let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
            let config = std::sync::Arc::new(
                tokio_rustls::rustls::ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(
                        vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                            certificate.to_vec(),
                        )],
                        tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(
                            private_key.to_vec(),
                        )
                        .unwrap(),
                    )
                    .unwrap(),
            );
            let stream = tokio_rustls::rustls::StreamOwned::new(
                tokio_rustls::rustls::ServerConnection::new(config).unwrap(),
                socket,
            );
            BufReader::new(stream)
        }
        fn receive(reader: &mut BufReader<TlsStream>) -> (String, Vec<u8>, bool) {
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut content_length = 0;
            let mut authorized = false;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
                if header.to_ascii_lowercase().starts_with("content-length:") {
                    content_length = header
                        .split_once(':')
                        .unwrap()
                        .1
                        .trim()
                        .parse::<usize>()
                        .unwrap();
                }
                if header.to_ascii_lowercase().starts_with("authorization:") {
                    assert!(header.contains(TOKEN));
                    authorized = true;
                }
            }
            let mut body = vec![0; content_length];
            reader.read_exact(&mut body).unwrap();
            (request_line, body, authorized)
        }
        fn respond(stream: &mut TlsStream, status: &str, body: &[u8]) {
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
            stream.flush().unwrap();
        }

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!(
            "https://127.0.0.1:{}/zirk",
            listener.local_addr().unwrap().port()
        );
        let identity = registry::normalize_registry_identity(&endpoint).unwrap();
        let (key_pair, public_key) = fixture_key();
        let mut signature = registry::SignatureEnvelope {
            schema_version: 1,
            registry_identity: identity.clone(),
            package: "acme.yank".into(),
            version: "1.2.3".into(),
            artifact_digest: format!("sha256:{}", "ab".repeat(32)),
            signing_key_id: "release".into(),
            signature: base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
        };
        signature.signature = base64::engine::general_purpose::STANDARD.encode(
            key_pair
                .sign(&signature.signature_message().unwrap())
                .as_ref(),
        );
        let original = registry::RegistryReleaseV1 {
            schema_version: 1,
            signature: signature.clone(),
            artifact_size: 1234,
            yanked: false,
        };
        let trust_config = RegistryTrustConfig {
            schema_version: 1,
            registries: [(
                "private".into(),
                registry::RegistryTrust {
                    identity: identity.clone(),
                    endpoint: endpoint.clone(),
                    trusted_keys: vec![registry::TrustedRegistryKey {
                        key_id: "release".into(),
                        public_key,
                        package_prefixes: vec!["acme.".into()],
                        valid_from_unix: 0,
                        expires_at_unix: None,
                        revoked_at_unix: None,
                    }],
                },
            )]
            .into(),
        };
        let cert = ureq::tls::Certificate::from_der(include_bytes!(
            "../../zirk-runtime/testdata/tls-loopback-root.der"
        ))
        .to_owned();
        let client = crate::registry_http::RegistryHttpClient::with_root_certs(
            &endpoint,
            std::sync::Arc::new(Credentials),
            ureq::tls::RootCerts::new_with_certs(&[cert]),
        )
        .unwrap();
        let server = std::thread::spawn(move || {
            let mut current = original.clone();
            for expected_state in [true, true] {
                let mut reader = accept_tls(&listener);
                let (line, body, authorized) = receive(&mut reader);
                assert!(authorized);
                assert!(line.starts_with("GET /zirk/v1/packages/acme.yank/1.2.3 "));
                assert!(body.is_empty());
                respond(
                    reader.get_mut(),
                    "200 OK",
                    &serde_json::to_vec(&current).unwrap(),
                );

                let mut reader = accept_tls(&listener);
                let (line, body, authorized) = receive(&mut reader);
                assert!(authorized);
                assert!(line.starts_with("PUT /zirk/v1/packages/acme.yank/1.2.3/yank "));
                let request: registry::RegistryYankRequestV1 =
                    serde_json::from_slice(&body).unwrap();
                assert_eq!(request.schema_version, 1);
                assert_eq!(request.yanked, expected_state);
                current.yanked = request.yanked;
                respond(
                    reader.get_mut(),
                    "200 OK",
                    &serde_json::to_vec(&current).unwrap(),
                );
            }
            current
        });

        let yanked = set_registry_yanked_with_client(
            &client,
            &trust_config,
            &identity,
            "acme.yank",
            "1.2.3",
            true,
            1,
        )
        .unwrap();
        let repeated = set_registry_yanked_with_client(
            &client,
            &trust_config,
            &identity,
            "acme.yank",
            "1.2.3",
            true,
            1,
        )
        .unwrap();
        let server_release = server.join().unwrap();
        for release in [&yanked, &repeated, &server_release] {
            assert!(release.yanked);
            assert_eq!(release.signature, signature);
            assert_eq!(release.artifact_size, 1234);
        }
    }

    #[test]
    fn https_yank_reports_unauthorized_registry_response() {
        use std::io::{BufRead, BufReader, Read, Write};

        fn respond(
            stream: &mut tokio_rustls::rustls::StreamOwned<
                tokio_rustls::rustls::ServerConnection,
                std::net::TcpStream,
            >,
            status: &str,
            body: &[u8],
        ) {
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
            stream.flush().unwrap();
        }

        struct NoCredentials;
        impl crate::registry_http::CredentialProvider for NoCredentials {
            fn bearer_token(
                &self,
                _registry_identity: &str,
            ) -> Result<Option<crate::registry_http::SecretToken>, ProjectError> {
                Ok(None)
            }
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!(
            "https://127.0.0.1:{}/zirk",
            listener.local_addr().unwrap().port()
        );
        let identity = registry::normalize_registry_identity(&endpoint).unwrap();
        let (key_pair, public_key) = fixture_key();
        let mut signature = registry::SignatureEnvelope {
            schema_version: 1,
            registry_identity: identity.clone(),
            package: "acme.private".into(),
            version: "1.0.0".into(),
            artifact_digest: format!("sha256:{}", "cd".repeat(32)),
            signing_key_id: "release".into(),
            signature: base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
        };
        signature.signature = base64::engine::general_purpose::STANDARD.encode(
            key_pair
                .sign(&signature.signature_message().unwrap())
                .as_ref(),
        );
        let release = registry::RegistryReleaseV1 {
            schema_version: 1,
            signature,
            artifact_size: 77,
            yanked: false,
        };
        let trust_config = RegistryTrustConfig {
            schema_version: 1,
            registries: [(
                "private".into(),
                registry::RegistryTrust {
                    identity: identity.clone(),
                    endpoint: endpoint.clone(),
                    trusted_keys: vec![registry::TrustedRegistryKey {
                        key_id: "release".into(),
                        public_key,
                        package_prefixes: vec!["acme.".into()],
                        valid_from_unix: 0,
                        expires_at_unix: None,
                        revoked_at_unix: None,
                    }],
                },
            )]
            .into(),
        };
        let cert = ureq::tls::Certificate::from_der(include_bytes!(
            "../../zirk-runtime/testdata/tls-loopback-root.der"
        ))
        .to_owned();
        let client = crate::registry_http::RegistryHttpClient::with_root_certs(
            &endpoint,
            std::sync::Arc::new(NoCredentials),
            ureq::tls::RootCerts::new_with_certs(&[cert]),
        )
        .unwrap();
        let body = serde_json::to_vec(&release).unwrap();
        let error_body =
            br#"{"schema_version":1,"error":{"code":"unauthorized","retryable":false}}"#;
        let server = std::thread::spawn(move || {
            fn tls(
                listener: &std::net::TcpListener,
            ) -> tokio_rustls::rustls::StreamOwned<
                tokio_rustls::rustls::ServerConnection,
                std::net::TcpStream,
            > {
                let (socket, _) = listener.accept().unwrap();
                let certificate =
                    include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
                let private_key =
                    include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
                let config = std::sync::Arc::new(
                    tokio_rustls::rustls::ServerConfig::builder()
                        .with_no_client_auth()
                        .with_single_cert(
                            vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                                certificate.to_vec(),
                            )],
                            tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(
                                private_key.to_vec(),
                            )
                            .unwrap(),
                        )
                        .unwrap(),
                );
                tokio_rustls::rustls::StreamOwned::new(
                    tokio_rustls::rustls::ServerConnection::new(config).unwrap(),
                    socket,
                )
            }
            let mut stream = tls(&listener);
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            while {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                header != "\r\n"
            } {}
            drop(reader);
            respond(&mut stream, "200 OK", &body);
            let mut stream = tls(&listener);
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
                if header.to_ascii_lowercase().starts_with("content-length:") {
                    length = header
                        .split_once(':')
                        .unwrap()
                        .1
                        .trim()
                        .parse::<usize>()
                        .unwrap();
                }
            }
            let mut request_body = vec![0; length];
            reader.read_exact(&mut request_body).unwrap();
            drop(reader);
            let parsed: registry::RegistryYankRequestV1 =
                serde_json::from_slice(&request_body).unwrap();
            assert!(parsed.yanked);
            respond(&mut stream, "403 Forbidden", error_body);
        });
        let error = set_registry_yanked_with_client(
            &client,
            &trust_config,
            &identity,
            "acme.private",
            "1.0.0",
            true,
            1,
        )
        .unwrap_err();
        server.join().unwrap();
        assert!(error.to_string().to_lowercase().contains("unauthorized"));
    }

    #[test]
    fn new_https_resolution_excludes_yanked_releases_and_lists_them_when_no_candidate_exists() {
        let release = |version: &str, yanked| registry::RegistryReleaseV1 {
            schema_version: 1,
            signature: registry::SignatureEnvelope {
                schema_version: 1,
                registry_identity: "https://packages.example.test/zirk".into(),
                package: "acme.yank".into(),
                version: version.into(),
                artifact_digest: format!("sha256:{}", "ab".repeat(32)),
                signing_key_id: "release".into(),
                signature: base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
            },
            artifact_size: 1,
            yanked,
        };
        let dependency = Dependency {
            name: "acme.yank".into(),
            constraint: "^1.0".into(),
            source: DependencySource::Registry("private".into()),
            revision: None,
            integrity: None,
        };
        let selected = select_https_release(
            vec![release("1.9.0", true), release("1.8.0", false)],
            &dependency,
            "private",
            None,
        )
        .unwrap();
        assert_eq!(selected.signature.version, "1.8.0");
        assert!(!selected.yanked);

        let error = select_https_release(
            vec![release("1.9.0", true), release("1.8.0", true)],
            &dependency,
            "private",
            None,
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("1.8.0"));
        assert!(message.contains("1.9.0"));
        assert!(message.contains("zirk update"));
        assert!(message.contains("unyank"));
    }

    fn publish_signed_fixture(
        root: &Path,
        registry_root: &Path,
        package_name: &str,
        version: &str,
        key_id: &str,
        registry_identity: &str,
        key: &ring::signature::Ed25519KeyPair,
    ) -> String {
        let package_root = root.join(format!("producer-{package_name}-{version}"));
        package(&package_root, package_name, version);
        let artifact_path = root.join(format!("{package_name}-{version}.zpkg"));
        crate::zpkg::create_from_project(&package_root, &artifact_path).unwrap();
        let artifact_bytes = fs::read(&artifact_path).unwrap();
        let digest = raw_artifact_digest(&artifact_bytes);
        let mut envelope = registry::SignatureEnvelope {
            schema_version: 1,
            registry_identity: registry_identity.into(),
            package: package_name.into(),
            version: version.into(),
            artifact_digest: digest.clone(),
            signing_key_id: key_id.into(),
            signature: base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
        };
        envelope.signature = base64::engine::general_purpose::STANDARD
            .encode(key.sign(&envelope.signature_message().unwrap()).as_ref());
        let destination =
            registry_root.join(registry_package_relative_path(package_name, version).unwrap());
        fs::create_dir_all(&destination).unwrap();
        fs::write(destination.join("artifact.zpkg"), artifact_bytes).unwrap();
        fs::write(
            destination.join("signature.json"),
            serde_json::to_vec(&envelope).unwrap(),
        )
        .unwrap();
        digest
    }

    #[test]
    fn https_publication_retries_the_same_idempotent_request_and_commits_exact_bytes() {
        use std::io::{BufRead, BufReader, Read, Write};

        struct TestCredentials;
        impl crate::registry_http::CredentialProvider for TestCredentials {
            fn bearer_token(
                &self,
                _registry_identity: &str,
            ) -> Result<Option<crate::registry_http::SecretToken>, ProjectError> {
                crate::registry_http::SecretToken::new("SENTINEL_PUBLISH_TOKEN_7B31".into())
                    .map(Some)
            }
        }

        fn receive_request(
            listener: &std::net::TcpListener,
        ) -> (
            String,
            String,
            Vec<u8>,
            tokio_rustls::rustls::StreamOwned<
                tokio_rustls::rustls::ServerConnection,
                std::net::TcpStream,
            >,
        ) {
            let (socket, _) = listener.accept().unwrap();
            let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
            let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
            let config = std::sync::Arc::new(
                tokio_rustls::rustls::ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(
                        vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                            certificate.to_vec(),
                        )],
                        tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(
                            private_key.to_vec(),
                        )
                        .unwrap(),
                    )
                    .unwrap(),
            );
            let tls = tokio_rustls::rustls::StreamOwned::new(
                tokio_rustls::rustls::ServerConnection::new(config).unwrap(),
                socket,
            );
            let mut reader = BufReader::new(tls);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut content_length = 0;
            let mut saw_token = false;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
                let lower = header.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    content_length = value.trim().parse().unwrap();
                }
                if lower.starts_with("authorization:") {
                    assert!(header.contains("SENTINEL_PUBLISH_TOKEN_7B31"));
                    saw_token = true;
                }
            }
            assert!(saw_token);
            let mut body = vec![0; content_length];
            reader.read_exact(&mut body).unwrap();
            let stream = reader.into_inner();
            (request_line, String::new(), body, stream)
        }

        fn respond(
            stream: &mut tokio_rustls::rustls::StreamOwned<
                tokio_rustls::rustls::ServerConnection,
                std::net::TcpStream,
            >,
            status: &str,
            body: &[u8],
        ) {
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
            stream.flush().unwrap();
        }

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let endpoint = format!("https://127.0.0.1:{port}/zirk");
        let artifact = b"immutable signed artifact bytes".to_vec();
        let digest = raw_artifact_digest(&artifact);
        let (key, _) = fixture_key();
        let mut envelope = registry::SignatureEnvelope {
            schema_version: 1,
            registry_identity: crate::registry::normalize_registry_identity(&endpoint).unwrap(),
            package: "acme.test".into(),
            version: "1.2.3".into(),
            artifact_digest: digest.clone(),
            signing_key_id: "release".into(),
            signature: base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
        };
        envelope.signature = base64::engine::general_purpose::STANDARD
            .encode(key.sign(&envelope.signature_message().unwrap()).as_ref());
        let envelope_bytes = serde_json::to_vec(&envelope).unwrap();
        let artifact_for_server = artifact.clone();
        let server = std::thread::spawn(move || {
            let (line1, _, begin1, mut stream1) = receive_request(&listener);
            assert!(line1.starts_with("POST /zirk/v1/packages/acme.test/1.2.3/publication "));
            respond(
                &mut stream1,
                "503 Service Unavailable",
                br#"{"schema_version":1,"error":{"code":"temporarily_unavailable","retryable":true}}"#,
            );

            let (line2, _, begin2, mut stream2) = receive_request(&listener);
            assert!(line2.starts_with("POST /zirk/v1/packages/acme.test/1.2.3/publication "));
            assert_eq!(
                begin1, begin2,
                "the retry must reuse the exact idempotency key and body"
            );
            respond(
                &mut stream2,
                "201 Created",
                br#"{"schema_version":1,"upload_id":"upload-1","already_committed":false}"#,
            );

            let (line3, _, uploaded, mut stream3) = receive_request(&listener);
            assert!(line3.starts_with("PUT /zirk/v1/uploads/upload-1/artifact "));
            assert_eq!(uploaded, artifact_for_server);
            respond(&mut stream3, "204 No Content", b"");

            let (line4, _, _, mut stream4) = receive_request(&listener);
            assert!(line4.starts_with("POST /zirk/v1/uploads/upload-1/commit "));
            let release = registry::RegistryReleaseV1 {
                schema_version: 1,
                signature: envelope,
                artifact_size: artifact_for_server.len() as u64,
                yanked: false,
            };
            respond(
                &mut stream4,
                "200 OK",
                &serde_json::to_vec(&release).unwrap(),
            );
        });
        let root = ureq::tls::Certificate::from_der(include_bytes!(
            "../../zirk-runtime/testdata/tls-loopback-root.der"
        ))
        .to_owned();
        let client = crate::registry_http::RegistryHttpClient::with_root_certs(
            &endpoint,
            std::sync::Arc::new(TestCredentials),
            ureq::tls::RootCerts::new_with_certs(&[root]),
        )
        .unwrap();
        publish_https_registry_record_with_client(
            &client,
            &crate::registry::normalize_registry_identity(&endpoint).unwrap(),
            &artifact,
            &envelope_bytes,
            &digest,
            "acme.test",
            "1.2.3",
        )
        .unwrap();
        server.join().unwrap();
    }

    #[test]
    fn https_registry_fixture_keeps_staged_versions_hidden_and_immutable() {
        use std::io::{BufRead, BufReader, Read, Write};

        type TlsStream = tokio_rustls::rustls::StreamOwned<
            tokio_rustls::rustls::ServerConnection,
            std::net::TcpStream,
        >;

        fn receive(listener: &std::net::TcpListener) -> (String, String, Vec<u8>, TlsStream) {
            let (socket, _) = listener.accept().unwrap();
            let cert = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
            let key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
            let config = std::sync::Arc::new(
                tokio_rustls::rustls::ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(
                        vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                            cert.to_vec(),
                        )],
                        tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(key.to_vec())
                            .unwrap(),
                    )
                    .unwrap(),
            );
            let tls = tokio_rustls::rustls::StreamOwned::new(
                tokio_rustls::rustls::ServerConnection::new(config).unwrap(),
                socket,
            );
            let mut reader = BufReader::new(tls);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut length = 0usize;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
                if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let stream = reader.into_inner();
            let (method, path) = request_line
                .split_whitespace()
                .take(2)
                .map(str::to_owned)
                .collect::<Vec<_>>()
                .try_into()
                .map(|parts: [String; 2]| (parts[0].clone(), parts[1].clone()))
                .unwrap();
            (method, path, body, stream)
        }

        fn respond(stream: &mut TlsStream, status: &str, body: &[u8]) {
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
            stream.flush().unwrap();
        }

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let endpoint = format!("https://127.0.0.1:{port}/zirk");
        let identity = crate::registry::normalize_registry_identity(&endpoint).unwrap();
        let artifact = b"verified immutable bytes".to_vec();
        let (key_pair, _) = fixture_key();
        let mut signature = registry::SignatureEnvelope {
            schema_version: 1,
            registry_identity: identity,
            package: "acme.fixture".into(),
            version: "1.0.0".into(),
            artifact_digest: raw_artifact_digest(&artifact),
            signing_key_id: "release".into(),
            signature: base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
        };
        signature.signature = base64::engine::general_purpose::STANDARD.encode(
            key_pair
                .sign(&signature.signature_message().unwrap())
                .as_ref(),
        );
        let request_body = registry::RegistryPublishRequestV1 {
            schema_version: 1,
            signature: signature.clone(),
            artifact_size: artifact.len() as u64,
            idempotency_key: "a".repeat(64),
        };
        let publish_body = serde_json::to_vec(&request_body).unwrap();
        let mut duplicate_request_body = request_body.clone();
        duplicate_request_body.idempotency_key = "b".repeat(64);
        let duplicate_publish_body = serde_json::to_vec(&duplicate_request_body).unwrap();
        let artifact_for_server = artifact.clone();
        let signature_for_server = signature.clone();
        let server = std::thread::spawn(move || {
            let (method, path, body, mut stream) = receive(&listener);
            assert_eq!(method, "POST");
            assert_eq!(path, "/zirk/v1/packages/acme.fixture/1.0.0/publication");
            let first: registry::RegistryPublishRequestV1 = serde_json::from_slice(&body).unwrap();
            first.validate().unwrap();
            let upload = registry::RegistryUploadV1 {
                schema_version: 1,
                upload_id: "upload-1".into(),
                already_committed: false,
            };
            respond(
                &mut stream,
                "201 Created",
                &serde_json::to_vec(&upload).unwrap(),
            );

            let (method, path, _, mut stream) = receive(&listener);
            assert_eq!(
                (method.as_str(), path.as_str()),
                ("GET", "/zirk/v1/packages/acme.fixture/versions")
            );
            respond(
                &mut stream,
                "200 OK",
                &serde_json::to_vec(&registry::RegistryIndexV1 {
                    schema_version: 1,
                    package: "acme.fixture".into(),
                    releases: Vec::new(),
                })
                .unwrap(),
            );

            let (method, path, retry_body, mut stream) = receive(&listener);
            assert_eq!(method, "POST");
            assert_eq!(path, "/zirk/v1/packages/acme.fixture/1.0.0/publication");
            assert_eq!(
                retry_body, body,
                "idempotent begin returns the staged upload"
            );
            respond(
                &mut stream,
                "201 Created",
                &serde_json::to_vec(&upload).unwrap(),
            );

            let (method, path, uploaded, mut stream) = receive(&listener);
            assert_eq!(method, "PUT");
            assert_eq!(path, "/zirk/v1/uploads/upload-1/artifact");
            assert_eq!(uploaded, artifact_for_server);
            respond(
                &mut stream,
                "503 Service Unavailable",
                br#"{"schema_version":1,"error":{"code":"temporarily_unavailable","retryable":true}}"#,
            );

            let (method, path, retried_upload, mut stream) = receive(&listener);
            assert_eq!(method, "PUT");
            assert_eq!(path, "/zirk/v1/uploads/upload-1/artifact");
            assert_eq!(
                retried_upload, uploaded,
                "upload retry must send the same bytes"
            );
            // An uploaded but uncommitted object remains absent from the
            // resolver index. A server must not expose it before commit.
            respond(&mut stream, "204 No Content", b"");

            let (method, path, _, mut stream) = receive(&listener);
            assert_eq!(
                (method.as_str(), path.as_str()),
                ("GET", "/zirk/v1/packages/acme.fixture/versions")
            );
            respond(
                &mut stream,
                "200 OK",
                &serde_json::to_vec(&registry::RegistryIndexV1 {
                    schema_version: 1,
                    package: "acme.fixture".into(),
                    releases: Vec::new(),
                })
                .unwrap(),
            );

            let (method, path, _, mut stream) = receive(&listener);
            assert_eq!(method, "POST");
            assert_eq!(path, "/zirk/v1/uploads/upload-1/commit");
            respond(
                &mut stream,
                "200 OK",
                &serde_json::to_vec(&registry::RegistryReleaseV1 {
                    schema_version: 1,
                    signature: signature_for_server.clone(),
                    artifact_size: artifact_for_server.len() as u64,
                    yanked: false,
                })
                .unwrap(),
            );

            let (method, path, duplicate_body, mut stream) = receive(&listener);
            assert_eq!(method, "POST");
            assert_eq!(path, "/zirk/v1/packages/acme.fixture/1.0.0/publication");
            let duplicate: registry::RegistryPublishRequestV1 =
                serde_json::from_slice(&duplicate_body).unwrap();
            assert_eq!(duplicate.idempotency_key, "b".repeat(64));
            respond(
                &mut stream,
                "409 Conflict",
                br#"{"schema_version":1,"error":{"code":"version_conflict","retryable":false}}"#,
            );

            let (method, path, _, mut stream) = receive(&listener);
            assert_eq!(
                (method.as_str(), path.as_str()),
                ("GET", "/zirk/v1/packages/acme.fixture/1.0.0/artifact")
            );
            respond(&mut stream, "200 OK", &artifact_for_server);
        });

        let root = ureq::tls::Certificate::from_der(include_bytes!(
            "../../zirk-runtime/testdata/tls-loopback-root.der"
        ))
        .to_owned();
        let client = crate::registry_http::RegistryHttpClient::with_root_certs(
            &endpoint,
            std::sync::Arc::new(crate::registry_http::AnonymousCredentialProvider),
            ureq::tls::RootCerts::new_with_certs(&[root]),
        )
        .unwrap();
        let begin = client
            .request(
                "POST",
                "v1/packages/acme.fixture/1.0.0/publication",
                Some(&publish_body),
                crate::registry::MAX_REGISTRY_METADATA_BYTES,
                false,
            )
            .unwrap();
        assert_eq!(begin.status, 201);
        let staged_index = client
            .metadata("v1/packages/acme.fixture/versions", false)
            .unwrap();
        let staged_index: registry::RegistryIndexV1 =
            serde_json::from_slice(&staged_index.body).unwrap();
        assert!(staged_index.releases.is_empty());
        let repeated_begin = client
            .request(
                "POST",
                "v1/packages/acme.fixture/1.0.0/publication",
                Some(&publish_body),
                crate::registry::MAX_REGISTRY_METADATA_BYTES,
                false,
            )
            .unwrap();
        assert_eq!(repeated_begin.status, 201);
        let uploaded = client
            .request(
                "PUT",
                "v1/uploads/upload-1/artifact",
                Some(&artifact),
                crate::registry::MAX_REGISTRY_ARTIFACT_BYTES as usize,
                true,
            )
            .unwrap();
        assert_eq!(uploaded.status, 204);
        let still_staged = client
            .metadata("v1/packages/acme.fixture/versions", false)
            .unwrap();
        let still_staged: registry::RegistryIndexV1 =
            serde_json::from_slice(&still_staged.body).unwrap();
        assert!(still_staged.releases.is_empty());
        let committed = client
            .request(
                "POST",
                "v1/uploads/upload-1/commit",
                Some(&[]),
                crate::registry::MAX_REGISTRY_METADATA_BYTES,
                false,
            )
            .unwrap();
        assert_eq!(committed.status, 200);
        let duplicate = client
            .request(
                "POST",
                "v1/packages/acme.fixture/1.0.0/publication",
                Some(&duplicate_publish_body),
                crate::registry::MAX_REGISTRY_METADATA_BYTES,
                false,
            )
            .unwrap();
        assert_eq!(duplicate.status, 409);
        let downloaded = client
            .request(
                "GET",
                "v1/packages/acme.fixture/1.0.0/artifact",
                None,
                crate::registry::MAX_REGISTRY_ARTIFACT_BYTES as usize,
                false,
            )
            .unwrap();
        assert_eq!(downloaded.body, artifact);
        server.join().unwrap();
    }

    fn scratch(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "zirk-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn install_locks_path_and_root_dev_dependencies_without_rewriting_unchanged_lock() {
        let root = scratch("install-path");
        package(&root.join("vendor/lib"), "acme.lib", "1.2.0");
        package(&root.join("dev/testkit"), "acme.testkit", "0.8.0");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join(".zkinit"),
            "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.lib: { from: \"path:vendor/lib\"; version: \"^1.0\"; } }\ndev_dependencies { acme.testkit: { from: \"path:dev/testkit\"; version: \"^0.8\"; } }\n",
        )
        .unwrap();

        let lock = install_project(&root, false).unwrap();
        assert_eq!(lock.packages.len(), 2);
        assert_eq!(lock.packages["acme.lib"].locator, "path:vendor/lib");
        assert_eq!(lock.packages["acme.testkit"].version, "0.8.0");
        let bytes = fs::read(root.join("zirk.lock")).unwrap();
        let manifest = project::read_manifest(&root.join(".zkinit")).unwrap();
        project::validate_lockfile(&root, &manifest, Some(&lock)).unwrap();
        install_project(&root, false).unwrap();
        assert_eq!(fs::read(root.join("zirk.lock")).unwrap(), bytes);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn development_graph_includes_only_root_dev_dependencies() {
        let root = scratch("dev-graph");
        package(&root.join("vendor/runtime"), "acme.runtime", "1.0.0");
        package(&root.join("vendor/hidden"), "acme.hidden", "1.0.0");
        package(&root.join("dev/testkit"), "acme.testkit", "1.0.0");
        fs::write(
            root.join("vendor/runtime/.zkinit"),
            "project { name: \"acme.runtime\"; version: \"1.0.0\"; type: package; }\ndev_dependencies { acme.hidden: { from: \"path:../hidden\"; version: \"^1.0\"; } }\n",
        )
        .unwrap();
        fs::write(
            root.join(".zkinit"),
            "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.runtime: { from: \"path:vendor/runtime\"; version: \"^1.0\"; } }\ndev_dependencies { acme.testkit: { from: \"path:dev/testkit\"; version: \"^1.0\"; } }\n",
        )
        .unwrap();

        let lock = install_project(&root, false).unwrap();
        assert!(lock.packages.contains_key("acme.runtime"));
        assert!(lock.packages.contains_key("acme.testkit"));
        assert!(!lock.packages.contains_key("acme.hidden"));

        let manifest = project::read_manifest(&root.join(".zkinit")).unwrap();
        let runtime_roots =
            project::resolve_package_roots_with_dev(&root, &manifest, &lock, false).unwrap();
        let test_roots =
            project::resolve_package_roots_with_dev(&root, &manifest, &lock, true).unwrap();
        assert!(runtime_roots.contains_key("acme.runtime"));
        assert!(!runtime_roots.contains_key("acme.testkit"));
        assert!(test_roots.contains_key("acme.testkit"));
        assert!(!test_roots.contains_key("acme.hidden"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn local_dependency_name_mismatch_fails_before_lock_creation() {
        let root = scratch("path-name-mismatch");
        package(&root.join("vendor/wrong"), "acme.wrong", "1.0.0");
        fs::write(
            root.join(".zkinit"),
            "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.expected: { from: \"path:vendor/wrong\"; version: \"^1.0\"; } }\n",
        )
        .unwrap();
        let error = install_project(&root, false).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("resolves to package `acme.wrong`")
        );
        assert!(!root.join("zirk.lock").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn vendored_package_uses_the_same_logical_name_resolution() {
        let root = scratch("vendored-package");
        package(&root.join("vendor/acme.lib"), "acme.lib", "1.3.0");
        fs::write(
            root.join(".zkinit"),
            "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.lib: { from: \"vendored:vendor/acme.lib\"; version: \"^1.0\"; } }\n",
        )
        .unwrap();

        let lock = install_project(&root, false).unwrap();
        assert_eq!(lock.packages["acme.lib"].source, "vendored");
        assert_eq!(
            lock.packages["acme.lib"].locator,
            "vendored:vendor/acme.lib"
        );
        let manifest = project::read_manifest(&root.join(".zkinit")).unwrap();
        let roots = project::resolve_package_roots(&root, &manifest, &lock).unwrap();
        assert_eq!(
            roots["acme.lib"],
            root.join("vendor/acme.lib/src/package.zrk")
                .canonicalize()
                .unwrap()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn local_dependency_rejects_symbolic_link_before_lock_creation() {
        use std::os::unix::fs::symlink;

        let root = scratch("path-symlink");
        package(&root.join("outside/lib"), "acme.lib", "1.0.0");
        fs::create_dir_all(root.join("vendor")).unwrap();
        symlink(root.join("outside/lib"), root.join("vendor/link")).unwrap();
        fs::write(
            root.join(".zkinit"),
            "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.lib: { from: \"path:vendor/link\"; version: \"^1.0\"; } }\n",
        )
        .unwrap();
        let error = install_project(&root, false).unwrap_err();
        assert!(error.to_string().contains("symbolic link"));
        assert!(!root.join("zirk.lock").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn signed_registry_artifact_is_bound_to_identity_lock_key_digest_and_schema() {
        let root = scratch("https-signature-binding");
        let package_root = root.join("producer");
        package(&package_root, "acme.signed", "1.2.3");
        let artifact_path = root.join("artifact.zpkg");
        crate::zpkg::create_from_project(&package_root, &artifact_path).unwrap();
        let artifact_bytes = fs::read(&artifact_path).unwrap();
        let identity = "https://packages.example.test/zirk";
        let digest = raw_artifact_digest(&artifact_bytes);
        let (key_pair, public_key) = fixture_key();
        let mut envelope = registry::SignatureEnvelope {
            schema_version: 1,
            registry_identity: identity.into(),
            package: "acme.signed".into(),
            version: "1.2.3".into(),
            artifact_digest: digest,
            signing_key_id: "release".into(),
            signature: base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
        };
        envelope.signature = base64::engine::general_purpose::STANDARD.encode(
            key_pair
                .sign(&envelope.signature_message().unwrap())
                .as_ref(),
        );
        let envelope_bytes = serde_json::to_vec(&envelope).unwrap();
        let trust = RegistryTrustConfig {
            schema_version: 1,
            registries: [(
                "private".into(),
                registry::RegistryTrust {
                    identity: identity.into(),
                    endpoint: identity.into(),
                    trusted_keys: vec![registry::TrustedRegistryKey {
                        key_id: "release".into(),
                        public_key,
                        package_prefixes: vec!["acme.".into()],
                        valid_from_unix: 0,
                        expires_at_unix: None,
                        revoked_at_unix: None,
                    }],
                },
            )]
            .into(),
        };

        verify_signed_registry_artifact(
            &artifact_bytes,
            &envelope_bytes,
            &trust,
            identity,
            "acme.signed",
            "1.2.3",
            Some("release"),
            1,
        )
        .expect("valid signed artifact verifies before decoding");
        assert!(
            verify_signed_registry_artifact(
                b"tampered artifact bytes",
                &envelope_bytes,
                &trust,
                identity,
                "acme.signed",
                "1.2.3",
                Some("release"),
                1,
            )
            .is_err()
        );
        assert!(
            verify_signed_registry_artifact(
                &artifact_bytes,
                &envelope_bytes,
                &trust,
                "https://other.example.test/zirk",
                "acme.signed",
                "1.2.3",
                Some("release"),
                1,
            )
            .is_err()
        );
        assert!(
            verify_signed_registry_artifact(
                &artifact_bytes,
                &envelope_bytes,
                &trust,
                identity,
                "acme.signed",
                "1.2.3",
                Some("rotated-key"),
                1,
            )
            .is_err()
        );
        let mut unknown_schema = serde_json::to_value(&envelope).unwrap();
        unknown_schema["schema_version"] = serde_json::json!(2);
        let unknown_schema = serde_json::to_vec(&unknown_schema).unwrap();
        assert!(
            verify_signed_registry_artifact(
                &artifact_bytes,
                &unknown_schema,
                &trust,
                identity,
                "acme.signed",
                "1.2.3",
                Some("release"),
                1,
            )
            .is_err()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn https_credential_sentinel_is_not_persisted_in_verified_cache_or_artifact() {
        use std::io::{BufRead, BufReader, Write};

        const SECRET: &str = "SENTINEL_CACHE_TOKEN_0E17";
        struct TestCredentials;
        impl crate::registry_http::CredentialProvider for TestCredentials {
            fn bearer_token(
                &self,
                _registry_identity: &str,
            ) -> Result<Option<crate::registry_http::SecretToken>, ProjectError> {
                crate::registry_http::SecretToken::new(SECRET.into()).map(Some)
            }
        }

        fn receive_request(
            listener: &std::net::TcpListener,
            expected_path: &str,
        ) -> (
            Vec<u8>,
            tokio_rustls::rustls::StreamOwned<
                tokio_rustls::rustls::ServerConnection,
                std::net::TcpStream,
            >,
        ) {
            let (socket, _) = listener.accept().unwrap();
            let certificate = include_bytes!("../../zirk-runtime/testdata/tls-loopback-cert.der");
            let private_key = include_bytes!("../../zirk-runtime/testdata/tls-loopback-key.der");
            let config = std::sync::Arc::new(
                tokio_rustls::rustls::ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(
                        vec![tokio_rustls::rustls::pki_types::CertificateDer::from(
                            certificate.to_vec(),
                        )],
                        tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(
                            private_key.to_vec(),
                        )
                        .unwrap(),
                    )
                    .unwrap(),
            );
            let tls = tokio_rustls::rustls::StreamOwned::new(
                tokio_rustls::rustls::ServerConnection::new(config).unwrap(),
                socket,
            );
            let mut reader = BufReader::new(tls);
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            assert!(request_line.starts_with(&format!("GET {expected_path} ")));
            let mut saw_token = false;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header == "\r\n" {
                    break;
                }
                if header.to_ascii_lowercase().starts_with("authorization:") {
                    assert!(header.contains(SECRET));
                    saw_token = true;
                }
            }
            assert!(saw_token);
            (request_line.into_bytes(), reader.into_inner())
        }

        fn respond(
            stream: &mut tokio_rustls::rustls::StreamOwned<
                tokio_rustls::rustls::ServerConnection,
                std::net::TcpStream,
            >,
            body: &[u8],
        ) {
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
            stream.flush().unwrap();
        }

        let root = scratch("https-credential-cache-sentinel");
        let package_root = root.join("producer");
        package(&package_root, "acme.signed", "1.2.3");
        let artifact_path = root.join("artifact.zpkg");
        crate::zpkg::create_from_project(&package_root, &artifact_path).unwrap();
        let artifact_bytes = fs::read(artifact_path).unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let endpoint = format!("https://127.0.0.1:{port}/zirk");
        let identity = crate::registry::normalize_registry_identity(&endpoint).unwrap();
        let (key_pair, public_key) = fixture_key();
        let mut signature = registry::SignatureEnvelope {
            schema_version: 1,
            registry_identity: identity.clone(),
            package: "acme.signed".into(),
            version: "1.2.3".into(),
            artifact_digest: raw_artifact_digest(&artifact_bytes),
            signing_key_id: "release".into(),
            signature: base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
        };
        signature.signature = base64::engine::general_purpose::STANDARD.encode(
            key_pair
                .sign(&signature.signature_message().unwrap())
                .as_ref(),
        );
        let release = registry::RegistryReleaseV1 {
            schema_version: 1,
            signature: signature.clone(),
            artifact_size: artifact_bytes.len() as u64,
            yanked: true,
        };
        let index = registry::RegistryIndexV1 {
            schema_version: 1,
            package: "acme.signed".into(),
            releases: vec![release],
        };
        let index_body = serde_json::to_vec(&index).unwrap();
        let artifact_for_server = artifact_bytes.clone();
        let server = std::thread::spawn(move || {
            let (_, mut stale_index_stream) =
                receive_request(&listener, "/zirk/v1/packages/acme.signed/versions");
            respond(&mut stale_index_stream, &index_body);
            let (_, mut index_stream) =
                receive_request(&listener, "/zirk/v1/packages/acme.signed/versions");
            respond(&mut index_stream, &index_body);
            let (_, mut artifact_stream) =
                receive_request(&listener, "/zirk/v1/packages/acme.signed/1.2.3/artifact");
            respond(&mut artifact_stream, &artifact_for_server);
        });

        let trust = registry::RegistryTrust {
            identity: identity.clone(),
            endpoint: endpoint.clone(),
            trusted_keys: vec![registry::TrustedRegistryKey {
                key_id: "release".into(),
                public_key,
                package_prefixes: vec!["acme.".into()],
                valid_from_unix: 0,
                expires_at_unix: None,
                revoked_at_unix: None,
            }],
        };
        let trust_config = RegistryTrustConfig {
            schema_version: 1,
            registries: [("private".into(), trust.clone())].into(),
        };
        let root_cert = ureq::tls::Certificate::from_der(include_bytes!(
            "../../zirk-runtime/testdata/tls-loopback-root.der"
        ))
        .to_owned();
        let client = crate::registry_http::RegistryHttpClient::with_root_certs(
            &endpoint,
            std::sync::Arc::new(TestCredentials),
            ureq::tls::RootCerts::new_with_certs(&[root_cert]),
        )
        .unwrap();
        let project_root = root.join("consumer");
        fs::create_dir_all(&project_root).unwrap();
        let mut resolver = Resolver {
            project_root: project_root.clone(),
            registry_trust: trust_config.clone(),
            ..Resolver::default()
        };
        let dependency = Dependency {
            name: "acme.signed".into(),
            constraint: "^1.0".into(),
            source: DependencySource::Registry("private".into()),
            revision: None,
            integrity: None,
        };
        let stale_lock = resolver
            .materialize_https_registry_with_client(
                &dependency,
                "private",
                trust.clone(),
                1,
                Some("release".into()),
                Some(signature.artifact_digest.clone()),
                Some("1.2.2".into()),
                &client,
            )
            .unwrap_err();
        assert!(
            stale_lock.to_string().contains("has no non-yanked version"),
            "a release outside the lock must fail before artifact download: {stale_lock}"
        );
        assert!(
            !project_root.join(".zirk/packages/acme.signed").exists(),
            "a stale locked version must not leave a partial cache entry"
        );
        let (cache_path, _) = resolver
            .materialize_https_registry_with_client(
                &dependency,
                "private",
                trust.clone(),
                1,
                Some("release".into()),
                Some(signature.artifact_digest.clone()),
                Some("1.2.3".into()),
                &client,
            )
            .unwrap();
        assert!(resolver.warnings.iter().any(|warning| {
            warning.contains("acme.signed@1.2.3") && warning.contains("is yanked")
        }));
        server.join().unwrap();
        let mut offline_resolver = Resolver {
            project_root: project_root.clone(),
            old_lock: [(
                "acme.signed".into(),
                LockedPackage {
                    name: "acme.signed".into(),
                    version: "1.2.3".into(),
                    source: "registry".into(),
                    locator: project::dependency_locator(&DependencySource::Registry(
                        "private".into(),
                    )),
                    revision: None,
                    registry_identity: Some(identity.clone()),
                    signing_key_id: Some("release".into()),
                    hash: signature.artifact_digest.clone(),
                    package_root: "src/package.zrk".into(),
                },
            )]
            .into(),
            registries: [("private".into(), endpoint.clone())].into(),
            registry_trust: trust_config,
            ..Resolver::default()
        };
        offline_resolver
            .resolve_one(&project_root, &dependency)
            .unwrap();
        assert!(offline_resolver.warnings.iter().any(|warning| {
            warning.contains("could not refresh yank status")
                && warning.contains("acme.signed@1.2.3")
        }));
        assert!(cache_path.is_dir());
        assert_eq!(
            fs::read(cache_path.join("artifact.zpkg")).unwrap(),
            artifact_bytes
        );
        assert!(
            !artifact_bytes
                .windows(SECRET.len())
                .any(|window| window == SECRET.as_bytes())
        );
        assert!(
            !serde_json::to_vec(&signature)
                .unwrap()
                .windows(SECRET.len())
                .any(|window| window == SECRET.as_bytes())
        );
        let mut files = vec![cache_path.clone()];
        while let Some(path) = files.pop() {
            for entry in fs::read_dir(path).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    files.push(path);
                } else {
                    let bytes = fs::read(path).unwrap();
                    assert!(
                        !bytes
                            .windows(SECRET.len())
                            .any(|window| window == SECRET.as_bytes())
                    );
                }
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn registry_resolution_selects_highest_matching_package_version() {
        let root = scratch("registry-select");
        let registry = root.join("registry");
        let (key_pair, public_key) = fixture_key();
        let identity = registry::normalize_registry_identity(&registry.to_string_lossy()).unwrap();
        let digests = ["1.0.0", "1.4.0", "2.0.0"]
            .into_iter()
            .map(|version| {
                (
                    version.to_owned(),
                    publish_signed_fixture(
                        &root,
                        &registry,
                        "acme.http",
                        version,
                        "release",
                        &identity,
                        &key_pair,
                    ),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let mut resolver = Resolver {
            project_root: root.join("app"),
            registries: [("default".into(), registry.to_string_lossy().into_owned())].into(),
            registry_trust: RegistryTrustConfig {
                schema_version: 1,
                registries: [(
                    "default".into(),
                    crate::registry::RegistryTrust {
                        identity: identity.clone(),
                        endpoint: registry.to_string_lossy().into_owned(),
                        trusted_keys: vec![crate::registry::TrustedRegistryKey {
                            key_id: "release".into(),
                            public_key,
                            package_prefixes: vec!["acme.".into()],
                            valid_from_unix: 0,
                            expires_at_unix: None,
                            revoked_at_unix: None,
                        }],
                    },
                )]
                .into(),
            },
            ..Resolver::default()
        };
        fs::create_dir_all(&resolver.project_root).unwrap();
        let dependency = Dependency {
            name: "acme.http".into(),
            constraint: "^1.0".into(),
            source: DependencySource::Registry("default".into()),
            revision: None,
            integrity: None,
        };
        resolver
            .resolve_one(&resolver.project_root.clone(), &dependency)
            .unwrap();
        assert_eq!(resolver.new_lock["acme.http"].version, "1.4.0");
        assert_eq!(
            resolver.new_lock["acme.http"].registry_identity.as_deref(),
            Some(
                registry::normalize_registry_identity(&registry.to_string_lossy())
                    .unwrap()
                    .as_str()
            )
        );
        assert_eq!(
            resolver.new_lock["acme.http"].signing_key_id.as_deref(),
            Some("release")
        );
        assert_eq!(resolver.new_lock["acme.http"].hash, digests["1.4.0"]);
        let identity = digests["1.4.0"].strip_prefix("sha256:").unwrap();
        assert!(
            resolver
                .project_root
                .join(".zirk/packages/acme.http/1.4.0")
                .join(identity)
                .join("src/package.zrk")
                .is_file()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn registry_trust_change_requires_explicit_lock_refresh() {
        let root = scratch("registry-trust-lock-change");
        let registry_root = root.join("registry");
        package(&registry_root.join("acme.http/1.4.0"), "acme.http", "1.4.0");
        let identity =
            registry::normalize_registry_identity(&registry_root.to_string_lossy()).unwrap();
        let mut resolver = Resolver {
            project_root: root.join("app"),
            registries: [(
                "default".into(),
                registry_root.to_string_lossy().into_owned(),
            )]
            .into(),
            registry_trust: RegistryTrustConfig {
                schema_version: 1,
                registries: [(
                    "default".into(),
                    crate::registry::RegistryTrust {
                        identity,
                        endpoint: registry_root.to_string_lossy().into_owned(),
                        trusted_keys: vec![crate::registry::TrustedRegistryKey {
                            key_id: "release".into(),
                            public_key: base64::engine::general_purpose::STANDARD
                                .encode([5_u8; 32]),
                            package_prefixes: vec!["acme.".into()],
                            valid_from_unix: 0,
                            expires_at_unix: None,
                            revoked_at_unix: None,
                        }],
                    },
                )]
                .into(),
            },
            ..Resolver::default()
        };
        fs::create_dir_all(&resolver.project_root).unwrap();
        resolver.old_lock.insert(
            "acme.http".into(),
            LockedPackage {
                name: "acme.http".into(),
                version: "1.4.0".into(),
                source: "registry".into(),
                locator: "registry:default".into(),
                revision: None,
                registry_identity: Some("https://old-registry.example.test".into()),
                signing_key_id: Some("release".into()),
                hash: format!("sha256:{}", "a".repeat(64)),
                package_root: "src/package.zrk".into(),
            },
        );
        let dependency = Dependency {
            name: "acme.http".into(),
            constraint: "^1.0".into(),
            source: DependencySource::Registry("default".into()),
            revision: None,
            integrity: None,
        };
        let error = resolver
            .resolve_one(&resolver.project_root.clone(), &dependency)
            .unwrap_err()
            .to_string();
        assert!(error.contains("zirk install --update"), "{error}");
        assert!(error.contains("trust for `acme.http` changed"), "{error}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn default_and_named_registries_keep_the_declared_logical_package_names() {
        let root = scratch("named-registry");
        let default_registry = root.join("default-registry");
        let company_registry = root.join("company-registry");
        let (default_key, default_public_key) = fixture_key();
        let (company_key, company_public_key) = fixture_key();
        let default_identity =
            registry::normalize_registry_identity(&default_registry.to_string_lossy()).unwrap();
        let company_identity =
            registry::normalize_registry_identity(&company_registry.to_string_lossy()).unwrap();
        publish_signed_fixture(
            &root,
            &default_registry,
            "acme.alpha",
            "1.2.0",
            "default-release",
            &default_identity,
            &default_key,
        );
        publish_signed_fixture(
            &root,
            &company_registry,
            "acme.beta",
            "1.4.0",
            "company-release",
            &company_identity,
            &company_key,
        );
        let project_root = root.join("app");
        fs::create_dir_all(&project_root).unwrap();
        let manifest = project::parse_manifest(
            "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.alpha: \"^1.0\"; acme.beta: { from: \"registry:company\"; version: \"^1.0\"; } }",
        )
        .unwrap();
        let mut resolver = Resolver {
            project_root: project_root.clone(),
            registries: [
                (
                    "default".into(),
                    default_registry.to_string_lossy().into_owned(),
                ),
                (
                    "company".into(),
                    company_registry.to_string_lossy().into_owned(),
                ),
            ]
            .into(),
            registry_trust: RegistryTrustConfig {
                schema_version: 1,
                registries: [
                    (
                        "default".into(),
                        registry::RegistryTrust {
                            identity: default_identity,
                            endpoint: default_registry.to_string_lossy().into_owned(),
                            trusted_keys: vec![registry::TrustedRegistryKey {
                                key_id: "default-release".into(),
                                public_key: default_public_key,
                                package_prefixes: vec!["acme.".into()],
                                valid_from_unix: 0,
                                expires_at_unix: None,
                                revoked_at_unix: None,
                            }],
                        },
                    ),
                    (
                        "company".into(),
                        registry::RegistryTrust {
                            identity: company_identity,
                            endpoint: company_registry.to_string_lossy().into_owned(),
                            trusted_keys: vec![registry::TrustedRegistryKey {
                                key_id: "company-release".into(),
                                public_key: company_public_key,
                                package_prefixes: vec!["acme.".into()],
                                valid_from_unix: 0,
                                expires_at_unix: None,
                                revoked_at_unix: None,
                            }],
                        },
                    ),
                ]
                .into(),
            },
            ..Resolver::default()
        };
        resolver
            .resolve_dependencies(&project_root, &manifest, true, false)
            .unwrap();
        assert_eq!(resolver.new_lock["acme.alpha"].locator, "registry:default");
        assert_eq!(resolver.new_lock["acme.beta"].locator, "registry:company");
        assert_eq!(resolver.new_lock["acme.alpha"].name, "acme.alpha");
        assert_eq!(resolver.new_lock["acme.beta"].name, "acme.beta");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn git_checkout_rejects_leading_hyphens_before_cloning() {
        let root = scratch("git-revision");
        let resolver = Resolver {
            project_root: root.clone(),
            ..Resolver::default()
        };
        let error = resolver
            .checkout_git(&file_url(&root), "--help")
            .unwrap_err();
        assert_eq!(error.0, "Git revision must not start with `-`");
        assert!(!root.join(".zirk").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn git_dependency_lock_records_the_resolved_commit_and_source_hash() {
        let root = scratch("git-install");
        let repository = root.join("upstream");
        package(&repository, "acme.git", "1.0.0");
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(&repository)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        let init = Command::new("git")
            .arg("init")
            .arg(&repository)
            .output()
            .unwrap();
        assert!(init.status.success());
        git(&["config", "user.email", "zirk-test@example.invalid"]);
        git(&["config", "user.name", "Zirk Test"]);
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "package"]);
        git(&["tag", "v1.0.0"]);

        let consumer = root.join("consumer");
        fs::create_dir_all(&consumer).unwrap();
        let repository_url = file_url(&repository);
        let dependency = Dependency {
            name: "acme.git".into(),
            constraint: String::new(),
            source: DependencySource::Git(repository_url),
            revision: Some("v1.0.0".into()),
            integrity: None,
        };
        let mut resolver = Resolver {
            project_root: consumer.clone(),
            ..Resolver::default()
        };
        resolver.resolve_one(&consumer, &dependency).unwrap();
        let locked = &resolver.new_lock["acme.git"];
        assert_eq!(locked.revision.as_deref().unwrap().len(), 40);
        assert!(locked.hash.starts_with("sha256-v2:"));
        assert!(
            consumer
                .join(".zirk/packages/acme.git/1.0.0")
                .join(locked.revision.as_deref().unwrap())
                .join(".zkinit")
                .is_file()
        );
        assert!(
            !consumer
                .join(".zirk/packages/acme.git/1.0.0")
                .join(locked.revision.as_deref().unwrap())
                .join(".git")
                .exists()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn moving_git_tag_does_not_change_lock_until_update() {
        let root = scratch("git-tag-move");
        let repository = root.join("upstream");
        package(&repository, "acme.moving", "1.0.0");
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(&repository)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        let init = Command::new("git")
            .arg("init")
            .arg(&repository)
            .output()
            .unwrap();
        assert!(init.status.success());
        git(&["config", "user.email", "zirk-test@example.invalid"]);
        git(&["config", "user.name", "Zirk Test"]);
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "first package revision"]);
        git(&["tag", "v1.0.0"]);

        let consumer = root.join("consumer");
        fs::create_dir_all(&consumer).unwrap();
        let repository_url = file_url(&repository);
        fs::write(
            consumer.join(".zkinit"),
            format!(
                "project {{ name: \"app\"; version: \"0.1.0\"; type: application; }}\ndependencies {{ acme.moving: {{ from: \"git+{repository_url}\"; rev: \"v1.0.0\"; }} }}\n"
            ),
        )
        .unwrap();
        let first = install_project(&consumer, false).unwrap();
        let original_revision = first.packages["acme.moving"].revision.clone().unwrap();

        fs::write(
            repository.join("src/package.zrk"),
            "share class Api { fn changed(): Void { } }\n",
        )
        .unwrap();
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "move package tag"]);
        git(&["tag", "--force", "v1.0.0"]);

        let locked = install_project(&consumer, false).unwrap();
        assert_eq!(
            locked.packages["acme.moving"].revision,
            Some(original_revision.clone())
        );
        let old_cache = consumer
            .join(".zirk/packages/acme.moving/1.0.0")
            .join(&original_revision);
        assert!(old_cache.join(".zkinit").is_file());

        let refreshed = install_project(&consumer, true).unwrap();
        let refreshed_revision = refreshed.packages["acme.moving"].revision.as_ref().unwrap();
        assert_ne!(refreshed_revision, &original_revision);
        assert!(old_cache.join(".zkinit").is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn locked_git_dependency_is_restored_exactly_or_not_at_all() {
        let root = scratch("git-locked-restore");
        let repository = root.join("upstream");
        package(&repository, "acme.pinned", "1.0.0");
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(&repository)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init"]);
        git(&["config", "user.email", "zirk-test@example.invalid"]);
        git(&["config", "user.name", "Zirk Test"]);
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "first package revision"]);
        git(&["tag", "v1.0.0"]);

        let consumer = root.join("consumer");
        fs::create_dir_all(&consumer).unwrap();
        let repository_url = file_url(&repository);
        let require = |revision: &str| {
            fs::write(
                consumer.join(".zkinit"),
                format!(
                    "project {{ name: \"app\"; version: \"0.1.0\"; type: application; }}\ndependencies {{ acme.pinned: {{ from: \"git+{repository_url}\"; rev: \"{revision}\"; }} }}\n"
                ),
            )
            .unwrap();
        };
        require("v1.0.0");
        let first = install_project(&consumer, false).unwrap();
        let locked = first.packages["acme.pinned"].clone();
        let revision = locked.revision.clone().unwrap();
        let lock_path = consumer.join("zirk.lock");
        let lock = fs::read_to_string(&lock_path).unwrap();
        let cache = consumer.join(".zirk/packages");

        // The default branch of the repository now has the name of the commit.
        fs::write(
            repository.join("src/package.zrk"),
            "share class Api { fn changed(): Void { } }\n",
        )
        .unwrap();
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "second package revision"]);
        let branch = format!("refs/heads/{revision}");
        git(&["update-ref", &branch, "HEAD"]);
        git(&["symbolic-ref", "HEAD", &branch]);

        fs::remove_dir_all(&cache).unwrap();
        let restored = install_project(&consumer, false).unwrap();
        assert_eq!(restored.packages["acme.pinned"], locked);
        assert_eq!(fs::read_to_string(&lock_path).unwrap(), lock);

        // A full commit id in the manifest names that commit, also on update.
        require(&revision);
        let updated = install_project(&consumer, true).unwrap();
        assert_eq!(updated.packages["acme.pinned"].revision, locked.revision);
        assert_eq!(updated.packages["acme.pinned"].hash, locked.hash);

        // A lock whose hash does not cover the manifest is rewritten.
        let older = lock.replace(&locked.hash, &format!("sha256:{}", "b".repeat(64)));
        assert_ne!(older, lock);
        fs::write(&lock_path, older).unwrap();
        let rewritten = install_project(&consumer, false).unwrap();
        assert_eq!(rewritten.packages["acme.pinned"].hash, locked.hash);
        assert_eq!(rewritten.packages["acme.pinned"].revision, locked.revision);

        // Contents that differ from the lock change neither lock nor cache.
        let other = format!("sha256-v2:{}", "a".repeat(64));
        let altered = fs::read_to_string(&lock_path)
            .unwrap()
            .replace(&locked.hash, &other);
        assert!(altered.contains(&other));
        fs::write(&lock_path, &altered).unwrap();
        fs::remove_dir_all(&cache).unwrap();
        let error = install_project(&consumer, false).unwrap_err().to_string();
        assert!(
            error.contains("does not match the commit and integrity value"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&lock_path).unwrap(), altered);
        assert!(!cache.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
