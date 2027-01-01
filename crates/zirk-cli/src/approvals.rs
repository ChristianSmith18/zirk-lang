//! Explicit, project-bound local permission approvals.

use crate::private_storage;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use zirk_runtime_core::display::escape_display;
use zirk_runtime_core::permission_grant::{
    APPLICATION_REQUESTER, FilesystemScopeExtent, GrantVerificationError, NativeDeclarations,
    PermissionHistoryAction, PermissionScopes, ResourceScopes, SignedPermissionGrant,
    SignedPermissionHistoryEvent, VerifiedPermissionGrant, VerifiedPermissionHistoryEvent,
};

use crate::project::{self, ProjectError, ProjectKind, ProjectManifest};

pub const RUNTIME_GRANT_ENV: &str = "ZIRK_RUNTIME_PERMISSION_GRANT";

#[derive(Debug)]
pub struct ApprovalError(pub String);

impl std::fmt::Display for ApprovalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        zirk_runtime_core::display::write_report(f, &self.0)
    }
}

impl std::error::Error for ApprovalError {}

struct ApprovalContext {
    root: PathBuf,
    entry: PathBuf,
    project_name: String,
    project_kind: ProjectKind,
    project_id: String,
    manifest_digest: String,
    direct_requires: BTreeSet<crate::project::Capability>,
    direct_resources: NamedResources,
    effective_requires: BTreeSet<crate::project::Capability>,
    requirement_tree: Vec<RequirementNode>,
}

#[derive(Debug, Clone)]
struct RequirementNode {
    name: String,
    root: PathBuf,
    entry: PathBuf,
    version: String,
    integrity: String,
    path: Vec<String>,
    requires: BTreeSet<crate::project::Capability>,
    resources: NamedResources,
}

/// The exact resources that `requires` names.
type NamedResources = BTreeMap<crate::project::Capability, BTreeSet<String>>;

fn print_requirement(
    indent: &str,
    capability: crate::project::Capability,
    resources: &NamedResources,
) {
    println!("{indent}{}", capability.as_str());
    for resource in resources.get(&capability).into_iter().flatten() {
        println!("{indent}  {}", escape_display(resource));
    }
}

enum Record {
    Missing,
    Unverifiable,
    Verified(Box<VerifiedPermissionGrant>),
}

enum ConsentState {
    Missing,
    Stale,
    Current(Box<PermissionScopes>),
}

fn context(start: &Path) -> Result<ApprovalContext, ApprovalError> {
    let manifest_path = project::discover(start)
        .ok_or_else(|| ApprovalError("could not find a `.zkinit` project manifest".into()))?;
    let manifest_path = manifest_path
        .canonicalize()
        .map_err(|error| ApprovalError(format!("could not resolve `.zkinit`: {error}")))?;
    let root = manifest_path
        .parent()
        .ok_or_else(|| ApprovalError("the project manifest has no parent directory".into()))?
        .to_path_buf();
    let manifest = project::read_manifest(&manifest_path).map_err(project_error)?;
    let script = standalone_script(start, &root, &manifest);
    let project_id = match &script {
        Some(script) => script_id(script),
        None => project_id(&root, &manifest.name),
    };
    let mut fingerprint = Sha256::new();
    fingerprint.update(b"zirk-permission-approval-v2\0");
    // Direct `requires` declarations describe possible operations, while
    // saved grants contain concrete resources. Keep requirements out of the
    // app identity digest so a first-use approval can add its capability to
    // `.zkinit` without invalidating the exact resource grant it just saved.
    // All other project fields and the full locked dependency graph remain
    // part of the fingerprint.
    let mut identity_manifest = match &script {
        Some(script) => standalone_manifest(script)?.1,
        None => manifest.clone(),
    };
    identity_manifest.requires.clear();
    identity_manifest.resources.clear();
    digest_field(
        &mut fingerprint,
        project::format_manifest(&identity_manifest).as_bytes(),
    );
    let mut effective_requires = manifest.requires.clone();
    let mut requirement_tree = Vec::new();
    collect_package_requirements(
        &root,
        &manifest,
        &mut effective_requires,
        &mut requirement_tree,
        &mut vec![manifest.name.clone()],
        &mut fingerprint,
    )?;
    let manifest_digest = format!("{:x}", fingerprint.finalize());
    Ok(ApprovalContext {
        root,
        entry: manifest.entry,
        project_name: manifest.name,
        project_kind: manifest.kind,
        project_id,
        manifest_digest,
        direct_requires: manifest.requires,
        direct_resources: manifest.resources,
        effective_requires,
        requirement_tree,
    })
}

fn collect_package_requirements(
    root: &Path,
    manifest: &ProjectManifest,
    effective_requires: &mut BTreeSet<crate::project::Capability>,
    requirement_tree: &mut Vec<RequirementNode>,
    path: &mut Vec<String>,
    fingerprint: &mut Sha256,
) -> Result<(), ApprovalError> {
    if manifest.dependencies.is_empty() {
        return Ok(());
    }

    let lock_path = root.join("zirk.lock");
    let lock_bytes = std::fs::read(&lock_path).map_err(|error| {
        ApprovalError(format!(
            "could not read dependency lockfile `{}`: {error}",
            lock_path.display()
        ))
    })?;
    let lock =
        project::parse_lockfile(std::str::from_utf8(&lock_bytes).map_err(|error| {
            ApprovalError(format!("dependency lockfile is not UTF-8: {error}"))
        })?)
        .map_err(project_error)?;
    project::validate_lockfile(root, manifest, Some(&lock)).map_err(project_error)?;
    digest_path_field(fingerprint, root);
    digest_field(fingerprint, &lock_bytes);

    collect_package_requirements_from_lock(
        root,
        root,
        manifest,
        (root, &lock),
        effective_requires,
        requirement_tree,
        path,
        &mut BTreeSet::from([(root.to_path_buf(), root.to_path_buf())]),
        fingerprint,
    )
}

/// Records every package that `manifest` reaches. `lock` is the lockfile in
/// force together with the directory it came from. `visited` holds the package
/// roots already walked, each with the directory of its lockfile: a package
/// that several others share is listed under each of them but walked once, and
/// the identity is the directory, because a package chooses its own name.
#[allow(clippy::too_many_arguments)] // Recursive graph walk threads its roots and shared approval accumulators explicitly.
fn collect_package_requirements_from_lock(
    root: &Path,
    consumer_root: &Path,
    manifest: &ProjectManifest,
    (lock_root, lock): (&Path, &project::Lockfile),
    effective_requires: &mut BTreeSet<crate::project::Capability>,
    requirement_tree: &mut Vec<RequirementNode>,
    path: &mut Vec<String>,
    visited: &mut BTreeSet<(PathBuf, PathBuf)>,
    fingerprint: &mut Sha256,
) -> Result<(), ApprovalError> {
    if manifest.dependencies.is_empty() {
        return Ok(());
    }
    for dependency in manifest.dependencies.values() {
        let entry = lock.packages.get(&dependency.name).ok_or_else(|| {
            ApprovalError(format!(
                "dependency `{}` is missing from `zirk.lock`",
                dependency.name
            ))
        })?;
        let resolution_root = match &dependency.source {
            project::DependencySource::Local(path) | project::DependencySource::Vendored(path)
                if path
                    .extension()
                    .is_some_and(|extension| extension == "zpkg") =>
            {
                consumer_root
            }
            project::DependencySource::Registry(_) | project::DependencySource::Git(_) => {
                consumer_root
            }
            _ => root,
        };
        let package_root = project::resolved_dependency_root(resolution_root, dependency, entry)
            .ok_or_else(|| {
                ApprovalError(format!("dependency `{}` is unresolved", dependency.name))
            })?
            .canonicalize()
            .map_err(|error| {
                ApprovalError(format!(
                    "could not resolve dependency `{}`: {error}",
                    dependency.name
                ))
            })?;
        let manifest_path = package_root.join(".zkinit");
        let package_bytes = std::fs::read(&manifest_path).map_err(|error| {
            ApprovalError(format!(
                "could not read dependency `{}` manifest: {error}",
                dependency.name
            ))
        })?;
        let package_manifest =
            project::parse_manifest(std::str::from_utf8(&package_bytes).map_err(|error| {
                ApprovalError(format!("dependency manifest is not UTF-8: {error}"))
            })?)
            .map_err(project_error)?;
        if package_manifest.kind != ProjectKind::Package || package_manifest.name != dependency.name
        {
            return Err(ApprovalError(format!(
                "dependency `{}` does not resolve to the expected package",
                dependency.name
            )));
        }

        digest_path_field(fingerprint, &package_root);
        digest_field(fingerprint, &package_bytes);
        effective_requires.extend(package_manifest.requires.iter().copied());
        let mut dependency_path = path.clone();
        dependency_path.push(package_manifest.name.clone());
        requirement_tree.push(RequirementNode {
            name: package_manifest.name.clone(),
            root: package_root.clone(),
            entry: package_manifest.entry.clone(),
            version: entry.version.clone(),
            integrity: entry.hash.clone(),
            path: dependency_path.clone(),
            requires: package_manifest.requires.clone(),
            resources: package_manifest.resources.clone(),
        });
        let package_lock_path = package_root.join("zirk.lock");
        let has_lock = package_lock_path.is_file();
        let package_lock_root = if has_lock { &package_root } else { lock_root };
        if !visited.insert((package_root.clone(), package_lock_root.to_path_buf())) {
            continue;
        }
        path.push(package_manifest.name.clone());
        let package_lock_bytes = if has_lock {
            Some(std::fs::read(&package_lock_path).map_err(|error| {
                ApprovalError(format!(
                    "could not read dependency lockfile `{}`: {error}",
                    package_lock_path.display()
                ))
            })?)
        } else {
            None
        };
        let package_lock = package_lock_bytes
            .as_deref()
            .map(|bytes| {
                let text = std::str::from_utf8(bytes).map_err(|error| {
                    ApprovalError(format!("dependency lockfile is not UTF-8: {error}"))
                })?;
                let package_lock = project::parse_lockfile(text).map_err(project_error)?;
                project::validate_lockfile(&package_root, &package_manifest, Some(&package_lock))
                    .map_err(project_error)?;
                digest_path_field(fingerprint, &package_root);
                digest_field(fingerprint, bytes);
                Ok::<_, ApprovalError>(package_lock)
            })
            .transpose()?;
        collect_package_requirements_from_lock(
            &package_root,
            consumer_root,
            &package_manifest,
            (package_lock_root, package_lock.as_ref().unwrap_or(lock)),
            effective_requires,
            requirement_tree,
            path,
            visited,
            fingerprint,
        )?;
        path.pop();
    }
    Ok(())
}

