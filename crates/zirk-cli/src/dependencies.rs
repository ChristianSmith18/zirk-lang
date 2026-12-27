//! `zirk add` and `zirk remove`: change the manifest and the lockfile together
//! or not at all.
//!
//! The new graph is resolved in memory, with the sources, signatures and pins
//! `zirk install` uses, before anything is written. Nothing here reads or
//! writes consent: a capability a dependency brings is only reported.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::manifest_edit;
use crate::packages::resolve_project;
use crate::project::{self, ProjectManifest};

/// Where an added dependency comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The named registry.
    Registry(String),
    Path(String),
    Git(String),
    Vendored(String),
}

#[derive(Debug)]
pub struct Added {
    pub name: String,
    pub version: Option<String>,
    pub revision: Option<String>,
    pub source: Source,
    pub development: bool,
}

#[derive(Debug)]
pub enum Change {
    Add(Added),
    Remove { name: String, development: bool },
}

/// What a change did, for the user to read.
#[derive(Debug)]
pub struct Applied {
    pub locked: usize,
    /// Each capability the dependencies now require and did not before, with
    /// the packages that ask for it.
    pub introduced: BTreeMap<&'static str, BTreeSet<String>>,
}

fn section(development: bool) -> &'static str {
    if development {
        "dev_dependencies"
    } else {
        "dependencies"
    }
}

/// The manifest line of a dependency. Every value is quoted as the grammar
/// reads it, so none can add syntax.
fn member(added: &Added) -> Result<String, String> {
    let name = &added.name;
    if name.is_empty()
        || !name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "._-".contains(character))
        || name.starts_with(['.', '-'])
    {
        return Err(format!(
            "`{name}` is not a package name: use letters, digits, `.`, `_` and `-`"
        ));
    }
    if name == "local" || name.starts_with("std.") {
        return Err(format!("`{name}` is a reserved package name"));
    }
    let quoted = |text: &str| serde_json::Value::from(text).to_string();
    if let (Source::Registry(registry), Some(version), None) =
        (&added.source, &added.version, &added.revision)
        && registry == "default"
    {
        return Ok(format!("{name}: {};", quoted(version)));
    }
    let locator = match &added.source {
        Source::Registry(registry) => {
            if added.version.is_none() {
                return Err("a registry dependency needs `--version`".into());
            }
            format!("registry:{registry}")
        }
        Source::Path(path) => format!("path:{path}"),
        Source::Git(repository) => format!("git+{repository}"),
        Source::Vendored(path) => format!("vendored:{path}"),
    };
    let mut line = format!("{name}: {{ from: {};", quoted(&locator));
    if let Some(version) = &added.version {
        line.push_str(&format!(" version: {};", quoted(version)));
    }
    if let Some(revision) = &added.revision {
        line.push_str(&format!(" rev: {};", quoted(revision)));
    }
    line.push_str(" }");
    Ok(line)
}

fn edit(source: &str, manifest: &ProjectManifest, change: &Change) -> Result<String, String> {
    match change {
        Change::Add(added) => {
            let line = member(added)?;
            for (development, dependencies) in [
                (false, &manifest.dependencies),
                (true, &manifest.dev_dependencies),
            ] {
                if dependencies.contains_key(&added.name) {
                    return Err(format!(
                        "`{}` is already in `{}`; remove it first",
                        added.name,
                        section(development)
                    ));
                }
            }
            manifest_edit::insert(source, section(added.development), &line)
                .map_err(|error| error.to_string())
        }
        Change::Remove { name, development } => {
            manifest_edit::remove(source, section(*development), name)
                .map_err(|error| error.to_string())?
                .ok_or_else(|| format!("`{name}` is not in `{}`", section(*development)))
        }
    }
}

/// The content of a file the command may replace; `None` if it is not there.
fn read(path: &Path) -> Result<Option<String>, String> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => std::fs::read_to_string(path)
            .map(Some)
            .map_err(|error| format!("could not read `{}`: {error}", path.display())),
        Ok(_) => Err(format!("`{}` is not a regular file", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("could not read `{}`: {error}", path.display())),
    }
}

/// A complete new content waiting beside `path` to be renamed over it.
struct Staged(PathBuf);

