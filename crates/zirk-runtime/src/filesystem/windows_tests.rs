//! Locks, watchers, temporaries and moves on Windows. Reparse points are made
//! with junctions, which need no privilege.

use std::path::{Path, PathBuf};
use std::sync::MutexGuard;
use std::time::{Duration, Instant};

use zirk_runtime_core::permission_grant::{FilesystemOperationScope, PermissionScopes};

use super::ops::{Value, run_suspending};
use super::*;

const WRITE: &str = "filesystem.write";
const READ: &str = "filesystem.read";
const METADATA: &str = "filesystem.metadata";

/// One scratch directory and the approvals of one test. Tests run one at a
/// time because approvals are process-wide.
struct Sandbox {
    root: PathBuf,
    scopes: PermissionScopes,
    _serial: MutexGuard<'static, ()>,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let serial = crate::environment::tests::GRANT_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!("zirk-win-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        crate::permissions::replace_current_scopes_for_test(PermissionScopes::default());
        Self {
            root,
            scopes: PermissionScopes::default(),
            _serial: serial,
        }
    }

    fn path(&self, name: &str) -> String {
        if name.is_empty() {
            self.root.to_str().unwrap().to_owned()
        } else {
            self.root.join(name).to_str().unwrap().to_owned()
        }
    }

    fn allow(
        &mut self,
        capability: &str,
        operation: &str,
        name: &str,
        extent: FilesystemScopeExtent,
    ) {
        let resource = self.path(name);
        self.scopes
            .filesystem_operations
            .insert(FilesystemOperationScope {
                capability: capability.into(),
                operation: operation.into(),
                requester: "local".into(),
                resource,
                extent,
            });
        crate::permissions::replace_current_scopes_for_test(self.scopes.clone());
    }

    fn allow_content(&mut self, name: &str) {
        let resource = self.path(name);
        let scopes = self.scopes.of_mut("local");
        scopes.filesystem_read.insert(resource.clone());
        scopes.filesystem_write.insert(resource.clone());
        scopes.filesystem_metadata.insert(resource);
        crate::permissions::replace_current_scopes_for_test(self.scopes.clone());
    }

    fn open(&mut self, name: &str, flags: u32) -> u64 {
        self.allow_content(name);
        let open = open_file_resource(&self.path(name), flags).unwrap();
        let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
        files().lock().unwrap().insert(handle, open);
        handle
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        crate::permissions::replace_current_scopes_for_test(PermissionScopes::default());
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn close(handle: u64) {
    files().lock().unwrap().remove(&handle);
}

fn lock(file: u64, exclusive: bool, nonblocking: bool) -> Result<u64, FsError> {
    acquire_file_lock(file, exclusive, nonblocking).map(|out| out.scalar)
}

fn junction(link: &Path, target: &Path) {
    let plain = |path: &Path| {
        path.to_str()
            .unwrap()
            .trim_start_matches(r"\\?\")
            .to_owned()
    };
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J", &plain(link), &plain(target)])
        .status()
        .unwrap();
    assert!(status.success());
}

fn lockable(sandbox: &mut Sandbox) {
    std::fs::write(sandbox.root.join("data"), "content").unwrap();
    sandbox.allow(
        WRITE,
        "file.lock.exclusive",
        "data",
        FilesystemScopeExtent::Exact,
    );
    sandbox.allow(
        READ,
        "file.lock.shared",
        "data",
        FilesystemScopeExtent::Exact,
    );
}

#[test]
fn exclusive_locks_contend_and_closing_the_first_releases() {
    let mut sandbox = Sandbox::new("lock-exclusive");
    lockable(&mut sandbox);
    let first = sandbox.open("data", FLAG_READ | FLAG_WRITE);
    let second = sandbox.open("data", FLAG_READ | FLAG_WRITE);

    let held = lock(first, true, true).unwrap();
    assert_eq!(lock(second, true, true), Err(FsError::WouldBlock));
    assert_eq!(lock(second, false, true), Err(FsError::WouldBlock));
    // Advisory: the content stays readable and writable through other handles.
    let data = sandbox.root.join("data");
    assert_eq!(std::fs::read_to_string(&data).unwrap(), "content");
    std::fs::write(&data, "changed").unwrap();

    release_file_lock(held).unwrap();
    assert_eq!(release_file_lock(held), Err(FsError::Closed));
    let held = lock(second, true, true).unwrap();
    release_file_lock(held).unwrap();
    close(first);
    close(second);
}

#[test]
fn shared_locks_coexist_and_exclude_writers() {
    let mut sandbox = Sandbox::new("lock-shared");
    lockable(&mut sandbox);
    let first = sandbox.open("data", FLAG_READ | FLAG_WRITE);
    let second = sandbox.open("data", FLAG_READ | FLAG_WRITE);
    let third = sandbox.open("data", FLAG_READ | FLAG_WRITE);

    let one = lock(first, false, true).unwrap();
    let two = lock(second, false, true).unwrap();
    assert_eq!(lock(third, true, true), Err(FsError::WouldBlock));
    release_file_lock(one).unwrap();
    release_file_lock(two).unwrap();
    release_file_lock(lock(third, true, true).unwrap()).unwrap();
    for file in [first, second, third] {
        close(file);
    }
}

#[test]
fn an_append_only_handle_can_hold_the_exclusive_lock() {
    let mut sandbox = Sandbox::new("lock-append");
    lockable(&mut sandbox);
    let file = sandbox.open("data", FLAG_APPEND);
    release_file_lock(lock(file, true, true).unwrap()).unwrap();
    close(file);
}

#[test]
fn a_waiting_lock_is_granted_after_the_holder_releases() {
    let mut sandbox = Sandbox::new("lock-waiting");
    lockable(&mut sandbox);
    let first = sandbox.open("data", FLAG_READ | FLAG_WRITE);
    let second = sandbox.open("data", FLAG_READ | FLAG_WRITE);
    let held = lock(first, true, true).unwrap();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        release_file_lock(held).unwrap();
    });
    let waited = lock(second, true, false).unwrap();
    releaser.join().unwrap();
    release_file_lock(waited).unwrap();
    close(first);
    close(second);
}