/// The native functions declared by the application and by each locked
/// package, read from their sources.
fn native_declarations(context: &ApprovalContext) -> Result<NativeDeclarations, ApprovalError> {
    let mut declarations = NativeDeclarations::new();
    let packages = context
        .requirement_tree
        .iter()
        .map(|node| (node.name.as_str(), node.root.as_path(), &*node.entry));
    let application = (
        APPLICATION_REQUESTER,
        context.root.as_path(),
        &*context.entry,
    );
    let mut listed = BTreeSet::new();
    for (requester, root, entry) in std::iter::once(application).chain(packages) {
        if !listed.insert((requester, root)) {
            continue;
        }
        let mut functions = BTreeSet::new();
        collect_externs(root, entry, &mut functions).map_err(|error| {
            ApprovalError(format!(
                "could not read sources in `{}`: {error}",
                root.display()
            ))
        })?;
        if !functions.is_empty() {
            declarations
                .entry(requester.to_owned())
                .or_default()
                .extend(functions);
        }
    }
    Ok(declarations)
}

/// Adds the `extern` functions of every source under `root`, leaving out build
/// output, hidden directories, and other projects nested inside it. A source in
/// one of those is still read when the entry or another source imports it,
/// because it is then part of the package. Links are not walked.
fn collect_externs(root: &Path, entry: &Path, functions: &mut BTreeSet<String>) -> io::Result<()> {
    let root = root.canonicalize()?;
    let mut directories = vec![root.clone()];
    let mut pending = vec![root.join(entry)];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if !name.starts_with('.') && name != "target" && !path.join(".zkinit").is_file() {
                    directories.push(path);
                }
            } else if file_type.is_file()
                && path.extension().is_some_and(|extension| extension == "zrk")
            {
                pending.push(path);
            }
        }
    }
    let mut read = BTreeSet::new();
    while let Some(written) = pending.pop() {
        // Imports resolve from the directory the file was reached through, as in
        // compilation, which reports one that leads nowhere or out of the package.
        let directory = written.parent().map(Path::canonicalize);
        let (Ok(path), Some(Ok(directory))) = (written.canonicalize(), directory) else {
            continue;
        };
        if !path.starts_with(&root)
            || !path.is_file()
            || !read.insert((path.clone(), directory.clone()))
        {
            continue;
        }
        let text = std::fs::read_to_string(&path)?;
        // Most sources have nothing to list and name no other source.
        if !["extern", "import", "mod"]
            .iter()
            .any(|word| text.contains(word))
        {
            continue;
        }
        let mut sources = zirk_diagnostics::SourceMap::new();
        let file = sources.add(zirk_diagnostics::SourceFile::new(
            path.display().to_string(),
            text,
        ));
        // Compilation reports what is wrong with a file; this only lists.
        let mut sink = zirk_diagnostics::DiagnosticSink::default();
        let tokens = zirk_lexer::tokenize(sources.file(file), &mut sink);
        let program = zirk_parser::parse(sources.file(file), &tokens, &mut sink);
        functions.extend(
            program
                .externs
                .into_iter()
                .map(|function| function.name.name),
        );
        let imports = program.imports.into_iter().filter_map(|import| {
            if let zirk_ast::ImportSource::Local { path, .. } = import.source {
                Some(path)
            } else {
                None
            }
        });
        let reexports = program.module_reexports.into_iter();
        for written in imports.chain(reexports.map(|reexport| reexport.source_path)) {
            pending.push(directory.join(format!("{written}.zrk")));
        }
    }
    Ok(())
}

/// Prints the manifest's finite capability requirements with each locked
/// requester and dependency path. This is an inventory only; it grants no
/// authority and never edits the manifest or approval store.
pub fn inspect(start: &Path) -> Result<(), ApprovalError> {
    let context = context(start)?;
    let consent = load_consent_state(&context, &data_root()?)?;
    println!("Project: {}", escape_display(&context.project_name));
    println!(
        "Location: {}",
        escape_display(&context.root.display().to_string())
    );
    println!("Direct requires:");
    if context.direct_requires.is_empty() {
        println!("  (none)");
    }
    for capability in &context.direct_requires {
        print_requirement("  ", *capability, &context.direct_resources);
    }
    println!("Dependency requirements:");
    if context.requirement_tree.is_empty() {
        println!("  (none)");
    }
    for node in &context.requirement_tree {
        println!(
            "  {} {} [{}] via {}",
            escape_display(&node.name),
            escape_display(&node.version),
            escape_display(&node.integrity),
            escape_display(&node.path.join(" -> "))
        );
        if node.requires.is_empty() {
            println!("    (none)");
        }
        for capability in &node.requires {
            print_requirement("    ", *capability, &node.resources);
        }
    }
    println!("Effective requires:");
    if context.effective_requires.is_empty() {
        println!("  (none)");
    }
    for capability in &context.effective_requires {
        println!("  {}", capability.as_str());
    }
    println!("Native declarations:");
    let declarations = native_declarations(&context)?;
    if declarations.is_empty() {
        println!("  (none)");
    }
    for (requester, functions) in &declarations {
        println!(
            "  {}",
            escape_display(&requester_label(&context.project_name, requester))
        );
        for function in functions {
            println!("    {}", escape_display(function));
        }
    }
    println!("Saved exact consent:");
    match consent {
        ConsentState::Missing => println!("  (none)"),
        ConsentState::Stale => println!("  (stale or unverifiable; grants no authority)"),
        ConsentState::Current(scopes) => {
            if scope_entries(&scopes).is_empty() {
                println!("  (none)");
            }
            print_scopes(&context.project_name, &scopes);
        }
    }
    println!("`requires` declares possible operations; saved consent contains exact resources.");
    Ok(())
}

/// Compares the locked capability tree with currently trusted exact-resource
/// consent. Requirements never grant authority by themselves.
pub fn diff(start: &Path) -> Result<(), ApprovalError> {
    let context = context(start)?;
    let consent = load_consent_state(&context, &data_root()?)?;
    let scopes = match &consent {
        ConsentState::Current(scopes) => (**scopes).clone(),
        ConsentState::Missing | ConsentState::Stale => PermissionScopes::default(),
    };
    println!("Project: {}", escape_display(&context.project_name));
    println!("Requirement and consent diff:");
    match consent {
        ConsentState::Missing => println!("  Approval record: missing"),
        ConsentState::Stale => {
            println!("  Approval record: stale or unverifiable; grants no authority")
        }
        ConsentState::Current(_) => println!("  Approval record: current"),
    }
    if context.effective_requires.is_empty() {
        println!("  No capabilities are declared by the application or its dependencies.");
    }
    for capability in &context.effective_requires {
        let resources = scope_entries(&scopes)
            .into_iter()
            .filter(|entry| entry.capability == capability.as_str())
            .collect::<Vec<_>>();
        let requesters = requesters_for(&context, *capability);
        println!("  {}", capability.as_str());
        if requesters.is_empty() {
            println!("    Declared by: (requester not present in the locked tree)");
        } else {
            for requester in requesters {
                println!("    Declared by: {}", escape_display(&requester));
            }
        }
        if resources.is_empty() {
            println!(
                "    Consent: no exact resource saved; first use will ask interactively or deny without a TTY"
            );
        } else {
            for entry in resources {
                println!(
                    "    Saved resource: {} (requester: {})",
                    escape_display(&entry.resource),
                    escape_display(&requester_label(&context.project_name, &entry.requester))
                );
            }
        }
    }
    let declared = context
        .effective_requires
        .iter()
        .map(|capability| capability.as_str())
        .collect::<BTreeSet<_>>();
    for entry in scope_entries(&scopes) {
        if !declared.contains(entry.capability.as_str()) {
            println!(
                "  Saved but undeclared: {} {} (requester: {})",
                entry.capability,
                escape_display(&entry.resource),
                escape_display(&requester_label(&context.project_name, &entry.requester))
            );
        }
    }
    print_native_changes(&context, &data_root()?)
}

