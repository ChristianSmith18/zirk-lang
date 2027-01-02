//! Consent records shared by the trusted launcher and native runtime.
//!
//! A manifest only requests authority. The launcher signs an exact, project-
//! bound scope after the user approves it; the runtime verifies that record
//! before constructing any effective environment or network grant.

use std::collections::{BTreeMap, BTreeSet};

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

/// Version 5 keys every scope by requester. Version 4 records name no
/// requester, so they grant nothing and the next protected operation asks again.
const GRANT_SCHEMA_VERSION: u32 = 5;
const UNKEYED_GRANT_SCHEMA_VERSION: u32 = 4;
/// Requester identity of the application's own code.
pub const APPLICATION_REQUESTER: &str = "local";
const HISTORY_SCHEMA_VERSION: u32 = 1;
const MAX_GRANT_BYTES: usize = 64 * 1024;
/// A record of native declarations is as large as the bindings it lists and
/// never travels in the environment, unlike an approval.
const MAX_DECLARATIONS_BYTES: usize = 8 * 1024 * 1024;
const MAX_HISTORY_EVENT_BYTES: usize = 16 * 1024;

type HmacSha256 = Hmac<Sha256>;

/// Native function names by the requester that declares them.
pub type NativeDeclarations = BTreeMap<String, BTreeSet<String>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct PermissionScopes {
    /// Resource approvals of each requester: [`APPLICATION_REQUESTER`] or a
    /// package name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requesters: BTreeMap<String, ResourceScopes>,
    /// Operation-specific filesystem approvals added after the exact-path
    /// core contract. Keeping them separate ensures exact file grants cannot
    /// silently become directory, watcher, link, or lock authority.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub filesystem_operations: BTreeSet<FilesystemOperationScope>,
    /// The native functions each requester declared, kept in a record of their
    /// own beside the approval. They grant nothing: they are what a later
    /// inspection compares against.
    #[serde(default)]
    pub native_declarations: NativeDeclarations,
}

impl PermissionScopes {
    /// Approvals of exactly `requester`; another requester's never apply.
    pub fn of(&self, requester: &str) -> ResourceScopes {
        self.requesters.get(requester).cloned().unwrap_or_default()
    }

    pub fn of_mut(&mut self, requester: &str) -> &mut ResourceScopes {
        self.requesters.entry(requester.to_owned()).or_default()
    }
}

/// Exact resources approved for one requester.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ResourceScopes {
    #[serde(default)]
    pub filesystem_read: BTreeSet<String>,
    #[serde(default)]
    pub filesystem_write: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub filesystem_metadata: BTreeSet<String>,
    pub environment_read: BTreeSet<String>,
    pub environment_secrets: BTreeSet<String>,
    pub environment_list_names: bool,
    pub network_connect: BTreeSet<String>,
    pub network_listen: BTreeSet<String>,
    #[serde(default)]
    pub network_udp_destinations: BTreeSet<String>,
    #[serde(default)]
    pub network_udp_listen: BTreeSet<String>,
    #[serde(default)]
    pub network_udp_broadcast_destinations: BTreeSet<String>,
    #[serde(default)]
    pub network_udp_multicast_groups: BTreeSet<String>,
    #[serde(default)]
    pub network_local_connect: BTreeSet<String>,
    #[serde(default)]
    pub network_local_listen: BTreeSet<String>,
    #[serde(default)]
    pub network_inspect_interfaces: bool,
    #[serde(default)]
    pub process_execute: BTreeSet<String>,
    #[serde(default)]
    pub process_shell: BTreeSet<String>,
    #[serde(default)]
    pub native_call: bool,
    /// The C libraries of `native`, by name. `native_call` covers none.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub native_libraries: BTreeSet<String>,
}

/// Extent recorded for an operation-specific filesystem approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesystemScopeExtent {
    /// A single file or other filesystem object.
    Exact,
    /// An operation on the directory object itself, such as listing entries.
    Directory,
    /// The named directory and its descendants for one approved operation.
    Descendants,
}