#[test]
fn cancelling_a_suspended_lock_wait_leaves_nothing_locked() {
    let mut sandbox = Sandbox::new("lock-cancel");
    lockable(&mut sandbox);
    let _pool = crate::managed_blocking::tests::lock_pool_tests();
    let first = sandbox.open("data", FLAG_READ | FLAG_WRITE);
    let second = sandbox.open("data", FLAG_READ | FLAG_WRITE);
    let held = lock(first, true, true).unwrap();
    let locks = LOCK_COUNT.load(Ordering::Acquire);

    let _ = crate::executor::Executor::new().run_with_root(move || {
        let waiter = crate::executor::current_task();
        // Runs only while the waiter is suspended, which shows that waiting
        // does not occupy the executor.
        crate::executor::spawn(move || {
            crate::executor::cancel_current(waiter);
            0
        });
        let result = run_async_fs_job_cancellable(move |cancellation| {
            acquire_file_lock_resource(second, true, false, Some(cancellation))
        });
        assert!(matches!(result, Err(FsError::Cancelled)));
        0
    });
    crate::managed_blocking::shutdown_managed_pool();

    assert_eq!(LOCK_COUNT.load(Ordering::Acquire), locks);
    release_file_lock(held).unwrap();
    release_file_lock(lock(second, true, true).unwrap()).unwrap();
    close(first);
    close(second);
}

#[test]
fn a_lock_needs_its_own_exact_approval() {
    let mut sandbox = Sandbox::new("lock-denied");
    std::fs::write(sandbox.root.join("data"), "content").unwrap();
    let file = sandbox.open("data", FLAG_READ | FLAG_WRITE);
    assert_eq!(lock(file, true, true), Err(FsError::PermissionDenied));
    close(file);
}

/// Reads watcher events until `done` accepts the list.
fn events_until(watcher: u64, done: impl Fn(&[String]) -> bool) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut events = Vec::new();
    while !done(&events) {
        match watcher_next(&[watcher as i64]) {
            Ok(event) => {
                // SAFETY: a successful event carries a live managed String.
                let text = unsafe { crate::string::borrow(event.payload) }.unwrap();
                events.push(unsafe { text.as_str() }.to_owned());
            }
            Err(FsError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => panic!("watcher failed after {events:?}: {error:?}"),
        }
        assert!(Instant::now() < deadline, "events: {events:?}");
    }
    events
}

