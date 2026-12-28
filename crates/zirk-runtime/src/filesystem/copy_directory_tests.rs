use std::os::unix::fs::PermissionsExt;

use zirk_runtime_core::permission_grant::{FilesystemOperationScope, PermissionScopes};

use super::*;

/// A scratch directory whose entries may be copied over each other. The
/// guard keeps other tests from changing the process-wide approvals.
fn granted(tag: &str) -> (PathBuf, std::sync::MutexGuard<'static, ()>) {
    let guard = crate::environment::tests::GRANT_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!("zirk-copy-dir-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let scopes = PermissionScopes {
        filesystem_operations: [
            ("filesystem.read", "directory.copy.source"),
            ("filesystem.write", "directory.copy.destination"),
            ("filesystem.write", "directory.copy.replace"),
        ]
        .into_iter()
        .map(|(capability, operation)| FilesystemOperationScope {
            capability: capability.into(),
            operation: operation.into(),
            requester: "local".into(),
            resource: root.to_str().unwrap().into(),
            extent: FilesystemScopeExtent::Descendants,
        })
        .collect(),
        ..PermissionScopes::default()
    };
    crate::permissions::replace_current_scopes_for_test(scopes);
    (root, guard)
}

fn copy(root: &std::path::Path, from: &str, to: &str, entries: u64) -> Result<(), FsError> {
    let text = |name: &str| root.join(name).to_str().unwrap().to_owned();
    let result = copy_directory(&text(from), &text(to), true, 8, entries);
    let leftover = std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .find(|name| name.starts_with(".zirk-tmp-"));
    assert_eq!(leftover, None);
    result
}

#[test]
fn a_failed_copy_keeps_the_destination() {
    let (root, _guard) = granted("failed");
    std::fs::create_dir_all(root.join("source/closed")).unwrap();
    std::fs::write(root.join("source/closed/file"), "file").unwrap();
    std::os::unix::fs::symlink("/nowhere", root.join("source/link")).unwrap();
    let closed = std::fs::Permissions::from_mode(0o500);
    std::fs::set_permissions(root.join("source/closed"), closed).unwrap();
    std::fs::create_dir(root.join("destination")).unwrap();
    std::fs::write(root.join("destination/keep"), "keep").unwrap();

    assert_eq!(
        copy(&root, "source", "destination", 100),
        Err(FsError::Unsupported)
    );
    assert_eq!(
        std::fs::read(root.join("destination/keep")).unwrap(),
        b"keep"
    );
}

#[test]
fn a_directory_is_not_copied_over_one_that_holds_it() {
    let (root, _guard) = granted("holds");
    std::fs::create_dir_all(root.join("outer/inner")).unwrap();
    std::fs::write(root.join("outer/inner/data"), "data").unwrap();
    assert_eq!(
        copy(&root, "outer/inner", "outer", 100),
        Err(FsError::InvalidPath)
    );
    assert_eq!(
        std::fs::read(root.join("outer/inner/data")).unwrap(),
        b"data"
    );
}

#[test]
fn a_destination_over_the_limits_is_kept_and_another_is_replaced() {
    let (root, _guard) = granted("limits");
    std::fs::create_dir(root.join("source")).unwrap();
    std::fs::write(root.join("source/new"), "new").unwrap();
    std::fs::create_dir(root.join("destination")).unwrap();
    for name in ["a", "b", "c"] {
        std::fs::write(root.join("destination").join(name), name).unwrap();
    }
    assert_eq!(copy(&root, "source", "destination", 3), Err(FsError::Limit));
    assert!(root.join("destination/a").exists());
    assert_eq!(copy(&root, "source", "destination", 4), Ok(()));
    assert!(!root.join("destination/a").exists());
    assert_eq!(std::fs::read(root.join("destination/new")).unwrap(), b"new");
}