/// How a manifest writes an origin whose name may lead to a private network,
/// before the origin. No origin has a space, so no connection asks for it.
pub const PRIVATE_PREFIX: &str = "private ";

/// The origin of a resource that a manifest names for a private network too,
/// such as `tcp://db:5432` for `private tcp://db:5432`.
pub fn private_origin(resource: &str) -> Option<&str> {
    resource.strip_prefix(PRIVATE_PREFIX)
}

/// The operation of the scope of a folder that a manifest names with everything
/// in it. No program can ask for an operation with this name.
pub const FOLDER_OPERATION: &str = "*";
/// How a manifest writes everything in a folder, after its path.
pub const FOLDER_SUFFIX: &str = "/**";

/// The folder of a resource that a manifest names with everything in it, such as
/// `covers` for `covers/**`. Only for what a manifest names: the resource of an
/// operation is always one path, whatever its characters are.
pub fn named_folder<'a>(capability: &str, resource: &'a str) -> Option<&'a str> {
    if !capability.starts_with("filesystem.") {
        return None;
    }
    resource.strip_suffix(FOLDER_SUFFIX)
}

/// The folder that `absolute` is: without links in the part that exists, and
/// followed by what does not exist yet. `None` for the root of a disk.
pub fn real_folder(absolute: &std::path::Path) -> Option<std::path::PathBuf> {
    let (real, rest) = absolute.ancestors().find_map(|directory| {
        let real = directory.canonicalize().ok()?;
        Some((real, absolute.strip_prefix(directory).ok()?))
    })?;
    let folder: std::path::PathBuf = real.components().chain(rest.components()).collect();
    folder.parent().is_some().then_some(folder)
}