fn watched(tag: &str, recursive: bool, capacity: u32) -> (Sandbox, u64) {
    let mut sandbox = Sandbox::new(tag);
    std::fs::create_dir(sandbox.root.join("watched")).unwrap();
    let extent = watcher_request_extent(recursive);
    sandbox.allow(METADATA, "directory.watch", "watched", extent);
    let watcher = directory_watch(&sandbox.path("watched"), recursive, capacity).unwrap();
    (sandbox, watcher)
}

#[test]
fn a_recursive_watcher_reports_changes_and_adjacent_rename_pairs() {
    let (sandbox, watcher) = watched("watch-events", true, 64);
    let root = sandbox.root.join("watched");
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::write(root.join("sub").join("a"), "1").unwrap();
    std::fs::rename(root.join("sub").join("a"), root.join("sub").join("b")).unwrap();
    std::fs::remove_file(root.join("sub").join("b")).unwrap();
    let events = events_until(watcher, |events| {
        events.iter().any(|event| event == r"dsub\b")
    });
    assert!(events.contains(&"csub".to_owned()), "{events:?}");
    assert!(events.contains(&r"csub\a".to_owned()), "{events:?}");
    assert!(
        events.windows(2).any(|pair| pair == [r"rsub\a", r"rsub\b"]),
        "{events:?}"
    );
    watcher_close(&[watcher as i64]).unwrap();
}

#[test]
fn a_full_watcher_queue_reports_overflow() {
    let (sandbox, watcher) = watched("watch-overflow", false, 1);
    for index in 0..64 {
        std::fs::write(sandbox.root.join("watched").join(index.to_string()), "x").unwrap();
    }
    events_until(watcher, |events| events.iter().any(|event| event == "o"));
    watcher_close(&[watcher as i64]).unwrap();
}

#[test]
fn closing_with_a_read_pending_stops_the_watch_and_frees_its_slot() {
    let before = WATCHER_COUNT.load(Ordering::Acquire);
    let (sandbox, watcher) = watched("watch-close", true, 8);
    assert_eq!(
        watcher_next(&[watcher as i64]).map(|_| ()),
        Err(FsError::WouldBlock)
    );
    watcher_close(&[watcher as i64]).unwrap();
    assert_eq!(WATCHER_COUNT.load(Ordering::Acquire), before);
    assert_eq!(
        watcher_next(&[watcher as i64]).map(|_| ()),
        Err(FsError::Closed)
    );
    std::fs::remove_dir(sandbox.root.join("watched")).unwrap();
}

#[test]
fn removing_the_watched_directory_reports_closure() {
    let (sandbox, watcher) = watched("watch-removed", false, 8);
    std::fs::remove_dir(sandbox.root.join("watched")).unwrap();
    events_until(watcher, |events| events.iter().any(|event| event == "x"));
    watcher_close(&[watcher as i64]).unwrap();
}

#[test]
fn a_recursive_watcher_does_not_look_through_a_junction() {
    let (sandbox, watcher) = watched("watch-junction", true, 64);
    let outside = sandbox.root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    junction(&sandbox.root.join("watched").join("link"), &outside);
    std::fs::write(outside.join("secret"), "x").unwrap();
    std::fs::write(sandbox.root.join("watched").join("marker"), "x").unwrap();
    let events = events_until(watcher, |events| {
        events.iter().any(|event| event == "cmarker")
    });
    assert!(
        !events.iter().any(|event| event.contains("secret")),
        "{events:?}"
    );
    watcher_close(&[watcher as i64]).unwrap();
}

#[test]
fn a_watcher_rejects_bad_capacities_and_missing_approval() {
    let sandbox = Sandbox::new("watch-denied");
    let path = sandbox.path("");
    assert_eq!(directory_watch(&path, false, 0), Err(FsError::Limit));
    assert_eq!(
        directory_watch(&path, false, MAX_WATCHER_QUEUE_CAPACITY + 1),
        Err(FsError::Limit)
    );
    assert_eq!(
        directory_watch(&path, false, 8),
        Err(FsError::PermissionDenied)
    );
}

