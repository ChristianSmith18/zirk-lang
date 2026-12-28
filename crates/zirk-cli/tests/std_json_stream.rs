//! `std.json::stream` over files, and cancellation of a transfer.

#[path = "../../zirk-runtime/src/private_storage.rs"]
mod private_storage;

use std::path::PathBuf;
use std::process::Command;

use zirk_runtime_core::permission_grant::{
    PermissionScopes, ResourceScopes, SignedPermissionGrant,
};

/// Runs a program as a project whose consent covers its `data` directory.
fn run(name: &str, files: &[&str], source: &str) -> (PathBuf, String) {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("std_json_stream_{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("project/src/data")).unwrap();
    std::fs::create_dir_all(root.join("home")).unwrap();
    std::fs::write(
        root.join("project/.zkinit"),
        format!(
            "project {{ name: \"{name}.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }}\nrequires {{ filesystem.read; filesystem.write; }}\n"
        ),
    )
    .unwrap();
    std::fs::write(root.join("project/src/main.zrk"), format!("{source}\n")).unwrap();
    let project = std::fs::canonicalize(root.join("project")).unwrap();
    let home = root.join("home");
    let resources: std::collections::BTreeSet<String> = files
        .iter()
        .map(|file| project.join(file).to_str().unwrap().to_owned())
        .collect();

    // The signed grant an interactive approval would leave behind.
    let runtime = zirk_cli::approvals::runtime_environment_for_path(&project)
        .unwrap()
        .unwrap();
    #[cfg(windows)]
    let security = home.join("AppData/Local/Zirk/security");
    #[cfg(not(windows))]
    let security = home.join(".local/share/zirk/security");
    let approvals = security.join("approvals");
    private_storage::create_dir_all(&approvals).unwrap();
    let key = [0x5a; 32];
    let id = &runtime["ZIRK_RUNTIME_PROJECT_ID"];
    let scopes = PermissionScopes {
        requesters: [(
            "local".to_owned(),
            ResourceScopes {
                filesystem_read: resources.clone(),
                filesystem_write: resources,
                ..Default::default()
            },
        )]
        .into(),
        ..Default::default()
    };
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

    let mut command = Command::new(env!("CARGO_BIN_EXE_zirk"));
    command
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home);
    #[cfg(windows)]
    command.env("LOCALAPPDATA", home.join("AppData/Local"));
    let output = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{stderr}");
    (
        project,
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
    )
}

#[test]
fn documents_are_written_to_files_and_read_back() {
    let (project, output) = run(
        "files",
        &["src/data/out.json", "src/data/missing.json"],
        r#"
import { JSON, JSONLimits, JSONStreamError } from std.json;
import { JSONStream } from std.json::stream;
import { Path } from std.path::path;
import { stdout } from std.io;

fn main(): Void throws JsonConversionError {
    inmut target = Path("src/data/out.json");
    inmut value = JSON.parse("\{\"name\":\"Ada é\",\"list\":[1,2,3]\}");
    stdout.println(match JSONStream.write_file(target, value, JSONLimits.defaults()) {
        Ok(_) => "written";
        Error(_) => "failed";
    });
    match JSONStream.read_file(target, JSONLimits.defaults()) {
        Ok(read) => {
            inmut found = JSON.stringify(read);
            stdout.println(found);
        }
        Error(_) => stdout.println("failed");
    };
    stdout.println(match JSONStream.read_file(Path("src/data/missing.json"), JSONLimits.defaults()) {
        Ok(_) => "read";
        Error(_) => "failed";
    });
}

try { main(); } catch JsonConversionError(_) { stdout.println("unexpected"); }
"#,
    );
    assert_eq!(
        output,
        "written\n{\"name\":\"Ada é\",\"list\":[1,2,3]}\nfailed\n"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("src/data/out.json")).unwrap(),
        "{\"name\":\"Ada é\",\"list\":[1,2,3]}"
    );
}

#[test]
fn a_cancelled_transfer_stops_using_its_source() {
    let (_, output) = run(
        "cancel",
        &[],
        r#"
import { JSONLimits, JSONStreamError } from std.json;
import { JSONSource, JSONStream } from std.json::stream;
import { stdout } from std.io;

class Slow implements JSONSource {
    construct() { }

    read(max_bytes: UInt64): Result<Array<Byte>, JSONStreamError> {
        stdout.println("read");
        Timer.sleep(5ms);
        return Ok([32 as Byte]);
    }
}

fn consume(): Void {
    try {
        _ = JSONStream.read(Slow(), JSONLimits.defaults());
        stdout.println("unreachable");
    } finally {
        stdout.println("released");
    }
}

fn cancel_soon(job: Job<Void>): Boolean {
    Timer.sleep(30ms);
    job.cancel();
    return true;
}

fn main(): Void {
    concurrent {
        inmut reader = spawn consume();
        inmut cancelled: Boolean = cancel_soon(reader);
        _ = reader;
    }
    Timer.sleep(30ms);
    stdout.println("after");
}

main();
"#,
    );
    assert!(
        output.starts_with("read\nread\n") && output.ends_with("read\nreleased\nafter\n"),
        "{output:?}"
    );
}
