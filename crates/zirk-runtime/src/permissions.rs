//! Runtime verification of launcher-issued project permission grants.

use crate::private_storage;
use std::collections::BTreeSet;
use std::ffi::{CStr, c_char};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::{Mutex, OnceLock, RwLock};

use zirk_runtime_core::display::escape_display;
use zirk_runtime_core::network_policy::{EffectiveNetworkGrant, NetworkPolicyError};
use zirk_runtime_core::permission_grant::{
    APPLICATION_REQUESTER, DeclaredPermission, FOLDER_OPERATION, FilesystemOperationScope,
    FilesystemScopeExtent, LIBRARY_WARNING, NATIVE_RESOURCE, PRIVATE_PREFIX,
    PermissionHistoryAction, PermissionScopes, ResourceScopes, SignedPermissionGrant,
    SignedPermissionHistoryEvent, VerifiedPermissionGrant, library_resource, named_folder,
    native_library, private_origin, resource_problem,
};

use zirk_runtime_core::program_permissions::{ProgramList, requests_text};

use crate::filesystem::paths;

mod program;

const RUNTIME_GRANT_ENV: &str = "ZIRK_RUNTIME_PERMISSION_GRANT";
static VERIFIED_GRANT: OnceLock<Option<VerifiedPermissionGrant>> = OnceLock::new();
static LIVE_SCOPES: OnceLock<RwLock<PermissionScopes>> = OnceLock::new();
static PROMPT_LOCK: Mutex<()> = Mutex::new(());
static WARNED_DENIALS: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();
/// What the user refused when the program started, for as long as it runs.
static REFUSED: OnceLock<Vec<DeclaredPermission>> = OnceLock::new();
/// Whether everything is allowed, as the person asked when it started.
static ALLOW_ALL: OnceLock<bool> = OnceLock::new();
const ALLOW_ALL_ENV: &str = "ZIRK_ALLOW_ALL";
/// The name of a program that started without the launcher.
static PROGRAM_NAME: OnceLock<String> = OnceLock::new();
static NEXT_TEMP_FILE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(crate) use crate::context::requester::{
    Requester, capture as capture_active_requester, with as with_active_requester,
};

/// Makes `requester` the active package and returns the previous one.
///
/// # Safety
/// `requester` is null or a NUL-terminated string that lives for the rest of
/// the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_permission_requester_swap(
    requester: *const c_char,
) -> *const c_char {
    crate::context::requester::swap(requester)
}

pub(crate) fn active_requester() -> String {
    let requester = capture_active_requester().as_ptr();
    if requester.is_null() {
        return APPLICATION_REQUESTER.into();
    }
    // SAFETY: non-null values are static NUL-terminated strings.
    unsafe { CStr::from_ptr(requester) }
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
pub(crate) fn set_active_requester(value: &'static CStr) {
    crate::context::requester::swap(value.as_ptr());
}

/// Returns a project grant only when the signed token from the trusted
/// launcher verifies with the user-owned approval key. Missing, malformed,
/// or stale tokens all mean no authority.
pub fn verified_grant() -> Option<&'static VerifiedPermissionGrant> {
    VERIFIED_GRANT.get_or_init(load_verified_grant).as_ref()
}

/// The project and the manifest that the launcher signed for, both empty in a
/// program that runs without it. It tells apart what belongs to each project
/// and grants nothing.
pub(crate) fn project_identity() -> (&'static str, &'static str) {
    verified_grant().map_or(("", ""), |grant| {
        (grant.project_id(), grant.manifest_digest())
    })
}

/// Builds a network policy from the signed approvals of the active requester
/// only. Transports keep it, so redirects, DNS answers and reconnects are
/// checked against the same requester.
pub fn current_network_grant() -> Result<Arc<EffectiveNetworkGrant>, NetworkPolicyError> {
    network_grant_from_scopes(&current_scopes().of(&active_requester()))
}

pub fn network_grant_for(
    capability: &str,
    resource: &str,
) -> Result<Arc<EffectiveNetworkGrant>, NetworkPolicyError> {
    if request_resource(capability, resource) {
        current_network_grant()
    } else {
        Err(NetworkPolicyError::PermissionDenied)
    }
}

/// Requests an exact HTTP destination and, when configured, the exact proxy
/// origin before creating the immutable grant used by the transport.
pub fn network_grant_for_http_request(
    origin: &str,
    proxy_origin: Option<&str>,
) -> Result<Arc<EffectiveNetworkGrant>, NetworkPolicyError> {
    let mut grant = network_grant_for("network.connect", origin)?;
    if let Some(proxy_origin) = proxy_origin
        && proxy_origin != origin
    {
        grant = network_grant_for("network.connect", proxy_origin)?;
    }
    Ok(grant)
}

fn network_grant_from_scopes(
    scopes: &ResourceScopes,
) -> Result<Arc<EffectiveNetworkGrant>, NetworkPolicyError> {
    EffectiveNetworkGrant::from_verified_datagram_scopes(
        scopes.network_connect.iter().cloned(),
        scopes.network_listen.iter().cloned(),
        scopes.network_udp_destinations.iter().cloned(),
        scopes.network_udp_listen.iter().cloned(),
        scopes.network_udp_broadcast_destinations.iter().cloned(),
        scopes.network_udp_multicast_groups.iter().cloned(),
        scopes.network_local_connect.iter().cloned(),
        scopes.network_local_listen.iter().cloned(),
        scopes.network_inspect_interfaces,
    )
    .map(Arc::new)
}

#[cfg(test)]
fn network_grant_from_verified(
    verified: &VerifiedPermissionGrant,
) -> Result<Arc<EffectiveNetworkGrant>, NetworkPolicyError> {
    network_grant_from_scopes(&verified.scopes().of(APPLICATION_REQUESTER))
}

/// Returns the verified scopes plus approvals accepted during this process.
/// The mutable copy is process-local and is populated only by the prompt
/// broker below after the signed user-owned record has been written.
pub fn current_scopes() -> PermissionScopes {
    LIVE_SCOPES
        .get_or_init(|| {
            RwLock::new(
                verified_grant()
                    .map(|grant| grant.scopes().clone())
                    .unwrap_or_default(),
            )
        })
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// The approvals of the active requester, and nobody else's.
pub(crate) fn current_requester_scopes() -> ResourceScopes {
    current_scopes().of(&active_requester())
}

/// Whether the active requester holds a filesystem approval whose resource
/// satisfies `matches`.
#[cfg(windows)]
pub(crate) fn any_filesystem_approval(matches: impl Fn(&str) -> bool) -> bool {
    let requester = active_requester();
    let scopes = current_scopes();
    let own = scopes.of(&requester);
    [
        &own.filesystem_read,
        &own.filesystem_write,
        &own.filesystem_metadata,
    ]
    .into_iter()
    .flatten()
    .any(|resource| matches(resource))
        || scopes
            .filesystem_operations
            .iter()
            .any(|scope| scope.requester == requester && matches(&scope.resource))
}

#[cfg(test)]
pub(crate) fn replace_current_scopes_for_test(scopes: PermissionScopes) {
    let live = LIVE_SCOPES.get_or_init(|| RwLock::new(PermissionScopes::default()));
    *live
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = scopes;
}

/// Requests one concrete runtime resource. A successful response is persisted
/// before the caller proceeds to its protected host effect.
pub fn request_resource(capability: &str, resource: &str) -> bool {
    request_resource_for(&active_requester(), capability, resource)
}

/// Whether `package` may call native code, asking the user the first time.
/// Generated code calls this before a package's native call and raises
/// `PermissionDeniedError` when it answers 0.
///
/// # Safety
/// `package` must be a live Zirk string handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_native_call_check(package: *const std::ffi::c_void) -> i32 {
    // SAFETY: generated code passes a constant string handle.
    let Some(package) = (unsafe { crate::string::borrow(package) }) else {
        return 0;
    };
    // SAFETY: the handle stays live for this call.
    let package = unsafe { package.as_str() };
    // Native calls can be hot: an approved package takes no copy of the scopes.
    let approved = LIVE_SCOPES.get().is_some_and(|live| {
        live.read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requesters
            .get(package)
            .is_some_and(|scopes| scopes.native_call)
    });
    i32::from(approved || request_resource_for(package, "native.call", NATIVE_RESOURCE))
}

/// Whether `requester` may call its C library `library`, asking the first time.
/// Generated code calls this before each of its functions, and raises
/// `PermissionDeniedError` when it answers 0.
///
/// # Safety
/// Both must be live Zirk string handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_native_library_check(
    requester: *const std::ffi::c_void,
    library: *const std::ffi::c_void,
) -> i32 {
    // SAFETY: generated code passes constant string handles.
    let (Some(requester), Some(library)) = (unsafe {
        (
            crate::string::borrow(requester),
            crate::string::borrow(library),
        )
    }) else {
        return 0;
    };
    // SAFETY: the handles stay live for this call.
    let (requester, library) = unsafe { (requester.as_str(), library.as_str()) };
    let approved = LIVE_SCOPES.get().is_some_and(|live| {
        live.read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .requesters
            .get(requester)
            .is_some_and(|scopes| scopes.native_libraries.contains(library))
    });
    i32::from(
        approved || request_resource_for(requester, "native.call", &library_resource(library)),
    )
}

/// Reads whether the person allowed everything, and takes the variable away,
/// so that neither the program nor a process it starts sees it. Called before
/// any code of the program runs.
pub(crate) fn take_allow_all() {
    ALLOW_ALL.get_or_init(|| {
        let Some(value) = std::env::var_os(ALLOW_ALL_ENV) else {
            return false;
        };
        // SAFETY: the program has one thread until its `main` runs.
        unsafe { std::env::remove_var(ALLOW_ALL_ENV) };
        let allowed = value == "1";
        if allowed {
            eprintln!("zirk: this program may do everything it asks for, without a question");
        } else {
            eprintln!("zirk: {ALLOW_ALL_ENV} is ignored: only the value 1 counts");
        }
        allowed
    });
}

fn allows_all() -> bool {
    ALLOW_ALL.get().copied().unwrap_or(false)
}

/// Lets one operation through when everything is allowed. What builds its
/// authority from the approvals, such as the network, finds this one there.
fn allow_without_asking(identity: &str, capability: &str, resource: &str) -> bool {
    if !allows_all() {
        return false;
    }
    let looked_up = cfg!(windows)
        || !(capability.starts_with("filesystem.") || capability.starts_with("process."));
    if looked_up && !scope_contains(&current_scopes().of(identity), capability, resource) {
        change_live_scopes(|scopes| add_scope(scopes.of_mut(identity), capability, resource));
    }
    true
}