fn temporary(tag: &str, is_directory: bool) -> (Sandbox, u64, PathBuf) {
    let mut sandbox = Sandbox::new(tag);
    let operation = if is_directory {
        "temporary.directory"
    } else {
        "temporary.file"
    };
    sandbox.allow(WRITE, operation, "", FilesystemScopeExtent::Directory);
    let handle = temporary_create(&sandbox.path(""), is_directory).unwrap();
    let path = temporaries().lock().unwrap()[&handle].path.clone();
    (sandbox, handle, PathBuf::from(path))
}

/// The access entries `icacls` lists for a path.
fn access_entries(path: &Path) -> Vec<String> {
    let plain = path
        .to_str()
        .unwrap()
        .trim_start_matches(r"\\?\")
        .to_owned();
    let output = std::process::Command::new("icacls")
        .arg(plain)
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains(":("))
        .map(str::to_owned)
        .collect()
}

#[test]
fn temporaries_have_unpredictable_names_and_one_access_entry() {
    let (mut sandbox, file, path) = temporary("temporary-file", false);
    let other = temporary_create(&sandbox.path(""), false).unwrap();
    let other_path = temporaries().lock().unwrap()[&other].path.clone();
    assert_ne!(Path::new(&other_path), path);
    let name = path.file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with(".zirk-tmp-") && name.len() == ".zirk-tmp-".len() + 32);
    assert_eq!(access_entries(&path).len(), 1);
    // The held handle does not block ordinary use of the file.
    sandbox.allow_content(name);
    direct_write(path.to_str().unwrap(), b"data").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"data");
    temporary_cleanup(file).unwrap();
    temporary_cleanup(other).unwrap();
    assert!(!path.exists() && !Path::new(&other_path).exists());
}

#[test]
fn exclusive_creation_never_reuses_an_existing_name() {
    let sandbox = Sandbox::new("temporary-exclusive");
    std::fs::write(sandbox.root.join("taken"), "keep").unwrap();
    let parent = open_directory_chain(&sandbox.root).unwrap();
    let security = win32::OwnerOnly::for_current_user().unwrap();
    for directory in [false, true] {
        assert_eq!(
            win32::create_private(&parent, "taken".as_ref(), directory, &security).map(|_| ()),
            Err(FsError::AlreadyExists)
        );
    }
    assert_eq!(std::fs::read(sandbox.root.join("taken")).unwrap(), b"keep");
}

#[test]
fn directory_cleanup_removes_read_only_entries_and_never_follows_junctions() {
    let (sandbox, handle, path) = temporary("temporary-tree", true);
    let outside = sandbox.root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), "x").unwrap();
    std::fs::create_dir(path.join("sub")).unwrap();
    let locked = path.join("sub").join("read-only");
    std::fs::write(&locked, "x").unwrap();
    let mut permissions = std::fs::metadata(&locked).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&locked, permissions).unwrap();
    junction(&path.join("link"), &outside);
    assert_eq!(access_entries(&locked).len(), 1, "children inherit");

    temporary_cleanup(handle).unwrap();
    assert!(!path.exists());
    assert_eq!(std::fs::read(outside.join("keep")).unwrap(), b"x");
}

#[test]
fn cleanup_refuses_a_replacement_and_keeps_the_resource() {
    let (_sandbox, handle, path) = temporary("temporary-replaced", false);
    std::fs::rename(&path, path.with_extension("moved")).unwrap();
    std::fs::write(&path, "replacement").unwrap();
    assert_eq!(temporary_cleanup(handle), Err(FsError::InvalidPath));
    assert_eq!(std::fs::read(&path).unwrap(), b"replacement");
    temporary_release(handle).unwrap();
}

#[test]
fn a_temporary_needs_approval_for_its_directory() {
    let sandbox = Sandbox::new("temporary-denied");
    let count = TEMPORARY_COUNT.load(Ordering::Acquire);
    assert_eq!(
        temporary_create(&sandbox.path(""), false),
        Err(FsError::PermissionDenied)
    );
    assert_eq!(TEMPORARY_COUNT.load(Ordering::Acquire), count);
    assert!(std::fs::read_dir(&sandbox.root).unwrap().next().is_none());
}

