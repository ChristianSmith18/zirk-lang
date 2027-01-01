//! What a path operation tells, and waits for, before it is approved.

use zirk_runtime_core::permission_grant::{FilesystemOperationScope, PermissionScopes};

use super::FilesystemScopeExtent::{Descendants, Directory, Exact};
use super::*;

struct Root(
    PathBuf,
    #[allow(dead_code)] std::sync::MutexGuard<'static, ()>,
);

impl Root {
    /// A directory of its own, with only these write `operations` approved, each
    /// for one path in it.
    fn new(tag: &str, operations: &[(&str, &str, FilesystemScopeExtent)]) -> Self {
        let lock = crate::environment::tests::GRANT_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!("zirk-exposure-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let filesystem_operations = operations
            .iter()
            .map(|(operation, name, extent)| FilesystemOperationScope {
                capability: "filesystem.write".into(),
                operation: (*operation).into(),
                requester: "local".into(),
                resource: root
                    .join(name)
                    .to_str()
                    .unwrap()
                    .trim_end_matches('/')
                    .into(),
                extent: *extent,
            })
            .collect();
        crate::permissions::replace_current_scopes_for_test(PermissionScopes {
            filesystem_operations,
            ..PermissionScopes::default()
        });
        std::fs::write(root.join("file"), "").unwrap();
        Self(root, lock)
    }

    fn text(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        crate::permissions::replace_current_scopes_for_test(PermissionScopes::default());
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn an_unapproved_path_does_not_tell_whether_it_exists() {
    let root = Root::new("oracle", &[]);
    let file = root.text("file");
    for name in ["absent/x", "file/x", "x"] {
        let path = root.text(name);
        let path = path.as_str();
        let never: single::Cancelled<'_> = &|| false;
        for (operation, result) in [
            ("create_all", create_directories(path)),
            ("create", create_directory(path)),
            ("remove", remove_one(path)),
            ("remove_all", remove_all(path, 8, 100)),
            ("is_link", link_is_link(path).map(|_| ())),
            ("read_target", link_read_target(path).map(|_| ())),
            ("link", link_create("anything", path, 0)),
            ("set_readonly", set_readonly(path, true)),
            ("move_directory", move_directory_entry(path, &file, false)),
            (
                "move_directory to",
                move_directory_entry(&file, path, false),
            ),
            ("read", open_read_path(path).map(|_| ())),
            (
                "copy",
                single::copy_file(path, &file, false, never).map(|_| ()),
            ),
            (
                "copy to",
                single::copy_file(&file, path, false, never).map(|_| ()),
            ),
            ("move", single::move_file(path, &file, false, never)),
            ("remove_file", single::remove_file(path, never)),
            ("same_file", single::same_file(path, path).map(|_| ())),
        ] {
            assert_eq!(result, Err(FsError::PermissionDenied), "{operation} {name}");
        }
    }
}

#[test]
fn an_approved_destination_does_not_tell_whether_the_source_exists() {
    let root = Root::new(
        "pair",
        &[
            ("file.move.destination", "out/absent/x", Exact),
            ("file.copy.destination", "out/absent/x", Exact),
        ],
    );
    let out = root.text("out/absent/x");
    for source in ["file", "absent"] {
        let source = root.text(source);
        assert_eq!(
            single::move_file(&source, &out, false, &|| false),
            Err(FsError::PermissionDenied)
        );
        assert_eq!(
            single::copy_file(&source, &out, false, &|| false),
            Err(FsError::PermissionDenied)
        );
    }
}

#[test]
fn an_approved_path_still_gets_the_reason() {
    let root = Root::new(
        "reason",
        &[
            ("directory.create", "absent/x", Directory),
            ("directory.create_all", "", Descendants),
        ],
    );
    assert_eq!(
        create_directory(&root.text("absent/x")),
        Err(FsError::NotFound)
    );
    assert_eq!(
        create_directories(&root.text("file/x")),
        Err(FsError::WrongType)
    );
    create_directories(&root.text("a/b")).unwrap();
    assert!(root.0.join("a/b").is_dir());
}

#[test]
fn a_link_does_not_tell_whether_something_outside_the_approved_place_exists() {
    use std::os::unix::fs::symlink;
    let root = Root::new("links", &[("directory.create_all", "open", Descendants)]);
    for directory in ["open", "closed/there"] {
        std::fs::create_dir_all(root.0.join(directory)).unwrap();
    }
    std::fs::write(root.0.join("closed/file"), "").unwrap();
    symlink("../closed", root.0.join("open/up")).unwrap();
    symlink(root.0.join("closed/file"), root.0.join("open/present")).unwrap();
    symlink(root.0.join("closed/absent"), root.0.join("open/dangling")).unwrap();
    symlink("loop", root.0.join("open/loop")).unwrap();
    let names = [
        "up/file",
        "up/absent",
        "up/absent/x",
        "up/file/x",
        "present",
        "dangling",
        "dangling/x",
        "loop",
    ];
    // Read access names exact paths: the links themselves, not where they lead.
    let mut scopes = crate::permissions::current_scopes();
    scopes.of_mut("local").filesystem_read = names
        .iter()
        .chain(&["inside", "absent"])
        .map(|name| root.text(&format!("open/{name}")))
        .collect();
    crate::permissions::replace_current_scopes_for_test(scopes);
    for name in names {
        let path = root.text(&format!("open/{name}"));
        for (operation, result) in [
            ("exists", file_exists(&path).map(|_| ())),
            ("read", open_read_path(&path).map(|_| ())),
            ("same_file", single::same_file(&path, &path).map(|_| ())),
            ("create_all", create_directories(&format!("{path}/y/z"))),
        ] {
            assert_eq!(result, Err(FsError::PermissionDenied), "{operation} {name}");
        }
    }

    // A link that stays in the approved place gets the reason.
    symlink("absent", root.0.join("open/inside")).unwrap();
    let inside = root.text("open/inside");
    assert_eq!(file_exists(&inside), Ok(false));
    assert_eq!(open_read_path(&inside).map(|_| ()), Err(FsError::NotFound));
}

#[test]
fn opening_a_fifo_is_refused_without_waiting() {
    let root = Root::new("fifo", &[]);
    let path = root.text("fifo");
    let name = std::ffi::CString::new(path.as_str()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let resolved = resolve_path(&path, false).unwrap();
        let by_path = open_resolved(&resolved, true, false, false, false).map(|_| ());
        let by_name = open_regular_file_nofollow(&resolved.parent, &resolved.name).map(|_| ());
        done.send((by_path, by_name)).unwrap();
    });
    assert_eq!(
        finished.recv_timeout(std::time::Duration::from_secs(5)),
        Ok((Err(FsError::WrongType), Err(FsError::WrongType)))
    );
}

#[test]
fn read_only_applies_to_the_file_that_was_checked() {
    use std::os::unix::fs::PermissionsExt;
    let root = Root::new("mode", &[("file.set_readonly", "file", Exact)]);
    let mode = || {
        std::fs::metadata(root.0.join("file"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    std::fs::set_permissions(root.0.join("file"), std::fs::Permissions::from_mode(0o640)).unwrap();
    set_readonly(&root.text("file"), true).unwrap();
    assert_eq!(mode(), 0o440);
    set_readonly(&root.text("file"), false).unwrap();
    assert_eq!(mode(), 0o640);
}
