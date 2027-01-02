//! Pure, bounded package decoding and signature verification shared by native
//! and browser consumers. This crate performs no filesystem, network, clock,
//! process, or persistent-cache access.

pub mod api;
mod api_text;
pub mod decorators;

use std::collections::{BTreeMap, HashMap};

use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 4] = b"ZPKG";
const FORMAT_VERSION: u16 = 1;
/// The version of `portable.ir.json`. It rises when an earlier compiler could
/// not read the instructions, or would read them with another meaning.
pub const PORTABLE_IR_SCHEMA_VERSION: u16 = 4;
/// What someone who uses a package of another format has to do.
pub const ANOTHER_VERSION: &str = "this package was made with another version of Zirk, and this one cannot read it; build the package again with this version of Zirk";
const HEADER_BYTES: usize = 4 + 2 + 2 + 8 + 32;
const ROOT_DOMAIN: &[u8] = b"zirk-zpkg-integrity-v1\0";
const SIGNING_DOMAIN: &[u8] = b"ZIRK-ZPKG-SIGNATURE\0v1\0";

pub const MAX_INDEX_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 100_000;
pub const MAX_ENTRY_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: usize = 512 * 1024 * 1024;
pub const MAX_PATH_BYTES: usize = 1024;
pub const MAX_ARTIFACT_BYTES: usize = MAX_TOTAL_BYTES + MAX_INDEX_BYTES + HEADER_BYTES;
pub const MAX_BROWSER_PACKAGES: usize = 32;
pub const MAX_BROWSER_PACKAGE_GRAPH_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_BROWSER_PACKAGE_ARTIFACT_BYTES: usize = 32 * 1024 * 1024;

pub fn artifact_digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

pub fn ed25519_public_key(private_key: &[u8]) -> Result<[u8; 32], String> {
    let secret: [u8; 32] = private_key
        .try_into()
        .map_err(|_| "Ed25519 private key must contain 32 bytes")?;
    Ok(ed25519_dalek::SigningKey::from_bytes(&secret)
        .verifying_key()
        .to_bytes())
}

