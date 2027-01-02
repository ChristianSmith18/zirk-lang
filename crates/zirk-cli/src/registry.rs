//! Versioned trust metadata and detached signature envelopes for `.zpkg` registries.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use ring::signature::{ED25519, Ed25519KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::project::{LockedPackage, ProjectError};

const SIGNING_DOMAIN: &[u8] = b"ZIRK-ZPKG-SIGNATURE\0v1\0";
pub const MAX_REGISTRY_METADATA_BYTES: usize = 1024 * 1024;
pub const MAX_REGISTRY_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryTrustConfig {
    pub schema_version: u16,
    pub registries: BTreeMap<String, RegistryTrust>,
}

impl Default for RegistryTrustConfig {
    fn default() -> Self {
        Self {
            schema_version: 1,
            registries: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryTrust {
    /// Canonical registry identity, independent of its display name.
    pub identity: String,
    /// Transport endpoint; credentials are forbidden in this field.
    pub endpoint: String,
    pub trusted_keys: Vec<TrustedRegistryKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustedRegistryKey {
    pub key_id: String,
    /// Base64-encoded 32-byte Ed25519 public key.
    pub public_key: String,
    /// Package namespace prefixes authorized by this key within this registry.
    pub package_prefixes: Vec<String>,
    pub valid_from_unix: u64,
    pub expires_at_unix: Option<u64>,
    pub revoked_at_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignatureEnvelope {
    pub schema_version: u16,
    pub registry_identity: String,
    pub package: String,
    pub version: String,
    pub artifact_digest: String,
    pub signing_key_id: String,
    /// Base64-encoded Ed25519 signature over `signature_message()`.
    pub signature: String,
}

/// Version 1 metadata returned by `GET /v1/packages/{package}/{version}`.
/// Artifact bytes are fetched from the corresponding fixed package route;
/// servers cannot direct clients to arbitrary URLs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryReleaseV1 {
    pub schema_version: u16,
    pub signature: SignatureEnvelope,
    pub artifact_size: u64,
    pub yanked: bool,
}

/// Version 1 result from `GET /v1/packages/{package}/versions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryIndexV1 {
    pub schema_version: u16,
    pub package: String,
    pub releases: Vec<RegistryReleaseV1>,
}

/// Version 1 body for changing a published version's yank state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryYankRequestV1 {
    pub schema_version: u16,
    pub yanked: bool,
}

/// Version 1 body for beginning an immutable package publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryPublishRequestV1 {
    pub schema_version: u16,
    pub signature: SignatureEnvelope,
    pub artifact_size: u64,
    /// A random client-generated idempotency token, never a credential.
    pub idempotency_key: String,
}

/// Version 1 response to a publication begin request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryUploadV1 {
    pub schema_version: u16,
    /// Opaque identifier used only in fixed same-origin upload routes.
    pub upload_id: String,
    pub already_committed: bool,
}

/// Stable machine-readable registry failure response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryErrorV1 {
    pub schema_version: u16,
    pub error: RegistryErrorBodyV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryErrorBodyV1 {
    pub code: RegistryErrorCodeV1,
    pub retryable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistryErrorCodeV1 {
    NotFound,
    VersionConflict,
    Yanked,
    Unauthorized,
    Forbidden,
    InvalidRequest,
    UnsupportedSchema,
    TooLarge,
    RateLimited,
    TemporarilyUnavailable,
    UploadExpired,
}

impl RegistryReleaseV1 {
    pub fn validate(&self) -> Result<(), ProjectError> {
        if self.schema_version != 1 {
            return Err(ProjectError(format!(
                "unsupported HTTPS registry release schema version {}",
                self.schema_version
            )));
        }
        self.signature.validate()?;
        validate_artifact_size(self.artifact_size)
    }
}

impl RegistryIndexV1 {
    pub fn validate(&self) -> Result<(), ProjectError> {
        if self.schema_version != 1 || self.package.is_empty() {
            return Err(ProjectError(
                "invalid or unsupported HTTPS registry index schema".into(),
            ));
        }
        let mut previous: Option<semver::Version> = None;
        for release in &self.releases {
            release.validate()?;
            let version = semver::Version::parse(&release.signature.version).map_err(|_| {
                ProjectError("HTTPS registry index contains an invalid semantic version".into())
            })?;
            if release.signature.package != self.package
                || previous.as_ref().is_some_and(|prior| prior >= &version)
            {
                return Err(ProjectError(
                    "HTTPS registry index releases must match the package and use unique ascending versions".into(),
                ));
            }
            previous = Some(version);
        }
        Ok(())
    }
}

impl RegistryYankRequestV1 {
    pub fn validate(&self) -> Result<(), ProjectError> {
        if self.schema_version != 1 {
            return Err(ProjectError(format!(
                "unsupported HTTPS registry yank schema version {}",
                self.schema_version
            )));
        }
        Ok(())
    }
}

impl RegistryPublishRequestV1 {
    pub fn validate(&self) -> Result<(), ProjectError> {
        if self.schema_version != 1 {
            return Err(ProjectError(format!(
                "unsupported HTTPS registry publish schema version {}",
                self.schema_version
            )));
        }
        self.signature.validate()?;
        validate_artifact_size(self.artifact_size)?;
        if self.idempotency_key.len() != 64
            || !self
                .idempotency_key
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(ProjectError(
                "HTTPS registry idempotency key must be 32-byte lowercase hexadecimal".into(),
            ));
        }
        Ok(())
    }
}

