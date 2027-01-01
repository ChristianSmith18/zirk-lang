//! Programs written from the standard-library chapters of the handbook. The
//! host-independent ones are in `corpus/valid`; these need a project with
//! consent, an environment, or standard input.

// The link tests are for Unix, so Windows leaves some helpers unused.
#![cfg_attr(windows, allow(dead_code, unused_imports))]

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

#[allow(dead_code)]
#[path = "../../zirk-runtime/src/private_storage.rs"]
mod private_storage;

use zirk_runtime_core::permission_grant::{
    FilesystemOperationScope, FilesystemScopeExtent, PermissionScopes, SignedPermissionGrant,
};

fn host(file: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpus/host")
        .join(file)
}

/// A project running one corpus program, with its own consent store.
struct Fixture {
    project: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new(name: &str, requires: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("std_handbook_{name}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("project/src/data")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::write(
            root.join("project/.zkinit"),
            format!(
                "project {{ name: \"{name}.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }}\n{requires}\n"
            ),
        )
        .unwrap();
        // Tutorial programs are written by their test, from the chapter.
        let chapter = host(&format!("handbook_{name}.zrk"));
        if chapter.exists() {
            std::fs::copy(chapter, root.join("project/src/main.zrk")).unwrap();
        }
        Self {
            project: std::fs::canonicalize(root.join("project")).unwrap(),
            home: root.join("home"),
        }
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

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zirk"));
        command
            .args(["run", "."])
            .current_dir(&self.project)
            .env("HOME", &self.home);
        #[cfg(windows)]
        command.env("LOCALAPPDATA", self.home.join("AppData/Local"));
        command
    }
}

/// Runs the command with `input` on standard input and returns both outputs.
fn run(mut command: Command, input: &[u8]) -> (String, String) {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    let stderr = text(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    (text(&output.stdout), stderr)
}

fn expected(file: &str) -> String {
    std::fs::read_to_string(host(file)).unwrap()
}

#[test]
fn the_environment_chapter_holds() {
    let fixture = Fixture::new(
        "environment",
        "requires { environment.read; environment.list_names; secrets.read; }",
    );
    let names = |names: &[&str]| -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    };
    let mut scopes = PermissionScopes::default();
    let local = scopes.of_mut("local");
    local.environment_read = names(&[
        "APP_MODE",
        "ABSENT",
        "WORKER_COUNT",
        "TIMEOUT_SECONDS",
        "PORT",
        "EMPTY",
    ]);
    local.environment_secrets = names(&["DATABASE_PASSWORD", "ABSENT"]);
    local.environment_list_names = true;
    fixture.consent(scopes);

    let mut command = fixture.command();
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &fixture.home)
        .env("LOCALAPPDATA", fixture.home.join("AppData/Local"))
        .env("APP_MODE", "production")
        .env("WORKER_COUNT", "8")
        .env("TIMEOUT_SECONDS", "2.5")
        .env("PORT", "8080")
        .env("EMPTY", "")
        .env("UNAPPROVED", "hidden")
        .env("DATABASE_PASSWORD", "correct-horse");
    let (stdout, stderr) = run(command, b"");
    assert!(!stdout.contains("correct-horse") && !stderr.contains("correct-horse"));
    assert_eq!(stdout, expected("handbook_environment.out"));
}

