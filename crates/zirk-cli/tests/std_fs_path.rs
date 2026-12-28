//! `std.path` lexical operations and `std.fs` single-file operations,
//! including their suspending forms and their authority.

// The link tests are for Unix, so Windows leaves some helpers unused.
#![cfg_attr(windows, allow(dead_code, unused_imports))]

#[path = "../../zirk-runtime/src/private_storage.rs"]
mod private_storage;

use std::path::{Path, PathBuf};
use std::process::Command;

use zirk_runtime_core::permission_grant::{
    FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes, SignedPermissionGrant,
};

/// A project with its own home directory, so consent never leaks between runs.
struct Fixture {
    project: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new(name: &str, requires: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("std_fs_path_{name}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("project/src/data")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::write(
            root.join("project/.zkinit"),
            format!(
                "project {{ name: \"{name}.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }}\n{requires}"
            ),
        )
        .unwrap();
        Self {
            project: std::fs::canonicalize(root.join("project")).unwrap(),
            home: root.join("home"),
        }
    }

    /// The canonical resource of a path relative to the project.
    fn resource(&self, relative: &str) -> String {
        self.project.join(relative).to_str().unwrap().to_owned()
    }

    /// Seeds the signed grant an interactive approval would leave behind.
    fn consent(&self, scopes: PermissionScopes) {
        let runtime = zirk_cli::approvals::runtime_environment_for_path(&self.project)
            .unwrap()
            .unwrap();
        #[cfg(windows)]
        let security = self.home.join("AppData/Local/Zirk/security");
        #[cfg(not(windows))]
        let security = self.home.join(".local/share/zirk/security");
        let approvals = security.join("approvals");
        private_storage::create_dir_all(&approvals).unwrap();
        let key = [0x5a; 32];
        let id = &runtime["ZIRK_RUNTIME_PROJECT_ID"];
        let signed = SignedPermissionGrant::sign(
            id.clone(),
            runtime["ZIRK_RUNTIME_MANIFEST_DIGEST"].clone(),
            scopes,
            &key,
        )
        .unwrap();
        let record = approvals.join(format!("{id}.json"));
        std::fs::write(security.join("permissions.key"), key).unwrap();
        std::fs::write(&record, signed.encode().unwrap()).unwrap();
        #[cfg(unix)]
        for path in [security.join("permissions.key"), record] {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn run(&self, source: &str) -> String {
        std::fs::write(
            self.project.join("src/main.zrk"),
            format!("{source}\nmain();\n"),
        )
        .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_zirk"));
        command.args(["run", "."]).current_dir(&self.project);
        command.env("HOME", &self.home);
        #[cfg(windows)]
        command.env("LOCALAPPDATA", self.home.join("AppData/Local"));
        let output = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{stderr}");
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn path_lexical_operations_need_no_authority() {
    let fixture = Fixture::new("lexical", "");
    let output = fixture.run(
        r#"
import { File, FileError } from std.fs::fs;
import { Path, PathError, PathStyle } from std.path::path;
import { stdout } from std.io;

fn show(value: String?): String {
    return match value { null => "-"; text => text; };
}

fn replaced(value: Result<Path, PathError>): String {
    return match value {
        Ok(path) => path.as_string();
        Error(error) => error.to_string();
    };
}

fn parts(path: Path): String {
    return show(path.stem()) + " " + show(path.extension());
}

fn main(): Void {
    stdout.println(parts(Path("a/archive.tar.gz")));
    stdout.println(parts(Path(".gitignore")));
    stdout.println(parts(Path("/")));
    stdout.println(parts(Path("dir/name/")));
    stdout.println(replaced(Path("a/b.txt").with_name("c.md")));
    stdout.println(replaced(Path("a/b.tar.gz").with_stem("c")));
    stdout.println(replaced(Path("a/b.txt").with_extension("md")));
    stdout.println(replaced(Path("a/b.txt").with_name("../x")));
    stdout.println(replaced(Path("a/b.txt").with_stem("x/y")));
    stdout.println(replaced(Path("a/b.txt").with_extension("\0")));
    stdout.println(replaced(Path("/").with_name("x")));

    inmut windows = Path("C:\\data\\x.txt");
    for part in windows.components(PathStyle.Windows) { stdout.println(part); }
    stdout.println(show(windows.name(PathStyle.Windows)));
    stdout.println(show(windows.stem(PathStyle.Windows)));
    stdout.println(show(windows.name(PathStyle.Posix)));
    inmut up = windows.join("..", PathStyle.Windows);
    stdout.println(up.normalize(PathStyle.Windows).as_string());
    stdout.println(windows.equals(Path("C:/data/./x.txt"), PathStyle.Windows));
    stdout.println(windows.equals(Path("C:/data/./x.txt"), PathStyle.Posix));
    stdout.println(match windows.parent(PathStyle.Windows) {
        null => "-";
        parent => parent.as_string();
    });
    for part in Path("/a//b/./c").components() { stdout.println(part); }

    stdout.println(show(Path("plain").to_text()));
    match Path.from_native_bytes([47 as Byte, 100 as Byte, 47 as Byte, 255 as Byte]) {
        Ok(native) => {
            stdout.println(show(native.to_text()));
            stdout.println(native.as_string());
            stdout.println(native.native_bytes().length);
            stdout.println(Path(native.native_spelling()).equals(native));
            stdout.println(match native.parent() {
                null => "-";
                parent => parent.as_string();
            });
            stdout.println(native.equals(Path(native.as_string())));
        }
        Error(_) => stdout.println("from-bytes-error");
    }
    stdout.println(replaced(Path.from_native_bytes([97 as Byte, 0 as Byte])));

    // A string that starts with NUL but the codec could not have produced is
    // rejected before authorization or any host access.
    match File.read_text(Path("\0/etc/hosts"), 64) {
        Ok(_) => stdout.println("forged-read");
        Error(error) => stdout.println(error.to_string());
    }
}
"#,
    );
    let expected = concat!(
        "archive.tar gz\n",
        ".gitignore -\n",
        "- -\n",
        "name -\n",
        "a/c.md\n",
        "a/c.gz\n",
        "a/b.md\n",
        "InvalidPath\n",
        "InvalidPath\n",
        "InvalidPath\n",
        "InvalidPath\n",
        "C:\n\\\ndata\nx.txt\n",
        "x.txt\n",
        "x\n",
        "C:\\data\\x.txt\n",
        "C:\\data\n",
        "true\n",
        "false\n",
        "C:\\data\n",
        "/\na\nb\nc\n",
        "plain\n",
        "-\n",
        "/d/\u{fffd}\n",
        "4\n",
        "true\n",
        "/d\n",
        "false\n",
        "InvalidPath\n",
        "InvalidPath\n",
    );
    if cfg!(not(windows)) {
        assert_eq!(output, expected);
    }
}

fn scope(capability: &str, operation: &str, resource: String) -> FilesystemOperationScope {
    FilesystemOperationScope {
        capability: capability.into(),
        operation: operation.into(),
        requester: "local".into(),
        resource,
        extent: FilesystemScopeExtent::Exact,
    }
}

/// The scopes one copy or move needs; `replace` adds the replacement scope.
fn transfer(
    fixture: &Fixture,
    operation: &str,
    source: &str,
    destination: &str,
) -> [FilesystemOperationScope; 3] {
    let source_capability = if operation == "copy" {
        "filesystem.read"
    } else {
        "filesystem.write"
    };
    [
        scope(
            source_capability,
            &format!("file.{operation}.source"),
            fixture.resource(source),
        ),
        scope(
            "filesystem.write",
            &format!("file.{operation}.destination"),
            fixture.resource(destination),
        ),
        scope(
            "filesystem.write",
            &format!("file.{operation}.replace"),
            fixture.resource(destination),
        ),
    ]
}

#[cfg(unix)]
#[test]
fn single_files_are_copied_moved_and_removed_with_both_authorities() {
    for suffix in ["", "_async"] {
        let fixture = Fixture::new(
            &format!("single{suffix}"),
            "requires { filesystem.read; filesystem.write; }\n",
        );
        let data = fixture.project.join("src/data");
        std::fs::write(data.join("a"), "alpha").unwrap();
        std::fs::write(data.join("b"), "beta").unwrap();
        std::fs::write(data.join("secret"), "secret").unwrap();
        std::fs::write(data.join("kept"), "kept").unwrap();
        std::fs::create_dir(data.join("dir")).unwrap();
        std::os::unix::fs::symlink(data.join("a"), data.join("link")).unwrap();

        let mut operations = std::collections::BTreeSet::new();
        for (source, destination) in [
            ("src/data/a", "src/data/b"),
            ("src/data/a", "src/data/copy"),
            ("src/data/a", "src/data/link"),
            ("src/data/a", "src/data/a"),
            ("src/data/dir", "src/data/dir-copy"),
        ] {
            operations.extend(transfer(&fixture, "copy", source, destination));
        }
        for (source, destination) in [
            ("src/data/copy", "src/data/b"),
            ("src/data/copy", "src/data/moved"),
        ] {
            operations.extend(transfer(&fixture, "move", source, destination));
        }
        // One side only: the other side of each of these is denied.
        operations.insert(scope(
            "filesystem.read",
            "file.copy.source",
            fixture.resource("src/data/secret"),
        ));
        operations.insert(scope(
            "filesystem.write",
            "file.copy.destination",
            fixture.resource("src/data/stolen"),
        ));
        // Without the replacement scope, only an absent name can be written.
        for name in ["kept", "fresh"] {
            operations.insert(scope(
                "filesystem.write",
                "file.copy.destination",
                fixture.resource(&format!("src/data/{name}")),
            ));
        }
        for name in ["moved", "link", "dir", "absent"] {
            operations.insert(scope(
                "filesystem.write",
                "file.remove",
                fixture.resource(&format!("src/data/{name}")),
            ));
        }
        fixture.consent(PermissionScopes {
            filesystem_operations: operations,
            ..PermissionScopes::default()
        });

        let output = fixture.run(&format!(
            r#"
import {{ File, FileError }} from std.fs::fs;
import {{ Path }} from std.path::path;
import {{ stdout }} from std.io;

fn copy(source: String, target: String, replace: Boolean): Void {{
    match File.copy{suffix}(Path("src/data/" + source), Path("src/data/" + target), replace) {{
        Ok(count) => stdout.println(count);
        Error(error) => stdout.println(error.to_string());
    }}
}}

fn moved(source: String, target: String, replace: Boolean): Void {{
    match File.move{suffix}(Path("src/data/" + source), Path("src/data/" + target), replace) {{
        Ok(_) => stdout.println("moved");
        Error(error) => stdout.println(error.to_string());
    }}
}}

fn removed(name: String): Void {{
    match File.remove{suffix}(Path("src/data/" + name)) {{
        Ok(_) => stdout.println("removed");
        Error(error) => stdout.println(error.to_string());
    }}
}}

fn main(): Void {{
    copy("a", "b", false);
    copy("a", "copy", false);
    copy("a", "link", true);
    copy("a", "link", false);
    copy("a", "a", true);
    copy("dir", "dir-copy", false);
    copy("secret", "denied", false);
    copy("denied", "stolen", false);
    copy("a", "kept", true);
    copy("a", "fresh", true);
    moved("copy", "b", false);
    moved("copy", "moved", false);
    moved("secret", "denied", false);
    removed("moved");
    removed("link");
    removed("dir");
    removed("absent");
    removed("secret");
}}
"#
        ));
        assert_eq!(
            output,
            concat!(
                "AlreadyExists\n",
                "5\n",
                "InvalidPath\n",
                "InvalidPath\n",
                "InvalidPath\n",
                "WrongType\n",
                "PermissionDenied\n",
                "PermissionDenied\n",
                "PermissionDenied\n",
                "5\n",
                "AlreadyExists\n",
                "moved\n",
                "PermissionDenied\n",
                "removed\n",
                "removed\n",
                "WrongType\n",
                "NotFound\n",
                "PermissionDenied\n",
            ),
            "{suffix}"
        );
        assert_eq!(read(&data.join("a")), "alpha", "the link target survives");
        assert_eq!(read(&data.join("b")), "beta");
        assert_eq!(read(&data.join("secret")), "secret");
        assert_eq!(read(&data.join("kept")), "kept");
        assert_eq!(read(&data.join("fresh")), "alpha");
        for absent in ["copy", "moved", "link", "denied", "stolen", "dir-copy"] {
            assert!(!data.join(absent).exists(), "{absent}");
        }
        assert!(data.join("dir").is_dir());
    }
}

#[cfg(unix)]
#[test]
fn same_file_compares_identity_and_needs_both_paths() {
    for suffix in ["", "_async"] {
        let fixture = Fixture::new(
            &format!("same{suffix}"),
            "requires { filesystem.metadata; }\n",
        );
        let data = fixture.project.join("src/data");
        std::fs::write(data.join("a"), "same").unwrap();
        std::fs::write(data.join("copy"), "same").unwrap();
        std::fs::write(data.join("private"), "x").unwrap();
        std::fs::hard_link(data.join("a"), data.join("hard")).unwrap();
        std::os::unix::fs::symlink(data.join("a"), data.join("link")).unwrap();
        let mut scopes = PermissionScopes::default();
        scopes.of_mut("local").filesystem_metadata = ["a", "copy", "hard", "absent"]
            .map(|name| fixture.resource(&format!("src/data/{name}")))
            .into();
        fixture.consent(scopes);
        let output = fixture.run(&format!(
            r#"
import {{ Path }} from std.path::path;
import {{ stdout }} from std.io;

fn compare(left: String, right: String): Void {{
    match Path("src/data/" + left).same_file{suffix}(Path("src/data/" + right)) {{
        Ok(same) => stdout.println(same);
        Error(error) => stdout.println(error.to_string());
    }}
}}

fn main(): Void {{
    compare("a", "hard");
    compare("a", "link");
    compare("a", "./a");
    compare("a", "copy");
    compare("a", "absent");
    compare("a", "private");
    compare("private", "a");
    compare("absent", "private");
}}
"#
        ));
        assert_eq!(
            output,
            "true\ntrue\ntrue\nfalse\nNotFound\nPermissionDenied\nPermissionDenied\nPermissionDenied\n",
            "{suffix}"
        );
    }
}

/// Every other suspending counterpart, next to its blocking form.
#[cfg(unix)]
#[test]
fn suspending_counterparts_return_the_same_results_under_the_same_authority() {
    let fixture = Fixture::new(
        "counterparts",
        "requires { filesystem.read; filesystem.write; filesystem.metadata; }\n",
    );
    let data = fixture.project.join("src/data");
    std::fs::write(data.join("file"), "first\nsecond\n").unwrap();
    std::fs::write(data.join("atomic"), "old").unwrap();
    #[cfg(unix)]
    for name in ["file", "atomic"] {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(data.join(name), std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let resource = |name: &str| match name {
        "" => fixture.resource("src/data"),
        _ => fixture.resource(&format!("src/data/{name}")),
    };
    let directory =
        |capability: &str, operation: &str, name: &str, extent| FilesystemOperationScope {
            extent,
            ..scope(capability, operation, resource(name))
        };
    use FilesystemScopeExtent::{Descendants, Directory, Exact};
    let mut operations: std::collections::BTreeSet<_> = [
        directory("filesystem.write", "directory.create", "made", Directory),
        directory("filesystem.read", "directory.is_empty", "made", Directory),
        directory("filesystem.write", "directory.create_all", "", Descendants),
        directory("filesystem.metadata", "directory.size", "tree", Descendants),
        directory(
            "filesystem.read",
            "directory.copy.source",
            "tree",
            Descendants,
        ),
        directory(
            "filesystem.write",
            "directory.copy.destination",
            "twin",
            Descendants,
        ),
        directory("filesystem.write", "directory.move.source", "twin", Exact),
        directory(
            "filesystem.write",
            "directory.move.destination",
            "other",
            Exact,
        ),
        directory("filesystem.write", "directory.remove", "made", Exact),
        directory(
            "filesystem.write",
            "directory.remove_all",
            "other",
            Descendants,
        ),
        directory(
            "filesystem.write",
            "directory.remove_all",
            "tree",
            Descendants,
        ),
        directory("filesystem.write", "link.create.destination", "link", Exact),
        directory("filesystem.metadata", "link.is_link", "link", Exact),
        directory("filesystem.metadata", "link.read_target", "link", Exact),
        directory("filesystem.write", "file.set_readonly", "file", Exact),
        directory("filesystem.write", "temporary.file", "", Directory),
        directory("filesystem.write", "temporary.directory", "", Directory),
        directory("filesystem.metadata", "directory.watch", "", Directory),
    ]
    .into();
    // `create_all` authorizes the nearest existing ancestor.
    operations.insert(directory(
        "filesystem.write",
        "directory.create_all",
        "tree",
        Descendants,
    ));
    let mut scopes = PermissionScopes {
        filesystem_operations: operations,
        ..PermissionScopes::default()
    };
    let resources = scopes.of_mut("local");
    resources.filesystem_read = [resource("file")].into();
    resources.filesystem_write = [resource("file"), resource("atomic")].into();
    resources.filesystem_metadata = [resource("file"), resource("atomic")].into();
    fixture.consent(scopes);

    let output = fixture.run(
        r#"
import { Directory, File, FileError, FileLine, Link, LinkKind, OpenOptions, Temporary } from std.fs::fs;
import { Path, PathError } from std.path::path;
import { stdout } from std.io;

fn done(value: Result<Void, FileError>): Void {
    match value {
        Ok(_) => stdout.println("ok");
        Error(error) => stdout.println(error.to_string());
    }
}

fn flag(value: Result<Boolean, FileError>): Void {
    match value {
        Ok(state) => stdout.println(state);
        Error(error) => stdout.println(error.to_string());
    }
}

fn spelled(value: Result<Path, PathError>): Void {
    match value {
        Ok(path) => stdout.println((path.name() ?? "") == "file");
        Error(error) => stdout.println(error.to_string());
    }
}

fn main(): Void {
    done(Directory.create_async(Path("src/data/made")));
    flag(Directory.is_empty_async(Path("src/data/made")));
    done(Directory.create_all_async(Path("src/data/tree/a/b")));
    match Directory.size_async(Path("src/data/tree"), 8 as UInt32, 16, 1024) {
        Ok(size) => stdout.println("sized");
        Error(error) => stdout.println(error.to_string());
    }
    done(Directory.copy_async(Path("src/data/tree"), Path("src/data/twin"), false, 8 as UInt32, 16));
    done(Directory.move_async(Path("src/data/twin"), Path("src/data/other"), false));
    done(Directory.remove_async(Path("src/data/made")));
    done(Directory.remove_all_async(Path("src/data/other"), 8 as UInt32, 16));
    done(Directory.remove_all_async(Path("src/data/tree"), 8 as UInt32, 16));

    flag(File.exists_async(Path("src/data/file")));
    match File.metadata_for_async(Path("src/data/file")) {
        Ok(metadata) => stdout.println(metadata.size());
        Error(error) => stdout.println(error.to_string());
    }
    match File.open(Path("src/data/file"), OpenOptions.read_only()) with file {
        Ok(file) => {
            match file.metadata_async() {
                Ok(metadata) => stdout.println(metadata.size());
                Error(error) => stdout.println(error.to_string());
            }
            for index in 0..3 {
                match file.read_line_async() {
                    Ok(line) => match line {
                        FileLine.Line(text) => stdout.println(text);
                        FileLine.End => stdout.println("end");
                        FileLine.Error(_) => stdout.println("line-error");
                    };
                    Error(error) => stdout.println(error.to_string());
                }
            }
        }
        Error(error) => stdout.println(error.to_string());
    }
    done(File.write_text_atomic_async(Path("src/data/atomic"), "atomic"));
    done(File.write_bytes_atomic_async(Path("src/data/atomic"), [65 as Byte]));
    done(File.set_readonly_async(Path("src/data/file"), true));
    done(File.set_readonly_async(Path("src/data/file"), false));
    done(File.set_readonly_async(Path("src/data/atomic"), true));

    done(Link.create_async(Path("file"), Path("src/data/link"), LinkKind.File));
    flag(Link.is_link_async(Path("src/data/link")));
    match Link.read_target_async(Path("src/data/link")) {
        Ok(target) => stdout.println(target.as_string());
        Error(error) => stdout.println(error.to_string());
    }

    match Temporary.file_async(Path("src/data")) {
        Ok(temporary) => {
            match temporary.close_async() {
                Ok(_) => stdout.println("cleaned");
                Error(_) => stdout.println("cleanup-error");
            }
        }
        Error(error) => stdout.println(error.to_string());
    }
    match Temporary.directory_async(Path("src/data")) {
        Ok(temporary) => {
            match temporary.close_async() {
                Ok(_) => stdout.println("cleaned");
                Error(_) => stdout.println("cleanup-error");
            }
        }
        Error(error) => stdout.println(error.to_string());
    }
    match Directory.watch_async(Path("src/data")) {
        Ok(watcher) => {
            stdout.println("watching");
            _ = watcher.close();
        }
        Error(error) => stdout.println(error.to_string());
    }

    spelled(Path("src/data/file").absolute_async());
    spelled(Path("src/data/file").canonicalize_async());
}
"#,
    );
    assert_eq!(
        output,
        concat!(
            "ok\ntrue\nok\nsized\nok\nok\nok\nok\nok\n",
            "true\n13\n13\nfirst\nsecond\nend\n",
            "ok\nok\nok\nok\nPermissionDenied\n",
            "ok\ntrue\nfile\n",
            "cleaned\ncleaned\nwatching\n",
            "true\ntrue\n",
        )
    );
    assert_eq!(read(&data.join("atomic")), "A");
    // Neither replacing a file nor making it writable again exposes it.
    #[cfg(unix)]
    for name in ["file", "atomic"] {
        assert_eq!(mode(&data.join(name)), 0o600, "{name}");
    }
    for absent in ["made", "tree", "twin", "other"] {
        assert!(!data.join(absent).exists(), "{absent}");
    }
}

#[cfg(unix)]
fn mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[test]
fn a_copied_directory_keeps_the_modes_of_its_source() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new(
        "copymodes",
        "requires { filesystem.read; filesystem.write; }\n",
    );
    let data = fixture.project.join("src/data");
    std::fs::create_dir_all(data.join("tree/closed")).unwrap();
    for (name, bits) in [("closed/key", 0o600), ("script", 0o755)] {
        let path = data.join("tree").join(name);
        std::fs::write(&path, name).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(bits)).unwrap();
    }
    for (name, bits) in [("tree/closed", 0o500), ("tree", 0o700)] {
        std::fs::set_permissions(data.join(name), std::fs::Permissions::from_mode(bits)).unwrap();
    }
    let operation = |capability: &str, name: &str, path: &str| FilesystemOperationScope {
        extent: FilesystemScopeExtent::Descendants,
        ..scope(capability, name, fixture.resource(path))
    };
    fixture.consent(PermissionScopes {
        filesystem_operations: [
            operation("filesystem.read", "directory.copy.source", "src/data/tree"),
            operation(
                "filesystem.write",
                "directory.copy.destination",
                "src/data/twin",
            ),
        ]
        .into(),
        ..PermissionScopes::default()
    });
    let output = fixture.run(
        r#"
import { Directory } from std.fs::fs;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void {
    match Directory.copy(Path("src/data/tree"), Path("src/data/twin"), false, 8 as UInt32, 16) {
        Ok(_) => stdout.println("ok");
        Error(error) => stdout.println(error.to_string());
    }
}
"#,
    );
    assert_eq!(output, "ok\n");
    let modes =
        ["", "script", "closed", "closed/key"].map(|name| mode(&data.join("twin").join(name)));
    // Lets the fixture remove the directory again.
    for name in ["tree/closed", "twin/closed"] {
        std::fs::set_permissions(data.join(name), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    assert_eq!(modes, [0o700, 0o755, 0o500, 0o600]);
}