/// Compares the native functions in the sources with those recorded in the
/// last signed approval, which stays comparable after it goes stale.
fn print_native_changes(
    context: &ApprovalContext,
    security_directory: &Path,
) -> Result<(), ApprovalError> {
    let recorded = recorded_native_declarations(context, security_directory)?;
    let current = native_declarations(context)?;
    println!("Native declarations since the last approval:");
    let empty = BTreeSet::new();
    let requesters = current
        .keys()
        .chain(recorded.keys())
        .collect::<BTreeSet<_>>();
    let mut changed = false;
    for requester in requesters {
        let now = current.get(requester).unwrap_or(&empty);
        let before = recorded.get(requester).unwrap_or(&empty);
        for (change, functions) in [
            ("added", now.difference(before)),
            ("removed", before.difference(now)),
        ] {
            for function in functions {
                changed = true;
                println!(
                    "  {change}: {} ({})",
                    escape_display(function),
                    escape_display(&requester_label(&context.project_name, requester))
                );
            }
        }
    }
    if !changed {
        println!("  (no changes)");
    }
    Ok(())
}

/// The declarations recorded with the last approval, whatever graph it was
/// signed for. A record that cannot be verified counts as none.
fn recorded_native_declarations(
    context: &ApprovalContext,
    security_directory: &Path,
) -> Result<NativeDeclarations, ApprovalError> {
    let key_path = security_directory.join("permissions.key");
    let path = declarations_record_path(security_directory, &context.project_id);
    let encoded = match private_storage::read_to_string(&path) {
        Ok(encoded) => encoded,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(NativeDeclarations::new());
        }
        Err(error) => {
            return Err(ApprovalError(format!(
                "could not read the native declarations record: {error}"
            )));
        }
    };
    let key = read_secure_key(&key_path)?;
    Ok(SignedPermissionGrant::decode_declarations(&encoded)
        .ok()
        .and_then(|signed| signed.verify(&key).ok())
        .filter(|record| record.project_id() == context.project_id)
        .map(|record| record.scopes().native_declarations.clone())
        .unwrap_or_default())
}

fn declarations_record_path(security_directory: &Path, project_id: &str) -> PathBuf {
    security_directory
        .join("approvals")
        .join(format!("{project_id}.native.json"))
}

/// Writes the declarations of this run where the runtime reads them when it
/// saves an approval. A large binding would not fit in an environment variable.
fn write_launch_declarations(
    security_directory: &Path,
    project_id: &str,
    declarations: &NativeDeclarations,
) -> Result<PathBuf, ApprovalError> {
    let encoded = serde_json::to_vec(declarations)
        .map_err(|error| ApprovalError(format!("could not encode native declarations: {error}")))?;
    let directory = security_directory.join("declarations");
    ensure_private_directory(security_directory)?;
    ensure_private_directory(&directory)?;
    let path = directory.join(format!("{project_id}.json"));
    let temporary = directory.join(format!("{project_id}.{}.tmp", std::process::id()));
    private_storage::write(&temporary, &encoded)
        .and_then(|()| std::fs::rename(&temporary, &path))
        .map_err(|error| ApprovalError(format!("could not save native declarations: {error}")))?;
    Ok(path)
}

/// Prints authenticated, user-owned approval and revocation history without
/// storing or displaying secret values.
pub fn history(start: &Path) -> Result<(), ApprovalError> {
    let context = context(start)?;
    print_history(&context.project_name, &context.project_id)
}

/// Prints the events of `project_id`, which is called `name`.
pub(crate) fn print_history(name: &str, project_id: &str) -> Result<(), ApprovalError> {
    let events = read_history(project_id, &data_root()?)?;
    println!("Project: {}", escape_display(name));
    if events.is_empty() {
        println!("Permission history: (none)");
        return Ok(());
    }
    println!("Permission history (timestamps are UTC Unix milliseconds):");
    for event in events {
        let action = match event.action() {
            PermissionHistoryAction::Approved => "approved",
            PermissionHistoryAction::Revoked => "revoked",
        };
        println!(
            "  {} {} {} at {} by {} (requested by {}; manifest {})",
            action,
            escape_display(event.capability()),
            escape_display(event.resource()),
            event.timestamp_unix_ms(),
            escape_display(event.actor()),
            escape_display(event.requester()),
            escape_display(&event.manifest_digest().chars().take(12).collect::<String>())
        );
    }
    Ok(())
}

fn load_consent_state(
    context: &ApprovalContext,
    security_directory: &Path,
) -> Result<ConsentState, ApprovalError> {
    Ok(match read_record(context, security_directory)? {
        Record::Missing => ConsentState::Missing,
        Record::Verified(grant) if grant.manifest_digest() == context.manifest_digest => {
            ConsentState::Current(Box::new(grant.scopes().clone()))
        }
        Record::Verified(_) | Record::Unverifiable => ConsentState::Stale,
    })
}

/// The stored approval record for this project, whatever graph it was signed
/// for.
fn read_record(
    context: &ApprovalContext,
    security_directory: &Path,
) -> Result<Record, ApprovalError> {
    let key_path = security_directory.join("permissions.key");
    let key = match std::fs::symlink_metadata(&key_path) {
        Ok(_) => read_secure_key(&key_path)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Record::Missing),
        Err(error) => {
            return Err(ApprovalError(format!(
                "could not inspect approval key: {error}"
            )));
        }
    };
    let path = grant_path(&key_path, &context.project_id);
    let encoded = match private_storage::read_to_string(&path) {
        Ok(encoded) => encoded,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Record::Missing),
        Err(error) => {
            return Err(ApprovalError(format!(
                "could not read approval record: {error}"
            )));
        }
    };
    let Ok(signed) = SignedPermissionGrant::decode(&encoded) else {
        return Ok(Record::Unverifiable);
    };
    let Ok(verified) = signed.verify(&key) else {
        return Ok(Record::Unverifiable);
    };
    if verified.project_id() != context.project_id {
        return Ok(Record::Unverifiable);
    }
    Ok(Record::Verified(Box::new(verified)))
}

fn requesters_for(
    context: &ApprovalContext,
    capability: crate::project::Capability,
) -> Vec<String> {
    let mut requesters = Vec::new();
    if context.direct_requires.contains(&capability) {
        requesters.push(format!("{} (application)", context.project_name));
    }
    for node in &context.requirement_tree {
        if node.requires.contains(&capability) {
            requesters.push(format!(
                "{} {} [{}] via {}",
                node.name,
                node.version,
                node.integrity,
                node.path.join(" -> ")
            ));
        }
    }
    requesters
}

struct ScopeEntry {
    requester: String,
    capability: String,
    resource: String,
}

fn scope_entries(scopes: &PermissionScopes) -> Vec<ScopeEntry> {
    let mut entries = Vec::new();
    for (requester, scopes) in &scopes.requesters {
        let mut add = |capability: &str, resource: String| {
            entries.push(ScopeEntry {
                requester: requester.clone(),
                capability: capability.to_owned(),
                resource,
            });
        };
        // No `..`: a new kind of scope does not compile until it is listed.
        let ResourceScopes {
            filesystem_read,
            filesystem_write,
            filesystem_metadata,
            environment_read,
            environment_secrets,
            environment_list_names,
            network_connect,
            network_listen,
            network_udp_destinations,
            network_udp_broadcast_destinations,
            network_udp_listen,
            network_udp_multicast_groups,
            network_local_connect,
            network_local_listen,
            network_inspect_interfaces,
            process_execute,
            process_shell,
            native_call,
        } = scopes;
        for (capability, values) in [
            ("filesystem.read", filesystem_read),
            ("filesystem.write", filesystem_write),
            ("filesystem.metadata", filesystem_metadata),
            ("environment.read", environment_read),
            ("secrets.read", environment_secrets),
            ("network.connect", network_connect),
            ("network.listen", network_listen),
            ("network.udp.send", network_udp_destinations),
            ("network.udp.listen", network_udp_listen),
            ("network.local.connect", network_local_connect),
            ("network.local.listen", network_local_listen),
            ("process.execute", process_execute),
            ("process.shell", process_shell),
        ] {
            for resource in values {
                add(capability, resource.clone());
            }
        }
        for destination in network_udp_broadcast_destinations {
            add("network.udp.send", format!("{destination} [broadcast]"));
        }
        for group in network_udp_multicast_groups {
            add("network.udp.send", format!("udp-multicast://{group}"));
        }
        if *environment_list_names {
            add("environment.list_names", "all environment names".into());
        }
        if *native_call {
            add("native.call", "native functions".into());
        }
        if *network_inspect_interfaces {
            add("network.inspect_interfaces", "network interfaces".into());
        }
    }
    entries.extend(scopes.filesystem_operations.iter().map(|scope| {
        let extent = match scope.extent {
            FilesystemScopeExtent::Exact => "exact object",
            FilesystemScopeExtent::Directory => "directory object only",
            FilesystemScopeExtent::Descendants => "directory and descendants",
        };
        ScopeEntry {
            requester: scope.requester.clone(),
            capability: scope.capability.clone(),
            resource: format!(
                "{} [operation={}, extent={extent}]",
                scope.resource, scope.operation
            ),
        }
    }));
    entries.sort_by(|a, b| {
        (&a.capability, &a.resource, &a.requester).cmp(&(&b.capability, &b.resource, &b.requester))
    });
    entries
}