impl RegistryUploadV1 {
    pub fn validate(&self) -> Result<(), ProjectError> {
        if self.schema_version != 1 {
            return Err(ProjectError(format!(
                "unsupported HTTPS registry upload schema version {}",
                self.schema_version
            )));
        }
        if self.upload_id.is_empty()
            || self.upload_id.len() > 128
            || !self
                .upload_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(ProjectError(
                "HTTPS registry upload ID contains unsupported characters".into(),
            ));
        }
        Ok(())
    }
}

impl RegistryErrorV1 {
    pub fn validate(&self) -> Result<(), ProjectError> {
        if self.schema_version != 1 {
            return Err(ProjectError(format!(
                "unsupported HTTPS registry error schema version {}",
                self.schema_version
            )));
        }
        Ok(())
    }
}

fn validate_artifact_size(size: u64) -> Result<(), ProjectError> {
    if size == 0 || size > MAX_REGISTRY_ARTIFACT_BYTES {
        return Err(ProjectError(format!(
            "HTTPS registry artifact size must be between 1 and {MAX_REGISTRY_ARTIFACT_BYTES} bytes"
        )));
    }
    Ok(())
}

impl RegistryTrustConfig {
    pub fn registry(&self, name: &str) -> Option<&RegistryTrust> {
        self.registries.get(name)
    }

