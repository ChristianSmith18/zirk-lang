//! What a compiled program carries about its permissions, and the two records
//! that approve them: the signed one of the person's computer and the plain one
//! of a server.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::display::escape_display;
use crate::permission_grant::{
    APPLICATION_REQUESTER, DeclaredPermission, LIBRARY_WARNING, hex, named_folder, native_library,
    private_origin, sign, signed_by,
};

const LIST_VERSION: u32 = 1;
const RECORD_VERSION: u32 = 1;
const SERVER_VERSION: u32 = 1;
/// No list or record is near this size.
const MAX_BYTES: usize = 8 * 1024 * 1024;

/// The application or one package, as it was compiled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub version: String,
    /// The hash of its manifest and its sources. Empty when the program is
    /// not one that is approved.
    pub hash: String,
}

/// The parts of a program by requester.
pub type Parts = BTreeMap<String, Part>;

/// A capability that a manifest declares without a resource, so it can only be
/// asked for when it is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unnamed {
    pub requester: String,
    pub capability: String,
}

/// The list that the compiler puts in a program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramList {
    version: u32,
    pub program: String,
    pub parts: Parts,
    pub resources: Vec<DeclaredPermission>,
    pub unnamed: Vec<Unnamed>,
}

impl ProgramList {
    pub fn new(program: String, parts: Parts) -> Self {
        Self {
            version: LIST_VERSION,
            program,
            parts,
            resources: Vec::new(),
            unnamed: Vec::new(),
        }
    }

    pub fn decode(encoded: &[u8]) -> Option<Self> {
        serde_json::from_slice(encoded)
            .ok()
            .filter(|list: &Self| list.version == LIST_VERSION)
    }
}

/// One approved resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approved {
    pub requester: String,
    pub capability: String,
    /// As the manifest names it.
    pub resource: String,
    /// The file that a path was when it was approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The application named it for this package.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

impl Approved {
    /// Whether the code that asked for it, or that shared it, is the same in
    /// both programs.
    pub fn holds(&self, approved: &Parts, now: &Parts) -> bool {
        let same = |requester: &str| {
            (approved.get(requester).zip(now.get(requester)))
                .is_some_and(|(before, now)| before == now && !now.hash.is_empty())
        };
        same(&self.requester) && (!self.shared || same(APPLICATION_REQUESTER))
    }
}

/// What a person approved for one program, on the computer where it was
/// approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    version: u32,
    pub program: String,
    path: String,
    /// The SHA-256 of the file.
    pub executable: String,
    /// Where the relative paths start.
    pub directory: String,
    pub parts: Parts,
    pub permissions: Vec<Approved>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    approval: Approval,
    mac: String,
}

impl Approval {
    pub fn new(
        program: String,
        path: String,
        executable: String,
        directory: String,
        parts: Parts,
        permissions: Vec<Approved>,
    ) -> Self {
        Self {
            version: RECORD_VERSION,
            program,
            path,
            executable,
            directory,
            parts,
            permissions,
        }
    }

    pub fn encode(self, key: &[u8]) -> Option<String> {
        let mac = sign(key, &self.signing_bytes()?)?;
        let signed = Signed {
            approval: self,
            mac,
        };
        serde_json::to_string(&signed)
            .ok()
            .filter(|encoded| encoded.len() <= MAX_BYTES)
    }

    /// The approval in `encoded`, when `key` signed it for the program at
    /// `path`.
    pub fn decode(encoded: &str, key: &[u8], path: &str) -> Option<Self> {
        if encoded.len() > MAX_BYTES {
            return None;
        }
        let Signed { approval, mac } = serde_json::from_str(encoded).ok()?;
        (approval.version == RECORD_VERSION
            && signed_by(key, &approval.signing_bytes()?, &mac)
            && approval.path == path)
            .then_some(approval)
    }

    fn signing_bytes(&self) -> Option<Vec<u8>> {
        // Another record under the same key starts with something else.
        let mut bytes = b"zirk-program-approval-v1\0".to_vec();
        bytes.extend(serde_json::to_vec(self).ok()?);
        Some(bytes)
    }
}