/// The name shown for a saved requester identity.
fn requester_label<'a>(project_name: &str, requester: &'a str) -> Cow<'a, str> {
    if requester == APPLICATION_REQUESTER {
        format!("{project_name} (application)").into()
    } else {
        requester.into()
    }
}

pub(crate) fn read_history(
    project_id: &str,
    security_directory: &Path,
) -> Result<Vec<VerifiedPermissionHistoryEvent>, ApprovalError> {
    let key_path = security_directory.join("permissions.key");
    let key = match std::fs::symlink_metadata(&key_path) {
        Ok(_) => read_secure_key(&key_path)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(ApprovalError(format!(
                "could not inspect approval key: {error}"
            )));
        }
    };
    let path = history_path(security_directory, project_id);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(ApprovalError(format!(
                "could not inspect permission history: {error}"
            )));
        }
    };
    if !metadata.file_type().is_file() {
        return Err(ApprovalError(
            "permission history must be a regular file".into(),
        ));
    }
    let contents = private_storage::read_to_string(&path)
        .map_err(|error| ApprovalError(format!("could not read permission history: {error}")))?;
    let mut events = Vec::new();
    for (line_number, line) in contents.lines().enumerate() {
        let signed = SignedPermissionHistoryEvent::decode(line).map_err(|error| {
            ApprovalError(format!(
                "permission history line {} is invalid: {error:?}",
                line_number + 1
            ))
        })?;
        let event = signed.verify(&key).map_err(|error| {
            ApprovalError(format!(
                "permission history line {} failed verification: {error:?}",
                line_number + 1
            ))
        })?;
        if event.project_id() == project_id {
            events.push(event);
        }
    }
    events.sort_by_key(VerifiedPermissionHistoryEvent::timestamp_unix_ms);
    Ok(events)
}

/// Notes what was approved or revoked for one version of a project, or for one
/// file of a program.
#[allow(clippy::too_many_arguments)] // One for each field of the event.
pub(crate) fn append_history_event(
    security_directory: &Path,
    (project_id, manifest_digest): (&str, &str),
    action: PermissionHistoryAction,
    capability: &str,
    resource: &str,
    requester: &str,
    actor: &str,
) -> Result<(), ApprovalError> {
    use std::fs::OpenOptions;

    let key = read_secure_key(&security_directory.join("permissions.key"))?;
    let timestamp_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| ApprovalError(format!("system clock is invalid: {error}")))?
        .as_millis();
    let event = SignedPermissionHistoryEvent::sign(
        project_id,
        manifest_digest,
        timestamp_unix_ms,
        action,
        capability,
        resource,
        requester,
        actor,
        &key,
    )
    .map_err(|error| ApprovalError(format!("could not sign permission history: {error:?}")))?;
    let encoded = format!(
        "{}\n",
        event
            .encode()
            .map_err(|error| ApprovalError(format!("could not encode history event: {error:?}")))?
    );
    let directory = history_directory(security_directory);
    ensure_private_directory(&directory)?;
    let path = history_path(security_directory, project_id);
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = private_storage::append(&options, &path)
        .map_err(|error| ApprovalError(format!("could not write permission history: {error}")))?;
    file.write_all(encoded.as_bytes())
        .and_then(|()| file.sync_data())
        .map_err(|error| ApprovalError(format!("could not save permission history: {error}")))
}

fn history_directory(security_directory: &Path) -> PathBuf {
    security_directory.join("approval-history")
}

fn history_path(security_directory: &Path, project_id: &str) -> PathBuf {
    history_directory(security_directory).join(format!("{project_id}.jsonl"))
}

pub(crate) fn ensure_private_directory(path: &Path) -> Result<(), ApprovalError> {
    private_storage::create_dir_all(path)
        .map_err(|error| ApprovalError(format!("could not create permission storage: {error}")))?;
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| ApprovalError(format!("could not inspect permission storage: {error}")))?;
    if !metadata.file_type().is_dir() {
        return Err(ApprovalError(
            "permission storage path must be a real directory".into(),
        ));
    }
    private_storage::verify(path).map_err(|error| ApprovalError(error.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(ApprovalError(
                "permission storage is not owned by the current user".into(),
            ));
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).map_err(
            |error| ApprovalError(format!("could not secure permission storage: {error}")),
        )?;
    }
    Ok(())
}

/// Returns trusted launcher metadata for the generated runtime. Environment
/// values are installed by the CLI after removing inherited Zirk values so
/// the child cannot accidentally borrow another project's identity.
pub fn runtime_environment_for_path(
    path: &Path,
) -> Result<Option<BTreeMap<String, String>>, ApprovalError> {
    if project_root_for_execution_path(path).is_none() {
        return standalone_runtime_environment(path);
    }
    let context = context(path)?;
    let manifest_template = project::format_manifest(
        &project::read_manifest(&context.root.join(".zkinit")).map_err(project_error)?,
    );
    let mut package_paths = BTreeMap::<String, Vec<String>>::new();
    for node in &context.requirement_tree {
        package_paths
            .entry(node.name.clone())
            .or_default()
            .push(format!(
                "{} {} [{}] via {}",
                node.name,
                node.version,
                node.integrity,
                node.path.join(" -> ")
            ));
    }
    let requirements = context
        .effective_requires
        .iter()
        .map(|capability| capability.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let package_paths = serde_json::to_string(&package_paths)
        .map_err(|error| ApprovalError(format!("could not encode package provenance: {error}")))?;
    let mut environment = BTreeMap::new();
    let declarations = native_declarations(&context)?;
    if !declarations.is_empty() {
        let path = write_launch_declarations(&data_root()?, &context.project_id, &declarations)?;
        environment.insert(
            "ZIRK_RUNTIME_NATIVE_DECLARATIONS_FILE".into(),
            path.display().to_string(),
        );
    }
    environment.insert("ZIRK_RUNTIME_PROJECT_ID".into(), context.project_id);
    environment.insert(
        "ZIRK_RUNTIME_MANIFEST_DIGEST".into(),
        context.manifest_digest,
    );
    environment.insert("ZIRK_RUNTIME_PROJECT_NAME".into(), context.project_name);
    environment.insert(
        "ZIRK_RUNTIME_PROJECT_ROOT".into(),
        context.root.display().to_string(),
    );
    environment.insert(
        "ZIRK_RUNTIME_MANIFEST".into(),
        context.root.join(".zkinit").display().to_string(),
    );
    environment.insert("ZIRK_RUNTIME_REQUIRES".into(), requirements);
    environment.insert("ZIRK_RUNTIME_PACKAGE_PATHS".into(), package_paths);
    environment.insert("ZIRK_RUNTIME_MANIFEST_TEMPLATE".into(), manifest_template);
    environment.insert(
        "ZIRK_RUNTIME_SECURITY_DIR".into(),
        data_root()?.display().to_string(),
    );
    Ok(Some(environment))
}

fn standalone_runtime_environment(
    source_path: &Path,
) -> Result<Option<BTreeMap<String, String>>, ApprovalError> {
    if source_path
        .extension()
        .is_none_or(|extension| extension != "zrk")
    {
        return Ok(None);
    }
    let source_path = source_path.canonicalize().map_err(|error| {
        ApprovalError(format!(
            "could not resolve standalone source `{}`: {error}",
            source_path.display()
        ))
    })?;
    let (root, manifest) = standalone_manifest(&source_path)?;
    let manifest_template = project::format_manifest(&manifest);
    let mut fingerprint = Sha256::new();
    fingerprint.update(b"zirk-permission-approval-v2\0");
    digest_field(&mut fingerprint, manifest_template.as_bytes());
    let manifest_digest = format!("{:x}", fingerprint.finalize());
    let package_paths = serde_json::to_string(&BTreeMap::<String, Vec<String>>::new())
        .map_err(|error| ApprovalError(format!("could not encode package provenance: {error}")))?;
    let mut environment = BTreeMap::new();
    environment.insert("ZIRK_RUNTIME_PROJECT_ID".into(), script_id(&source_path));
    environment.insert("ZIRK_RUNTIME_MANIFEST_DIGEST".into(), manifest_digest);
    environment.insert("ZIRK_RUNTIME_PROJECT_NAME".into(), manifest.name);
    environment.insert(
        "ZIRK_RUNTIME_PROJECT_ROOT".into(),
        root.display().to_string(),
    );
    environment.insert(
        "ZIRK_RUNTIME_MANIFEST".into(),
        root.join(".zkinit").display().to_string(),
    );
    environment.insert("ZIRK_RUNTIME_REQUIRES".into(), String::new());
    environment.insert("ZIRK_RUNTIME_PACKAGE_PATHS".into(), package_paths);
    environment.insert("ZIRK_RUNTIME_MANIFEST_TEMPLATE".into(), manifest_template);
    environment.insert(
        "ZIRK_RUNTIME_SECURITY_DIR".into(),
        data_root()?.display().to_string(),
    );
    Ok(Some(environment))
}

/// The directory of a script that belongs to no project, and the manifest
/// written there once one of its permissions is approved.
fn standalone_manifest(script: &Path) -> Result<(PathBuf, ProjectManifest), ApprovalError> {
    let root = script
        .parent()
        .ok_or_else(|| ApprovalError("standalone source has no parent directory".into()))?
        .to_path_buf();
    let entry = script
        .file_name()
        .map(PathBuf::from)
        .ok_or_else(|| ApprovalError("standalone source has no file name".into()))?;
    let directory = root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("project");
    let slug = normalize_project_slug(directory);
    let manifest = ProjectManifest {
        name: format!("local.{slug}"),
        version: "0.1.0".into(),
        kind: ProjectKind::Application,
        authors: Vec::new(),
        description: None,
        license: None,
        entry,
        package_root: None,
        source_roots: vec![PathBuf::from(".")],
        build_targets: Vec::new(),
        dependencies: BTreeMap::new(),
        dev_dependencies: BTreeMap::new(),
        globals: BTreeMap::new(),
        requires: BTreeSet::new(),
        resources: BTreeMap::new(),
        spans: Default::default(),
        environment_permissions: Default::default(),
        network_permissions: Default::default(),
    };
    Ok((root, manifest))
}

/// The script `start` names when `manifest` was only written to record the
/// permissions of a script. Such a manifest makes its directory no project:
/// each script there has its own approvals. A directory stands for the entry of
/// its manifest. A manifest that says anything else is a project, and all of
/// its files share one approval.
fn standalone_script(start: &Path, root: &Path, manifest: &ProjectManifest) -> Option<PathBuf> {
    let entry = root.join(&manifest.entry);
    let (_, mut generated) = standalone_manifest(&entry).ok()?;
    if !manifest.name.starts_with("local.") {
        return None;
    }
    // The directory can have been renamed since.
    generated.name.clone_from(&manifest.name);
    generated.requires.clone_from(&manifest.requires);
    generated.resources.clone_from(&manifest.resources);
    if project::format_manifest(&generated) != project::format_manifest(manifest) {
        return None;
    }
    let script = if start
        .extension()
        .is_some_and(|extension| extension == "zrk")
        && !start.is_dir()
    {
        start.to_path_buf()
    } else {
        entry
    };
    Some(script.canonicalize().unwrap_or(script))
}

fn normalize_project_slug(value: &str) -> String {
    let mut slug = String::new();
    let mut separator = false;
    for character in value.chars() {
        if character.is_ascii_alphanumeric() {
            if separator && !slug.is_empty() {
                slug.push('-');
            }
            slug.push(character.to_ascii_lowercase());
            separator = false;
        } else {
            separator = true;
        }
    }
    if slug.is_empty() {
        "project".into()
    } else {
        slug
    }
}

fn digest_field(digest: &mut Sha256, bytes: &[u8]) {
    digest.update((bytes.len() as u64).to_be_bytes());
    digest.update(bytes);
}

fn digest_path_field(digest: &mut Sha256, path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        digest_field(digest, path.as_os_str().as_bytes());
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let encoded = path
            .as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        digest_field(digest, &encoded);
    }
    #[cfg(not(any(unix, windows)))]
    {
        digest_field(digest, path.to_string_lossy().as_bytes());
    }
}