    pub fn validate(&self) -> Result<(), ProjectError> {
        if self.schema_version != 1 {
            return Err(ProjectError(format!(
                "unsupported registry trust schema version {}",
                self.schema_version
            )));
        }
        for (name, trust) in &self.registries {
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                return Err(ProjectError(format!("invalid registry name `{name}`")));
            }
            let identity = normalize_registry_identity(&trust.endpoint)?;
            if identity != trust.identity {
                return Err(ProjectError(format!(
                    "registry `{name}` identity does not match its normalized endpoint"
                )));
            }
            let mut seen = std::collections::BTreeSet::new();
            for key in &trust.trusted_keys {
                if key.key_id.is_empty() || !seen.insert(&key.key_id) {
                    return Err(ProjectError(format!(
                        "registry `{name}` has an empty or duplicate signing key ID"
                    )));
                }
                let public_key = base64::engine::general_purpose::STANDARD
                    .decode(&key.public_key)
                    .map_err(|_| {
                        ProjectError(format!("registry key `{}` is not valid base64", key.key_id))
                    })?;
                if public_key.len() != 32 {
                    return Err(ProjectError(format!(
                        "registry key `{}` must contain a 32-byte Ed25519 public key",
                        key.key_id
                    )));
                }
                if key
                    .expires_at_unix
                    .is_some_and(|expires| expires <= key.valid_from_unix)
                    || key
                        .revoked_at_unix
                        .is_some_and(|revoked| revoked < key.valid_from_unix)
                    || key.package_prefixes.is_empty()
                    || key.package_prefixes.iter().any(String::is_empty)
                {
                    return Err(ProjectError(format!(
                        "registry key `{}` has an invalid validity interval or package scope",
                        key.key_id
                    )));
                }
            }
        }
        Ok(())
    }

    /// Resolves an active key only when its registry and package scope match.
    /// Multiple simultaneously active keys are allowed for safe rotation.
    pub fn trusted_key(
        &self,
        registry_identity: &str,
        key_id: &str,
        package: &str,
        now_unix: u64,
    ) -> Result<&TrustedRegistryKey, ProjectError> {
        self.validate()?;
        let trust = self
            .registries
            .values()
            .find(|trust| trust.identity == registry_identity)
            .ok_or_else(|| ProjectError("registry identity is not trusted".into()))?;
        let key = trust
            .trusted_keys
            .iter()
            .find(|key| key.key_id == key_id)
            .ok_or_else(|| {
                ProjectError(format!("registry signing key `{key_id}` is not trusted"))
            })?;
        if now_unix < key.valid_from_unix
            || key
                .expires_at_unix
                .is_some_and(|expires| now_unix >= expires)
            || key
                .revoked_at_unix
                .is_some_and(|revoked| now_unix >= revoked)
        {
            return Err(ProjectError(format!(
                "registry signing key `{key_id}` is not active at the requested time"
            )));
        }
        if !key
            .package_prefixes
            .iter()
            .any(|prefix| zirk_package_core::prefix_covers(prefix, package))
        {
            return Err(ProjectError(format!(
                "registry signing key `{key_id}` is not trusted for package `{package}`"
            )));
        }
        Ok(key)
    }

    pub fn select_active_key(
        &self,
        registry_identity: &str,
        package: &str,
        now_unix: u64,
    ) -> Result<&TrustedRegistryKey, ProjectError> {
        let trust = self
            .registries
            .values()
            .find(|trust| trust.identity == registry_identity)
            .ok_or_else(|| ProjectError("registry identity is not trusted".into()))?;
        trust
            .trusted_keys
            .iter()
            .filter(|key| {
                now_unix >= key.valid_from_unix
                    && key.expires_at_unix.is_none_or(|expires| now_unix < expires)
                    && key.revoked_at_unix.is_none_or(|revoked| now_unix < revoked)
                    && key
                        .package_prefixes
                        .iter()
                        .any(|prefix| zirk_package_core::prefix_covers(prefix, package))
            })
            .max_by_key(|key| key.valid_from_unix)
            .ok_or_else(|| {
                ProjectError(format!(
                    "registry has no active signing key trusted for package `{package}`"
                ))
            })
    }
}

impl SignatureEnvelope {
    pub fn validate(&self) -> Result<(), ProjectError> {
        if self.schema_version != 1 {
            return Err(ProjectError(format!(
                "unsupported `.zpkg` signature envelope version {}",
                self.schema_version
            )));
        }
        if self.package.is_empty()
            || self.version.is_empty()
            || self.signing_key_id.is_empty()
            || normalize_registry_identity(&self.registry_identity)? != self.registry_identity
        {
            return Err(ProjectError(
                "`.zpkg` signature envelope has invalid identity fields".into(),
            ));
        }
        let Some(hex_digest) = self.artifact_digest.strip_prefix("sha256:") else {
            return Err(ProjectError(
                "`.zpkg` signature envelope requires a SHA-256 digest".into(),
            ));
        };
        if hex_digest.len() != 64
            || !hex_digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(ProjectError(
                "`.zpkg` signature envelope has an invalid SHA-256 digest".into(),
            ));
        }
        let signature = base64::engine::general_purpose::STANDARD
            .decode(&self.signature)
            .map_err(|_| ProjectError("`.zpkg` signature is not valid base64".into()))?;
        if signature.len() != 64 {
            return Err(ProjectError(
                "`.zpkg` Ed25519 signature must contain 64 bytes".into(),
            ));
        }
        Ok(())
    }

    /// Canonical, length-delimited message bound to the package and registry.
    pub fn signature_message(&self) -> Result<Vec<u8>, ProjectError> {
        self.validate()?;
        let mut message = SIGNING_DOMAIN.to_vec();
        for field in [
            self.registry_identity.as_str(),
            self.package.as_str(),
            self.version.as_str(),
            self.artifact_digest.as_str(),
            self.signing_key_id.as_str(),
        ] {
            let length = u64::try_from(field.len())
                .map_err(|_| ProjectError("signature envelope field is too large".into()))?;
            message.extend_from_slice(&length.to_le_bytes());
            message.extend_from_slice(field.as_bytes());
        }
        Ok(message)
    }

    pub fn verify_signature(&self, public_key: &[u8]) -> Result<(), ProjectError> {
        self.validate()?;
        if public_key.len() != 32 {
            return Err(ProjectError(
                "trusted Ed25519 public key must contain 32 bytes".into(),
            ));
        }
        let signature = base64::engine::general_purpose::STANDARD
            .decode(&self.signature)
            .map_err(|_| ProjectError("`.zpkg` signature is not valid base64".into()))?;
        UnparsedPublicKey::new(&ED25519, public_key)
            .verify(&self.signature_message()?, &signature)
            .map_err(|_| ProjectError("`.zpkg` signature verification failed".into()))
    }
}