/// The name of the record of the program at `path`, in the directory
/// `programs` of the security directory.
pub fn record_name(path: &str) -> String {
    format!("{}.json", path_identity(path))
}

/// Tells the program at `path` from the others in the history.
pub fn path_identity(path: &str) -> String {
    let mut identity = Sha256::new();
    identity.update(b"zirk-permission-program-v1\0");
    identity.update(path.as_bytes());
    hex(&identity.finalize())
}

/// The SHA-256 of a whole file.
pub fn file_hash(mut file: impl std::io::Read) -> std::io::Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok(hex(&hash.finalize())),
            Ok(read) => hash.update(&buffer[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// The file that approves a program on a server. Nothing signs it: who may
/// write it decides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerPermissions {
    version: u32,
    pub program: String,
    pub parts: Parts,
    pub permissions: Vec<Approved>,
}

impl ServerPermissions {
    pub fn new(program: String, parts: Parts, permissions: Vec<Approved>) -> Self {
        Self {
            version: SERVER_VERSION,
            program,
            parts,
            permissions,
        }
    }

    pub fn encode(&self) -> Option<String> {
        serde_json::to_string_pretty(self)
            .ok()
            .map(|text| text + "\n")
    }

    pub fn decode(encoded: &[u8]) -> Result<Self, String> {
        if encoded.len() > MAX_BYTES {
            return Err("it is too large".into());
        }
        let file: Self =
            serde_json::from_slice(encoded).map_err(|error| format!("it is not valid: {error}"))?;
        if file.version != SERVER_VERSION {
            return Err(format!(
                "version {} is for another version of Zirk",
                file.version
            ));
        }
        Ok(file)
    }
}

/// A resource that a manifest names, as a question shows it.
pub fn resource_text(capability: &str, resource: &str) -> String {
    if capability == "network.connect"
        && let Some(origin) = private_origin(resource)
    {
        return format!(
            "{}, also in a private network or in this computer",
            escape_display(origin)
        );
    }
    if let Some(library) = native_library(capability, resource) {
        return format!("C library \"{library}\"");
    }
    match named_folder(capability, resource) {
        Some(folder) => format!("the folder {} and everything in it", escape_display(folder)),
        None => escape_display(resource).to_string(),
    }
}

/// One line for each resource of `requested`, under the one that asks for it,
/// whatever the values contain. Also says how many resources there are.
pub fn requests_text(
    requested: &[DeclaredPermission],
    requester_text: impl Fn(&str) -> String,
) -> (String, usize) {
    let mut text = String::new();
    // What the application shares with a package goes under the resource that
    // it named, which can be approved already.
    let (shared, own): (Vec<_>, Vec<_>) = requested.iter().partition(|item| item.shared);
    let mut named: Vec<(&str, &str)> = Vec::new();
    for permission in own
        .iter()
        .filter(|item| item.requester == APPLICATION_REQUESTER)
        .chain(&shared)
    {
        let resource = (&*permission.capability, &*permission.resource);
        if !named.contains(&resource) {
            named.push(resource);
        }
    }
    if !named.is_empty() {
        text.push_str(&format!(
            "  Requested by: {}\n",
            escape_display(&requester_text(APPLICATION_REQUESTER))
        ));
    }
    for (capability, resource) in &named {
        text.push_str(&format!(
            "    {}: {}\n",
            escape_display(capability),
            resource_text(capability, resource)
        ));
        let is_named = |item: &&&DeclaredPermission| {
            (&*item.capability, &*item.resource) == (*capability, *resource)
        };
        let also = if own
            .iter()
            .any(|item| item.requester == APPLICATION_REQUESTER && is_named(&item))
        {
            "also for"
        } else {
            "for"
        };
        for permission in shared.iter().filter(is_named) {
            text.push_str(&format!(
                "      {also} the package {}\n",
                escape_display(&permission.requester)
            ));
        }
    }
    let own = (own.into_iter())
        .filter(|item| item.requester != APPLICATION_REQUESTER)
        .collect::<Vec<_>>();
    let mut requesters: Vec<&str> = Vec::new();
    for permission in &own {
        if !requesters.contains(&permission.requester.as_str()) {
            requesters.push(&permission.requester);
        }
    }
    for requester in requesters {
        text.push_str(&format!(
            "  Requested by: {}\n",
            escape_display(&requester_text(requester))
        ));
        for permission in own.iter().filter(|item| item.requester == requester) {
            text.push_str(&format!(
                "    {}: {}\n",
                escape_display(&permission.capability),
                resource_text(&permission.capability, &permission.resource)
            ));
        }
    }
    if (requested.iter()).any(|item| native_library(&item.capability, &item.resource).is_some()) {
        text.push_str(LIBRARY_WARNING);
    }
    let count = named.len() + own.len();
    (text, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(hash: &str) -> Part {
        Part {
            version: "1.0.0".into(),
            hash: hash.into(),
        }
    }

    fn parts(application: &str, package: &str) -> Parts {
        [
            (APPLICATION_REQUESTER.to_owned(), part(application)),
            ("acme.web".to_owned(), part(package)),
        ]
        .into()
    }

    fn approved(requester: &str, shared: bool) -> Approved {
        Approved {
            requester: requester.into(),
            capability: "environment.read".into(),
            resource: "PORT".into(),
            file: None,
            shared,
        }
    }

    #[test]
    fn a_change_of_a_part_takes_only_what_depends_on_it() {
        let before = parts("a", "b");
        let (own, package, shared) = (
            approved(APPLICATION_REQUESTER, false),
            approved("acme.web", false),
            approved("acme.web", true),
        );
        let holds = |now: &Parts| [&own, &package, &shared].map(|item| item.holds(&before, now));
        assert_eq!(holds(&parts("a", "b")), [true, true, true]);
        assert_eq!(holds(&parts("x", "b")), [false, true, false]);
        assert_eq!(holds(&parts("a", "x")), [true, false, false]);
        assert_eq!(holds(&Parts::new()), [false, false, false]);
        // A program without hashes never holds an approval.
        let without = parts("", "");
        assert!(!own.holds(&without, &without));
    }

    #[test]
    fn an_approval_is_for_one_path_and_only_as_it_was_signed() {
        let path = "/srv/shop";
        let approval = Approval::new(
            "shop".into(),
            path.into(),
            "e".repeat(64),
            "/srv".into(),
            parts("a", "b"),
            vec![approved(APPLICATION_REQUESTER, false)],
        );
        let encoded = approval.clone().encode(b"key").unwrap();
        assert_eq!(Approval::decode(&encoded, b"key", path), Some(approval));
        assert_eq!(Approval::decode(&encoded, b"other", path), None);
        assert_eq!(Approval::decode(&encoded, b"key", "/srv/other"), None);
        for (from, to) in [("PORT", "HOME"), ("acme.web", "acme.wob"), ("eeee", "eeef")] {
            let changed = encoded.replacen(from, to, 1);
            assert_ne!(changed, encoded);
            assert_eq!(Approval::decode(&changed, b"key", path), None, "{from}");
        }
    }

    #[test]
    fn the_hash_of_a_file_is_its_sha256() {
        assert_eq!(
            file_hash(&b"abc"[..]).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_server_file_of_another_version_or_with_unknown_fields_is_refused() {
        let file = ServerPermissions::new("shop".into(), parts("a", "b"), Vec::new());
        let text = file.encode().unwrap();
        assert_eq!(ServerPermissions::decode(text.as_bytes()), Ok(file));
        for (from, to) in [
            (
                "\"version\": 1,\n  \"program\"",
                "\"version\": 2,\n  \"program\"",
            ),
            ("\"program\"", "\"all\": true, \"program\""),
        ] {
            let changed = text.replacen(from, to, 1);
            assert_ne!(changed, text);
            assert!(ServerPermissions::decode(changed.as_bytes()).is_err());
        }
    }
}