fn change_live_scopes(change: impl FnOnce(&mut PermissionScopes)) {
    if LIVE_SCOPES.get().is_none() {
        current_scopes();
    }
    if let Some(live) = LIVE_SCOPES.get() {
        change(
            &mut live
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }
}

/// Whether an operation could read or change the approvals. No approval allows
/// that: with the key, or as the owner of the file of a server, a program could
/// approve anything for itself.
fn reaches_approval_store(capability: &str, resource: &str, operation: Option<&str>) -> bool {
    static STORE: OnceLock<PathBuf> = OnceLock::new();
    if !capability.starts_with("filesystem.") {
        return false;
    }
    if cfg!(target_os = "linux")
        && reaches_directory(Path::new(program::SERVER_DIRECTORY), resource, operation)
    {
        return true;
    }
    if let Some(store) = STORE.get() {
        return reaches_directory(store, resource, operation);
    }
    // A program started directly is not told where the store is, and must not
    // reach it either. When its place is unknown, so is what reaches it.
    let store = std::env::var_os("ZIRK_RUNTIME_SECURITY_DIR")
        .map(PathBuf::from)
        .or_else(|| Some(approval_key_path()?.parent()?.to_path_buf()));
    let Some(store) = store else {
        return true;
    };
    match store.canonicalize() {
        Ok(canonical) => reaches_directory(STORE.get_or_init(|| canonical), resource, operation),
        Err(_) => reaches_directory(&store, resource, operation),
    }
}

/// Whether `resource` is in `directory`, or `operation` takes the whole tree
/// at `resource` with `directory` in it.
fn reaches_directory(directory: &Path, resource: &str, operation: Option<&str>) -> bool {
    let Ok(resource) = paths::host_path(resource) else {
        return true;
    };
    // The last name of a resource can be spelled in another case than the
    // entry has, on the hosts that ignore it.
    let names = |path: &Path| {
        path.components()
            .map(|name| name.as_os_str().to_string_lossy().to_lowercase())
            .collect::<Vec<_>>()
    };
    let (directory, resource) = (names(directory), names(&resource));
    resource.starts_with(&directory)
        || directory.starts_with(&resource)
            && operation.is_some_and(|operation| {
                operation.starts_with("directory.copy.")
                    || operation == "directory.remove_all"
                    || operation.contains(".move.")
            })
}

/// Whether the user can see the question and type the answer. A prompt that
/// goes to a file or a pipe would take an answer to something never shown.
fn can_ask(input_is_terminal: bool, errors_are_terminal: bool) -> bool {
    input_is_terminal && errors_are_terminal
}

fn request_resource_for(identity: &str, capability: &str, resource: &str) -> bool {
    // Only a manifest names an origin for a private network.
    let only_named = capability == "network.connect" && private_origin(resource).is_some();
    if only_named
        || !is_canonical_resource(capability, resource)
        || reaches_approval_store(capability, resource, None)
    {
        let requester = requester_text(identity);
        warn_denied(capability, resource, &requester);
        return false;
    }
    if allow_without_asking(identity, capability, resource) {
        return true;
    }
    let current = current_scopes();
    if scope_contains(&current.of(identity), capability, resource)
        || folder_contains(&current, identity, capability, resource, None)
    {
        return true;
    }
    if was_refused(identity, capability, resource) {
        warn_denied(capability, resource, &requester_text(identity));
        return false;
    }

    let _prompt = PROMPT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let current = current_scopes();
    if scope_contains(&current.of(identity), capability, resource)
        || folder_contains(&current, identity, capability, resource, None)
    {
        return true;
    }
    if !can_ask(io::stdin().is_terminal(), io::stderr().is_terminal()) {
        let requester = requester_text(identity);
        warn_denied(capability, resource, &requester);
        return false;
    }

    let requester = requester_text(identity);
    let _terminal = crate::terminal::prompt_guard();
    eprint!(
        "{}",
        prompt_text(
            &project_display_name(),
            operation_description(capability),
            capability,
            resource,
            None,
            &requester,
            started_directly(),
        )
    );
    if io::stderr().flush().is_err() {
        warn_denied(capability, resource, &requester);
        return false;
    }
    let mut answer = String::new();
    if io::stdin().read_line(&mut answer).is_err()
        || !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    {
        warn_denied(capability, resource, &requester);
        return false;
    }

    let add = |scopes: &mut PermissionScopes| {
        add_scope(scopes.of_mut(identity), capability, resource);
    };
    let mut updated = current;
    add(&mut updated);
    if !save_approval(identity, capability, resource, &requester, add) {
        warn_denied(capability, resource, &requester);
        return false;
    }
    if let Some(live) = LIVE_SCOPES.get() {
        *live
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = updated;
    }
    true
}

fn was_refused(identity: &str, capability: &str, resource: &str) -> bool {
    REFUSED.get().is_some_and(|refused| {
        refused.iter().any(|permission| {
            permission.requester == identity
                && permission.capability == capability
                && match named_folder(capability, &permission.resource) {
                    Some(folder) => filesystem_resource_starts_with(resource, folder),
                    None => {
                        permission.resource == resource
                            || capability == "network.connect"
                                && private_origin(&permission.resource) == Some(resource)
                    }
                }
        })
    })
}

/// Whether the person said no to a folder that `resource` is in.
fn folder_was_refused(identity: &str, capability: &str, resource: &str) -> bool {
    REFUSED.get().is_some_and(|refused| {
        refused.iter().any(|permission| {
            permission.requester == identity
                && permission.capability == capability
                && named_folder(capability, &permission.resource)
                    .is_some_and(|folder| filesystem_resource_starts_with(resource, folder))
        })
    })
}

/// Asks once for every resource that the manifests name and that is not
/// approved yet, before the program runs. Naming a resource grants nothing.
/// Without the launcher, what was approved for this program is read first.
///
/// # Safety
/// `declared` is a NUL-terminated string that lives for the rest of the
/// process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_ask_declared_permissions(declared: *const c_char) {
    // SAFETY: generated code passes a constant string.
    let declared = unsafe { CStr::from_ptr(declared) };
    // The mark that the launcher looks for in the file comes first. It is not
    // written here, because it must be in a program only once.
    let declared = declared.to_bytes();
    let start = declared.iter().position(|byte| *byte == b'{');
    let Some(list) = start.and_then(|start| ProgramList::decode(&declared[start..])) else {
        return;
    };
    let _ = PROGRAM_NAME.set(list.program.clone());
    if allows_all() {
        // A connection asks for its origin, which does not say that the name may
        // lead to a private network. The manifest does.
        change_live_scopes(|scopes| {
            for permission in &list.resources {
                if permission.capability == "network.connect"
                    && private_origin(&permission.resource).is_some()
                    && can_declare(&permission.capability, &permission.resource)
                {
                    let requester = scopes.of_mut(&permission.requester);
                    add_scope(requester, &permission.capability, &permission.resource);
                }
            }
        });
        return;
    }
    let directly = started_directly();
    if directly {
        let approved = program::approved(&list);
        change_live_scopes(|scopes| *scopes = approved);
    }
    let declared = list.resources;
    if !can_ask(io::stdin().is_terminal(), io::stderr().is_terminal()) {
        return;
    }
    let scopes = current_scopes();
    let missing = missing_permissions(declared, &scopes);
    if missing.is_empty() {
        return;
    }
    let terminal = crate::terminal::prompt_guard();
    eprint!(
        "{}",
        startup_prompt_text(&project_display_name(), &missing, requester_text, directly,)
    );
    let mut answer = String::new();
    let approved = io::stderr().flush().is_ok()
        && io::stdin().read_line(&mut answer).is_ok()
        && matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
    drop(terminal);
    if !approved {
        let _ = REFUSED.set(missing);
        return;
    }
    if directly && let Some(path) = program::path() {
        eprintln!(
            "zirk: to keep this answer, run `zirk permissions approve {}`",
            escape_display(&path)
        );
    }
    let mut updated = scopes;
    for permission in missing {
        let add = |scopes: &mut PermissionScopes| {
            add_declared(
                scopes,
                &permission.requester,
                &permission.capability,
                &permission.resource,
            );
        };
        let requester = requester_text(&permission.requester);
        if save_approval(
            &permission.requester,
            &permission.capability,
            &permission.resource,
            &requester,
            add,
        ) {
            add(&mut updated);
        } else {
            warn_denied(&permission.capability, &permission.resource, &requester);
        }
    }
    if let Some(live) = LIVE_SCOPES.get() {
        *live
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = updated;
    }
}

/// The named resources that can be approved and are not, as an operation on
/// each would name it.
fn missing_permissions(
    declared: Vec<DeclaredPermission>,
    scopes: &PermissionScopes,
) -> Vec<DeclaredPermission> {
    let mut missing: Vec<DeclaredPermission> = Vec::new();
    for mut permission in declared {
        if permission.capability.starts_with("filesystem.") {
            let Some(path) = crate::filesystem::declared_path(&permission.resource) else {
                continue;
            };
            permission.resource = path;
        }
        let (capability, resource) = (&permission.capability, &permission.resource);
        if can_declare(capability, resource)
            && !holds_declared(scopes, &permission.requester, capability, resource)
            && !missing.iter().any(|other| other.is_same(&permission))
        {
            missing.push(permission);
        }
    }
    missing
}

/// Whether an approval can be for what a manifest names, `resource`. The folder
/// of `./**` is the whole disk for a program that starts at its root.
fn can_declare(capability: &str, resource: &str) -> bool {
    let folder = named_folder(capability, resource);
    let is_root = |folder| paths::host_path(folder).is_ok_and(|path| path.parent().is_none());
    if folder.is_some_and(is_root) {
        return false;
    }
    let path = folder.unwrap_or(resource);
    is_canonical_resource(capability, path) && !reaches_approval_store(capability, path, None)
}

/// Approves what a manifest names.
fn add_declared(scopes: &mut PermissionScopes, requester: &str, capability: &str, resource: &str) {
    match named_folder(capability, resource) {
        Some(folder) => {
            scopes
                .filesystem_operations
                .insert(FilesystemOperationScope {
                    capability: capability.to_owned(),
                    operation: FOLDER_OPERATION.to_owned(),
                    requester: requester.to_owned(),
                    resource: folder.to_owned(),
                    extent: FilesystemScopeExtent::Descendants,
                });
        }
        None => add_scope(scopes.of_mut(requester), capability, resource),
    }
}

/// Whether what a manifest names is approved already.
fn holds_declared(
    scopes: &PermissionScopes,
    requester: &str,
    capability: &str,
    resource: &str,
) -> bool {
    match named_folder(capability, resource) {
        Some(folder) => folders(scopes, requester, capability)
            .any(|approved| filesystem_resource_starts_with(folder, approved)),
        None => {
            scope_contains(&scopes.of(requester), capability, resource)
                || folder_contains(scopes, requester, capability, resource, None)
        }
    }
}

/// The folders that are approved with everything in them. Reading a file
/// includes seeing its metadata.
fn folders<'a>(
    scopes: &'a PermissionScopes,
    requester: &'a str,
    capability: &'a str,
) -> impl Iterator<Item = &'a str> {
    (scopes.filesystem_operations.iter())
        .filter(move |saved| {
            saved.operation == FOLDER_OPERATION
                && saved.extent == FilesystemScopeExtent::Descendants
                && saved.requester == requester
                && (saved.capability == capability
                    || capability == "filesystem.metadata" && saved.capability == "filesystem.read")
        })
        .map(|saved| saved.resource.as_str())
}