impl Staged {
    fn write(path: &Path, content: &str) -> Result<Self, String> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let staged = Self(path.with_file_name(format!(".{name}.{}.tmp", std::process::id())));
        let written = (|| {
            let _ = std::fs::remove_file(&staged.0);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&staged.0)?;
            if let Ok(metadata) = path.metadata() {
                file.set_permissions(metadata.permissions())?;
            }
            file.write_all(content.as_bytes())?;
            file.sync_all()
        })();
        written.map_err(|error| format!("could not write beside `{}`: {error}", path.display()))?;
        Ok(staged)
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        // Gone already when it was renamed into place.
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Replaces both files, or neither. A signal that arrives meanwhile waits until
/// both are done. The lockfile goes first: if the machine stops between the
/// two, the manifest is the old one and `zirk install` rebuilds the lockfile.
fn commit(manifest: (&Path, &str, &str), lock: (&Path, Option<&str>, &str)) -> Result<(), String> {
    let interrupted = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    for signal in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, Arc::clone(&interrupted))
            .map_err(|error| error.to_string())?;
    }
    let (manifest_path, old_manifest, new_manifest) = manifest;
    let (lock_path, old_lock, new_lock) = lock;
    let staged_manifest = Staged::write(manifest_path, new_manifest)?;
    let staged_lock = Staged::write(lock_path, new_lock)?;
    if read(manifest_path)?.as_deref() != Some(old_manifest)
        || read(lock_path)?.as_deref() != old_lock
    {
        return Err(
            "`.zkinit` or `zirk.lock` changed while resolving; run the command again".into(),
        );
    }
    if interrupted.load(Ordering::Relaxed) {
        return Err("interrupted; nothing was changed".into());
    }
    std::fs::rename(&staged_lock.0, lock_path)
        .map_err(|error| format!("could not update `zirk.lock`: {error}"))?;
    if let Err(error) = std::fs::rename(&staged_manifest.0, manifest_path) {
        let restored = match old_lock {
            Some(old) => Staged::write(lock_path, old)
                .and_then(|old| std::fs::rename(&old.0, lock_path).map_err(|e| e.to_string())),
            None => std::fs::remove_file(lock_path).map_err(|e| e.to_string()),
        };
        let note = restored.map_or_else(
            |error| format!("; `zirk.lock` could not be restored: {error}"),
            |()| String::new(),
        );
        return Err(format!("could not update `.zkinit`: {error}{note}"));
    }
    Ok(())
}

/// Applies `change` to the project of `start`.
pub fn apply(start: &Path, change: &Change) -> Result<Applied, String> {
    let manifest_path = project::discover(start)
        .ok_or_else(|| "could not find a `.zkinit` project manifest".to_string())?;
    let root = manifest_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()
        .map_err(|error| format!("could not resolve the project directory: {error}"))?;
    let manifest_path = root.join(".zkinit");
    let lock_path = root.join("zirk.lock");

    let old_source = read(&manifest_path)?.ok_or("there is no `.zkinit`")?;
    let old_lock = read(&lock_path)?;
    let old_manifest = project::parse_manifest(&old_source).map_err(|error| error.to_string())?;
    let new_source = edit(&old_source, &old_manifest, change)?;
    let new_manifest = project::parse_manifest(&new_source)
        .map_err(|error| format!("the edited `.zkinit` would be invalid: {error}"))?;

    // What was required before, as far as it can still be resolved.
    let before = resolve_project(&root, &old_manifest, false)
        .map(|resolved| resolved.requires)
        .unwrap_or_default();
    let after = resolve_project(&root, &new_manifest, false).map_err(|error| error.to_string())?;

    let known = before
        .values()
        .flatten()
        .chain(&old_manifest.requires)
        .copied()
        .collect::<BTreeSet<_>>();
    let mut introduced = BTreeMap::<&'static str, BTreeSet<String>>::new();
    for (package, requires) in &after.requires {
        for capability in requires
            .iter()
            .filter(|capability| !known.contains(capability))
        {
            introduced
                .entry(capability.as_str())
                .or_default()
                .insert(package.clone());
        }
    }

    commit(
        (&manifest_path, &old_source, &new_source),
        (
            &lock_path,
            old_lock.as_deref(),
            &project::format_lockfile(&after.lock),
        ),
    )?;
    Ok(Applied {
        locked: after.lock.packages.len(),
        introduced,
    })
}