/// Authority for a specific filesystem operation, independent of ordinary
/// exact-path read/write grants.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FilesystemOperationScope {
    pub capability: String,
    pub operation: String,
    pub requester: String,
    pub resource: String,
    pub extent: FilesystemScopeExtent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedPermissionGrant {
    schema_version: u32,
    project_id: String,
    manifest_digest: String,
    scopes: PermissionScopes,
    mac: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPermissionGrant {
    project_id: String,
    manifest_digest: String,
    scopes: PermissionScopes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionHistoryAction {
    Approved,
    Revoked,
}

/// One user-owned, authenticated permission decision for the project history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedPermissionHistoryEvent {
    schema_version: u32,
    project_id: String,
    manifest_digest: String,
    timestamp_unix_ms: u128,
    action: PermissionHistoryAction,
    capability: String,
    resource: String,
    requester: String,
    actor: String,
    mac: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPermissionHistoryEvent {
    project_id: String,
    manifest_digest: String,
    timestamp_unix_ms: u128,
    action: PermissionHistoryAction,
    capability: String,
    resource: String,
    requester: String,
    actor: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantVerificationError {
    TooLarge,
    Malformed,
    UnsupportedVersion,
    InvalidMac,
    InvalidIdentity,
}

impl SignedPermissionGrant {
    pub fn sign(
        project_id: impl Into<String>,
        manifest_digest: impl Into<String>,
        scopes: PermissionScopes,
        key: &[u8],
    ) -> Result<Self, GrantVerificationError> {
        let project_id = project_id.into();
        let manifest_digest = manifest_digest.into();
        validate_identity(&project_id, &manifest_digest)?;
        let mut grant = Self {
            schema_version: GRANT_SCHEMA_VERSION,
            project_id,
            manifest_digest,
            scopes,
            mac: String::new(),
        };
        grant.mac = hex(&compute_mac(key, &grant.signing_bytes()?)?);
        Ok(grant)
    }

    pub fn verify(self, key: &[u8]) -> Result<VerifiedPermissionGrant, GrantVerificationError> {
        if self.schema_version != GRANT_SCHEMA_VERSION {
            return Err(GrantVerificationError::UnsupportedVersion);
        }
        validate_identity(&self.project_id, &self.manifest_digest)?;
        let provided = decode_hex(&self.mac).ok_or(GrantVerificationError::InvalidMac)?;
        let mut verifier =
            HmacSha256::new_from_slice(key).map_err(|_| GrantVerificationError::InvalidMac)?;
        verifier.update(&self.signing_bytes()?);
        verifier
            .verify_slice(&provided)
            .map_err(|_| GrantVerificationError::InvalidMac)?;
        Ok(VerifiedPermissionGrant {
            project_id: self.project_id,
            manifest_digest: self.manifest_digest,
            scopes: self.scopes,
        })
    }

    pub fn encode(&self) -> Result<String, GrantVerificationError> {
        self.encode_within(MAX_GRANT_BYTES)
    }

    /// Encodes a record that carries only native declarations.
    pub fn encode_declarations(&self) -> Result<String, GrantVerificationError> {
        self.encode_within(MAX_DECLARATIONS_BYTES)
    }

    fn encode_within(&self, limit: usize) -> Result<String, GrantVerificationError> {
        let encoded = serde_json::to_string(self).map_err(|_| GrantVerificationError::Malformed)?;
        if encoded.len() > limit {
            return Err(GrantVerificationError::TooLarge);
        }
        Ok(encoded)
    }

    pub fn decode(encoded: &str) -> Result<Self, GrantVerificationError> {
        Self::decode_within(encoded, MAX_GRANT_BYTES)
    }

    pub fn decode_declarations(encoded: &str) -> Result<Self, GrantVerificationError> {
        Self::decode_within(encoded, MAX_DECLARATIONS_BYTES)
    }

    fn decode_within(encoded: &str, limit: usize) -> Result<Self, GrantVerificationError> {
        if encoded.len() > limit {
            return Err(GrantVerificationError::TooLarge);
        }
        serde_json::from_str(encoded).map_err(|_| {
            #[derive(Deserialize)]
            struct Version {
                schema_version: u32,
            }
            match serde_json::from_str::<Version>(encoded) {
                Ok(Version {
                    schema_version: UNKEYED_GRANT_SCHEMA_VERSION,
                }) => GrantVerificationError::UnsupportedVersion,
                _ => GrantVerificationError::Malformed,
            }
        })
    }

    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    pub fn manifest_digest(&self) -> &str {
        &self.manifest_digest
    }

    pub fn scopes(&self) -> &PermissionScopes {
        &self.scopes
    }

    fn signing_bytes(&self) -> Result<Vec<u8>, GrantVerificationError> {
        serde_json::to_vec(&(
            self.schema_version,
            &self.project_id,
            &self.manifest_digest,
            &self.scopes,
        ))
        .map_err(|_| GrantVerificationError::Malformed)
    }
}

impl VerifiedPermissionGrant {
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    pub fn manifest_digest(&self) -> &str {
        &self.manifest_digest
    }

    pub fn scopes(&self) -> &PermissionScopes {
        &self.scopes
    }
}

impl SignedPermissionHistoryEvent {
    #[allow(clippy::too_many_arguments)]
    pub fn sign(
        project_id: impl Into<String>,
        manifest_digest: impl Into<String>,
        timestamp_unix_ms: u128,
        action: PermissionHistoryAction,
        capability: impl Into<String>,
        resource: impl Into<String>,
        requester: impl Into<String>,
        actor: impl Into<String>,
        key: &[u8],
    ) -> Result<Self, GrantVerificationError> {
        let mut event = Self {
            schema_version: HISTORY_SCHEMA_VERSION,
            project_id: project_id.into(),
            manifest_digest: manifest_digest.into(),
            timestamp_unix_ms,
            action,
            capability: capability.into(),
            resource: resource.into(),
            requester: requester.into(),
            actor: actor.into(),
            mac: String::new(),
        };
        validate_identity(&event.project_id, &event.manifest_digest)?;
        if event.capability.is_empty() || event.resource.is_empty() || event.requester.is_empty() {
            return Err(GrantVerificationError::InvalidIdentity);
        }
        event.mac = hex(&compute_mac(key, &event.signing_bytes()?)?);
        Ok(event)
    }

    pub fn verify(
        self,
        key: &[u8],
    ) -> Result<VerifiedPermissionHistoryEvent, GrantVerificationError> {
        if self.schema_version != HISTORY_SCHEMA_VERSION {
            return Err(GrantVerificationError::UnsupportedVersion);
        }
        validate_identity(&self.project_id, &self.manifest_digest)?;
        let provided = decode_hex(&self.mac).ok_or(GrantVerificationError::InvalidMac)?;
        let mut verifier =
            HmacSha256::new_from_slice(key).map_err(|_| GrantVerificationError::InvalidMac)?;
        verifier.update(&self.signing_bytes()?);
        verifier
            .verify_slice(&provided)
            .map_err(|_| GrantVerificationError::InvalidMac)?;
        Ok(VerifiedPermissionHistoryEvent {
            project_id: self.project_id,
            manifest_digest: self.manifest_digest,
            timestamp_unix_ms: self.timestamp_unix_ms,
            action: self.action,
            capability: self.capability,
            resource: self.resource,
            requester: self.requester,
            actor: self.actor,
        })
    }

    pub fn encode(&self) -> Result<String, GrantVerificationError> {
        let encoded = serde_json::to_string(self).map_err(|_| GrantVerificationError::Malformed)?;
        if encoded.len() > MAX_HISTORY_EVENT_BYTES {
            return Err(GrantVerificationError::TooLarge);
        }
        Ok(encoded)
    }

    pub fn decode(encoded: &str) -> Result<Self, GrantVerificationError> {
        if encoded.len() > MAX_HISTORY_EVENT_BYTES {
            return Err(GrantVerificationError::TooLarge);
        }
        serde_json::from_str(encoded).map_err(|_| GrantVerificationError::Malformed)
    }

    fn signing_bytes(&self) -> Result<Vec<u8>, GrantVerificationError> {
        serde_json::to_vec(&(
            self.schema_version,
            &self.project_id,
            &self.manifest_digest,
            self.timestamp_unix_ms,
            self.action,
            &self.capability,
            &self.resource,
            &self.requester,
            &self.actor,
        ))
        .map_err(|_| GrantVerificationError::Malformed)
    }
}

impl VerifiedPermissionHistoryEvent {
    pub fn project_id(&self) -> &str {
        &self.project_id
    }
    pub fn manifest_digest(&self) -> &str {
        &self.manifest_digest
    }
    pub fn timestamp_unix_ms(&self) -> u128 {
        self.timestamp_unix_ms
    }
    pub fn action(&self) -> PermissionHistoryAction {
        self.action
    }
    pub fn capability(&self) -> &str {
        &self.capability
    }
    pub fn resource(&self) -> &str {
        &self.resource
    }
    pub fn requester(&self) -> &str {
        &self.requester
    }
    pub fn actor(&self) -> &str {
        &self.actor
    }
}

fn compute_mac(key: &[u8], message: &[u8]) -> Result<Vec<u8>, GrantVerificationError> {
    let mut mac =
        HmacSha256::new_from_slice(key).map_err(|_| GrantVerificationError::InvalidMac)?;
    mac.update(message);
    Ok(mac.finalize().into_bytes().to_vec())
}

/// Authenticates `message`, in hexadecimal.
pub(crate) fn sign(key: &[u8], message: &[u8]) -> Option<String> {
    compute_mac(key, message).ok().map(|mac| hex(&mac))
}

/// Whether `mac` is what [`sign`] gives, compared in constant time.
pub(crate) fn signed_by(key: &[u8], message: &[u8], mac: &str) -> bool {
    let Some((mac, mut verifier)) = decode_hex(mac).zip(HmacSha256::new_from_slice(key).ok())
    else {
        return false;
    };
    verifier.update(message);
    verifier.verify_slice(&mac).is_ok()
}

fn validate_identity(
    project_id: &str,
    manifest_digest: &str,
) -> Result<(), GrantVerificationError> {
    if project_id.len() != 64
        || !project_id.bytes().all(|byte| byte.is_ascii_hexdigit())
        || manifest_digest.len() != 64
        || !manifest_digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(GrantVerificationError::InvalidIdentity);
    }
    Ok(())
}

/// A digest of `data` under the approval key, for a value that consent has to
/// tell apart without showing it.
pub fn keyed_digest(key: &[u8], data: &[u8]) -> Option<String> {
    let mut message = b"zirk-consent-value-v1\0".to_vec();
    message.extend_from_slice(data);
    compute_mac(key, &message).ok().map(|mac| hex(&mac))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    if !value.len().is_multiple_of(2) {
        return None;
    }
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| Some((hex_digit(pair[0])? << 4) | hex_digit(pair[1])?))
        .collect()
}

fn hex_digit(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

/// The resource a `native.call` consent names: the package's native code as a
/// whole, since a call cannot be confined to less.
pub const NATIVE_RESOURCE: &str = "native functions";

const LIBRARY_RESOURCE: &str = "C library ";

/// What to tell with each question about C that is part of the program.
pub const LIBRARY_WARNING: &str = "  Warning: C code is not limited by the other permissions. It can read files,\n           use the network and run programs.\n";

/// The resource of a C library of `native`.
pub fn library_resource(library: &str) -> String {
    format!("{LIBRARY_RESOURCE}{library}")
}

/// The C library that `resource` names, if it is one.
pub fn native_library<'a>(capability: &str, resource: &'a str) -> Option<&'a str> {
    let name = (resource.strip_prefix(LIBRARY_RESOURCE)).filter(|_| capability == "native.call")?;
    let valid = name.starts_with(|first: char| first.is_ascii_alphabetic())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    valid.then_some(name)
}