/// Whether an approved folder covers `operation` on `resource`, or the plain use
/// of a file. The folder itself can be created and read, and only what is in it
/// can be removed or moved. A link could lead outside, and a lock or a watcher
/// is for more than the contents, so each one is still asked for.
fn folder_contains(
    scopes: &PermissionScopes,
    requester: &str,
    capability: &str,
    resource: &str,
    operation: Option<&str>,
) -> bool {
    let (covered, on_itself) = match operation {
        None => (true, false),
        Some(
            "directory.create"
            | "directory.create_all"
            | "directory.entries"
            | "directory.is_empty"
            | "directory.size"
            | "directory.walk"
            | "directory.copy.source"
            | "directory.copy.destination"
            | "upload.store",
        ) => (true, true),
        Some(operation) => (
            operation != "directory.watch"
                && !operation.starts_with("file.lock.")
                && (operation.starts_with("directory.") || operation.starts_with("file.")),
            false,
        ),
    };
    // Moved to a folder that the program can read, it could be read there.
    if operation.is_some_and(|operation| operation.ends_with(".move.source"))
        && !folder_contains(scopes, requester, "filesystem.read", resource, None)
    {
        return false;
    }
    covered
        && folders(scopes, requester, capability).any(|folder| {
            filesystem_resource_starts_with(resource, folder)
                && (on_itself || !filesystem_resource_starts_with(folder, resource))
        })
}

/// Whether the active requester may create `directory`, which can be missing
/// with the ones above it, because it is an approved folder or is in one.
pub(crate) fn folder_covers_creation(directory: &str) -> bool {
    const OPERATION: &str = "directory.create_all";
    is_canonical_resource("filesystem.write", directory)
        && !reaches_approval_store("filesystem.write", directory, Some(OPERATION))
        && folder_contains(
            &current_scopes(),
            &active_requester(),
            "filesystem.write",
            directory,
            Some(OPERATION),
        )
}

/// Requests one operation-specific filesystem scope. These approvals are
/// stored independently from the legacy exact-file sets, so an exact file
/// grant never widens to a directory, subtree, link, lock, or watcher action.
pub fn request_filesystem_operation(
    capability: &str,
    resource: &str,
    operation: &str,
    extent: FilesystemScopeExtent,
) -> bool {
    let requester_identity = active_requester();
    if !matches!(
        capability,
        "filesystem.read" | "filesystem.write" | "filesystem.metadata"
    ) || operation.is_empty()
        || operation.len() > 64
        || !operation
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        || !is_canonical_resource(capability, resource)
        || reaches_approval_store(capability, resource, Some(operation))
    {
        let requester = requester_text(&active_requester());
        warn_scoped_denial(capability, resource, operation, extent, &requester);
        return false;
    }

    let requested = FilesystemOperationScope {
        capability: capability.to_owned(),
        operation: operation.to_owned(),
        requester: requester_identity,
        resource: resource.to_owned(),
        extent,
    };
    if allows_all() {
        if cfg!(windows) {
            change_live_scopes(|scopes| {
                scopes.filesystem_operations.insert(requested);
            });
        }
        return true;
    }
    let current = current_scopes();
    if filesystem_operation_scope_contains(&current, &requested) {
        return true;
    }

    let _prompt = PROMPT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let current = current_scopes();
    if filesystem_operation_scope_contains(&current, &requested) {
        return true;
    }
    let requester = requester_text(&active_requester());
    let refused = folder_was_refused(&requested.requester, capability, resource);
    if refused || !can_ask(io::stdin().is_terminal(), io::stderr().is_terminal()) {
        warn_scoped_denial(capability, resource, operation, extent, &requester);
        return false;
    }

    let _terminal = crate::terminal::prompt_guard();
    eprint!(
        "{}",
        prompt_text(
            &project_display_name(),
            operation,
            capability,
            resource,
            Some(filesystem_extent_label(extent)),
            &requester,
            started_directly(),
        )
    );
    if io::stderr().flush().is_err() {
        warn_scoped_denial(capability, resource, operation, extent, &requester);
        return false;
    }
    let mut answer = String::new();
    if io::stdin().read_line(&mut answer).is_err()
        || !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    {
        warn_scoped_denial(capability, resource, operation, extent, &requester);
        return false;
    }

    let add = |scopes: &mut PermissionScopes| {
        scopes.filesystem_operations.insert(requested.clone());
    };
    let mut updated = current;
    add(&mut updated);
    let history_resource = format!(
        "{resource} [operation={operation}, extent={}]",
        filesystem_extent_label(extent)
    );
    if !save_approval(
        &requested.requester,
        capability,
        &history_resource,
        &requester,
        add,
    ) {
        warn_scoped_denial(capability, resource, operation, extent, &requester);
        return false;
    }
    if let Some(live) = LIVE_SCOPES.get() {
        *live
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = updated;
    }
    true
}

fn filesystem_operation_scope_contains(
    scopes: &PermissionScopes,
    requested: &FilesystemOperationScope,
) -> bool {
    folder_contains(
        scopes,
        &requested.requester,
        &requested.capability,
        &requested.resource,
        Some(&requested.operation),
    ) || scopes.filesystem_operations.iter().any(|saved| {
        if saved.capability != requested.capability
            || saved.operation != requested.operation
            || saved.requester != requested.requester
        {
            return false;
        }
        match saved.extent {
            FilesystemScopeExtent::Exact | FilesystemScopeExtent::Directory => {
                saved.extent == requested.extent
                    && filesystem_resource_eq(&saved.resource, &requested.resource)
            }
            FilesystemScopeExtent::Descendants => {
                requested.extent == FilesystemScopeExtent::Descendants
                    && filesystem_resource_starts_with(&requested.resource, &saved.resource)
            }
        }
    })
}

fn filesystem_resource_eq(left: &str, right: &str) -> bool {
    #[cfg(windows)]
    {
        normalize_windows_filesystem_resource(left) == normalize_windows_filesystem_resource(right)
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn filesystem_resource_starts_with(resource: &str, root: &str) -> bool {
    #[cfg(windows)]
    {
        let resource = normalize_windows_filesystem_resource(resource);
        let root = normalize_windows_filesystem_resource(root);
        Path::new(&resource).starts_with(Path::new(&root))
    }
    #[cfg(not(windows))]
    {
        // Whole native components, whichever spelling either path uses.
        match (paths::host_path(resource), paths::host_path(root)) {
            (Ok(resource), Ok(root)) => resource.starts_with(root),
            _ => false,
        }
    }
}

#[cfg(windows)]
fn normalize_windows_filesystem_resource(path: &str) -> String {
    let normalized = path.replace('/', "\\");
    let normalized = normalized
        .strip_prefix("\\\\?\\UNC\\")
        .map(|rest| format!("\\\\{rest}"))
        .or_else(|| normalized.strip_prefix("\\\\?\\").map(str::to_owned))
        .unwrap_or(normalized);
    if normalized.len() > 3 {
        normalized.trim_end_matches('\\').to_owned()
    } else {
        normalized
    }
}

fn filesystem_extent_label(extent: FilesystemScopeExtent) -> &'static str {
    match extent {
        FilesystemScopeExtent::Exact => "exact object",
        FilesystemScopeExtent::Directory => "directory object only",
        FilesystemScopeExtent::Descendants => "directory and descendants",
    }
}

fn scope_contains(scopes: &ResourceScopes, capability: &str, resource: &str) -> bool {
    match capability {
        "filesystem.read" => scopes
            .filesystem_read
            .iter()
            .any(|saved| filesystem_resource_eq(saved, resource)),
        "filesystem.write" => scopes
            .filesystem_write
            .iter()
            .any(|saved| filesystem_resource_eq(saved, resource)),
        // Full read access includes the less powerful metadata view, while a
        // metadata-only grant never authorizes reading file contents.
        "filesystem.metadata" => {
            scopes
                .filesystem_metadata
                .iter()
                .any(|saved| filesystem_resource_eq(saved, resource))
                || scopes
                    .filesystem_read
                    .iter()
                    .any(|saved| filesystem_resource_eq(saved, resource))
        }
        "network.connect" => {
            scopes.network_connect.contains(resource)
                || (scopes.network_connect)
                    .iter()
                    .any(|saved| private_origin(saved) == Some(resource))
        }
        "network.listen" => scopes.network_listen.contains(resource),
        "network.udp.send" => {
            if let Some(group) = resource.strip_prefix("udp-multicast://") {
                scopes.network_udp_multicast_groups.contains(group)
            } else if let Some(address) = resource.strip_prefix("udp://") {
                let Ok(address) = address.parse::<std::net::SocketAddr>() else {
                    return false;
                };
                scopes.network_udp_destinations.contains(resource)
                    && (!is_ipv4_broadcast(address)
                        || scopes.network_udp_broadcast_destinations.contains(resource))
            } else {
                false
            }
        }
        "network.udp.listen" => scopes.network_udp_listen.contains(resource),
        "network.local.connect" => scopes.network_local_connect.contains(resource),
        "network.local.listen" => scopes.network_local_listen.contains(resource),
        "network.inspect_interfaces" => scopes.network_inspect_interfaces,
        "environment.read" => scopes.environment_read.contains(resource),
        "environment.list_names" => scopes.environment_list_names,
        "secrets.read" => scopes.environment_secrets.contains(resource),
        "process.execute" => scopes.process_execute.contains(resource),
        "process.shell" => scopes.process_shell.contains(resource),
        "native.call" => match native_library(capability, resource) {
            Some(library) => scopes.native_libraries.contains(library),
            None => scopes.native_call,
        },
        _ => false,
    }
}

fn is_canonical_resource(capability: &str, resource: &str) -> bool {
    match capability {
        "filesystem.read" | "filesystem.write" | "filesystem.metadata" => {
            // The codec rejects NUL and any spelling it would not produce.
            let Ok(path) = paths::host_path(resource) else {
                return false;
            };
            path.is_absolute()
                && path.components().all(|component| {
                    !matches!(
                        component,
                        std::path::Component::CurDir | std::path::Component::ParentDir
                    )
                })
                && paths::spelled(&path).as_deref() == Ok(resource)
        }
        "process.execute" => crate::process::is_canonical_resource(resource),
        _ => resource_problem(capability, resource).is_none(),
    }
}

fn is_ipv4_broadcast(address: std::net::SocketAddr) -> bool {
    crate::network_interfaces::is_broadcast_destination(address.ip())
}

fn operation_description(capability: &str) -> &'static str {
    match capability {
        "filesystem.read" => "read a file",
        "filesystem.write" => "write a file",
        "filesystem.metadata" => "inspect file metadata",
        "network.connect" => "connect to a network service",
        "network.listen" => "listen for TCP connections",
        "network.udp.send" => "send a UDP datagram",
        "network.udp.listen" => "listen for UDP datagrams",
        "network.local.connect" => "connect to a local socket",
        "network.local.listen" => "listen on a local socket",
        "network.inspect_interfaces" => "inspect network interfaces",
        "environment.read" => "read an environment variable",
        "environment.list_names" => "list environment variable names",
        "secrets.read" => "read a secret environment value",
        "process.execute" => "execute a program",
        "process.shell" => "run a shell command",
        "native.call" => "call native code",
        _ => "perform a protected operation",
    }
}