/// Explicit file-based CI credential provider. The argument is a path, never
/// private key material; secret bytes are kept out of errors and debug output.
pub struct FileSigningCredential {
    path: PathBuf,
}

struct SecretBytes(Vec<u8>);

impl fmt::Debug for SecretBytes {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SecretBytes([REDACTED])")
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl FileSigningCredential {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn sign(
        &self,
        registry_identity: &str,
        package: &str,
        version: &str,
        artifact_digest: &str,
        signing_key_id: &str,
    ) -> Result<SignatureEnvelope, ProjectError> {
        let secret = load_signing_key(&self.path)?;
        let key_pair = signing_key_pair(&secret)?;
        let mut envelope = SignatureEnvelope {
            schema_version: 1,
            registry_identity: registry_identity.to_owned(),
            package: package.to_owned(),
            version: version.to_owned(),
            artifact_digest: artifact_digest.to_owned(),
            signing_key_id: signing_key_id.to_owned(),
            signature: base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
        };
        let message = envelope.signature_message()?;
        envelope.signature =
            base64::engine::general_purpose::STANDARD.encode(key_pair.sign(&message).as_ref());
        Ok(envelope)
    }
}

const PEM_START: &[u8] = b"-----BEGIN ";
const PEM_KEY_START: &[u8] = b"-----BEGIN PRIVATE KEY-----";
const PEM_KEY_END: &[u8] = b"-----END PRIVATE KEY-----";

/// Reads an Ed25519 key in PKCS#8, as DER or as one PEM block. A version 1 key,
/// which is what `openssl genpkey` writes, has no public key to compare with:
/// publishing verifies the signature with the trusted public key instead.
fn signing_key_pair(secret: &SecretBytes) -> Result<Ed25519KeyPair, ProjectError> {
    let invalid = || ProjectError("signing credential is not a valid Ed25519 PKCS#8 key".into());
    let text = secret.0.trim_ascii();
    if !text.starts_with(PEM_START) {
        return Ed25519KeyPair::from_pkcs8_maybe_unchecked(&secret.0).map_err(|_| invalid());
    }
    if text.starts_with(b"-----BEGIN ENCRYPTED PRIVATE KEY-----") {
        return Err(ProjectError(
            "signing credential is protected by a passphrase, which `zirk publish` cannot open; use an Ed25519 PKCS#8 key without one".into(),
        ));
    }
    let body = text
        .strip_prefix(PEM_KEY_START)
        .and_then(|rest| rest.strip_suffix(PEM_KEY_END))
        .ok_or_else(invalid)?;
    // Sized once, so that no copy of the key is left behind by a growing buffer.
    let mut encoded = SecretBytes(Vec::with_capacity(body.len()));
    (encoded.0).extend(body.iter().filter(|byte| !byte.is_ascii_whitespace()));
    let mut decoded = SecretBytes(vec![0; body.len()]);
    let length = base64::engine::general_purpose::STANDARD
        .decode_slice(&encoded.0, &mut decoded.0)
        .map_err(|_| invalid())?;
    Ed25519KeyPair::from_pkcs8_maybe_unchecked(&decoded.0[..length]).map_err(|_| invalid())
}

fn load_signing_key(path: &Path) -> Result<SecretBytes, ProjectError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| ProjectError("could not access the configured signing credential".into()))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > 64 * 1024 {
        return Err(ProjectError(
            "signing credential must be a regular file no larger than 64 KiB".into(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(ProjectError(
                "signing credential permissions must restrict access to its owner".into(),
            ));
        }
    }
    let bytes = fs::read(path)
        .map_err(|_| ProjectError("could not read the configured signing credential".into()))?;
    if bytes.is_empty() {
        return Err(ProjectError("signing credential file is empty".into()));
    }
    Ok(SecretBytes(bytes))
}

pub fn normalize_registry_identity(endpoint: &str) -> Result<String, ProjectError> {
    let endpoint_url = if Path::new(endpoint).is_absolute() {
        url::Url::from_file_path(endpoint)
            .map_err(|_| ProjectError("invalid local registry path".into()))?
    } else {
        url::Url::parse(endpoint)
            .map_err(|error| ProjectError(format!("invalid registry endpoint: {error}")))?
    };
    let mut url = endpoint_url;
    if !matches!(url.scheme(), "https" | "http" | "file")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ProjectError(
            "registry endpoint must be an HTTP(S) or file URL without credentials, query, or fragment".into(),
        ));
    }
    url.set_query(None);
    url.set_fragment(None);
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(if path.is_empty() { "/" } else { &path });
    Ok(url.to_string().trim_end_matches('/').to_owned())
}