// Links, temporaries, and watch events differ on Windows, which has not run.
#[cfg(unix)]
#[test]
fn the_filesystem_chapters_hold() {
    use FilesystemScopeExtent::{Descendants, Directory, Exact};

    let fixture = Fixture::new("fs", "requires { filesystem.read; filesystem.write; }");
    let data = fixture.project.join("src/data");
    let names = [
        "",
        "a.txt",
        "none",
        "raw.bin",
        "wide.txt",
        "atomic.txt",
        "new.txt",
        "report.txt",
        "backup.txt",
        "archive.txt",
        "copy.txt",
        "link",
        "link2",
        "b.bin",
        "b.txt",
        "c.txt",
        "d.txt",
        "tree",
        "tree/x",
        "tree/x/y",
        "tree/x/y/z.txt",
        "tree/w.txt",
        "copy",
        "moved",
        "e",
        "e/f",
        "g",
        "h",
    ];
    let resources: Vec<String> = names
        .iter()
        .map(|name| {
            let path = if name.is_empty() {
                data.clone()
            } else {
                data.join(name)
            };
            path.to_str().unwrap().to_owned()
        })
        .collect();
    // Each operation with the extent it asks for and the paths it names. A
    // `Descendants` approval of the data directory covers every path under it.
    let directory: &[(&str, &str, FilesystemScopeExtent, &[&str])] = &[
        ("write", "directory.create", Directory, &["tree", "e"]),
        ("write", "directory.create_all", Descendants, &[""]),
        ("read", "directory.entries", Directory, &["tree", "e"]),
        ("read", "directory.is_empty", Directory, &["tree", "e"]),
        ("metadata", "directory.size", Descendants, &[""]),
        ("read", "directory.walk", Descendants, &[""]),
        ("metadata", "directory.watch", Descendants, &[""]),
        ("read", "directory.copy.source", Descendants, &[""]),
        ("write", "directory.copy.destination", Descendants, &[""]),
        ("write", "directory.move.source", Exact, &["copy", "g"]),
        (
            "write",
            "directory.move.destination",
            Exact,
            &["moved", "h"],
        ),
        ("write", "directory.remove", Exact, &["moved", "e/f"]),
        ("write", "directory.remove_all", Descendants, &[""]),
        (
            "write",
            "file.set_readonly",
            Exact,
            &["atomic.txt", "b.txt"],
        ),
        (
            "write",
            "link.create.destination",
            Exact,
            &["link", "link2"],
        ),
        (
            "metadata",
            "link.is_link",
            Exact,
            &["link", "link2", "a.txt"],
        ),
        ("metadata", "link.read_target", Exact, &["link", "link2"]),
        (
            "read",
            "file.copy.source",
            Exact,
            &["report.txt", "tree", "b.txt"],
        ),
        (
            "write",
            "file.copy.destination",
            Exact,
            &["backup.txt", "report.txt", "copy.txt", "c.txt"],
        ),
        (
            "write",
            "file.copy.replace",
            Exact,
            &["report.txt", "copy.txt"],
        ),
        ("write", "file.move.source", Exact, &["backup.txt", "c.txt"]),
        (
            "write",
            "file.move.destination",
            Exact,
            &["archive.txt", "d.txt"],
        ),
        ("write", "file.move.replace", Exact, &["archive.txt"]),
        (
            "write",
            "file.remove",
            Exact,
            &["archive.txt", "link", "d.txt"],
        ),
        ("write", "temporary.file", Directory, &["tree"]),
        ("write", "temporary.directory", Directory, &["tree"]),
        ("read", "file.lock.shared", Exact, &["new.txt"]),
        ("write", "file.lock.exclusive", Exact, &["new.txt"]),
        ("write", "file.lock.exclusive", Exact, &["b.txt"]),
    ];
    let mut scopes = PermissionScopes::default();
    for &(capability, operation, extent, names) in directory {
        for name in names {
            let resource = if name.is_empty() {
                data.clone()
            } else {
                data.join(name)
            };
            scopes
                .filesystem_operations
                .insert(FilesystemOperationScope {
                    capability: format!("filesystem.{capability}"),
                    operation: operation.to_owned(),
                    requester: "local".to_owned(),
                    resource: resource.to_str().unwrap().to_owned(),
                    extent,
                });
        }
    }
    // Nothing outside `src/data` is approved.
    let local = scopes.of_mut("local");
    local.filesystem_read = resources.iter().cloned().collect();
    local.filesystem_write = resources.iter().cloned().collect();
    fixture.consent(scopes);
    std::fs::write(fixture.project.join("outside.txt"), "outside").unwrap();

    let (stdout, stderr) = run(fixture.command(), b"");
    assert_eq!(stdout, expected("handbook_fs.out"), "{stderr}");
    assert_eq!(
        std::fs::read_to_string(fixture.project.join("outside.txt")).unwrap(),
        "outside"
    );
}