fn add_scope(scopes: &mut ResourceScopes, capability: &str, resource: &str) {
    if capability == "network.udp.send"
        && let Some(group) = resource.strip_prefix("udp-multicast://")
    {
        scopes.network_udp_multicast_groups.insert(group.to_owned());
        return;
    }
    if capability == "network.inspect_interfaces" {
        scopes.network_inspect_interfaces = true;
        return;
    }
    if capability == "native.call" {
        match native_library(capability, resource) {
            Some(library) => {
                scopes.native_libraries.insert(library.to_owned());
            }
            None => scopes.native_call = true,
        }
        return;
    }
    if capability == "environment.list_names" {
        scopes.environment_list_names = true;
        return;
    }
    let target = match capability {
        "filesystem.read" => &mut scopes.filesystem_read,
        "filesystem.write" => &mut scopes.filesystem_write,
        "filesystem.metadata" => &mut scopes.filesystem_metadata,
        "network.connect" => &mut scopes.network_connect,
        "network.listen" => &mut scopes.network_listen,
        "network.udp.send" => &mut scopes.network_udp_destinations,
        "network.udp.listen" => &mut scopes.network_udp_listen,
        "network.local.connect" => &mut scopes.network_local_connect,
        "network.local.listen" => &mut scopes.network_local_listen,
        "environment.read" => &mut scopes.environment_read,
        "secrets.read" => &mut scopes.environment_secrets,
        "process.execute" => &mut scopes.process_execute,
        "process.shell" => &mut scopes.process_shell,
        _ => return,
    };
    target.insert(resource.to_owned());
    if capability == "network.udp.send"
        && let Some(destination) = resource.strip_prefix("udp://")
        && let Ok(address) = destination.parse::<std::net::SocketAddr>()
        && is_ipv4_broadcast(address)
    {
        scopes
            .network_udp_broadcast_destinations
            .insert(resource.to_owned());
    }
}

fn requester_text(identity: &str) -> String {
    if identity == APPLICATION_REQUESTER {
        return format!("{} (application)", project_display_name());
    }
    let package_paths = std::env::var("ZIRK_RUNTIME_PACKAGE_PATHS")
        .ok()
        .and_then(|value| {
            serde_json::from_str::<std::collections::BTreeMap<String, Vec<String>>>(&value).ok()
        })
        .and_then(|packages| packages.get(identity).cloned())
        .unwrap_or_default();
    if package_paths.is_empty() {
        format!("{identity} (dependency path unavailable)")
    } else {
        package_paths.join("; ")
    }
}

fn project_display_name() -> String {
    std::env::var("ZIRK_RUNTIME_PROJECT_NAME").unwrap_or_else(|_| {
        (PROGRAM_NAME.get()).map_or_else(|| "standalone program".into(), String::clone)
    })
}

/// The consent question, one field per line whatever the values contain.
fn prompt_text(
    project: &str,
    operation: &str,
    capability: &str,
    resource: &str,
    extent: Option<&str>,
    requester: &str,
    until_exit: bool,
) -> String {
    let question = if extent.is_some() { "scoped" } else { "exact" };
    let duration = if until_exit {
        " until the program ends"
    } else {
        ""
    };
    let extent = extent.map_or_else(String::new, |extent| format!("  Extent: {extent}\n"));
    let warning = match native_library(capability, resource) {
        Some(_) => LIBRARY_WARNING,
        None => "",
    };
    format!(
        "Zirk permission request\n  Project: {}\n  Operation: {}\n  Capability: {}\n  Resource: {}\n{extent}  Requested by: {}\n{warning}Allow this {question} operation{duration}? [y/N] ",
        escape_display(project),
        escape_display(operation),
        escape_display(capability),
        escape_display(resource),
        escape_display(requester),
    )
}

/// The question of the start: one line for each resource, under the one that
/// asks for it, whatever the values contain.
fn startup_prompt_text(
    project: &str,
    missing: &[DeclaredPermission],
    requester_text: impl Fn(&str) -> String,
    until_exit: bool,
) -> String {
    let (requests, count) = requests_text(missing, requester_text);
    let duration = if until_exit {
        " until the program ends"
    } else {
        ""
    };
    let question = match count {
        1 => format!("Allow this exact operation{duration}? [y/N] "),
        count => format!("Allow these {count} exact operations{duration}? [y/N] "),
    };
    format!(
        "Zirk permission request\n  Project: {}\n{requests}{question}",
        escape_display(project)
    )
}

/// The one-line warning for a denied `attempted` operation.
fn denial_text(attempted: &str, resource: &str, requester: &str) -> String {
    format!(
        "zirk warning: attempted but denied {} for {} (requested by {})",
        escape_display(attempted),
        escape_display(resource),
        escape_display(requester),
    )
}

/// Every denial reaches a test runner, so that a case that failed after one is
/// reported as that. The warning below is printed once.
fn report_denial_to_test_runner(capability: &str, resource: &str) {
    crate::test_channel::send(
        zirk_runtime_core::test_protocol::DENIED,
        0,
        [capability, resource, "", ""],
    );
}

fn warn_denied(capability: &str, resource: &str, requester: &str) {
    report_denial_to_test_runner(capability, resource);
    let key = format!("{capability}\0{resource}\0{requester}");
    warn_once(key, || denial_text(capability, resource, requester));
}

/// Says how to allow an approved name that leads to a private network.
pub(crate) fn warn_private_network(origin: &str) {
    warn_once(format!("private\0{origin}"), || {
        let origin = escape_display(origin);
        format!(
            "zirk warning: {origin} leads to a private network or to this computer, which its approval does not include; to ask for it, write `network.connect: \"{PRIVATE_PREFIX}{origin}\";` in `requires`"
        )
    });
}

/// How many different denials a process reports. The resource can come from a
/// remote peer, which must not fill the memory or the log.
const MAX_WARNED_DENIALS: usize = 256;

fn warn_once(key: String, text: impl FnOnce() -> String) {
    let mut warned = WARNED_DENIALS
        .get_or_init(|| Mutex::new(BTreeSet::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(line) = new_warning(&mut warned, key, text) {
        eprintln!("{line}");
    }
}

/// The line to print for a denial, unless it was reported or there were too
/// many. The last one says that no more will follow.
fn new_warning(
    warned: &mut BTreeSet<String>,
    key: String,
    text: impl FnOnce() -> String,
) -> Option<String> {
    if warned.len() >= MAX_WARNED_DENIALS || !warned.insert(key) {
        return None;
    }
    let mut line = text();
    if warned.len() == MAX_WARNED_DENIALS {
        line.push_str("\nzirk warning: further denied operations will not be reported");
    }
    Some(line)
}

fn warn_scoped_denial(
    capability: &str,
    resource: &str,
    operation: &str,
    extent: FilesystemScopeExtent,
    requester: &str,
) {
    report_denial_to_test_runner(capability, resource);
    let key = format!("{capability}\0{resource}\0{operation}\0{extent:?}\0{requester}");
    warn_once(key, || {
        let attempted = format!(
            "{operation} ({}) under {capability}",
            filesystem_extent_label(extent)
        );
        denial_text(&attempted, resource, requester)
    });
}

/// Whether nobody but the user started this program. The launcher names the
/// project and where its approvals are kept; without any of that there is
/// nowhere to keep an answer, so it counts until the program ends.
fn started_directly() -> bool {
    lacks_launcher(|name| std::env::var_os(name).is_some())
}

fn lacks_launcher(is_set: impl Fn(&str) -> bool) -> bool {
    ![
        RUNTIME_GRANT_ENV,
        "ZIRK_RUNTIME_PROJECT_ID",
        "ZIRK_RUNTIME_MANIFEST",
        "ZIRK_RUNTIME_MANIFEST_DIGEST",
        "ZIRK_RUNTIME_SECURITY_DIR",
    ]
    .into_iter()
    .any(is_set)
}

/// Keeps an answer the user just gave, and says whether it counts. Without a
/// project to keep it for, this process alone remembers it.
fn save_approval(
    identity: &str,
    capability: &str,
    resource: &str,
    requester: &str,
    add: impl FnOnce(&mut PermissionScopes),
) -> bool {
    if started_directly() {
        return true;
    }
    // `native` already says that the application has the library.
    let in_requires = native_library(capability, resource).is_none();
    let declared = if identity == APPLICATION_REQUESTER && in_requires {
        add_manifest_requirement(capability)
    } else {
        ensure_manifest_exists()
    };
    if !declared || persist_scope(add).is_err() {
        return false;
    }
    if append_approval_history(
        PermissionHistoryAction::Approved,
        capability,
        resource,
        requester,
    )
    .is_err()
    {
        eprintln!("zirk warning: permission was saved but its history event could not be recorded");
    }
    true
}

fn add_manifest_requirement(capability: &str) -> bool {
    let Ok(path) = std::env::var("ZIRK_RUNTIME_MANIFEST") else {
        return false;
    };
    let path = Path::new(&path);
    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let Ok(template) = std::env::var("ZIRK_RUNTIME_MANIFEST_TEMPLATE") else {
                return false;
            };
            let Some(updated) = insert_requirement(&template, capability) else {
                return false;
            };
            return atomic_create(path, updated.as_bytes()).is_ok();
        }
        Err(_) => return false,
    };
    if manifest_has_requirement(&source, capability) {
        return true;
    }
    let updated = match insert_requirement(&source, capability) {
        Some(updated) => updated,
        None => return false,
    };
    atomic_replace(path, updated.as_bytes(), false).is_ok()
}

fn ensure_manifest_exists() -> bool {
    let (Ok(path), Ok(template)) = (
        std::env::var("ZIRK_RUNTIME_MANIFEST"),
        std::env::var("ZIRK_RUNTIME_MANIFEST_TEMPLATE"),
    ) else {
        return false;
    };
    ensure_manifest_exists_at(Path::new(&path), &template)
}

fn ensure_manifest_exists_at(path: &Path, template: &str) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata.file_type().is_file(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if atomic_create(path, template.as_bytes()).is_ok() {
                return true;
            }
            std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file())
        }
        Err(_) => false,
    }
}

fn manifest_has_requirement(source: &str, capability: &str) -> bool {
    let Some((start, end)) = requires_block(source) else {
        return false;
    };
    source[start..end]
        .split(|character: char| {
            !(character.is_ascii_alphanumeric() || character == '.' || character == '_')
        })
        .any(|word| word == capability)
}

fn insert_requirement(source: &str, capability: &str) -> Option<String> {
    if let Some((_, end)) = requires_block(source) {
        let mut updated = source.to_owned();
        updated.insert_str(end, &format!("\n    {capability};\n"));
        Some(updated)
    } else {
        Some(format!(
            "{}\nrequires {{\n    {capability};\n}}\n",
            source.trim_end()
        ))
    }
}