fn movable(tag: &str) -> Sandbox {
    let mut sandbox = Sandbox::new(tag);
    for name in ["source", "destination", "DESTINATION", "fresh"] {
        for operation in ["directory.move.source", "directory.move.destination"] {
            sandbox.allow(WRITE, operation, name, FilesystemScopeExtent::Exact);
        }
        for operation in ["file.move.source", "file.move.destination"] {
            sandbox.allow(WRITE, operation, name, FilesystemScopeExtent::Exact);
        }
    }
    sandbox
}

#[test]
fn a_move_without_replacement_keeps_both_paths_when_the_destination_exists() {
    let sandbox = movable("move-exists");
    let source = sandbox.root.join("source");
    let destination = sandbox.root.join("destination");
    std::fs::write(&source, "source").unwrap();
    std::fs::write(&destination, "destination").unwrap();
    let parent = open_directory_chain(&sandbox.root).unwrap();

    // The system call itself refuses, with no earlier existence check.
    assert_eq!(
        rename_without_replacement(&parent, "source".as_ref(), &parent, "destination".as_ref()),
        Err(FsError::AlreadyExists)
    );
    for spelling in ["destination", "DESTINATION"] {
        assert_eq!(
            single::move_file(
                &sandbox.path("source"),
                &sandbox.path(spelling),
                false,
                &|| false
            ),
            Err(FsError::AlreadyExists)
        );
    }
    assert_eq!(std::fs::read(&source).unwrap(), b"source");
    assert_eq!(std::fs::read(&destination).unwrap(), b"destination");
}

#[test]
fn a_move_without_replacement_publishes_files_and_directories() {
    let sandbox = movable("move-publish");
    std::fs::write(sandbox.root.join("source"), "file").unwrap();
    single::move_file(
        &sandbox.path("source"),
        &sandbox.path("fresh"),
        false,
        &|| false,
    )
    .unwrap();
    assert!(!sandbox.root.join("source").exists());
    assert_eq!(std::fs::read(sandbox.root.join("fresh")).unwrap(), b"file");

    std::fs::create_dir(sandbox.root.join("source")).unwrap();
    std::fs::write(sandbox.root.join("source").join("child"), "x").unwrap();
    std::fs::create_dir(sandbox.root.join("destination")).unwrap();
    assert_eq!(
        move_directory_entry(&sandbox.path("source"), &sandbox.path("destination"), false),
        Err(FsError::AlreadyExists)
    );
    assert!(sandbox.root.join("source").join("child").exists());
    std::fs::remove_dir(sandbox.root.join("destination")).unwrap();
    move_directory_entry(&sandbox.path("source"), &sandbox.path("destination"), false).unwrap();
    assert!(sandbox.root.join("destination").join("child").exists());
}

#[test]
fn a_cancelled_or_unapproved_move_has_no_effect() {
    let sandbox = movable("move-cancelled");
    std::fs::write(sandbox.root.join("source"), "source").unwrap();
    let (from, to) = (sandbox.path("source"), sandbox.path("fresh"));
    assert_eq!(
        single::move_file(&from, &to, false, &|| true),
        Err(FsError::Cancelled)
    );
    assert_eq!(
        single::move_file(&from, &sandbox.path("unapproved"), false, &|| false),
        Err(FsError::PermissionDenied)
    );

    let _pool = crate::managed_blocking::tests::lock_pool_tests();
    let _ = crate::executor::Executor::new().run_with_root(move || {
        crate::executor::cancel_current(crate::executor::current_task());
        let result = run_suspending(move |cancelled| {
            single::move_file(&from, &to, false, cancelled).map(|()| Value::Unit)
        });
        assert!(matches!(result, Err(FsError::Cancelled)));
        0
    });
    crate::managed_blocking::shutdown_managed_pool();
    assert!(sandbox.root.join("source").exists());
    assert!(!sandbox.root.join("fresh").exists());
}