#[test]
fn the_stream_and_terminal_chapters_hold() {
    let fixture = Fixture::new("io", "");
    let mut command = fixture.command();
    command.env_remove("NO_COLOR");
    let input = "first\nsecond\n\nxyzabcdefgrest\nfirst-async\nsecond-async\nxABCDwaited\nlast\nZ";
    let (stdout, stderr) = run(command, input.as_bytes());
    assert_eq!(stdout, expected("handbook_io.out"), "{stderr}");
    assert!(
        !stdout.contains('\u{1b}'),
        "a pipe gets no control sequences"
    );
    assert_eq!(stderr, expected("handbook_io.err"));
}

/// Every `zirk` block of the tutorials is a whole program or library and must
/// compile. `<!-- zirk:fragment -->` before a block marks one that is not.
#[test]
fn every_tutorial_program_compiles() {
    let tutorials =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/handbook/10-tutorials");
    let work = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("std_handbook_tutorials");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();

    let mut checked = 0;
    let mut failures = String::new();
    for entry in std::fs::read_dir(&tutorials).unwrap() {
        let chapter = entry.unwrap().path();
        let text = std::fs::read_to_string(&chapter).unwrap();
        let mut lines = text.lines().enumerate();
        let mut previous = "";
        while let Some((number, line)) = lines.next() {
            if line == "```zirk" && previous != "<!-- zirk:fragment -->" {
                let program: String = lines
                    .by_ref()
                    .take_while(|(_, line)| *line != "```")
                    .map(|(_, line)| format!("{line}\n"))
                    .collect();
                let stem = chapter.file_stem().unwrap().to_string_lossy();
                let source = work.join(format!("{stem}-{}.zrk", number + 1));
                std::fs::write(&source, program).unwrap();
                let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
                    .arg("check")
                    .arg(&source)
                    .output()
                    .unwrap();
                checked += 1;
                if !output.status.success() {
                    failures.push_str(&String::from_utf8_lossy(&output.stderr));
                }
            }
            if !line.is_empty() {
                previous = line;
            }
        }
    }
    assert!(checked > 0, "no tutorial programs found");
    assert!(failures.is_empty(), "{failures}");
}

/// The HTTP tutorial, on a free port: one request gets the body the chapter
/// shows, and the server reports the one request it served.
#[test]
fn the_http_service_tutorial_answers_as_written() {
    let chapter = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/handbook/10-tutorials/04-build-an-http-service.md"),
    )
    .unwrap()
    .replace("\r\n", "\n");
    let program = chapter
        .split("```zirk\n")
        .nth(1)
        .and_then(|rest| rest.split("```").next())
        .expect("the chapter has a program");
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let address = format!("127.0.0.1:{port}");

    let fixture = Fixture::new("http_service", "requires { network.listen; }");
    std::fs::write(
        fixture.project.join("src/main.zrk"),
        program.replace("127.0.0.1:8080", &address),
    )
    .unwrap();
    let mut scopes = PermissionScopes::default();
    scopes.of_mut("local").network_listen = BTreeSet::from([address.clone()]);
    fixture.consent(scopes);

    let mut server = fixture
        .command()
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The program is compiled first; it listens when a connection is taken.
    let mut stream = loop {
        if let Ok(stream) = TcpStream::connect(&address) {
            break stream;
        }
        if server.try_wait().unwrap().is_some() {
            let output = server.wait_with_output().unwrap();
            panic!("{}", String::from_utf8_lossy(&output.stderr));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.ends_with("\r\n\r\n{\"value\":42}"), "{response}");
    let output = server.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "1");
}
