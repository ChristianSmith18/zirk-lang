//! What a package was compiled against: recorded in its artifact, and compared
//! with what a consumer resolves. A package is only linked with the content of
//! its dependencies that it was compiled with.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::project::{self, ProjectError, ProjectManifest};

/// The content of one resolved package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageContent {
    pub version: String,
    /// The hash of its sources, whether read from them or from the record its
    /// artifact carries about them.
    pub content: String,
}

/// One dependency, direct or indirect, an artifact was compiled against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuiltAgainst {
    pub package: String,
    pub version: String,
    pub content: String,
}

#[derive(Deserialize)]
struct Record {
    #[serde(default)]
    source_fingerprint: Option<String>,
    #[serde(default)]
    built_against: Option<Vec<BuiltAgainst>>,
    #[serde(default)]
    dependencies: Vec<RecordedLink>,
}

#[derive(Deserialize)]
struct RecordedLink {
    package: String,
}

fn read_record(package: &str, root: &Path) -> Result<Record, ProjectError> {
    let bytes = std::fs::read(root.join(".zirk/portable.ir.json")).map_err(|error| {
        ProjectError(format!(
            "could not read the build record of package `{package}`: {error}"
        ))
    })?;
    serde_json::from_slice(&bytes).map_err(|error| {
        ProjectError(format!(
            "the build record of package `{package}` is invalid: {error}"
        ))
    })
}

/// The hash of a package's own sources.
pub fn source_fingerprint(root: &Path, manifest: &ProjectManifest) -> Result<String, ProjectError> {
    project::package_integrity_hash(root, manifest).map(|hash| format!("sha256:{hash}"))
}

/// Identifies the content of a resolved package. `artifact_digest` is given
/// for a package materialized from a `.zpkg`.
pub fn content_of(
    root: &Path,
    manifest: &ProjectManifest,
    artifact_digest: Option<&str>,
) -> Result<PackageContent, ProjectError> {
    let content = match artifact_digest {
        // An artifact without a record of its sources is identified by itself.
        Some(digest) => read_record(&manifest.name, root)?
            .source_fingerprint
            .unwrap_or_else(|| digest.to_owned()),
        None => source_fingerprint(root, manifest)?,
    };
    Ok(PackageContent {
        version: manifest.version.clone(),
        content,
    })
}

/// Refuses the artifact of `package` at `root` unless what it was compiled
/// against is what `resolved` holds.
pub fn check_built_against(
    package: &str,
    root: &Path,
    resolved: &HashMap<String, PackageContent>,
) -> Result<(), ProjectError> {
    let record = read_record(package, root)?;
    let Some(built_against) = record.built_against else {
        let manifest = project::read_manifest(&root.join(".zkinit"))?;
        let unrecorded = manifest.dependencies.keys().find(|name| {
            !record
                .dependencies
                .iter()
                .any(|linked| linked.package == **name)
        });
        return match unrecorded {
            Some(dependency) => Err(ProjectError(format!(
                "package `{package}` does not record which content of `{dependency}` it was built against; rebuild `{package}`"
            ))),
            None => Ok(()),
        };
    };
    for built in built_against {
        if let Some(current) = resolved.get(&built.package)
            && (current.version != built.version || current.content != built.content)
        {
            let name = &built.package;
            return Err(ProjectError(format!(
                "package `{package}` was built against `{name}` {} (content {}), but this project resolves `{name}` {} (content {}); resolve what it was built against or rebuild `{package}`",
                built.version, built.content, current.version, current.content
            )));
        }
    }
    Ok(())
}