/// What the resource of `capability` has to be, for the capabilities whose
/// resources can be written by hand without reaching the host. `None` when
/// `resource` is written that way.
#[cfg(feature = "native-http")]
pub fn resource_problem(capability: &str, resource: &str) -> Option<&'static str> {
    use crate::network_policy::{
        is_connect_resource, parse_multicast_resource, validate_local_endpoint,
    };
    let socket = |text: &str| {
        text.parse::<std::net::SocketAddr>()
            .ok()
            .filter(|address| address.to_string() == text)
    };
    let (right, form) = match capability {
        "network.connect" => (
            is_connect_resource(resource),
            "an origin such as `https://example.com:443`, or `private tcp://db:5432` for a name in a private network",
        ),
        "network.listen" | "network.udp.listen" => (
            socket(resource).is_some(),
            "an address and a port such as `127.0.0.1:8080`",
        ),
        "network.udp.send" => (
            if let Some(group) = resource.strip_prefix("udp-multicast://") {
                parse_multicast_resource(group).is_some()
            } else {
                resource
                    .strip_prefix("udp://")
                    .and_then(socket)
                    .is_some_and(|address| address.port() != 0)
            },
            "a destination such as `udp://127.0.0.1:9000`",
        ),
        "network.local.connect" | "network.local.listen" => (
            validate_local_endpoint(resource).is_ok(),
            "the endpoint of a local socket",
        ),
        "network.inspect_interfaces" => (resource == "network interfaces", "`network interfaces`"),
        "environment.read" | "secrets.read" => (
            crate::environment::validate_name(resource).is_ok(),
            "the name of a variable such as `PORT`",
        ),
        "environment.list_names" => (
            resource == "all environment names",
            "`all environment names`",
        ),
        "native.call" => (
            resource == NATIVE_RESOURCE || native_library(capability, resource).is_some(),
            "`native functions`, or `C library` and its name",
        ),
        _ => (false, "nothing: it cannot be named before it is used"),
    };
    (!right).then_some(form)
}