/// Explicit trust input for a hermetic browser request. The caller supplies
/// policy evaluation time; this crate never reads a clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedPackageKey {
    pub key_id: String,
    pub public_key: Vec<u8>,
    pub package_prefixes: Vec<String>,
    pub valid_from_unix: u64,
    pub expires_at_unix: Option<u64>,
    pub revoked_at_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageTrustRoot {
    pub registry_identity: String,
    pub verified_at_unix: u64,
    pub keys: Vec<TrustedPackageKey>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageLock {
    pub registry_identity: String,
    pub version: String,
    pub artifact_digest: String,
    pub signing_key_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedPackageInput<'a> {
    pub package: &'a str,
    pub version: &'a str,
    pub artifact: &'a [u8],
    pub signature: &'a SignatureEnvelope,
    pub lock: &'a PackageLock,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedPackage {
    pub artifact: VerifiedArtifact,
    pub api: serde_json::Value,
    pub portable_ir: serde_json::Value,
    pub provenance: serde_json::Value,
    pub api_fingerprint: String,
}

/// Whether a signing key limited to `prefix` may sign `package`. A prefix ends at
/// a name segment: `acme` covers `acme` and `acme.web`, but not `acmecorp`.
pub fn prefix_covers(prefix: &str, package: &str) -> bool {
    !prefix.is_empty()
        && package
            .strip_prefix(prefix)
            .is_some_and(|rest| prefix.ends_with('.') || rest.is_empty() || rest.starts_with('.'))
}

/// Verify trust, signature, lock, artifact integrity and portable metadata in
/// one pure operation before a caller can consume declarations or IR.
pub fn verify_signed_package(
    input: SignedPackageInput<'_>,
    trust: &PackageTrustRoot,
) -> Result<VerifiedPackage, String> {
    let registry = input.signature.registry_identity.as_str();
    if registry != trust.registry_identity
        || input.lock.registry_identity != registry
        || input.lock.version != input.version
        || input.signature.package != input.package
        || input.signature.version != input.version
        || input.lock.signing_key_id != input.signature.signing_key_id
    {
        return Err("package identity, version, registry, or lock binding mismatch".into());
    }
    if input.artifact.len() > MAX_BROWSER_PACKAGE_ARTIFACT_BYTES {
        return Err("package artifact exceeds the browser artifact limit".into());
    }
    let digest = format!("sha256:{:x}", Sha256::digest(input.artifact));
    if digest != input.signature.artifact_digest || digest != input.lock.artifact_digest {
        return Err("package artifact digest does not match its signature and lock".into());
    }
    let mut matching = trust.keys.iter().filter(|key| {
        key.key_id == input.signature.signing_key_id
            && key
                .package_prefixes
                .iter()
                .any(|prefix| prefix_covers(prefix, input.package))
            && key.valid_from_unix <= trust.verified_at_unix
            && key
                .expires_at_unix
                .is_none_or(|expiry| trust.verified_at_unix < expiry)
            && key
                .revoked_at_unix
                .is_none_or(|revoked| trust.verified_at_unix < revoked)
    });
    let key = matching
        .next()
        .ok_or("package signing key is not trusted for this identity")?;
    if matching.next().is_some() {
        return Err("package signing key is ambiguous in the trust input".into());
    }
    input.signature.verify(&key.public_key)?;
    let artifact = decode(input.artifact)?;
    if artifact.index.package != input.package || artifact.index.version != input.version {
        return Err("verified package identity differs from its lock binding".into());
    }
    let api_bytes = artifact
        .entries
        .get("public.api.json")
        .ok_or("`.zpkg` is missing public API")?;
    let ir_bytes = artifact
        .entries
        .get("portable.ir.json")
        .ok_or("`.zpkg` is missing portable IR")?;
    let provenance_bytes = artifact
        .entries
        .get("provenance.json")
        .ok_or("`.zpkg` is missing provenance")?;
    let api: serde_json::Value =
        serde_json::from_slice(api_bytes).map_err(|_| "invalid `.zpkg` public API")?;
    let ir: serde_json::Value =
        serde_json::from_slice(ir_bytes).map_err(|_| "invalid `.zpkg` portable IR")?;
    let provenance: serde_json::Value =
        serde_json::from_slice(provenance_bytes).map_err(|_| "invalid `.zpkg` provenance")?;
    let fingerprint = api
        .get("fingerprint")
        .and_then(serde_json::Value::as_str)
        .ok_or("`.zpkg` API fingerprint is missing")?;
    if api
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        != Some(1)
        || api.get("package").and_then(serde_json::Value::as_str) != Some(input.package)
        || api.get("version").and_then(serde_json::Value::as_str) != Some(input.version)
        || !is_sha256(fingerprint)
    {
        return Err("`.zpkg` public API identity or schema is unsupported".into());
    }
    if ir.get("schema_version").and_then(serde_json::Value::as_u64)
        != Some(u64::from(PORTABLE_IR_SCHEMA_VERSION))
    {
        return Err(ANOTHER_VERSION.into());
    }
    if ir.get("package").and_then(serde_json::Value::as_str) != Some(input.package)
        || ir.get("version").and_then(serde_json::Value::as_str) != Some(input.version)
    {
        return Err("`.zpkg` portable IR identity is not the one of the artifact".into());
    }
    if provenance
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        != Some(1)
    {
        return Err("unsupported `.zpkg` provenance schema".into());
    }
    validate_provenance_links(&api, &provenance)?;
    let reexports = api
        .get("module_reexports")
        .ok_or("`.zpkg` API module reexports are missing")?;
    let declarations = api
        .get("declarations")
        .and_then(serde_json::Value::as_array)
        .ok_or("invalid `.zpkg` API declarations")?;
    if typed_api_fingerprint(reexports, declarations)? != fingerprint {
        return Err("`.zpkg` public API fingerprint does not match its typed declarations".into());
    }
    let module: zirk_ir::Module = serde_json::from_value(
        ir.get("module")
            .cloned()
            .ok_or("`.zpkg` portable IR module is missing")?,
    )
    .map_err(|_| "invalid `.zpkg` portable IR module")?;
    zirk_ir::verify(&module).map_err(|_| "`.zpkg` portable IR failed verification")?;
    let api_fingerprint = fingerprint.to_string();
    Ok(VerifiedPackage {
        artifact,
        api,
        portable_ir: ir,
        provenance,
        api_fingerprint,
    })
}

fn typed_api_fingerprint(
    module_reexports: &serde_json::Value,
    declarations: &[serde_json::Value],
) -> Result<String, String> {
    let mut hasher = Sha256::new();
    hasher.update(b"zirk-typed-public-api-v1\0");
    let reexports =
        serde_json::to_vec(module_reexports).map_err(|_| "could not encode typed public API")?;
    hasher.update((reexports.len() as u64).to_be_bytes());
    hasher.update(reexports);
    for declaration in declarations {
        let mut value = declaration.clone();
        if let serde_json::Value::Object(fields) = &mut value {
            fields.remove("documentation");
            fields.remove("source");
            fields.remove("generated_by");
        }
        let bytes = serde_json::to_vec(&value).map_err(|_| "could not encode typed public API")?;
        hasher.update((bytes.len() as u64).to_be_bytes());
        hasher.update(bytes);
    }
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

/// Walk each origin once, looking up its parent and expansion round. Callers
/// without round metadata use zero for every origin.
pub fn validate_provenance_chains<'a>(
    ids: impl IntoIterator<Item = &'a str>,
    mut lookup: impl FnMut(&'a str) -> Option<(Option<&'a str>, u32)>,
) -> Result<(), String> {
    let mut seen = HashMap::new();
    for (walk, start) in ids.into_iter().enumerate() {
        let mut cursor = Some(start);
        let mut child_round = u32::MAX;
        while let Some(id) = cursor {
            // A previous walk reached a root. Only the edge into that
            // validated chain still needs its round checked.
            let (parent, round) = if let Some(&(previous, round)) = seen.get(id) {
                if previous == walk {
                    return Err("`.zpkg` provenance contains a parent cycle".into());
                }
                (None, round)
            } else {
                let (parent, round) =
                    lookup(id).ok_or("`.zpkg` provenance refers to a missing parent")?;
                seen.insert(id, (walk, round));
                (parent, round)
            };
            if round > child_round {
                return Err("`.zpkg` provenance parent round follows its child".into());
            }
            child_round = round;
            cursor = parent;
        }
    }
    Ok(())
}

fn validate_provenance_links(
    api: &serde_json::Value,
    provenance: &serde_json::Value,
) -> Result<(), String> {
    let origins = provenance
        .get("origins")
        .and_then(serde_json::Value::as_array)
        .ok_or("invalid `.zpkg` provenance origins")?;
    let mut by_id = HashMap::with_capacity(origins.len());
    let mut ids = Vec::with_capacity(origins.len());
    for origin in origins {
        let id = origin
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or("invalid `.zpkg` provenance id")?;
        if !is_sha256(id) || by_id.insert(id, origin).is_some() {
            return Err("invalid or duplicate `.zpkg` provenance id".into());
        }
        ids.push(id);
    }
    validate_provenance_chains(ids, |id| {
        let origin = by_id.get(id)?;
        Some((origin.get("parent").and_then(serde_json::Value::as_str), 0))
    })?;
    for declaration in api
        .get("declarations")
        .and_then(serde_json::Value::as_array)
        .ok_or("invalid `.zpkg` API declarations")?
    {
        for item in std::iter::once(declaration).chain(
            declaration
                .get("members")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten(),
        ) {
            for id in item
                .get("generated_by")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
            {
                if !by_id.contains_key(id) {
                    return Err("`.zpkg` API references missing decorator provenance".into());
                }
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactIndex {
    pub schema_version: u16,
    pub package: String,
    pub version: String,
    pub entries: Vec<ArtifactEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactEntry {
    pub path: String,
    pub kind: String,
    pub length: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedArtifact {
    pub index: ArtifactIndex,
    pub entries: BTreeMap<String, Vec<u8>>,
    pub integrity: String,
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
    pub signature: String,
}

impl SignatureEnvelope {
    /// Sign a release envelope from raw Ed25519 secret-key bytes. Callers must
    /// keep the key outside package artifacts and untrusted browser inputs.
    pub fn sign(&mut self, private_key: &[u8]) -> Result<(), String> {
        use base64::Engine as _;
        use ed25519_dalek::Signer as _;

        let secret: [u8; 32] = private_key
            .try_into()
            .map_err(|_| "Ed25519 private key must contain 32 bytes")?;
        let key = ed25519_dalek::SigningKey::from_bytes(&secret);
        let signature = key.sign(&self.signature_message()?);
        self.signature = base64::engine::general_purpose::STANDARD.encode(signature.to_bytes());
        Ok(())
    }

    pub fn verify(&self, public_key: &[u8]) -> Result<(), String> {
        use base64::Engine as _;

        if self.schema_version != 1
            || self.registry_identity.is_empty()
            || self.package.is_empty()
            || self.version.is_empty()
            || self.signing_key_id.is_empty()
            || !is_sha256(&self.artifact_digest)
        {
            return Err("invalid `.zpkg` signature envelope".into());
        }
        if public_key.len() != 32 {
            return Err("trusted Ed25519 public key must contain 32 bytes".into());
        }
        let public_key: [u8; 32] = public_key
            .try_into()
            .map_err(|_| "trusted Ed25519 public key must contain 32 bytes")?;
        let key = VerifyingKey::from_bytes(&public_key)
            .map_err(|_| "trusted Ed25519 public key is malformed")?;
        let signature = base64::engine::general_purpose::STANDARD
            .decode(&self.signature)
            .map_err(|_| "`.zpkg` signature is not valid base64")?;
        let signature = Signature::from_slice(&signature)
            .map_err(|_| "`.zpkg` Ed25519 signature must contain 64 bytes")?;
        key.verify_strict(&self.signature_message()?, &signature)
            .map_err(|_| "`.zpkg` signature verification failed".into())
    }

    pub fn signature_message(&self) -> Result<Vec<u8>, String> {
        let mut message = SIGNING_DOMAIN.to_vec();
        for field in [
            self.registry_identity.as_str(),
            self.package.as_str(),
            self.version.as_str(),
            self.artifact_digest.as_str(),
            self.signing_key_id.as_str(),
        ] {
            let length =
                u64::try_from(field.len()).map_err(|_| "signature envelope field is too large")?;
            message.extend_from_slice(&length.to_le_bytes());
            message.extend_from_slice(field.as_bytes());
        }
        Ok(message)
    }
}

/// Decode the canonical bounded v1 container. Every indexed entry and the
/// aggregate integrity root are checked before any payload is returned.
pub fn decode(bytes: &[u8]) -> Result<VerifiedArtifact, String> {
    if bytes.len() < HEADER_BYTES {
        return Err("`.zpkg` header is truncated".into());
    }
    if bytes.len() > MAX_ARTIFACT_BYTES {
        return Err("`.zpkg` exceeds the total size limit".into());
    }
    if &bytes[..4] != MAGIC {
        return Err("invalid `.zpkg` magic".into());
    }
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version != FORMAT_VERSION {
        return Err(format!(
            "unsupported `.zpkg` format version {version}; this compiler supports {FORMAT_VERSION}"
        ));
    }
    if bytes[6..8] != [0, 0] {
        return Err("`.zpkg` has unsupported header flags".into());
    }
    let index_length = usize::try_from(u64::from_le_bytes(
        bytes[8..16]
            .try_into()
            .map_err(|_| "`.zpkg` header is truncated")?,
    ))
    .map_err(|_| "`.zpkg` index length is invalid")?;
    if index_length == 0 || index_length > MAX_INDEX_BYTES {
        return Err("`.zpkg` index exceeds the size limit".into());
    }
    let index_end = HEADER_BYTES
        .checked_add(index_length)
        .filter(|end| *end <= bytes.len())
        .ok_or("`.zpkg` index is truncated")?;
    let expected_root: [u8; 32] = bytes[16..48]
        .try_into()
        .map_err(|_| "`.zpkg` header is truncated")?;
    let index_bytes = &bytes[HEADER_BYTES..index_end];
    let index: ArtifactIndex = serde_json::from_slice(index_bytes)
        .map_err(|error| format!("invalid `.zpkg` index: {error}"))?;
    if serde_json::to_vec(&index).ok().as_deref() != Some(index_bytes) {
        return Err("`.zpkg` index is not canonically encoded".into());
    }
    validate_index(&index)?;

    let mut offset = index_end;
    let mut total = 0usize;
    let mut entries = BTreeMap::new();
    for entry in &index.entries {
        let length =
            usize::try_from(entry.length).map_err(|_| "`.zpkg` entry length is invalid")?;
        if length > MAX_ENTRY_BYTES {
            return Err(format!(
                "`.zpkg` entry `{}` exceeds the {MAX_ENTRY_BYTES}-byte limit",
                entry.path
            ));
        }
        total = total
            .checked_add(length)
            .filter(|total| *total <= MAX_TOTAL_BYTES)
            .ok_or("`.zpkg` exceeds the total content limit")?;
        let end = offset
            .checked_add(length)
            .filter(|end| *end <= bytes.len())
            .ok_or_else(|| format!("`.zpkg` entry `{}` is truncated", entry.path))?;
        let content = bytes[offset..end].to_vec();
        if format!("sha256:{:x}", Sha256::digest(&content)) != entry.sha256 {
            return Err(format!(
                "`.zpkg` entry `{}` failed its SHA-256 integrity check",
                entry.path
            ));
        }
        entries.insert(entry.path.clone(), content);
        offset = end;
    }
    if offset != bytes.len() {
        return Err("`.zpkg` has trailing bytes".into());
    }
    let indexed_entries = index
        .entries
        .iter()
        .map(|entry| {
            (
                entry.path.clone(),
                (entry.kind.clone(), entries[&entry.path].clone()),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let actual_root = integrity_root(index_bytes, &indexed_entries);
    if actual_root != expected_root {
        return Err("`.zpkg` integrity root does not match".into());
    }
    validate_required_entries(&index)?;
    Ok(VerifiedArtifact {
        index,
        entries,
        integrity: format!("sha256:{}", hex(&actual_root)),
    })
}

fn validate_index(index: &ArtifactIndex) -> Result<(), String> {
    if index.schema_version != FORMAT_VERSION {
        return Err(format!(
            "unsupported `.zpkg` index schema {}; this compiler supports {FORMAT_VERSION}",
            index.schema_version
        ));
    }
    if index.package.is_empty() || index.version.is_empty() {
        return Err("`.zpkg` package identity is incomplete".into());
    }
    if index.entries.is_empty() || index.entries.len() > MAX_ENTRIES {
        return Err("`.zpkg` has an invalid entry count".into());
    }
    let mut previous: Option<&str> = None;
    for entry in &index.entries {
        validate_entry_path(&entry.path)?;
        if !matches!(
            entry.kind.as_str(),
            "manifest"
                | "public-api"
                | "portable-ir"
                | "source-map"
                | "provenance"
                | "framework-metadata"
                | decorators::DECORATORS_KIND
                | "documentation"
                | "license"
        ) {
            return Err(format!(
                "`.zpkg` contains unsupported required entry kind `{}`",
                entry.kind
            ));
        }
        if previous.is_some_and(|previous| previous >= entry.path.as_str()) {
            return Err("`.zpkg` entries are not uniquely sorted by path".into());
        }
        if !is_sha256(&entry.sha256) {
            return Err(format!(
                "`.zpkg` entry `{}` has an invalid digest",
                entry.path
            ));
        }
        previous = Some(&entry.path);
    }
    Ok(())
}

fn validate_required_entries(index: &ArtifactIndex) -> Result<(), String> {
    for (path, kind) in [
        ("manifest.zkinit", "manifest"),
        ("public.api.json", "public-api"),
        ("portable.ir.json", "portable-ir"),
        ("source-map.json", "source-map"),
        ("provenance.json", "provenance"),
    ] {
        let entry = index
            .entries
            .iter()
            .find(|entry| entry.path == path)
            .ok_or_else(|| format!("`.zpkg` is missing required entry `{path}`"))?;
        if entry.kind != kind {
            return Err(format!("`.zpkg` entry `{path}` must have kind `{kind}`"));
        }
    }
    for (path, kind) in [
        ("framework-metadata.json", "framework-metadata"),
        (decorators::DECORATORS_ENTRY, decorators::DECORATORS_KIND),
    ] {
        let entry = index.entries.iter().find(|entry| entry.path == path);
        if entry.is_some_and(|entry| entry.kind != kind) {
            return Err(format!("`.zpkg` entry `{path}` must have kind `{kind}`"));
        }
    }
    Ok(())
}

pub fn validate_entry_path(path: &str) -> Result<(), String> {
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || path.starts_with('/')
        || path.contains(['\\', '\0', ':'])
        || path
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return Err(format!("`.zpkg` contains an invalid entry path `{path}`"));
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

pub fn is_sha256(value: &str) -> bool {
    let Some(digest) = value.strip_prefix("sha256:") else {
        return false;
    };
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut value = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        value.push(DIGITS[(byte >> 4) as usize] as char);
        value.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    value
}

#[cfg(test)]
mod tests {
    use super::{
        prefix_covers, typed_api_fingerprint, validate_provenance_chains, validate_provenance_links,
    };
    use serde_json::json;

    #[test]
    fn a_key_prefix_ends_at_a_name_segment() {
        for prefix in ["acme", "acme."] {
            assert!(prefix_covers(prefix, "acme.web"));
            assert!(!prefix_covers(prefix, "acmecorp.web"));
            assert!(!prefix_covers(prefix, "acme-tools"));
        }
        assert!(prefix_covers("acme", "acme"));
        assert!(!prefix_covers("acme.", "acme"));
        assert!(!prefix_covers("", "acme"));
    }

    #[test]
    fn provenance_looks_up_each_origin_only_once_in_a_long_chain() {
        let ids: Vec<_> = (0..4096).map(|i| i.to_string()).collect();
        let mut lookups = 0;
        validate_provenance_chains(ids.iter().map(String::as_str), |id| {
            lookups += 1;
            let index = id.parse::<usize>().unwrap();
            Some((index.checked_sub(1).map(|i| ids[i].as_str()), 0))
        })
        .unwrap();
        assert_eq!(lookups, ids.len());
    }

    #[test]
    fn provenance_rejects_duplicate_ids() {
        let id = format!("sha256:{}", "a".repeat(64));
        let provenance = json!({ "origins": [{ "id": id }, { "id": id }] });
        assert_eq!(
            validate_provenance_links(&json!({ "declarations": [] }), &provenance).unwrap_err(),
            "invalid or duplicate `.zpkg` provenance id"
        );
    }

    #[test]
    fn provenance_rejects_parent_cycles_and_missing_api_links() {
        let id_a = format!("sha256:{}", "a".repeat(64));
        let id_b = format!("sha256:{}", "b".repeat(64));
        let api = json!({
            "declarations": [{ "generated_by": [id_a.clone()], "members": [] }]
        });
        let cycle = json!({ "origins": [
            { "id": id_a.clone(), "parent": id_b.clone() },
            { "id": id_b, "parent": id_a }
        ]});
        assert_eq!(
            validate_provenance_links(&api, &cycle).unwrap_err(),
            "`.zpkg` provenance contains a parent cycle"
        );
        assert_eq!(
            validate_provenance_links(&api, &json!({ "origins": [] })).unwrap_err(),
            "`.zpkg` API references missing decorator provenance"
        );
    }

    #[test]
    fn provenance_rejects_missing_parent_links() {
        let api = json!({ "declarations": [] });
        let provenance = json!({ "origins": [{
            "id": format!("sha256:{}", "a".repeat(64)),
            "parent": format!("sha256:{}", "b".repeat(64))
        }] });
        assert_eq!(
            validate_provenance_links(&api, &provenance).unwrap_err(),
            "`.zpkg` provenance refers to a missing parent"
        );
    }

    #[test]
    fn typed_api_fingerprint_excludes_only_non_semantic_origin_fields() {
        let reexports = json!([]);
        let declaration = json!({
            "kind": "function", "name": "f", "documentation": "first",
            "source": { "file": "p/main.zrk", "start": 1 },
            "generated_by": ["sha256:one"]
        });
        let expected =
            typed_api_fingerprint(&reexports, std::slice::from_ref(&declaration)).unwrap();
        let mut changed_origin = declaration.clone();
        changed_origin["documentation"] = json!("second");
        changed_origin["source"]["start"] = json!(99);
        changed_origin["generated_by"] = json!([]);
        assert_eq!(
            expected,
            typed_api_fingerprint(&reexports, &[changed_origin]).unwrap()
        );
        let mut changed_signature = declaration;
        changed_signature["name"] = json!("g");
        assert_ne!(
            expected,
            typed_api_fingerprint(&reexports, &[changed_signature]).unwrap()
        );
    }
}