fn project_id(root: &Path, name: &str) -> String {
    let mut identity = Sha256::new();
    identity.update(b"zirk-permission-project-v3\0");
    digest_path_field(&mut identity, root);
    digest_field(&mut identity, name.as_bytes());
    format!("{:x}", identity.finalize())
}

/// Identifies a script outside a project by its own path, so that approving one
/// script approves nothing for its neighbours.
fn script_id(script: &Path) -> String {
    let mut identity = Sha256::new();
    identity.update(b"zirk-permission-script-v1\0");
    digest_path_field(&mut identity, script);
    format!("{:x}", identity.finalize())
}

#[cfg(test)]
fn scopes(manifest: &ProjectManifest) -> PermissionScopes {
    let application = ResourceScopes {
        filesystem_read: Default::default(),
        filesystem_write: Default::default(),
        filesystem_metadata: Default::default(),
        environment_read: manifest.environment_permissions.read_names.clone(),
        environment_secrets: manifest.environment_permissions.secret_names.clone(),
        environment_list_names: manifest.environment_permissions.list_names,
        network_connect: manifest.network_permissions.connect_origins.clone(),
        network_listen: manifest.network_permissions.listen_addresses.clone(),
        network_udp_destinations: manifest.network_permissions.udp_destinations.clone(),
        network_udp_listen: manifest.network_permissions.udp_listen_addresses.clone(),
        network_udp_broadcast_destinations: manifest
            .network_permissions
            .udp_broadcast_destinations
            .clone(),
        network_udp_multicast_groups: manifest.network_permissions.udp_multicast_groups.clone(),
        network_local_connect: manifest.network_permissions.local_connect_endpoints.clone(),
        network_local_listen: manifest.network_permissions.local_listen_endpoints.clone(),
        network_inspect_interfaces: manifest.network_permissions.inspect_interfaces,
        process_execute: Default::default(),
        process_shell: Default::default(),
        native_call: false,
    };
    PermissionScopes {
        requesters: [(APPLICATION_REQUESTER.to_owned(), application)].into(),
        ..PermissionScopes::default()
    }
}

fn project_error(error: ProjectError) -> ApprovalError {
    ApprovalError(error.to_string())
}

/// Blanket approval was replaced by a resource-specific prompt at the
/// protected operation. Keep this entry point for a clear migration message.
pub fn approve(_start: &Path) -> Result<(), ApprovalError> {
    Err(ApprovalError(
        "blanket permission approval was removed; run the project and answer y/n when a protected operation requests an exact resource. A compiled program is approved with `zirk permissions approve <program>`".into(),
    ))
}

/// Removes the saved approval for this project without changing its manifest.
pub fn revoke(start: &Path) -> Result<(), ApprovalError> {
    revoke_in(start, &data_root()?)
}

/// Removes a project approval from an explicit security directory.
pub fn revoke_in(start: &Path, security_directory: &Path) -> Result<(), ApprovalError> {
    let context = context(start)?;
    // A running program may be saving an approval; without the directory there
    // is nothing to wait for.
    let _lock = match private_storage::lock(security_directory) {
        Ok(lock) => Some(lock),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(ApprovalError(format!(
                "could not lock the permission approvals: {error}"
            )));
        }
    };
    let consent = load_consent_state(&context, security_directory)?;
    let grant_path = grant_path(
        &security_directory.join("permissions.key"),
        &context.project_id,
    );
    match std::fs::remove_file(declarations_record_path(
        security_directory,
        &context.project_id,
    )) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(ApprovalError(format!(
                "could not remove the native declarations record: {error}"
            )));
        }
    }
    match std::fs::remove_file(&grant_path) {
        Ok(()) => {
            let mut revoked = match consent {
                ConsentState::Current(scopes) => scope_entries(&scopes),
                ConsentState::Missing | ConsentState::Stale => Vec::new(),
            };
            if revoked.is_empty() {
                revoked.push(ScopeEntry {
                    requester: "project-level approval record".into(),
                    capability: "permissions.revoke".into(),
                    resource: "stale or unverified project approval record".into(),
                });
            }
            let actor = current_user();
            for entry in revoked {
                if let Err(error) = append_history_event(
                    security_directory,
                    (&context.project_id, &context.manifest_digest),
                    PermissionHistoryAction::Revoked,
                    &entry.capability,
                    &entry.resource,
                    &requester_label(&context.project_name, &entry.requester),
                    &actor,
                ) {
                    eprintln!("warning: approval was revoked but history was not updated: {error}");
                }
            }
            println!(
                "Permission approval revoked for {}.",
                escape_display(&context.project_name)
            );
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            println!(
                "No saved permission approval exists for {}.",
                escape_display(&context.project_name)
            );
        }
        Err(error) => {
            return Err(ApprovalError(format!(
                "could not revoke permission approval: {error}"
            )));
        }
    }
    Ok(())
}

/// Removes only the approvals of `name`: the project itself or one of its
/// packages.
pub fn revoke_only(start: &Path, name: &str) -> Result<(), ApprovalError> {
    revoke_only_in(start, name, &data_root()?)
}