/// One resource that a manifest names, so that the program asks for it when it
/// starts. It grants nothing.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeclaredPermission {
    pub requester: String,
    pub capability: String,
    pub resource: String,
    /// The application named it, and its approval is also for this package.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

impl DeclaredPermission {
    /// Whether an approval of one is an approval of the other.
    pub fn is_same(&self, other: &Self) -> bool {
        (&self.requester, &self.capability, &self.resource)
            == (&other.requester, &other.capability, &other.resource)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resources() -> ResourceScopes {
        ResourceScopes {
            environment_read: ["APP_MODE".into()].into(),
            environment_secrets: ["DB_PASSWORD".into()].into(),
            network_connect: ["https://api.example:443".into()].into(),
            network_udp_destinations: ["udp://192.0.2.9:53".into()].into(),
            network_udp_listen: ["127.0.0.1:5353".into()].into(),
            network_udp_broadcast_destinations: ["udp://255.255.255.255:9000".into()].into(),
            network_udp_multicast_groups: ["239.1.2.3".into()].into(),
            network_local_connect: ["unix:///tmp/zirk.sock".into()].into(),
            network_local_listen: ["npipe://./pipe/zirk".into()].into(),
            network_inspect_interfaces: true,
            native_call: true,
            native_libraries: ["prices".into()].into(),
            ..ResourceScopes::default()
        }
    }

    fn scopes() -> PermissionScopes {
        PermissionScopes {
            requesters: [(APPLICATION_REQUESTER.to_owned(), resources())].into(),
            ..PermissionScopes::default()
        }
    }

    #[test]
    fn signed_scope_round_trips_and_is_project_bound() {
        let signed =
            SignedPermissionGrant::sign("a".repeat(64), "b".repeat(64), scopes(), b"test-key")
                .unwrap();
        let encoded = signed.encode().unwrap();
        assert!(
            !encoded.contains("filesystem_metadata"),
            "empty metadata scopes preserve the legacy signed representation"
        );
        assert!(
            !encoded.contains("filesystem_operations"),
            "empty operation scopes preserve the legacy signed representation"
        );
        let verified = SignedPermissionGrant::decode(&encoded)
            .unwrap()
            .verify(b"test-key")
            .unwrap();
        assert_eq!(verified.project_id(), "a".repeat(64));
        assert_eq!(verified.manifest_digest(), "b".repeat(64));
        assert_eq!(verified.scopes(), &scopes());
        assert_eq!(
            SignedPermissionGrant::decode(&encoded)
                .unwrap()
                .verify(b"different-key"),
            Err(GrantVerificationError::InvalidMac)
        );
    }

    #[test]
    fn changing_any_scope_invalidates_the_signature() {
        let signed =
            SignedPermissionGrant::sign("a".repeat(64), "b".repeat(64), scopes(), b"test-key")
                .unwrap();
        let mut value = serde_json::to_value(signed).unwrap();
        value["scopes"]["requesters"]["local"]["environment_list_names"] =
            serde_json::Value::Bool(true);
        let tampered = serde_json::to_string(&value).unwrap();
        assert_eq!(
            SignedPermissionGrant::decode(&tampered)
                .unwrap()
                .verify(b"test-key"),
            Err(GrantVerificationError::InvalidMac)
        );
    }

    #[test]
    fn metadata_only_scope_round_trips_as_signed_authority() {
        let mut scopes = scopes();
        scopes.of_mut(APPLICATION_REQUESTER).filesystem_metadata =
            ["/tmp/metadata-only.txt".to_owned()].into();
        let signed = SignedPermissionGrant::sign(
            "a".repeat(64),
            "b".repeat(64),
            scopes.clone(),
            b"test-key",
        )
        .unwrap();
        let encoded = signed.encode().unwrap();
        assert!(encoded.contains("filesystem_metadata"));
        let verified = SignedPermissionGrant::decode(&encoded)
            .unwrap()
            .verify(b"test-key")
            .unwrap();
        assert_eq!(verified.scopes(), &scopes);

        let mut value = serde_json::to_value(signed).unwrap();
        value["scopes"]["requesters"]["local"]["filesystem_metadata"][0] =
            serde_json::Value::String("/tmp/other.txt".to_owned());
        let tampered = serde_json::to_string(&value).unwrap();
        assert_eq!(
            SignedPermissionGrant::decode(&tampered)
                .unwrap()
                .verify(b"test-key"),
            Err(GrantVerificationError::InvalidMac)
        );
    }

    #[test]
    fn operation_scoped_directory_approval_round_trips_with_provenance_and_extent() {
        let scope = FilesystemOperationScope {
            capability: "filesystem.read".into(),
            operation: "directory.walk".into(),
            requester: "example.parser".into(),
            resource: "/tmp/project/data".into(),
            extent: FilesystemScopeExtent::Descendants,
        };
        let scopes = PermissionScopes {
            filesystem_operations: [scope.clone()].into(),
            ..PermissionScopes::default()
        };
        let signed = SignedPermissionGrant::sign(
            "c".repeat(64),
            "d".repeat(64),
            scopes,
            b"operation-scope-key",
        )
        .unwrap();
        let verified = SignedPermissionGrant::decode(&signed.encode().unwrap())
            .unwrap()
            .verify(b"operation-scope-key")
            .unwrap();
        assert!(verified.scopes().filesystem_operations.contains(&scope));
    }

    #[test]
    fn decoding_rejects_unknown_fields_and_oversized_tokens() {
        assert_eq!(
            SignedPermissionGrant::decode(&" ".repeat(MAX_GRANT_BYTES + 1)),
            Err(GrantVerificationError::TooLarge)
        );
        assert_eq!(
            SignedPermissionGrant::decode(r#"{"schema_version":1,"unknown":true}"#),
            Err(GrantVerificationError::Malformed)
        );
    }

    #[test]
    fn a_record_that_names_no_requester_is_an_unsupported_version() {
        let old = format!(
            r#"{{"schema_version":4,"project_id":"{}","manifest_digest":"{}","scopes":{{"environment_read":["APP_MODE"],"environment_secrets":[],"environment_list_names":false,"network_connect":[],"network_listen":[]}},"mac":"00"}}"#,
            "a".repeat(64),
            "b".repeat(64),
        );
        assert_eq!(
            SignedPermissionGrant::decode(&old),
            Err(GrantVerificationError::UnsupportedVersion)
        );
    }

    #[test]
    fn signed_history_event_round_trips_and_detects_tampering() {
        let encoded = SignedPermissionHistoryEvent::sign(
            "a".repeat(64),
            "b".repeat(64),
            1_798_000_000_123,
            PermissionHistoryAction::Approved,
            "network.connect",
            "https://api.example:443",
            "acme.http 1.0.0 via app -> acme.http",
            "cristian",
            b"test-key",
        )
        .unwrap()
        .encode()
        .unwrap();
        let verified = SignedPermissionHistoryEvent::decode(&encoded)
            .unwrap()
            .verify(b"test-key")
            .unwrap();
        assert_eq!(verified.capability(), "network.connect");
        assert_eq!(verified.resource(), "https://api.example:443");
        assert_eq!(verified.requester(), "acme.http 1.0.0 via app -> acme.http");
        assert_eq!(verified.timestamp_unix_ms(), 1_798_000_000_123);

        let mut tampered: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        tampered["resource"] = serde_json::Value::String("https://other.example:443".into());
        let tampered = serde_json::to_string(&tampered).unwrap();
        assert_eq!(
            SignedPermissionHistoryEvent::decode(&tampered)
                .unwrap()
                .verify(b"test-key"),
            Err(GrantVerificationError::InvalidMac)
        );
    }
}