#[test]
fn same_file_compares_objects_not_spellings() {
    let mut sandbox = Sandbox::new("same-file");
    for name in ["a", "A", "hard", "other"] {
        sandbox.allow_content(name);
    }
    std::fs::write(sandbox.root.join("a"), "x").unwrap();
    std::fs::write(sandbox.root.join("other"), "x").unwrap();
    std::fs::hard_link(sandbox.root.join("a"), sandbox.root.join("hard")).unwrap();
    let a = sandbox.path("a");
    assert_eq!(single::same_file(&a, &sandbox.path("A")), Ok(true));
    assert_eq!(single::same_file(&a, &sandbox.path("hard")), Ok(true));
    assert_eq!(single::same_file(&a, &sandbox.path("other")), Ok(false));
    assert_eq!(
        single::same_file(&a, &sandbox.path("unapproved")),
        Err(FsError::PermissionDenied)
    );
}

#[test]
fn spellings_windows_would_reinterpret_are_rejected() {
    let mut sandbox = Sandbox::new("rejected");
    sandbox.allow(
        WRITE,
        "directory.create",
        "",
        FilesystemScopeExtent::Directory,
    );
    std::fs::write(sandbox.root.join("a"), "x").unwrap();
    let root = sandbox.path("");
    for name in ["a.", "a ", "a:stream", "a::$DATA", "NUL", "con.txt"] {
        assert_eq!(
            resolve_target_entry(&format!(r"{root}\{name}")).map(|_| ()),
            Err(FsError::InvalidPath),
            "{name:?}"
        );
    }
    for path in [r"\\.\NUL", r"\\.\PhysicalDrive0", r"\\?\GLOBALROOT\Device"] {
        assert_eq!(
            lexical_absolute(HostPath::new(path)),
            Err(FsError::InvalidPath),
            "{path:?}"
        );
    }
}

#[test]
fn removing_a_tree_removes_junctions_without_following_them() {
    let mut sandbox = Sandbox::new("remove-junction");
    sandbox.allow(
        WRITE,
        "directory.remove_all",
        "tree",
        FilesystemScopeExtent::Descendants,
    );
    sandbox.allow(
        WRITE,
        "directory.remove",
        "link",
        FilesystemScopeExtent::Exact,
    );
    let outside = sandbox.root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), "x").unwrap();
    std::fs::create_dir(sandbox.root.join("tree")).unwrap();
    junction(&sandbox.root.join("tree").join("link"), &outside);
    junction(&sandbox.root.join("link"), &outside);

    remove_all(&sandbox.path("tree"), 8, 100).unwrap();
    remove_one(&sandbox.path("link")).unwrap();
    assert!(!sandbox.root.join("tree").exists());
    assert!(!sandbox.root.join("link").exists());
    assert_eq!(std::fs::read(outside.join("keep")).unwrap(), b"x");
}

#[test]
fn device_namespaces_and_pipes_are_not_files() {
    for path in [
        "//?/GLOBALROOT/Device",
        r"\\?/PhysicalDrive0",
        r"/\?\NUL",
        r"\\.\PhysicalDrive0",
        r"\\localhost\pipe\x",
        r"\\?\UNC\localhost\PIPE\x",
    ] {
        let result = lexical_absolute(Path::new(path));
        assert!(matches!(result, Err(FsError::InvalidPath)), "{path}");
    }
}

#[test]
fn an_unapproved_share_is_refused_before_it_is_contacted() {
    let _sandbox = Sandbox::new("share");
    // Looking the name up would report it as missing instead.
    let path = r"\\zirk-test.invalid\share\file";
    assert!(matches!(
        resolve_path(path, true),
        Err(FsError::PermissionDenied)
    ));
    assert!(matches!(
        resolve_target_entry(path),
        Err(FsError::PermissionDenied)
    ));
}

#[test]
fn a_watcher_ends_when_its_directory_is_moved_away() {
    let (sandbox, watcher) = watched("watch-moved", true, 64);
    let moved = sandbox.root.join("elsewhere");
    std::fs::rename(sandbox.root.join("watched"), &moved).unwrap();
    std::fs::create_dir(sandbox.root.join("watched")).unwrap();
    std::fs::write(moved.join("private.txt"), "x").unwrap();
    let events = events_until(watcher, |events| events.iter().any(|event| event == "x"));
    assert!(
        !events.iter().any(|event| event.contains("private")),
        "{events:?}"
    );
    watcher_close(&[watcher as i64]).unwrap();
}