/// Like [`revoke_only`], from an explicit security directory.
pub fn revoke_only_in(
    start: &Path,
    name: &str,
    security_directory: &Path,
) -> Result<(), ApprovalError> {
    let context = context(start)?;
    let is_package = (context.requirement_tree.iter()).any(|node| node.name == name);
    if !is_package && name != context.project_name {
        return Err(ApprovalError(format!(
            "`{}` is not `{}` or one of its packages",
            escape_display(name),
            escape_display(&context.project_name)
        )));
    }
    let requester = if is_package {
        name
    } else {
        APPLICATION_REQUESTER
    };
    let nothing = || {
        println!(
            "No saved permission approval exists for {}.",
            escape_display(name)
        );
        Ok(())
    };
    let _lock = match private_storage::lock(security_directory) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return nothing(),
        Err(error) => {
            return Err(ApprovalError(format!(
                "could not lock the permission approvals: {error}"
            )));
        }
    };
    let mut scopes = match load_consent_state(&context, security_directory)? {
        ConsentState::Current(scopes) => *scopes,
        ConsentState::Missing => return nothing(),
        ConsentState::Stale => {
            return Err(ApprovalError(
                "the saved approval is for another version of the project; revoke the whole project"
                    .into(),
            ));
        }
    };
    let revoked = scope_entries(&scopes)
        .into_iter()
        .filter(|entry| entry.requester == requester)
        .collect::<Vec<_>>();
    if revoked.is_empty() {
        return nothing();
    }
    scopes.requesters.remove(requester);
    (scopes.filesystem_operations).retain(|scope| scope.requester != requester);
    let key_path = security_directory.join("permissions.key");
    let encoded = SignedPermissionGrant::sign(
        context.project_id.clone(),
        context.manifest_digest.clone(),
        scopes,
        &read_secure_key(&key_path)?,
    )
    .and_then(|signed| signed.encode())
    .map_err(|error| ApprovalError(format!("could not sign the approvals: {error:?}")))?;
    let path = grant_path(&key_path, &context.project_id);
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    private_storage::write(&temporary, encoded.as_bytes())
        .and_then(|()| std::fs::rename(&temporary, &path))
        .map_err(|error| {
            let _ = std::fs::remove_file(&temporary);
            ApprovalError(format!("could not revoke permission approval: {error}"))
        })?;
    let actor = current_user();
    for entry in revoked {
        if let Err(error) = append_history_event(
            security_directory,
            (&context.project_id, &context.manifest_digest),
            PermissionHistoryAction::Revoked,
            &entry.capability,
            &entry.resource,
            &requester_label(&context.project_name, &entry.requester),
            &actor,
        ) {
            eprintln!("warning: approval was revoked but history was not updated: {error}");
        }
    }
    println!("Permission approval revoked for {}.", escape_display(name));
    Ok(())
}

/// Returns the exact signed approval token for a project. Missing approval is
/// deliberately `None`, which leaves all runtime operations fail-closed.
pub fn verified_token(start: &Path) -> Result<Option<String>, ApprovalError> {
    verified_token_in(start, &data_root()?)
}

/// Loads a project token from an explicit security directory. Kept public for
/// the launcher integration tests, which isolate approval state from the
/// developer's actual per-user installation.
pub fn verified_token_in(
    start: &Path,
    security_directory: &Path,
) -> Result<Option<String>, ApprovalError> {
    let context = context(start)?;
    if context.project_kind != ProjectKind::Application {
        return Ok(None);
    }
    let key_path = security_directory.join("permissions.key");
    let key = match std::fs::symlink_metadata(&key_path) {
        Ok(_) => read_secure_key(&key_path)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ApprovalError(format!(
                "could not inspect approval key: {error}"
            )));
        }
    };
    let grant_path = grant_path(&key_path, &context.project_id);
    let encoded = match private_storage::read_to_string(&grant_path) {
        Ok(encoded) => encoded,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(ApprovalError(format!(
                "could not read the saved permission approval: {error}"
            )));
        }
    };
    let signed = match SignedPermissionGrant::decode(&encoded) {
        Ok(signed) => signed,
        // A record that names no requester grants nothing; the protected
        // operation asks again and replaces it.
        Err(GrantVerificationError::UnsupportedVersion) => return Ok(None),
        Err(error) => {
            return Err(ApprovalError(format!(
                "saved permission approval is invalid: {error:?}"
            )));
        }
    };
    let verified = signed.verify(&key).map_err(|error| {
        ApprovalError(format!(
            "saved permission approval failed verification: {error:?}"
        ))
    })?;
    if verified.project_id() != context.project_id
        || verified.manifest_digest() != context.manifest_digest
    {
        return Ok(None);
    }
    Ok(Some(encoded))
}

/// Creates the child runtime's authenticated grant token for `zirk run`.
/// Projects with missing/stale approval receive no token and stay denied.
pub fn runtime_token_for_path(path: &Path) -> Result<Option<String>, ApprovalError> {
    if project_root_for_execution_path(path).is_none() {
        return Ok(None);
    }
    verified_token(path)
}

fn project_root_for_execution_path(path: &Path) -> Option<PathBuf> {
    if path.is_dir() || path.file_name().is_some_and(|name| name == ".zkinit") {
        return Some(path.to_path_buf());
    }
    if path.extension().is_none_or(|extension| extension != "zrk") {
        return None;
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    parent
        .ancestors()
        .find(|directory| directory.join(".zkinit").is_file())
        .map(Path::to_path_buf)
}

pub fn print_scopes(project_name: &str, scopes: &PermissionScopes) {
    for entry in scope_entries(scopes) {
        println!(
            "  {}: {} (requester: {})",
            entry.capability,
            escape_display(&entry.resource),
            escape_display(&requester_label(project_name, &entry.requester))
        );
    }
}

pub(crate) fn current_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "current user".into())
}

pub(crate) fn data_root() -> Result<PathBuf, ApprovalError> {
    #[cfg(windows)]
    let root = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .ok_or_else(|| ApprovalError("LOCALAPPDATA is not set".into()))?
        .join("Zirk");
    #[cfg(not(windows))]
    let root = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| ApprovalError("HOME is not set".into()))?
        .join(".local/share/zirk");
    Ok(root.join("security"))
}