fn requires_block(source: &str) -> Option<(usize, usize)> {
    let mut index = 0;
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    let mut line_comment = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if line_comment {
            if byte == b'\n' {
                line_comment = false;
            }
            index += 1;
            continue;
        }
        if quoted {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted = false;
            }
            index += 1;
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            line_comment = true;
            index += 2;
            continue;
        }
        if byte == b'"' {
            quoted = true;
            index += 1;
            continue;
        }
        if depth == 0 && bytes[index..].starts_with(b"requires") {
            let before_ok = index == 0 || !is_word_byte(bytes[index - 1]);
            let after = index + "requires".len();
            let after_ok = bytes.get(after).is_none_or(|next| !is_word_byte(*next));
            if before_ok && after_ok {
                let open = source[after..].find('{')? + after;
                let mut block_depth = 1usize;
                let mut cursor = open + 1;
                let start = cursor;
                let mut in_string = false;
                let mut in_comment = false;
                let mut slash_escape = false;
                while cursor < bytes.len() {
                    let current = bytes[cursor];
                    if in_comment {
                        if current == b'\n' {
                            in_comment = false;
                        }
                        cursor += 1;
                        continue;
                    }
                    if in_string {
                        if slash_escape {
                            slash_escape = false;
                        } else if current == b'\\' {
                            slash_escape = true;
                        } else if current == b'"' {
                            in_string = false;
                        }
                        cursor += 1;
                        continue;
                    }
                    if current == b'/' && bytes.get(cursor + 1) == Some(&b'/') {
                        in_comment = true;
                        cursor += 2;
                        continue;
                    }
                    if current == b'"' {
                        in_string = true;
                        cursor += 1;
                        continue;
                    }
                    if current == b'{' {
                        block_depth += 1;
                    }
                    if current == b'}' {
                        block_depth -= 1;
                        if block_depth == 0 {
                            return Some((start, cursor));
                        }
                    }
                    cursor += 1;
                }
                return None;
            }
        }
        if byte == b'{' {
            depth += 1;
        } else if byte == b'}' {
            depth = depth.saturating_sub(1);
        }
        index += 1;
    }
    None
}

fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Adds one approval to the saved record of this project.
#[cfg(not(target_arch = "wasm32"))]
fn persist_scope(add: impl FnOnce(&mut PermissionScopes)) -> Result<(), ()> {
    let project_id = std::env::var("ZIRK_RUNTIME_PROJECT_ID").map_err(|_| ())?;
    let digest = std::env::var("ZIRK_RUNTIME_MANIFEST_DIGEST").map_err(|_| ())?;
    let security = std::env::var("ZIRK_RUNTIME_SECURITY_DIR")
        .map(PathBuf::from)
        .map_err(|_| ())?;
    let declarations = std::env::var_os("ZIRK_RUNTIME_NATIVE_DECLARATIONS_FILE")
        .map(|path| private_storage::read_to_string(Path::new(&path)).map_err(refusal))
        .transpose()?;
    persist_scope_in(&security, project_id, digest, declarations.as_deref(), add)
}

/// The record on disk decides what is already approved, not this process: an
/// approval revoked while the program runs must not come back, and one saved
/// by another run must not be lost.
#[cfg(not(target_arch = "wasm32"))]
fn persist_scope_in(
    security: &Path,
    project_id: String,
    digest: String,
    declarations: Option<&str>,
    add: impl FnOnce(&mut PermissionScopes),
) -> Result<(), ()> {
    private_storage::create_dir_all(security).map_err(refusal)?;
    secure_directory(security)?;
    let _lock = private_storage::lock(security).map_err(refusal)?;
    let key = load_or_create_key(&security.join("permissions.key"))?;
    let directory = security.join("approvals");
    private_storage::create_dir_all(&directory).map_err(refusal)?;
    secure_directory(&directory)?;
    let record = directory.join(format!("{project_id}.json"));
    let mut scopes = saved_scopes(&record, &project_id, &digest, &key)?;
    add(&mut scopes);
    let encoded = SignedPermissionGrant::sign(project_id.clone(), digest.clone(), scopes, &key)
        .and_then(|signed| signed.encode())
        .map_err(|_| ())?;
    if let Some(declarations) = declarations {
        let declared = declarations_record(&project_id, digest, declarations, &key)?;
        atomic_replace(
            &directory.join(format!("{project_id}.native.json")),
            declared.as_bytes(),
            true,
        )?;
    }
    atomic_replace(&record, encoded.as_bytes(), true)
}

/// The approvals of the record at `path`. One that is missing, was signed for
/// another manifest, or does not verify approves nothing.
#[cfg(not(target_arch = "wasm32"))]
fn saved_scopes(
    path: &Path,
    project_id: &str,
    digest: &str,
    key: &[u8],
) -> Result<PermissionScopes, ()> {
    let encoded = match private_storage::read_to_string(path) {
        Ok(encoded) => encoded,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(PermissionScopes::default());
        }
        Err(error) => {
            refusal(error);
            return Err(());
        }
    };
    Ok(SignedPermissionGrant::decode(&encoded)
        .and_then(|signed| signed.verify(key))
        .ok()
        .filter(|saved| saved.project_id() == project_id && saved.manifest_digest() == digest)
        .map(|saved| saved.scopes().clone())
        .unwrap_or_default())
}

#[cfg(not(target_arch = "wasm32"))]
fn append_approval_history(
    action: PermissionHistoryAction,
    capability: &str,
    resource: &str,
    requester: &str,
) -> Result<(), ()> {
    use std::fs::OpenOptions;

    let project_id = std::env::var("ZIRK_RUNTIME_PROJECT_ID").map_err(|_| ())?;
    let manifest_digest = std::env::var("ZIRK_RUNTIME_MANIFEST_DIGEST").map_err(|_| ())?;
    let security = std::env::var("ZIRK_RUNTIME_SECURITY_DIR")
        .map(PathBuf::from)
        .map_err(|_| ())?;
    private_storage::create_dir_all(&security).map_err(refusal)?;
    secure_directory(&security)?;
    let key = load_or_create_key(&security.join("permissions.key"))?;
    let timestamp_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| ())?
        .as_millis();
    let actor = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "current user".into());
    let event = SignedPermissionHistoryEvent::sign(
        project_id.clone(),
        manifest_digest,
        timestamp_unix_ms,
        action,
        capability,
        resource,
        requester,
        actor,
        &key,
    )
    .map_err(|_| ())?;
    let encoded = format!("{}\n", event.encode().map_err(|_| ())?);
    let directory = security.join("approval-history");
    private_storage::create_dir_all(&directory).map_err(refusal)?;
    secure_directory(&directory)?;
    let path = directory.join(format!("{project_id}.jsonl"));
    if let Ok(metadata) = std::fs::symlink_metadata(&path)
        && !metadata.file_type().is_file()
    {
        return Err(());
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = private_storage::append(&options, &path).map_err(refusal)?;
    file.write_all(encoded.as_bytes())
        .and_then(|()| file.sync_data())
        .map_err(|_| ())
}

#[cfg(target_arch = "wasm32")]
fn append_approval_history(
    _: PermissionHistoryAction,
    _: &str,
    _: &str,
    _: &str,
) -> Result<(), ()> {
    Err(())
}

#[cfg(target_arch = "wasm32")]
fn persist_scope(_: impl FnOnce(&mut PermissionScopes)) -> Result<(), ()> {
    Err(())
}

/// The signed record of the native declarations the launcher found in the
/// sources of this run. It is separate from the approval, which has a small
/// size limit.
fn declarations_record(
    project_id: &str,
    digest: String,
    declarations: &str,
    key: &[u8],
) -> Result<String, ()> {
    let scopes = PermissionScopes {
        native_declarations: serde_json::from_str(declarations).map_err(|_| ())?,
        ..PermissionScopes::default()
    };
    SignedPermissionGrant::sign(project_id.to_owned(), digest, scopes, key)
        .map_err(|_| ())?
        .encode_declarations()
        .map_err(|_| ())
}

/// Says why storage that is not private was not used. Other failures stay as
/// quiet as the callers leave them.
fn refusal(error: io::Error) {
    if cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied {
        eprintln!("zirk: {error}");
    }
}

fn secure_directory(path: &Path) -> Result<(), ()> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| ())?;
    if !metadata.file_type().is_dir() {
        return Err(());
    }
    private_storage::verify(path).map_err(refusal)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(());
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).map_err(|_| ())?;
    }
    Ok(())
}

fn load_or_create_key(path: &Path) -> Result<Vec<u8>, ()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.file_type().is_file() {
                return Err(());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if metadata.mode() & 0o077 != 0 || metadata.uid() != unsafe { libc::geteuid() } {
                    return Err(());
                }
            }
            let key = private_storage::read(path).map_err(refusal)?;
            if key.len() != 32 {
                return Err(());
            }
            Ok(key)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut key = vec![0u8; 32];
            #[cfg(not(target_arch = "wasm32"))]
            getrandom::getrandom(&mut key).map_err(|_| ())?;
            create_private_file(path, &key)?;
            Ok(key)
        }
        Err(_) => Err(()),
    }
}

fn create_private_file(path: &Path, contents: &[u8]) -> Result<(), ()> {
    use std::fs::OpenOptions;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = private_storage::create_new(&options, path).map_err(refusal)?;
    file.write_all(contents)
        .and_then(|()| file.sync_all())
        .map_err(|_| ())
}

/// Replaces `path` in one step. `private` is for approval storage, not for
/// files of the project such as its manifest.
fn atomic_replace(path: &Path, contents: &[u8], private: bool) -> Result<(), ()> {
    let parent = path.parent().ok_or(())?;
    let counter = NEXT_TEMP_FILE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temporary = parent.join(format!(
        ".zirk-approval-{}-{counter}.tmp",
        std::process::id()
    ));
    #[cfg(unix)]
    let existing_permissions = std::fs::symlink_metadata(path)
        .ok()
        .filter(|metadata| metadata.file_type().is_file())
        .map(|metadata| metadata.permissions());
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mode = existing_permissions
            .as_ref()
            .map(|permissions| {
                use std::os::unix::fs::PermissionsExt;
                permissions.mode() & 0o777
            })
            .unwrap_or(0o600);
        options.mode(mode);
    }
    let mut file = if private {
        private_storage::create_new(&options, &temporary).map_err(refusal)?
    } else {
        options.open(&temporary).map_err(|_| ())?
    };
    file.write_all(contents)
        .and_then(|()| file.sync_all())
        .map_err(|_| ())?;
    std::fs::rename(&temporary, path).map_err(|_| ())
}