pub fn validate_lock_binding(
    locked: &LockedPackage,
    registry_identity: &str,
    signing_key_id: &str,
) -> Result<(), ProjectError> {
    if locked.registry_identity.as_deref() != Some(registry_identity)
        || locked.signing_key_id.as_deref() != Some(signing_key_id)
    {
        return Err(ProjectError(format!(
            "registry trust identity for `{}` changed; run `zirk install --update` to review and pin the new registry or signing key",
            locked.name
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;

    fn envelope() -> SignatureEnvelope {
        SignatureEnvelope {
            schema_version: 1,
            registry_identity: "https://packages.example.test/zirk".into(),
            package: "acme.models".into(),
            version: "1.2.3".into(),
            artifact_digest: format!("sha256:{}", "a".repeat(64)),
            signing_key_id: "release-2026".into(),
            signature: base64::engine::general_purpose::STANDARD.encode([7_u8; 64]),
        }
    }

    #[test]
    fn registry_identity_normalizes_url_and_rejects_embedded_credentials() {
        assert_eq!(
            normalize_registry_identity("HTTPS://Packages.Example.Test:443/zirk/").unwrap(),
            "https://packages.example.test/zirk"
        );
        assert!(normalize_registry_identity("https://user:secret@example.test/").is_err());
        assert!(normalize_registry_identity("https://example.test/?token=secret").is_err());
    }

    #[test]
    fn https_registry_v1_release_and_error_golden_responses_are_strict() {
        let release = r#"{"schema_version":1,"signature":{"schema_version":1,"registry_identity":"https://packages.example.test/zirk","package":"acme.models","version":"1.2.3","artifact_digest":"sha256:0000000000000000000000000000000000000000000000000000000000000000","signing_key_id":"release-2026","signature":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=="},"artifact_size":4096,"yanked":false}"#;
        let parsed: RegistryReleaseV1 = serde_json::from_str(release).unwrap();
        parsed.validate().unwrap();
        assert_eq!(serde_json::to_string(&parsed).unwrap(), release);

        let index = RegistryIndexV1 {
            schema_version: 1,
            package: "acme.models".into(),
            releases: vec![RegistryReleaseV1 {
                schema_version: 1,
                signature: envelope(),
                artifact_size: 4096,
                yanked: false,
            }],
        };
        index.validate().unwrap();
        assert_eq!(
            serde_json::to_value(&index).unwrap()["package"],
            serde_json::json!("acme.models")
        );
        let mut unsorted = index.clone();
        unsorted.releases.push(RegistryReleaseV1 {
            schema_version: 1,
            signature: SignatureEnvelope {
                version: "1.2.2".into(),
                ..envelope()
            },
            artifact_size: 4096,
            yanked: false,
        });
        assert!(unsorted.validate().is_err());

        let error =
            r#"{"schema_version":1,"error":{"code":"temporarily_unavailable","retryable":true}}"#;
        let parsed: RegistryErrorV1 = serde_json::from_str(error).unwrap();
        parsed.validate().unwrap();
        assert_eq!(serde_json::to_string(&parsed).unwrap(), error);

        assert!(
            serde_json::from_str::<RegistryErrorV1>(
                r#"{"schema_version":1,"error":{"code":"unknown","retryable":false}}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<RegistryErrorV1>(
            r#"{"schema_version":1,"error":{"code":"not_found","retryable":false,"message":"unexpected"}}"#
        )
        .is_err());
    }

    #[test]
    fn https_registry_publish_and_upload_golden_contracts_validate_limits_and_paths() {
        let request = RegistryPublishRequestV1 {
            schema_version: 1,
            signature: SignatureEnvelope {
                schema_version: 1,
                registry_identity: "https://packages.example.test/zirk".into(),
                package: "acme.models".into(),
                version: "1.2.3".into(),
                artifact_digest: format!("sha256:{}", "0".repeat(64)),
                signing_key_id: "release-2026".into(),
                signature: base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
            },
            artifact_size: 4096,
            idempotency_key: "a".repeat(64),
        };
        request.validate().unwrap();
        let golden = serde_json::json!({
            "schema_version": 1,
            "signature": request.signature,
            "artifact_size": 4096,
            "idempotency_key": "a".repeat(64)
        });
        assert_eq!(serde_json::to_value(&request).unwrap(), golden);

        for invalid in ["", "../other-origin", "contains/slash", &"x".repeat(129)] {
            let response = RegistryUploadV1 {
                schema_version: 1,
                upload_id: invalid.into(),
                already_committed: false,
            };
            assert!(response.validate().is_err(), "upload ID `{invalid}`");
        }
        assert!(
            validate_artifact_size(MAX_REGISTRY_ARTIFACT_BYTES + 1).is_err(),
            "oversized artifacts fail before transport"
        );
    }

    #[test]
    fn signature_envelope_has_stable_v1_serialization_and_identity_binding() {
        let value = envelope();
        let encoded = serde_json::to_string(&value).unwrap();
        assert_eq!(
            encoded,
            format!(
                "{{\"schema_version\":1,\"registry_identity\":\"https://packages.example.test/zirk\",\"package\":\"acme.models\",\"version\":\"1.2.3\",\"artifact_digest\":\"sha256:{}\",\"signing_key_id\":\"release-2026\",\"signature\":\"{}\"}}",
                "a".repeat(64),
                base64::engine::general_purpose::STANDARD.encode([7_u8; 64])
            )
        );
        let message = value.signature_message().unwrap();
        let changes: [fn(&mut SignatureEnvelope); 5] = [
            |changed: &mut SignatureEnvelope| {
                changed.registry_identity = "https://other.example.test".into()
            },
            |changed: &mut SignatureEnvelope| changed.package = "acme.other".into(),
            |changed: &mut SignatureEnvelope| changed.version = "1.2.4".into(),
            |changed: &mut SignatureEnvelope| {
                changed.artifact_digest = format!("sha256:{}", "b".repeat(64))
            },
            |changed: &mut SignatureEnvelope| changed.signing_key_id = "release-next".into(),
        ];
        for change in changes {
            let mut changed = value.clone();
            change(&mut changed);
            assert_ne!(message, changed.signature_message().unwrap());
        }
    }

    #[test]
    fn detached_ed25519_envelope_signs_and_verifies_the_artifact_binding() {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let mut envelope = SignatureEnvelope {
            schema_version: 1,
            registry_identity: "https://packages.example.test/zirk".into(),
            package: "acme.models".into(),
            version: "1.2.3".into(),
            artifact_digest: format!("sha256:{}", "e".repeat(64)),
            signing_key_id: "release-2026".into(),
            signature: base64::engine::general_purpose::STANDARD.encode([0_u8; 64]),
        };
        envelope.signature = base64::engine::general_purpose::STANDARD.encode(
            key_pair
                .sign(&envelope.signature_message().unwrap())
                .as_ref(),
        );
        envelope
            .verify_signature(key_pair.public_key().as_ref())
            .unwrap();
        envelope.artifact_digest = format!("sha256:{}", "f".repeat(64));
        assert!(
            envelope
                .verify_signature(key_pair.public_key().as_ref())
                .is_err()
        );
    }

    #[test]
    fn file_signing_credential_redacts_secret_sentinel_from_failures() {
        let path = std::env::temp_dir().join(format!("zirk-signing-key-{}", std::process::id()));
        let sentinel = b"UNIQUE_SIGNING_SECRET_SENTINEL_9FC4";
        std::fs::write(&path, sentinel).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let error = FileSigningCredential::new(&path)
            .sign(
                "https://packages.example.test/zirk",
                "acme.models",
                "1.2.3",
                &format!("sha256:{}", "a".repeat(64)),
                "release-2026",
            )
            .unwrap_err()
            .to_string();
        assert!(!error.contains(std::str::from_utf8(sentinel).unwrap()));
        let _ = std::fs::remove_file(path);
    }

    /// The first key of RFC 8032, section 7.1, as `openssl genpkey` writes one.
    const OPENSSL_KEY: [u8; 48] = [
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20, 0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec,
        0x2c, 0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c,
        0xae, 0x7f, 0x60,
    ];
    const OPENSSL_PUBLIC: [u8; 32] = [
        0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64, 0x07,
        0x3a, 0x0e, 0xe1, 0x72, 0xf3, 0xda, 0xa6, 0x23, 0x25, 0xaf, 0x02, 0x1a, 0x68, 0xf7, 0x07,
        0x51, 0x1a,
    ];

    fn pem(label: &str, der: &[u8]) -> String {
        let body = base64::engine::general_purpose::STANDARD.encode(der);
        format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
    }

    fn read_key(bytes: &[u8]) -> Result<Ed25519KeyPair, ProjectError> {
        signing_key_pair(&SecretBytes(bytes.to_vec()))
    }

    #[test]
    fn a_signing_key_from_openssl_is_read_as_der_and_as_pem() {
        let text = pem("PRIVATE KEY", &OPENSSL_KEY);
        for bytes in [
            OPENSSL_KEY.to_vec(),
            text.clone().into_bytes(),
            text.replace('\n', "\r\n").into_bytes(),
            text.trim_end().as_bytes().to_vec(),
        ] {
            let key = read_key(&bytes).unwrap();
            assert_eq!(key.public_key().as_ref(), OPENSSL_PUBLIC);
        }
        let with_public = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
        let expected = Ed25519KeyPair::from_pkcs8(with_public.as_ref()).unwrap();
        for bytes in [
            with_public.as_ref().to_vec(),
            pem("PRIVATE KEY", with_public.as_ref()).into_bytes(),
        ] {
            let key = read_key(&bytes).unwrap();
            assert_eq!(key.public_key().as_ref(), expected.public_key().as_ref());
        }
    }

    #[test]
    fn a_malformed_signing_key_is_refused_without_showing_it() {
        let text = pem("PRIVATE KEY", &OPENSSL_KEY);
        let body = base64::engine::general_purpose::STANDARD.encode(OPENSSL_KEY);
        let changed = |at: usize, byte: u8| {
            let mut key = OPENSSL_KEY.to_vec();
            key[at] = byte;
            key
        };
        let mut mismatched = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
            .unwrap()
            .as_ref()
            .to_vec();
        // The last byte is part of the public key that the file also has.
        *mismatched.last_mut().unwrap() ^= 1;
        let mut malformed: Vec<(&str, Vec<u8>)> = vec![
            ("version", changed(4, 7)),
            ("X25519", changed(11, 0x6e)),
            ("outer length", changed(1, 0x2f)),
            ("key length", changed(15, 0x1f)),
            ("bytes after", [&OPENSSL_KEY[..], &[0]].concat()),
            ("only the seed", OPENSSL_KEY[16..].to_vec()),
            ("another public key", mismatched.clone()),
            (
                "another public key in PEM",
                pem("PRIVATE KEY", &mismatched).into_bytes(),
            ),
            ("public key", pem("PUBLIC KEY", &OPENSSL_KEY).into_bytes()),
            ("RSA", pem("RSA PRIVATE KEY", &OPENSSL_KEY).into_bytes()),
            ("two keys", format!("{text}{text}").into_bytes()),
            ("text before", format!("key\n{text}").into_bytes()),
            ("text after", format!("{text}key\n").into_bytes()),
            (
                "no end",
                text.replace("-----END PRIVATE KEY-----", "").into_bytes(),
            ),
            ("only the start", PEM_KEY_START.to_vec()),
            ("empty", pem("PRIVATE KEY", &[]).into_bytes()),
            ("not base64", text.replacen('M', "*", 1).into_bytes()),
            ("cut base64", text.replacen('M', "", 1).into_bytes()),
        ];
        for length in 0..OPENSSL_KEY.len() {
            malformed.push(("cut", OPENSSL_KEY[..length].to_vec()));
            malformed.push((
                "cut in PEM",
                pem("PRIVATE KEY", &OPENSSL_KEY[..length]).into_bytes(),
            ));
        }
        for (name, bytes) in malformed {
            let error = read_key(&bytes).expect_err(name).to_string();
            assert!(error.contains("not a valid Ed25519 PKCS#8 key"), "{name}");
            assert!(!error.contains(&body[24..]), "{name}");
        }
        let locked = pem("ENCRYPTED PRIVATE KEY", &OPENSSL_KEY);
        let error = read_key(locked.as_bytes()).unwrap_err().to_string();
        assert!(error.contains("passphrase"), "{error}");
    }

    #[test]
    fn trust_config_validates_registry_scope_and_key_lifecycle() {
        let config = RegistryTrustConfig {
            schema_version: 1,
            registries: BTreeMap::from([(
                "company".into(),
                RegistryTrust {
                    identity: "https://packages.example.test/zirk".into(),
                    endpoint: "https://packages.example.test/zirk/".into(),
                    trusted_keys: vec![TrustedRegistryKey {
                        key_id: "release-2026".into(),
                        public_key: base64::engine::general_purpose::STANDARD.encode([9_u8; 32]),
                        package_prefixes: vec!["acme.".into()],
                        valid_from_unix: 1_800_000_000,
                        expires_at_unix: Some(1_900_000_000),
                        revoked_at_unix: None,
                    }],
                },
            )]),
        };
        config.validate().unwrap();
        let encoded = serde_json::to_string(&config).unwrap();
        assert_eq!(
            encoded,
            format!(
                "{{\"schema_version\":1,\"registries\":{{\"company\":{{\"identity\":\"https://packages.example.test/zirk\",\"endpoint\":\"https://packages.example.test/zirk/\",\"trusted_keys\":[{{\"key_id\":\"release-2026\",\"public_key\":\"{}\",\"package_prefixes\":[\"acme.\"],\"valid_from_unix\":1800000000,\"expires_at_unix\":1900000000,\"revoked_at_unix\":null}}]}}}}}}",
                base64::engine::general_purpose::STANDARD.encode([9_u8; 32])
            )
        );
        let mut invalid = config;
        invalid.registries.get_mut("company").unwrap().trusted_keys[0].expires_at_unix =
            Some(1_700_000_000);
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn overlapping_registry_keys_support_rotation_and_enforce_lifecycle_and_scope() {
        let key =
            |key_id: &str, valid_from_unix, expires_at_unix, revoked_at_unix| TrustedRegistryKey {
                key_id: key_id.into(),
                public_key: base64::engine::general_purpose::STANDARD.encode([3_u8; 32]),
                package_prefixes: vec!["acme.".into()],
                valid_from_unix,
                expires_at_unix,
                revoked_at_unix,
            };
        let config = RegistryTrustConfig {
            schema_version: 1,
            registries: BTreeMap::from([(
                "company".into(),
                RegistryTrust {
                    identity: "https://packages.example.test/zirk".into(),
                    endpoint: "https://packages.example.test/zirk".into(),
                    trusted_keys: vec![
                        key("old", 100, Some(300), Some(250)),
                        key("new", 200, None, None),
                    ],
                },
            )]),
        };
        assert!(
            config
                .trusted_key("https://packages.example.test/zirk", "old", "acme.one", 225)
                .is_ok()
        );
        assert!(
            config
                .trusted_key("https://packages.example.test/zirk", "new", "acme.one", 225)
                .is_ok()
        );
        assert!(
            config
                .trusted_key("https://packages.example.test/zirk", "old", "acme.one", 250)
                .is_err()
        );
        assert!(
            config
                .trusted_key(
                    "https://packages.example.test/zirk",
                    "new",
                    "other.one",
                    225
                )
                .is_err()
        );
    }

    #[test]
    fn trust_identity_or_signing_key_changes_require_an_explicit_lock_update() {
        let locked = LockedPackage {
            name: "acme.models".into(),
            version: "1.2.3".into(),
            source: "registry".into(),
            locator: "registry:company".into(),
            revision: None,
            registry_identity: Some("https://packages.example.test/zirk".into()),
            signing_key_id: Some("release-2026".into()),
            hash: format!("sha256:{}", "a".repeat(64)),
            package_root: "src/package.zrk".into(),
        };
        validate_lock_binding(
            &locked,
            "https://packages.example.test/zirk",
            "release-2026",
        )
        .unwrap();
        assert!(
            validate_lock_binding(&locked, "https://mirror.example.test", "release-2026")
                .unwrap_err()
                .to_string()
                .contains("zirk install --update")
        );
        assert!(
            validate_lock_binding(
                &locked,
                "https://packages.example.test/zirk",
                "release-2027"
            )
            .is_err()
        );
    }
}