pub(crate) fn read_secure_key(path: &Path) -> Result<Vec<u8>, ApprovalError> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| ApprovalError(format!("could not inspect approval key: {error}")))?;
    if !metadata.file_type().is_file() {
        return Err(ApprovalError("approval key is not a regular file".into()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0 || metadata.uid() != unsafe { libc::geteuid() } {
            return Err(ApprovalError(
                "approval key permissions are not private to the current user".into(),
            ));
        }
    }
    let key = private_storage::read(path)
        .map_err(|error| ApprovalError(format!("could not read approval key: {error}")))?;
    if key.len() != 32 {
        return Err(ApprovalError("approval key has an invalid length".into()));
    }
    Ok(key)
}

#[cfg(all(test, unix))]
fn secure_directory(_path: &Path) -> Result<(), ApprovalError> {
    let metadata = std::fs::symlink_metadata(_path)
        .map_err(|error| ApprovalError(format!("could not inspect permission storage: {error}")))?;
    if !metadata.file_type().is_dir() {
        return Err(ApprovalError(
            "permission storage must be a real directory, not a symbolic link".into(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(ApprovalError(
                "permission storage is not owned by the current user".into(),
            ));
        }
        std::fs::set_permissions(_path, std::fs::Permissions::from_mode(0o700)).map_err(
            |error| ApprovalError(format!("could not secure permission storage: {error}")),
        )?;
    }
    Ok(())
}

fn grant_path(key_path: &Path, project_id: &str) -> PathBuf {
    key_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("approvals")
        .join(format!("{project_id}.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_saved_scope_is_listed() {
        let one = |value: &str| std::collections::BTreeSet::from([value.to_owned()]);
        // Without `..`, so a new field must be added here and to the listing.
        let resources = ResourceScopes {
            filesystem_read: one("/a"),
            filesystem_write: one("/b"),
            filesystem_metadata: one("/c"),
            environment_read: one("D"),
            environment_secrets: one("E"),
            environment_list_names: true,
            network_connect: one("https://f:443"),
            network_listen: one("tcp://g:1"),
            network_udp_destinations: one("udp://h:2"),
            network_udp_broadcast_destinations: one("udp://255.255.255.255:3"),
            network_udp_listen: one("udp://i:4"),
            network_udp_multicast_groups: one("224.0.0.1"),
            network_local_connect: one("/j"),
            network_local_listen: one("/k"),
            network_inspect_interfaces: true,
            process_execute: one("l"),
            process_shell: one("m"),
            native_call: true,
        };
        let mut scopes = PermissionScopes::default();
        *scopes.of_mut(APPLICATION_REQUESTER) = resources;
        let entries = scope_entries(&scopes);
        assert_eq!(entries.len(), 18);
        assert!(entries.iter().any(|entry| {
            entry.capability == "network.udp.send"
                && entry.resource == "udp://255.255.255.255:3 [broadcast]"
        }));
    }

    #[test]
    fn operation_scopes_are_visible_with_extent_and_requester() {
        let scopes = PermissionScopes {
            filesystem_operations: [
                zirk_runtime_core::permission_grant::FilesystemOperationScope {
                    capability: "filesystem.read".into(),
                    operation: "directory.walk".into(),
                    requester: "example.parser".into(),
                    resource: "/tmp/project/data".into(),
                    extent: FilesystemScopeExtent::Descendants,
                },
            ]
            .into(),
            ..PermissionScopes::default()
        };

        let entries = scope_entries(&scopes);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].capability, "filesystem.read");
        assert!(entries[0].resource.contains("directory.walk"));
        assert!(entries[0].resource.contains("directory and descendants"));
        assert_eq!(entries[0].requester, "example.parser");
    }

    fn write_test_key(path: &Path, key: &[u8]) {
        crate::private_storage::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, key).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn permission_project(root: &Path) -> PathBuf {
        let project = root.join("app");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/main.zrk"), "").unwrap();
        std::fs::write(
            project.join(".zkinit"),
            "project { name: \"app\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nrequires { network.connect; }\n",
        )
        .unwrap();
        project
    }

    #[test]
    fn blanket_approval_is_rejected_in_favor_of_exact_first_use_consent() {
        let error =
            approve(Path::new("unused")).expect_err("blanket approval must not mint a grant");
        assert!(error.to_string().contains("exact resource"));
    }

    #[test]
    fn manifest_permission_scopes_are_exact() {
        let manifest = project::parse_legacy_manifest(
            "project \"app\"\nkind application\npermissions {\nenvironment {\nread: { names: [\"APP_MODE\"]; during: runtime; }\nsecrets: { names: [\"DB_PASSWORD\"]; during: runtime; }\nlist_names: { during: runtime; }\n}\nnetwork {\nconnect: { origins: [\"https://api.example:443\"]; during: runtime; }\nlisten: { addresses: [\"127.0.0.1:8080\"]; during: runtime; }\n}\n}\n",
        )
        .unwrap();
        let scopes = scopes(&manifest).of(APPLICATION_REQUESTER);
        assert_eq!(scopes.environment_read, ["APP_MODE".to_owned()].into());
        assert_eq!(
            scopes.environment_secrets,
            ["DB_PASSWORD".to_owned()].into()
        );
        assert!(scopes.environment_list_names);
        assert_eq!(
            scopes.network_connect,
            ["https://api.example:443".to_owned()].into()
        );
        assert_eq!(scopes.network_listen, ["127.0.0.1:8080".to_owned()].into());
    }

    #[test]
    fn source_paths_resolve_to_their_nearest_project_manifest() {
        let root = std::env::temp_dir().join(format!(
            "zirk-permission-source-root-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        std::fs::write(root.join(".zkinit"), "project \"app\"\nkind application\n").unwrap();
        let source = root.join("src/nested/main.zrk");
        std::fs::write(&source, "fn main(): Void {}\n").unwrap();

        assert_eq!(project_root_for_execution_path(&source), Some(root.clone()));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn runtime_token_without_a_project_manifest_is_not_loaded() {
        assert!(
            runtime_token_for_path(Path::new("src/main.zrk"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn standalone_runtime_context_prepares_a_stable_application_manifest() {
        let root = std::env::temp_dir().join(format!(
            "zirk-standalone-runtime-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let source = root.join("start-here.zrk");
        std::fs::write(&source, "").unwrap();

        let environment = runtime_environment_for_path(&source).unwrap().unwrap();
        let manifest =
            project::parse_manifest(&environment["ZIRK_RUNTIME_MANIFEST_TEMPLATE"]).unwrap();
        assert_eq!(
            manifest.name,
            format!("local.{}", root.file_name().unwrap().to_string_lossy())
        );
        assert_eq!(manifest.version, "0.1.0");
        assert_eq!(manifest.kind, ProjectKind::Application);
        assert_eq!(manifest.entry, PathBuf::from("start-here.zrk"));
        assert_eq!(manifest.source_roots, [PathBuf::from(".")]);
        assert!(manifest.requires.is_empty());
        assert_eq!(environment["ZIRK_RUNTIME_PROJECT_NAME"], manifest.name);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn each_standalone_script_has_its_own_approvals() {
        let root = std::env::temp_dir().join(format!(
            "zirk-standalone-identity-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("nested")).unwrap();
        let [first, second, nested] =
            ["first.zrk", "second.zrk", "nested/first.zrk"].map(|name| root.join(name));
        for script in [&first, &second, &nested] {
            std::fs::write(script, "fn main(): Void {}\n").unwrap();
        }
        let identity = |path: &Path| {
            let environment = runtime_environment_for_path(path).unwrap().unwrap();
            (
                environment["ZIRK_RUNTIME_PROJECT_ID"].clone(),
                environment["ZIRK_RUNTIME_MANIFEST_DIGEST"].clone(),
            )
        };

        // Approving the first script writes its manifest, which changes no
        // identity: neither its own nor the one of another script.
        let before = [&first, &second, &nested].map(|script| identity(script));
        let environment = runtime_environment_for_path(&first).unwrap().unwrap();
        let generated = format!(
            "{}\nrequires {{\n    filesystem.read;\n}}\n",
            environment["ZIRK_RUNTIME_MANIFEST_TEMPLATE"].trim_end()
        );
        std::fs::write(root.join(".zkinit"), &generated).unwrap();
        assert_eq!(
            [&first, &second, &nested].map(|script| identity(script)),
            before
        );
        assert_ne!(before[0].0, before[1].0);
        assert_ne!(before[0].0, before[2].0);
        assert_ne!(before[1].0, before[2].0);
        // Editing the script keeps its approvals, and its directory names it.
        std::fs::write(&first, "fn main(): Void { }\n// edited\n").unwrap();
        assert_eq!(identity(&first), before[0]);
        assert_eq!(identity(&root), before[0]);

        // A manifest somebody wrote makes the directory one project.
        std::fs::write(root.join(".zkinit"), generated.replace("0.1.0", "0.2.0")).unwrap();
        assert_eq!(identity(&first), identity(&second));
        assert_ne!(identity(&first).0, before[0].0);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn project_identity_distinguishes_non_utf8_paths() {
        use std::os::unix::ffi::OsStringExt;

        let base = std::env::temp_dir().join(format!(
            "zirk-permission-non-utf8-path-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let first = base.join(std::ffi::OsString::from_vec(b"project-\xff".to_vec()));
        let second = base.join(std::ffi::OsString::from_vec(b"project-\xfe".to_vec()));
        // Some supported filesystems reject invalid UTF-8 names, so exercise
        // the canonical identity encoder directly without creating the paths.
        assert_ne!(project_id(&first, "same"), project_id(&second, "same"));
    }

    #[test]
    fn missing_approval_key_means_no_token_not_launcher_failure() {
        let base = std::env::temp_dir().join(format!(
            "zirk-permission-no-key-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let project = base.join("project");
        let security = base.join("security");
        std::fs::create_dir_all(&project).unwrap();
        crate::private_storage::create_dir_all(&security).unwrap();
        std::fs::write(
            project.join(".zkinit"),
            "project { name: \"app\"; version: \"0.1.0\"; type: application; }\n",
        )
        .unwrap();

        assert_eq!(verified_token_in(&project, &security).unwrap(), None);

        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn dependency_requirements_are_transitive_and_invalidate_saved_approval() {
        let base = std::env::temp_dir().join(format!(
            "zirk-permission-dependency-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let app = base.join("app");
        let direct = app.join("vendor/direct");
        let nested = direct.join("vendor/nested");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::create_dir_all(direct.join("src")).unwrap();
        std::fs::create_dir_all(nested.join("src")).unwrap();
        std::fs::write(app.join("src/main.zrk"), "").unwrap();
        std::fs::write(direct.join("src/package.zrk"), "").unwrap();
        std::fs::write(nested.join("src/package.zrk"), "").unwrap();
        std::fs::write(
            app.join(".zkinit"),
            "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.direct: { from: \"path:vendor/direct\"; } }\nrequires { environment.read; }\n",
        )
        .unwrap();
        std::fs::write(
            direct.join(".zkinit"),
            "project { name: \"acme.direct\"; version: \"1.0.0\"; type: package; }\ndependencies { acme.nested: { from: \"path:vendor/nested\"; } }\nrequires { secrets.read; }\n",
        )
        .unwrap();
        std::fs::write(
            nested.join(".zkinit"),
            "project { name: \"acme.nested\"; version: \"1.0.0\"; type: package; }\nrequires { network.connect; }\n",
        )
        .unwrap();

        fn write_lock(root: &Path, dep_root: &Path, name: &str, locator: &str) {
            let package_manifest = project::read_manifest(&dep_root.join(".zkinit")).unwrap();
            let hash = project::package_integrity_hash(dep_root, &package_manifest).unwrap();
            let package = project::LockedPackage {
                name: name.into(),
                version: package_manifest.version,
                source: "local".into(),
                locator: locator.into(),
                revision: None,
                registry_identity: None,
                signing_key_id: None,
                hash,
                package_root: "src/package.zrk".into(),
            };
            std::fs::write(
                root.join("zirk.lock"),
                project::format_lockfile(&project::Lockfile {
                    packages: [(package.name.clone(), package)].into(),
                }),
            )
            .unwrap();
        }
        write_lock(&app, &direct, "acme.direct", "path:vendor/direct");
        write_lock(&direct, &nested, "acme.nested", "path:vendor/nested");

        let approval = context(&app).unwrap();
        assert_eq!(approval.requirement_tree.len(), 2);

        let original_digest = approval.manifest_digest;
        let mut changed_nested_manifest = std::fs::read_to_string(nested.join(".zkinit")).unwrap();
        changed_nested_manifest =
            changed_nested_manifest.replace("network.connect", "network.listen");
        std::fs::write(nested.join(".zkinit"), changed_nested_manifest).unwrap();
        assert!(context(&app).is_err(), "the lock covers the manifest");
        write_lock(&direct, &nested, "acme.nested", "path:vendor/nested");
        assert_ne!(context(&app).unwrap().manifest_digest, original_digest);

        std::fs::remove_dir_all(base).unwrap();
    }

    /// A directory of its own for one test, removed at the end.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("zirk-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn package(root: &Path, name: &str, dependencies: &[&str], source: &str) {
        let kind = if name == "app" && root.ends_with("root") {
            "application"
        } else {
            "package"
        };
        let entry = if kind == "package" { "package" } else { "main" };
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join(format!("src/{entry}.zrk")), source).unwrap();
        let dependencies = dependencies
            .iter()
            .map(|name| format!("{name}: {{ from: \"path:../{name}\"; }}"))
            .collect::<Vec<_>>()
            .join(" ");
        std::fs::write(
            root.join(".zkinit"),
            format!(
                "project {{ name: \"{name}\"; version: \"1.0.0\"; type: {kind}; }}\ndependencies {{ {dependencies} }}\n"
            ),
        )
        .unwrap();
    }

    fn lock(base: &Path, root: &Path, names: &[&str]) {
        let packages = names
            .iter()
            .map(|name| {
                let directory = base.join(name);
                let manifest = project::read_manifest(&directory.join(".zkinit")).unwrap();
                let hash = project::package_integrity_hash(&directory, &manifest).unwrap();
                let package = project::LockedPackage {
                    name: (*name).into(),
                    version: "1.0.0".into(),
                    source: "local".into(),
                    locator: format!("path:../{name}"),
                    revision: None,
                    registry_identity: None,
                    signing_key_id: None,
                    hash,
                    package_root: "src/package.zrk".into(),
                };
                ((*name).to_owned(), package)
            })
            .collect();
        std::fs::write(
            root.join("zirk.lock"),
            project::format_lockfile(&project::Lockfile { packages }),
        )
        .unwrap();
    }

    #[test]
    fn a_shared_dependency_is_walked_once() {
        let base = Scratch::new("shared-dependency");
        let layers = (0..24)
            .map(|layer| [format!("a{layer}"), format!("b{layer}")])
            .collect::<Vec<_>>();
        for layer in (0..layers.len()).rev() {
            let next = layers.get(layer + 1);
            let next = next.map_or(vec![], |pair| vec![&*pair[0], &*pair[1]]);
            for name in &layers[layer] {
                package(&base.path().join(name), name, &next, "");
            }
            for name in &layers[layer] {
                if !next.is_empty() {
                    lock(base.path(), &base.path().join(name), &next);
                }
            }
        }
        let root = base.path().join("root");
        package(&root, "app", &["a0", "b0"], "");
        lock(base.path(), &root, &["a0", "b0"]);

        // One entry for each declared dependency, not for each path to it.
        assert_eq!(context(&root).unwrap().requirement_tree.len(), 2 + 23 * 4);
    }

    #[test]
    fn a_dependency_named_like_the_application_does_not_hide_its_own() {
        let base = Scratch::new("application-name");
        package(&base.path().join("inner"), "inner", &[], "");
        package(&base.path().join("app"), "app", &["inner"], "");
        lock(base.path(), &base.path().join("app"), &["inner"]);
        let root = base.path().join("root");
        package(&root, "app", &["app"], "");
        lock(base.path(), &root, &["app"]);

        let context = context(&root).unwrap();
        let names = context.requirement_tree.iter().map(|node| &*node.name);
        assert_eq!(names.collect::<Vec<_>>(), ["app", "inner"]);
    }

    #[test]
    fn native_functions_are_listed_wherever_the_package_imports_them() {
        let base = Scratch::new("native-imports");
        let root = base.path().join("package");
        for directory in ["src", "target", ".hidden", "nested", "unused/target"] {
            std::fs::create_dir_all(root.join(directory)).unwrap();
        }
        std::fs::write(root.join("nested/.zkinit"), "").unwrap();
        std::fs::write(
            root.join("src/package.zrk"),
            "import { a } from \"../target/one\";\nimport { b } from \"../nested/three\";\nshare mod six from \"../target/six\";\n",
        )
        .unwrap();
        std::fs::write(
            root.join("target/one.zrk"),
            "import { c } from \"../.hidden/two\";\nextern \"C\" fn one(): Int32;\n",
        )
        .unwrap();
        for (file, name) in [
            (".hidden/two.zrk", "two"),
            ("nested/three.zrk", "three"),
            ("target/six.zrk", "six"),
            ("unused/target/four.zrk", "four"),
        ] {
            std::fs::write(
                root.join(file),
                format!("extern \"C\" fn {name}(): Int32;\n"),
            )
            .unwrap();
        }
        let outside = base.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("five.zrk"), "extern \"C\" fn five(): Int32;\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();

        let mut functions = BTreeSet::new();
        collect_externs(&root, Path::new("src/package.zrk"), &mut functions).unwrap();
        assert_eq!(
            functions.iter().map(String::as_str).collect::<Vec<_>>(),
            ["one", "six", "three", "two"]
        );
    }

    #[test]
    fn errors_show_terminal_controls_instead_of_sending_them() {
        let manifest = "project { \"\\u001b[2J\\u000aok\": 1; \"\\u001b[2J\\u000aok\": 2; }";
        let error = project::parse_manifest(manifest).unwrap_err();
        assert!(!error.0.contains(['\u{1b}', '\n']), "{:?}", error.0);
        let shown = ApprovalError("a\u{1b}[2J".into()).to_string();
        assert!(!shown.contains('\u{1b}'));
    }

    #[test]
    fn bulk_approval_is_unavailable_for_every_project_kind() {
        let error = approve(Path::new("unused")).unwrap_err();
        assert!(error.to_string().contains("exact resource"));
    }

    #[test]
    fn consent_diff_and_revocation_use_only_the_current_signed_record() {
        let base = std::env::temp_dir().join(format!(
            "zirk-permission-diff-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let project = permission_project(&base);
        let security = base.join("security");
        std::fs::create_dir_all(security.join("approvals")).unwrap();
        let key = [42; 32];
        write_test_key(&security.join("permissions.key"), &key);
        let context = context(&project).unwrap();
        let mut scopes = PermissionScopes::default();
        scopes.of_mut(APPLICATION_REQUESTER).network_connect =
            ["https://api.example:443".to_owned()].into();
        let signed = SignedPermissionGrant::sign(
            context.project_id.clone(),
            context.manifest_digest.clone(),
            scopes.clone(),
            &key,
        )
        .unwrap();
        std::fs::write(
            grant_path(&security.join("permissions.key"), &context.project_id),
            signed.encode().unwrap(),
        )
        .unwrap();

        assert!(matches!(
            load_consent_state(&context, &security).unwrap(),
            ConsentState::Current(scopes)
                if scopes
                    .of(APPLICATION_REQUESTER)
                    .network_connect
                    .contains("https://api.example:443")
        ));
        let entries = scope_entries(&scopes);
        assert!(entries.iter().any(|entry| {
            entry.requester == APPLICATION_REQUESTER
                && entry.capability == "network.connect"
                && entry.resource == "https://api.example:443"
        }));

        revoke_in(&project, &security).unwrap();
        assert!(matches!(
            load_consent_state(&context, &security).unwrap(),
            ConsentState::Missing
        ));
        let events = read_history(&context.project_id, &security).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action(), PermissionHistoryAction::Revoked);
        assert_eq!(events[0].capability(), "network.connect");
        assert_eq!(events[0].resource(), "https://api.example:443");

        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_record_without_requesters_grants_nothing_and_does_not_block_the_launch() {
        let base = std::env::temp_dir().join(format!(
            "zirk-permission-unkeyed-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let project = permission_project(&base);
        let security = base.join("security");
        std::fs::create_dir_all(security.join("approvals")).unwrap();
        let key_path = security.join("permissions.key");
        write_test_key(&key_path, &[42; 32]);
        let context = context(&project).unwrap();
        // The record shape written before approvals named their requester.
        let record = format!(
            r#"{{"schema_version":4,"project_id":"{}","manifest_digest":"{}","scopes":{{"environment_read":[],"environment_secrets":[],"environment_list_names":false,"network_connect":["https://api.example:443"],"network_listen":[]}},"mac":"00"}}"#,
            context.project_id, context.manifest_digest,
        );
        std::fs::write(grant_path(&key_path, &context.project_id), record).unwrap();

        assert_eq!(verified_token_in(&project, &security).unwrap(), None);
        assert!(matches!(
            load_consent_state(&context, &security).unwrap(),
            ConsentState::Stale
        ));

        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn permission_storage_refuses_symbolic_link_directories() {
        let base =
            std::env::temp_dir().join(format!("zirk-permission-link-{}", std::process::id()));
        let target = base.join("target");
        let link = base.join("link");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&target).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(secure_directory(&link).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }
}