fn atomic_create(path: &Path, contents: &[u8]) -> Result<(), ()> {
    let parent = path.parent().ok_or(())?;
    let counter = NEXT_TEMP_FILE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temporary = parent.join(format!(
        ".zirk-manifest-{}-{counter}.tmp",
        std::process::id()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&temporary).map_err(|_| ())?;
        file.write_all(contents)
            .and_then(|()| file.sync_all())
            .map_err(|_| ())?;
        std::fs::hard_link(&temporary, path).map_err(|_| ())?;
        std::fs::remove_file(&temporary).map_err(|_| ())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn load_verified_grant() -> Option<VerifiedPermissionGrant> {
    let encoded = std::env::var(RUNTIME_GRANT_ENV).ok()?;
    let key = read_approval_key(&approval_key_path()?).ok()?;
    let verified = SignedPermissionGrant::decode(&encoded)
        .ok()?
        .verify(&key)
        .ok()?;
    let project_id = std::env::var("ZIRK_RUNTIME_PROJECT_ID").ok()?;
    let manifest_digest = std::env::var("ZIRK_RUNTIME_MANIFEST_DIGEST").ok()?;
    (verified.project_id() == project_id && verified.manifest_digest() == manifest_digest)
        .then_some(verified)
}

/// Whether any requester holds this environment variable as a secret under
/// `secrets.read`.
#[cfg(unix)]
pub(crate) fn declared_secret(name: &str) -> bool {
    current_scopes()
        .requesters
        .values()
        .any(|scopes| scope_contains(scopes, "secrets.read", name))
}

/// The keyed digest of `data` under the key of the approval store, creating the
/// key as saving a first approval would. A program started directly, whose
/// approvals end with it, makes a key of its own instead. `None` when no store
/// is reachable, which is also when no approval can be saved.
#[cfg(unix)]
pub(crate) fn consent_digest(data: &[u8]) -> Option<String> {
    let key = approval_key_path()
        .and_then(|path| read_approval_key(&path).ok())
        .or_else(|| {
            if started_directly() {
                static OWN: OnceLock<Option<Vec<u8>>> = OnceLock::new();
                return OWN
                    .get_or_init(|| {
                        let mut key = vec![0u8; 32];
                        getrandom::getrandom(&mut key).ok()?;
                        Some(key)
                    })
                    .clone();
            }
            let security = PathBuf::from(std::env::var_os("ZIRK_RUNTIME_SECURITY_DIR")?);
            private_storage::create_dir_all(&security).ok()?;
            secure_directory(&security).ok()?;
            let _lock = private_storage::lock(&security).ok()?;
            load_or_create_key(&security.join("permissions.key")).ok()
        })?;
    zirk_runtime_core::permission_grant::keyed_digest(&key, data)
}

fn approval_key_path() -> Option<PathBuf> {
    #[cfg(windows)]
    let root = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)?
        .join("Zirk");
    #[cfg(not(windows))]
    let root = std::env::var_os("HOME")
        .map(PathBuf::from)?
        .join(".local/share/zirk");
    Some(root.join("security/permissions.key"))
}

fn read_approval_key(path: &std::path::Path) -> Result<Vec<u8>, ()> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| ())?;
    if !metadata.file_type().is_file() {
        return Err(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // Key material readable by another local account cannot authenticate
        // an application permission grant.
        if metadata.mode() & 0o077 != 0 || metadata.uid() != unsafe { libc::geteuid() } {
            return Err(());
        }
    }
    let key = private_storage::read(path).map_err(refusal)?;
    if key.len() != 32 {
        return Err(());
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_and_excessive_denials_are_not_reported() {
        let mut warned = BTreeSet::new();
        let mut report =
            |index: usize| new_warning(&mut warned, index.to_string(), || "denied".into());
        assert_eq!(report(0).as_deref(), Some("denied"));
        assert_eq!(report(0), None);
        for index in 1..MAX_WARNED_DENIALS - 1 {
            assert!(report(index).is_some());
        }
        let last = report(MAX_WARNED_DENIALS).unwrap();
        assert!(last.contains("will not be reported"), "{last}");
        assert_eq!(report(MAX_WARNED_DENIALS + 1), None);
        assert_eq!(warned.len(), MAX_WARNED_DENIALS);
    }

    #[test]
    fn no_field_can_forge_a_line_or_drive_the_terminal() {
        let hostile = "x\n  Requested by: forged\r\u{1b}[2J\u{2028}\u{202e}y";
        let labels = |text: &str| {
            text.lines()
                .map(|line| line.split(':').next().unwrap_or_default().to_owned())
                .collect::<Vec<_>>()
        };
        let prompt = prompt_text(
            hostile,
            hostile,
            hostile,
            hostile,
            Some("exact"),
            hostile,
            true,
        );
        assert_eq!(
            labels(&prompt),
            labels(&prompt_text("p", "o", "c", "r", Some("exact"), "q", true))
        );
        let warning = denial_text(hostile, hostile, hostile);
        assert_eq!(warning.lines().count(), 1);
        for text in [&prompt, &warning] {
            assert!(
                !text.contains(['\r', '\u{1b}', '\u{2028}', '\u{202e}']),
                "{text:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn no_operation_reaches_the_approval_store() {
        let store = Path::new("/home/ana/.local/share/zirk/security");
        let reaches = |resource, operation| reaches_directory(store, resource, operation);
        for inside in [
            "/home/ana/.local/share/zirk/security",
            "/home/ana/.local/share/zirk/security/permissions.key",
            "/home/ana/.local/share/zirk/SECURITY",
        ] {
            assert!(reaches(inside, None), "{inside}");
            assert!(reaches(inside, Some("directory.entries")), "{inside}");
        }
        for whole_tree in [
            "directory.copy.source",
            "directory.copy.replace",
            "directory.move.source",
            "directory.remove_all",
            "file.move.source",
        ] {
            assert!(reaches("/home/ana", Some(whole_tree)), "{whole_tree}");
            assert!(!reaches("/home/ana/project", Some(whole_tree)));
        }
        assert!(!reaches("/home/ana", Some("directory.entries")));
        assert!(!reaches("/home/ana/.local/share/zirk/security-notes", None));
    }

    #[test]
    fn an_answer_is_only_forgotten_when_no_launcher_named_a_project() {
        assert!(lacks_launcher(|_| false));
        // A launcher that failed to name everything still has to save it.
        for name in [
            RUNTIME_GRANT_ENV,
            "ZIRK_RUNTIME_PROJECT_ID",
            "ZIRK_RUNTIME_MANIFEST",
            "ZIRK_RUNTIME_MANIFEST_DIGEST",
            "ZIRK_RUNTIME_SECURITY_DIR",
        ] {
            assert!(!lacks_launcher(|set| set == name), "{name}");
        }
        let prompt = |until_exit| prompt_text("p", "o", "c", "r", None, "q", until_exit);
        assert!(
            prompt(true).ends_with("Allow this exact operation until the program ends? [y/N] ")
        );
        assert!(prompt(false).ends_with("Allow this exact operation? [y/N] "));
    }

    #[test]
    fn the_question_of_the_start_names_each_missing_resource_once() {
        let named = |requester: &str, capability: &str, resource: &str| DeclaredPermission {
            requester: requester.into(),
            capability: capability.into(),
            resource: resource.into(),
            shared: false,
        };
        let shared = |requester: &str, capability: &str, resource: &str| DeclaredPermission {
            shared: true,
            ..named(requester, capability, resource)
        };
        let mut scopes = PermissionScopes::default();
        add_scope(
            scopes.of_mut(APPLICATION_REQUESTER),
            "environment.read",
            "HOST",
        );
        let missing = missing_permissions(
            vec![
                named(APPLICATION_REQUESTER, "environment.read", "HOST"),
                named(APPLICATION_REQUESTER, "environment.read", "PORT"),
                named(APPLICATION_REQUESTER, "network.listen", "127.0.0.1:8080"),
                named(APPLICATION_REQUESTER, "network.listen", "somewhere"),
                named(APPLICATION_REQUESTER, "process.shell", "ls"),
                // The approval of the application is not for a package.
                named("acme.log", "environment.read", "HOST"),
                shared("acme.log", "environment.read", "HOST"),
                shared("acme.web", "environment.read", "HOST"),
                shared("acme.web", "network.listen", "127.0.0.1:8080"),
                shared("acme.tcp", "network.listen", "127.0.0.1:8080"),
            ],
            &scopes,
        );
        assert_eq!(
            startup_prompt_text("shop", &missing, |name| format!("<{name}>\nx"), false),
            format!(
                "Zirk permission request\n  Project: shop\n  Requested by: <{APPLICATION_REQUESTER}>\\nx\n    \
                 environment.read: PORT\n    network.listen: 127.0.0.1:8080\n      \
                 also for the package acme.web\n      also for the package acme.tcp\n    \
                 environment.read: HOST\n      for the package acme.web\n  \
                 Requested by: <acme.log>\\nx\n    environment.read: HOST\n\
                 Allow these 4 exact operations? [y/N] "
            )
        );
        assert!(
            startup_prompt_text("shop", &missing[..1], str::to_owned, true)
                .ends_with("Allow this exact operation until the program ends? [y/N] ")
        );
    }

    #[test]
    fn a_question_nobody_can_see_is_not_asked() {
        assert!(can_ask(true, true));
        assert!(!can_ask(true, false));
        assert!(!can_ask(false, true));
    }

    #[test]
    fn saving_an_approval_starts_from_the_record_on_disk() {
        let security = std::env::temp_dir().join(format!(
            "zirk-runtime-approvals-{}-{}",
            std::process::id(),
            NEXT_TEMP_FILE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let (project, digest) = ("a".repeat(64), "b".repeat(64));
        let save = |digest: &str, name: &str| {
            persist_scope_in(&security, project.clone(), digest.into(), None, |scopes| {
                add_scope(
                    scopes.of_mut(APPLICATION_REQUESTER),
                    "environment.read",
                    name,
                );
            })
            .unwrap();
        };
        let record = security.join("approvals").join(format!("{project}.json"));
        let saved = |digest: &str| {
            let key = load_or_create_key(&security.join("permissions.key")).unwrap();
            saved_scopes(&record, &project, digest, &key)
                .unwrap()
                .of(APPLICATION_REQUESTER)
                .environment_read
                .into_iter()
                .collect::<Vec<_>>()
        };
        save(&digest, "FIRST");
        save(&digest, "SECOND");
        assert_eq!(saved(&digest), ["FIRST", "SECOND"]);

        // `zirk permissions revoke` while the program runs.
        std::fs::remove_file(&record).unwrap();
        save(&digest, "THIRD");
        assert_eq!(saved(&digest), ["THIRD"]);

        let changed = "c".repeat(64);
        save(&changed, "FOURTH");
        assert_eq!(saved(&changed), ["FOURTH"]);

        std::thread::scope(|threads| {
            for index in 0..8 {
                let (save, changed) = (&save, &changed);
                threads.spawn(move || save(changed, &format!("PARALLEL_{index}")));
            }
        });
        assert_eq!(saved(&changed).len(), 9);
        std::fs::remove_dir_all(&security).unwrap();
    }

    #[test]
    fn a_large_native_binding_is_recorded_without_weighing_on_the_approval() {
        let names = (0..10_000)
            .map(|index| format!("binding_function_number_{index:05}"))
            .collect::<std::collections::BTreeSet<_>>();
        let declarations = serde_json::to_string(&std::collections::BTreeMap::from([(
            "acme.alpha".to_owned(),
            names.clone(),
        )]))
        .unwrap();
        assert!(declarations.len() > 64 * 1024);
        let key = [7u8; 32];
        let (project, digest) = ("a".repeat(64), "b".repeat(64));
        let record = declarations_record(&project, digest.clone(), &declarations, &key).unwrap();
        let verified = SignedPermissionGrant::decode_declarations(&record)
            .unwrap()
            .verify(&key)
            .unwrap();
        assert_eq!(verified.scopes().native_declarations["acme.alpha"], names);
        assert!(verified.scopes().requesters.is_empty());
        assert!(declarations_record(&project, digest, "not json", &key).is_err());
    }

    #[test]
    fn direct_requirement_write_distinguishes_application_from_dependency_identity() {
        set_active_requester(c"local");
        assert_eq!(active_requester(), APPLICATION_REQUESTER);
        set_active_requester(c"parser");
        assert_ne!(active_requester(), APPLICATION_REQUESTER);
        crate::context::requester::swap(std::ptr::null());
    }

    #[test]
    fn first_use_prompt_describes_each_finite_capability() {
        for (capability, description) in [
            ("filesystem.read", "read a file"),
            ("filesystem.write", "write a file"),
            ("filesystem.metadata", "inspect file metadata"),
            ("network.connect", "connect to a network service"),
            ("network.listen", "listen for TCP connections"),
            ("network.udp.send", "send a UDP datagram"),
            ("network.udp.listen", "listen for UDP datagrams"),
            ("network.local.connect", "connect to a local socket"),
            ("network.local.listen", "listen on a local socket"),
            ("network.inspect_interfaces", "inspect network interfaces"),
            ("environment.read", "read an environment variable"),
            ("environment.list_names", "list environment variable names"),
            ("secrets.read", "read a secret environment value"),
            ("process.execute", "execute a program"),
            ("process.shell", "run a shell command"),
            ("native.call", "call native code"),
        ] {
            assert_eq!(
                operation_description(capability),
                description,
                "{capability}"
            );
        }
    }

    #[test]
    fn resource_scopes_keep_network_operations_separate_and_canonical() {
        assert!(is_canonical_resource(
            "network.connect",
            "https://api.example:443"
        ));
        assert!(!is_canonical_resource(
            "network.connect",
            "https://api.example/path"
        ));
        assert!(is_canonical_resource("network.listen", "127.0.0.1:0"));
        assert!(!is_canonical_resource("network.listen", "127.0.0.1:080"));
        assert!(is_canonical_resource("network.udp.listen", "127.0.0.1:0"));
        assert!(is_canonical_resource(
            "network.udp.send",
            "udp://192.0.2.10:5353"
        ));
        assert!(is_canonical_resource(
            "network.udp.send",
            "udp-multicast://239.1.2.3"
        ));
        assert!(is_canonical_resource("environment.read", "APP_MODE"));
        assert!(!is_canonical_resource("environment.read", "BAD=NAME"));
        let absolute = if cfg!(windows) {
            r"C:\tmp\zirk-metadata-scope.txt"
        } else {
            "/tmp/zirk-metadata-scope.txt"
        };
        assert!(is_canonical_resource("filesystem.metadata", absolute));
        assert!(!is_canonical_resource(
            "filesystem.metadata",
            "../secret.txt"
        ));
        assert!(!is_canonical_resource("process.execute", "/usr/bin/tool"));
    }

    #[cfg(unix)]
    #[test]
    fn a_native_path_is_its_own_resource_and_is_shown_with_its_bytes() {
        let canonical = |path| is_canonical_resource("filesystem.read", path);
        assert!(canonical("\0/tmp/bad-\\xFF"));
        for forged in [
            "\0/tmp/plain",
            "\0/tmp/bad-\\xff",
            "\0/tmp/bad-\\xFF/../x",
            "\0/tmp/\\x00\\xFF",
            "\0tmp/bad-\\xFF",
            "/tmp/a\0b",
            "",
        ] {
            assert!(!canonical(forged), "{forged:?}");
        }

        let inside = filesystem_resource_starts_with;
        assert!(inside("\0/data/bad-\\xFF", "/data"));
        assert!(inside("\0/bad-\\xFF/file", "\0/bad-\\xFF"));
        assert!(!inside("\0/bad-\\xFF\\xFE", "\0/bad-\\xFF"));
        assert!(!inside("\0/data-\\xFF", "/data"));
        assert!(!inside("/bad-\u{fffd}/file", "\0/bad-\\xFF"));

        let shown = |path| {
            prompt_text(
                "app",
                "read a file",
                "filesystem.read",
                path,
                None,
                "app",
                false,
            )
            .lines()
            .find(|line| line.contains("Resource:"))
            .unwrap()
            .to_owned()
        };
        assert_eq!(
            shown("\0/tmp/bad-\\xFF"),
            r"  Resource: \u{0}/tmp/bad-\\xFF"
        );
        // A Unicode name that spells the escape stays distinct.
        assert_ne!(shown("\0/tmp/bad-\\xFF"), shown("/tmp/bad-\\xFF"));
    }

    #[test]
    fn metadata_scope_does_not_grant_content_read_but_read_includes_metadata() {
        let path = "/tmp/zirk-metadata-scope.txt";
        let metadata_only = ResourceScopes {
            filesystem_metadata: [path.to_owned()].into(),
            ..ResourceScopes::default()
        };
        assert!(scope_contains(&metadata_only, "filesystem.metadata", path));
        assert!(!scope_contains(&metadata_only, "filesystem.read", path));
        assert!(!scope_contains(&metadata_only, "filesystem.write", path));

        let read_scope = ResourceScopes {
            filesystem_read: [path.to_owned()].into(),
            ..ResourceScopes::default()
        };
        assert!(scope_contains(&read_scope, "filesystem.metadata", path));
        assert!(scope_contains(&read_scope, "filesystem.read", path));
    }

    #[cfg(windows)]
    #[test]
    fn windows_filesystem_grants_match_extended_and_regular_path_spellings() {
        let regular_file = r"C:\zirk\project\data.txt";
        let extended_file = r"\\?\C:\zirk\project\data.txt";
        let exact_scopes = ResourceScopes {
            filesystem_read: [extended_file.to_owned()].into(),
            filesystem_write: [extended_file.to_owned()].into(),
            filesystem_metadata: [extended_file.to_owned()].into(),
            ..ResourceScopes::default()
        };
        assert!(scope_contains(
            &exact_scopes,
            "filesystem.read",
            regular_file
        ));
        assert!(scope_contains(
            &exact_scopes,
            "filesystem.write",
            regular_file
        ));
        assert!(scope_contains(
            &exact_scopes,
            "filesystem.metadata",
            regular_file
        ));

        let saved_tree = FilesystemOperationScope {
            capability: "filesystem.read".into(),
            operation: "directory.walk".into(),
            requester: "local".into(),
            resource: r"\\?\C:\zirk\project\data".into(),
            extent: FilesystemScopeExtent::Descendants,
        };
        let saved_listing = FilesystemOperationScope {
            operation: "directory.entries".into(),
            extent: FilesystemScopeExtent::Directory,
            ..saved_tree.clone()
        };
        let listing_scopes = PermissionScopes {
            filesystem_operations: [saved_listing.clone()].into(),
            ..PermissionScopes::default()
        };
        let listing_request = FilesystemOperationScope {
            resource: r"C:\zirk\project\data".into(),
            ..saved_listing
        };
        assert!(filesystem_operation_scope_contains(
            &listing_scopes,
            &listing_request
        ));

        let subtree = PermissionScopes {
            filesystem_operations: [saved_tree].into(),
            ..PermissionScopes::default()
        };
        let child = FilesystemOperationScope {
            capability: "filesystem.read".into(),
            operation: "directory.walk".into(),
            requester: "local".into(),
            resource: r"C:\zirk\project\data\nested\item.txt".into(),
            extent: FilesystemScopeExtent::Descendants,
        };
        let sibling = FilesystemOperationScope {
            resource: r"C:\zirk\project\data-other\item.txt".into(),
            ..child.clone()
        };
        assert!(filesystem_operation_scope_contains(&subtree, &child));
        assert!(!filesystem_operation_scope_contains(&subtree, &sibling));
    }

    #[test]
    fn only_a_manifest_names_an_origin_for_a_private_network() {
        let requester = "test.private.names";
        let named = "private tcp://db:5432";
        change_live_scopes(|scopes| {
            add_scope(scopes.of_mut(requester), "network.connect", named);
        });
        // The operation has the name of the origin, even with that approval.
        assert!(!request_resource_for(requester, "network.connect", named));
        let scopes = PermissionScopes::default();
        assert!(!holds_declared(
            &scopes,
            requester,
            "network.connect",
            named
        ));
        let mut plain = ResourceScopes::default();
        add_scope(&mut plain, "network.connect", "tcp://db:5432");
        assert!(!scope_contains(&plain, "network.connect", named));
        let mut private = ResourceScopes::default();
        add_scope(&mut private, "network.connect", named);
        assert!(scope_contains(&private, "network.connect", "tcp://db:5432"));
        assert!(!scope_contains(
            &private,
            "network.connect",
            "tcp://db:5433"
        ));
    }

    #[test]
    #[cfg(unix)]
    fn a_named_folder_covers_what_is_in_it_and_nothing_else() {
        let mut scopes = PermissionScopes::default();
        add_declared(&mut scopes, "local", "filesystem.write", "/srv/covers/**");
        add_declared(&mut scopes, "local", "filesystem.read", "/srv/books/**");
        let plain = |requester: &str, capability: &str, resource: &str| {
            folder_contains(&scopes, requester, capability, resource, None)
        };
        assert!(plain("local", "filesystem.write", "/srv/covers/1.png"));
        assert!(plain("local", "filesystem.write", "/srv/covers/2026/1.png"));
        assert!(plain("local", "filesystem.metadata", "/srv/books/1"));
        for (requester, capability, resource) in [
            ("local", "filesystem.write", "/srv/covers"),
            ("local", "filesystem.write", "/srv/covers-old/1.png"),
            ("local", "filesystem.write", "/srv/1.png"),
            ("local", "filesystem.read", "/srv/covers/1.png"),
            ("local", "filesystem.metadata", "/srv/covers/1.png"),
            ("local", "filesystem.write", "/srv/books/1"),
            ("acme.web", "filesystem.write", "/srv/covers/1.png"),
        ] {
            assert!(!plain(requester, capability, resource), "{resource}");
        }

        let operation = |operation: &str, resource: &str| {
            filesystem_operation_scope_contains(
                &scopes,
                &FilesystemOperationScope {
                    capability: "filesystem.write".into(),
                    operation: operation.into(),
                    requester: "local".into(),
                    resource: resource.into(),
                    extent: FilesystemScopeExtent::Exact,
                },
            )
        };
        for name in ["directory.move.source", "file.move.source"] {
            assert!(!operation(name, "/srv/covers/old"), "{name}");
        }
        for name in [
            "file.remove",
            "directory.remove_all",
            "file.move.destination",
        ] {
            assert!(operation(name, "/srv/covers/old"), "{name}");
            assert!(!operation(name, "/srv/covers"), "{name}");
        }
        for name in ["directory.create", "directory.create_all", "upload.store"] {
            assert!(operation(name, "/srv/covers"), "{name}");
            assert!(!operation(name, "/srv"), "{name}");
        }
        for name in [
            "link.create.destination",
            "file.lock.exclusive",
            "directory.watch",
        ] {
            assert!(!operation(name, "/srv/covers/1"), "{name}");
        }

        // Moving it out is also a way to read it.
        let mut both = scopes.clone();
        add_declared(&mut both, "local", "filesystem.read", "/srv/covers/**");
        assert!(folder_contains(
            &both,
            "local",
            "filesystem.write",
            "/srv/covers/1.png",
            Some("file.move.source")
        ));
        assert!(!can_declare("filesystem.write", "//**"));
        assert!(!can_declare("filesystem.write", "/**"));
        assert!(can_declare("filesystem.write", "/srv/**"));

        // A file with that name is a file.
        let mut file = PermissionScopes::default();
        add_scope(file.of_mut("local"), "filesystem.write", "/srv/covers/**");
        assert!(!folder_contains(
            &file,
            "local",
            "filesystem.write",
            "/srv/covers/1",
            None
        ));
        assert!(holds_declared(
            &scopes,
            "local",
            "filesystem.write",
            "/srv/covers/new/**"
        ));
        assert!(!holds_declared(
            &scopes,
            "local",
            "filesystem.write",
            "/srv/**"
        ));
        assert!(!holds_declared(
            &file,
            "local",
            "filesystem.write",
            "/srv/covers/**"
        ));
    }

    #[test]
    fn filesystem_operation_scopes_do_not_widen_exact_grants_or_cross_operations() {
        let root = "/tmp/zirk-authorized-tree";
        let exact = PermissionScopes {
            requesters: [(
                "local".to_owned(),
                ResourceScopes {
                    filesystem_read: [root.to_owned()].into(),
                    ..ResourceScopes::default()
                },
            )]
            .into(),
            ..PermissionScopes::default()
        };
        let listing = FilesystemOperationScope {
            capability: "filesystem.read".into(),
            operation: "directory.entries".into(),
            requester: "local".into(),
            resource: root.into(),
            extent: FilesystemScopeExtent::Directory,
        };
        assert!(!filesystem_operation_scope_contains(&exact, &listing));

        let listing_scope = PermissionScopes {
            filesystem_operations: [listing.clone()].into(),
            ..PermissionScopes::default()
        };
        for other_operation in [
            FilesystemOperationScope {
                operation: "directory.walk".into(),
                extent: FilesystemScopeExtent::Descendants,
                ..listing.clone()
            },
            FilesystemOperationScope {
                operation: "directory.copy.source".into(),
                extent: FilesystemScopeExtent::Descendants,
                ..listing.clone()
            },
            FilesystemOperationScope {
                capability: "filesystem.write".into(),
                operation: "directory.remove_all".into(),
                extent: FilesystemScopeExtent::Descendants,
                ..listing.clone()
            },
            FilesystemOperationScope {
                operation: "link.read_target".into(),
                extent: FilesystemScopeExtent::Exact,
                ..listing.clone()
            },
            FilesystemOperationScope {
                operation: "directory.watch".into(),
                extent: FilesystemScopeExtent::Directory,
                ..listing.clone()
            },
        ] {
            assert!(
                !filesystem_operation_scope_contains(&listing_scope, &other_operation),
                "directory listing must not grant {}",
                other_operation.operation
            );
        }

        let subtree = PermissionScopes {
            filesystem_operations: [FilesystemOperationScope {
                capability: "filesystem.read".into(),
                operation: "directory.walk".into(),
                requester: "local".into(),
                resource: root.into(),
                extent: FilesystemScopeExtent::Descendants,
            }]
            .into(),
            ..PermissionScopes::default()
        };
        let child_walk = FilesystemOperationScope {
            capability: "filesystem.read".into(),
            operation: "directory.walk".into(),
            requester: "local".into(),
            resource: "/tmp/zirk-authorized-tree/nested/item.txt".into(),
            extent: FilesystemScopeExtent::Descendants,
        };
        let sibling_walk = FilesystemOperationScope {
            resource: "/tmp/zirk-authorized-tree-other/item.txt".into(),
            ..child_walk.clone()
        };
        let delete = FilesystemOperationScope {
            capability: "filesystem.write".into(),
            operation: "directory.remove_all".into(),
            requester: "local".into(),
            resource: child_walk.resource.clone(),
            extent: FilesystemScopeExtent::Descendants,
        };
        assert!(filesystem_operation_scope_contains(&subtree, &child_walk));
        assert!(!filesystem_operation_scope_contains(
            &subtree,
            &sibling_walk
        ));
        assert!(!filesystem_operation_scope_contains(&subtree, &delete));
    }

    #[test]
    fn approvals_belong_to_exactly_one_requester() {
        let approved = |requester: &str| {
            let mut scopes = PermissionScopes::default();
            add_scope(scopes.of_mut(requester), "environment.read", "APP_MODE");
            add_scope(
                scopes.of_mut(requester),
                "network.connect",
                "https://api.example:443",
            );
            scopes
        };
        let may = |scopes: &PermissionScopes, requester: &str| {
            scope_contains(&scopes.of(requester), "environment.read", "APP_MODE")
                || network_grant_from_scopes(&scopes.of(requester))
                    .unwrap()
                    .authorize_origin("https://api.example:443")
                    .is_ok()
        };

        let application = approved(APPLICATION_REQUESTER);
        assert!(may(&application, APPLICATION_REQUESTER));
        assert!(!may(&application, "acme.parser"));

        let dependency = approved("acme.parser");
        assert!(may(&dependency, "acme.parser"));
        assert!(!may(&dependency, "acme.logger"));
        assert!(!may(&dependency, APPLICATION_REQUESTER));
    }

    #[test]
    fn udp_broadcast_and_multicast_scopes_are_added_only_for_exact_destinations() {
        let mut scopes = ResourceScopes::default();
        add_scope(
            &mut scopes,
            "network.udp.send",
            "udp://255.255.255.255:9000",
        );
        assert!(scope_contains(
            &scopes,
            "network.udp.send",
            "udp://255.255.255.255:9000"
        ));
        assert!(!scope_contains(
            &scopes,
            "network.udp.send",
            "udp://255.255.255.255:9001"
        ));

        add_scope(&mut scopes, "network.udp.send", "udp-multicast://239.1.2.3");
        add_scope(&mut scopes, "network.udp.send", "udp://239.1.2.3:9000");
        assert!(scope_contains(
            &scopes,
            "network.udp.send",
            "udp-multicast://239.1.2.3"
        ));
        assert!(scope_contains(
            &scopes,
            "network.udp.send",
            "udp://239.1.2.3:9000"
        ));
        assert!(!scope_contains(
            &scopes,
            "network.udp.send",
            "udp://239.1.2.3:9001"
        ));
    }

    #[test]
    fn missing_grant_is_fail_closed() {
        if std::env::var_os(RUNTIME_GRANT_ENV).is_none() {
            assert!(verified_grant().is_none());
        }
    }

    #[test]
    fn verified_project_scopes_build_an_exact_network_policy() {
        let resources = ResourceScopes {
            network_connect: ["https://api.example:443".into()].into(),
            network_listen: ["127.0.0.1:8080".into()].into(),
            network_udp_destinations: ["udp://192.0.2.9:5353".into()].into(),
            network_udp_listen: ["127.0.0.1:5353".into()].into(),
            network_udp_broadcast_destinations: ["udp://255.255.255.255:9000".into()].into(),
            network_udp_multicast_groups: ["239.1.2.3".into()].into(),
            network_local_connect: ["unix:///tmp/zirk.sock".into()].into(),
            network_local_listen: ["npipe://./pipe/zirk".into()].into(),
            network_inspect_interfaces: true,
            ..ResourceScopes::default()
        };
        let scopes = PermissionScopes {
            requesters: [("local".to_owned(), resources)].into(),
            ..PermissionScopes::default()
        };
        let verified = SignedPermissionGrant::sign("a".repeat(64), "b".repeat(64), scopes, b"key")
            .unwrap()
            .verify(b"key")
            .unwrap();
        let grant = network_grant_from_verified(&verified).unwrap();
        assert!(grant.authorize_origin("https://api.example:443").is_ok());
        assert_eq!(
            grant.authorize_origin("https://other.example:443"),
            Err(NetworkPolicyError::PermissionDenied)
        );
        assert!(
            grant
                .authorize_listen("127.0.0.1:8080".parse().unwrap())
                .is_ok()
        );
        assert_eq!(
            grant.authorize_listen("127.0.0.1:8081".parse().unwrap()),
            Err(NetworkPolicyError::PermissionDenied)
        );
        assert_eq!(
            grant.authorize_udp_send("192.0.2.9:5353".parse().unwrap()),
            Ok(())
        );
        assert_eq!(
            grant.authorize_udp_bind("127.0.0.1:5353".parse().unwrap()),
            Ok(())
        );
        assert_eq!(
            grant.authorize_udp_broadcast("255.255.255.255:9000".parse().unwrap()),
            Ok(())
        );
        assert_eq!(
            grant.authorize_udp_multicast("239.1.2.3".parse().unwrap()),
            Ok(())
        );
        assert_eq!(
            grant.authorize_local_connect("unix:///tmp/zirk.sock"),
            Ok(())
        );
        assert_eq!(grant.authorize_local_listen("npipe://./pipe/zirk"), Ok(()));
        assert_eq!(grant.authorize_interface_inspection(), Ok(()));
    }

    #[test]
    fn standalone_first_use_creates_the_manifest_without_overwriting() {
        let root = std::env::temp_dir().join(format!(
            "zirk-runtime-manifest-create-{}-{}",
            std::process::id(),
            NEXT_TEMP_FILE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let manifest = root.join(".zkinit");
        let template = "project {\n    name: \"local.fixture\";\n    version: \"0.1.0\";\n    type: application;\n    entry: \"main.zrk\";\n}\n\nsource \".\";\n";
        let updated = insert_requirement(template, "network.connect").unwrap();

        atomic_create(&manifest, updated.as_bytes()).unwrap();
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), updated);
        assert!(atomic_create(&manifest, b"replacement").is_err());
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), updated);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dependency_first_use_ensures_a_manifest_without_duplicating_its_requirement() {
        let root = std::env::temp_dir().join(format!(
            "zirk-runtime-dependency-manifest-{}-{}",
            std::process::id(),
            NEXT_TEMP_FILE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let manifest = root.join(".zkinit");
        let template = "project {\n    name: \"local.fixture\";\n    version: \"0.1.0\";\n    type: application;\n    entry: \"main.zrk\";\n}\n\nsource \".\";\n";

        assert!(ensure_manifest_exists_at(&manifest, template));
        let created = std::fs::read_to_string(&manifest).unwrap();
        assert_eq!(created, template);
        assert!(!manifest_has_requirement(&created, "filesystem.read"));
        assert!(ensure_manifest_exists_at(&manifest, "replacement"));
        assert_eq!(std::fs::read_to_string(&manifest).unwrap(), template);

        std::fs::remove_dir_all(root).unwrap();
    }
}
