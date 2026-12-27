//! Names that are not UTF-8, which only Linux file systems accept here.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

use zirk_runtime_core::permission_grant::{FilesystemOperationScope, PermissionScopes};

use super::paths::{self, Style};
use super::*;

fn scope(
    capability: &str,
    operation: &str,
    resource: &str,
    extent: FilesystemScopeExtent,
) -> FilesystemOperationScope {
    FilesystemOperationScope {
        capability: capability.into(),
        operation: operation.into(),
        requester: "local".into(),
        resource: resource.into(),
        extent,
    }
}

#[test]
fn iterated_watched_and_linked_non_unicode_names_keep_their_bytes() {
    let _serial = crate::environment::tests::GRANT_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!("zirk-native-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let root_text = root.to_str().unwrap().to_owned();
    let native = root.join(OsStr::from_bytes(b"bad-\xff"));
    // A different, valid name with the same display form.
    let lookalike = root.join("bad-\u{fffd}");
    std::fs::write(&native, "native").unwrap();
    std::fs::write(&lookalike, "lookalike").unwrap();
    std::os::unix::fs::symlink(OsStr::from_bytes(b"bad-\xff"), root.join("link")).unwrap();
    let lookalike_text = lookalike.to_str().unwrap().to_owned();

    let mut scopes = PermissionScopes::default();
    scopes.of_mut("local").filesystem_read = [lookalike_text.clone()].into();
    use FilesystemScopeExtent::{Directory, Exact};
    scopes.filesystem_operations = [
        scope(
            "filesystem.read",
            "directory.entries",
            &root_text,
            Directory,
        ),
        scope(
            "filesystem.metadata",
            "link.read_target",
            root.join("link").to_str().unwrap(),
            Exact,
        ),
        scope(
            "filesystem.metadata",
            "directory.watch",
            &root_text,
            Directory,
        ),
    ]
    .into();
    let operations = scopes.filesystem_operations.clone();
    crate::permissions::replace_current_scopes_for_test(scopes);

    // Iteration.
    let (scope_text, directory) = open_authorized_directory(
        &root_text,
        "filesystem.read",
        "directory.entries",
        Directory,
    )
    .unwrap();
    let reader = register_directory_reader(
        scope_text,
        "directory.entries",
        directory.entries().unwrap(),
    )
    .unwrap();
    let mut entries = Vec::new();
    loop {
        let entry = directory_entry_value(reader).unwrap();
        if entry.is_empty() {
            break;
        }
        entries.push(entry[1..].to_owned());
    }
    let spelling = entries
        .iter()
        .find(|entry| entry.starts_with('\0'))
        .expect("the non-Unicode entry is listed");
    assert_eq!(spelling, &format!("\0{root_text}/bad-\\xFF"));
    assert_eq!(paths::to_text(spelling), None);
    assert_eq!(paths::display(spelling), lookalike_text);

    // The spelling reaches the file it names, and lexical results compose.
    assert_eq!(paths::host_path(spelling).unwrap(), native);
    let rebuilt = paths::join(
        &root_text,
        &paths::name(spelling, Style::Posix).unwrap(),
        Style::Posix,
    );
    assert_eq!(&rebuilt, spelling);
    let resolved = resolve_path(spelling, false).unwrap();
    let mut opened = open_resolved(&resolved, true, false, false, false).unwrap();
    let mut content = String::new();
    opened.read_to_string(&mut content).unwrap();
    assert_eq!(content, "native");

    // Consent for the look-alike never covers the native name.
    assert!(open_read_path(&lookalike_text).is_ok());
    assert!(matches!(
        open_read_path(spelling),
        Err(FsError::PermissionDenied)
    ));

    // Consent for the native name covers exactly it, also after the approval
    // record is written and read back.
    let mut scopes = PermissionScopes::default();
    scopes.of_mut("local").filesystem_read = [spelling.clone()].into();
    let record = serde_json::to_string(&scopes).unwrap();
    let saved: PermissionScopes = serde_json::from_str(&record).unwrap();
    assert_eq!(saved, scopes);
    scopes.filesystem_operations = operations;
    crate::permissions::replace_current_scopes_for_test(scopes);
    assert!(open_read_path(spelling).is_ok());
    assert!(matches!(
        open_read_path(&lookalike_text),
        Err(FsError::PermissionDenied)
    ));

    // Link targets.
    assert_eq!(
        link_read_target(root.join("link").to_str().unwrap()),
        Ok("\0bad-\\xFF".to_owned())
    );

    // Watch events.
    let watcher = directory_watch(&root_text, false, 8).unwrap();
    let created = root.join(OsStr::from_bytes(b"new-\xfe"));
    std::fs::write(&created, "x").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match watcher_next(&[watcher as i64]) {
            Ok(event) => {
                // SAFETY: a successful event carries a live managed String.
                let text = unsafe { crate::string::borrow(event.payload) }.unwrap();
                let text = unsafe { text.as_str() }.to_owned();
                if text == "c\0new-\\xFE" {
                    break;
                }
            }
            Err(FsError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error) => panic!("watcher failed: {error:?}"),
        }
        assert!(std::time::Instant::now() < deadline, "no creation event");
    }
    watcher_close(&[watcher as i64]).unwrap();

    crate::permissions::replace_current_scopes_for_test(PermissionScopes::default());
    std::fs::remove_dir_all(&root).unwrap();
}
