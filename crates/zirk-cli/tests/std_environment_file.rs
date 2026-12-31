//! `std.environment::file`: which value wins, the format, and what errors say.

#[path = "../../zirk-runtime/src/private_storage.rs"]
mod private_storage;

use std::path::PathBuf;
use std::process::Command;

use zirk_runtime_core::permission_grant::{
    PermissionScopes, ResourceScopes, SignedPermissionGrant,
};

const READ: &str = r#"
import { EnvFile, EnvFileError } from std.environment::file;
import { stdout } from std.io;
import { JSON, JsonConversionError } from std.json;

fn why(error: EnvFileError): String {
    return match error {
        EnvFileError.NotFound => "not found";
        EnvFileError.PermissionDenied => "denied";
        EnvFileError.Syntax(line) => "line " + line.to_string();
        _ => "other";
    };
}
"#;

/// Runs a program whose consent covers the files `.env` and `other.env`, and
/// every variable these tests name but `FORBIDDEN`.
fn run(name: &str, file: Option<&str>, granted: bool, source: &str) -> String {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("std_env_file_{name}"));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("project/src")).unwrap();
    std::fs::create_dir_all(root.join("home")).unwrap();
    std::fs::write(
        root.join("project/.zkinit"),
        format!(
            "project {{ name: \"{name}.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }}\nrequires {{ filesystem.read; environment.read; secrets.read; }}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("project/src/main.zrk"),
        format!("{READ}{source}\n"),
    )
    .unwrap();
    if let Some(file) = file {
        std::fs::write(root.join("project/.env"), file).unwrap();
    }
    let project = std::fs::canonicalize(root.join("project")).unwrap();
    let home = root.join("home");

    if granted {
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
        let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        let scopes = PermissionScopes {
            requesters: [(
                "local".to_owned(),
                ResourceScopes {
                    filesystem_read: [".env", "other.env"]
                        .map(|file| project.join(file).to_str().unwrap().to_owned())
                        .into(),
                    environment_read: names(&[
                        "PORT", "BOTH", "EMPTY", "SINGLE", "DOUBLE", "PLAIN", "LAST", "ABSENT",
                    ]),
                    environment_secrets: names(&["TOKEN"]),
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
    }

    let mut command = Command::new(env!("CARGO_BIN_EXE_zirk"));
    command
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("BOTH", "system");
    for name in [
        "PORT", "EMPTY", "SINGLE", "DOUBLE", "PLAIN", "LAST", "ABSENT", "TOKEN",
    ] {
        command.env_remove(name);
    }
    #[cfg(windows)]
    command.env("LOCALAPPDATA", home.join("AppData/Local"));
    let output = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{stderr}");
    assert!(!stderr.contains("hidden-value"), "{stderr}");
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

#[test]
fn the_file_fills_what_the_system_does_not_have() {
    let output = run(
        "values",
        Some(
            "\u{feff}# settings\r\n\nPORT=8080 # the port\nexport BOTH=file\nEMPTY=\nSINGLE='a\\n#b' # note\n\
             DOUBLE=\"a\\tb \\\"c\\\" # d\"\nPLAIN = a#b=$HOME \nLAST=1\nLAST=2\nTOKEN=hidden-value\nFORBIDDEN=hidden-value\n",
        ),
        true,
        r#"
match EnvFile.load() {
    Error(error) => stdout.println(why(error));
    Ok(settings) => {
        stdout.println((settings.get<Int32>("PORT") ?? 0) + 1);
        for name in ["BOTH", "EMPTY", "SINGLE", "DOUBLE", "PLAIN", "LAST"] {
            stdout.println("[" + (settings.get(name) ?? "missing") + "]");
        }
        stdout.println(settings.get("ABSENT") ?? "absent");
        stdout.println(settings.contains("PORT") ?? false);
        stdout.println(settings.contains("ABSENT") ?? true);
        match settings.get_secret("TOKEN") { Ok(token) => stdout.println(token); Error(_) => stdout.println("no token"); }
        match settings.get("FORBIDDEN") { Ok(_) => stdout.println("shown"); Error(error) => stdout.println(error); }
        stdout.println(settings);
        inmut open: Object = settings;
        stdout.println(open);
        try {
            stdout.println(JSON.stringify(open));
            stdout.println(JSON.stringify(JSON.pointer(open, "/__secret_payload")));
        } catch JsonConversionError(_) {
            stdout.println("not converted");
        } catch RuntimeError(_) {
            stdout.println("absent");
        }
    }
}
"#,
    );
    assert_eq!(
        output,
        "8081\n[system]\n[]\n[a\\n#b]\n[a\tb \"c\" # d]\n[a#b=$HOME]\n[2]\nabsent\ntrue\nfalse\n<redacted>\nPermissionDenied\n<redacted>\n<redacted>\n\"<redacted>\"\nabsent\n"
    );
}

#[test]
fn only_the_default_file_may_be_absent() {
    let source = r#"
match EnvFile.load() { Ok(settings) => stdout.println(settings.get("BOTH") ?? "none"); Error(error) => stdout.println(why(error)); }
match EnvFile.load("other.env") { Ok(_) => stdout.println("loaded"); Error(error) => stdout.println(why(error)); }
"#;
    assert_eq!(run("absent", None, true, source), "system\nnot found\n");
    assert_eq!(
        run("ungranted", Some("BOTH=file\n"), false, source),
        "denied\ndenied\n"
    );
}

#[test]
fn a_malformed_line_is_reported_by_its_number() {
    for (name, line) in [
        ("open_double", "TOKEN=\"hidden-value"),
        ("open_single", "TOKEN='hidden-value"),
        ("after_quote", "TOKEN='a' hidden-value"),
        ("no_equals", "hidden-value"),
        ("bad_name", "1-hidden-value=1"),
        ("no_name", "=hidden-value"),
    ] {
        let output = run(
            name,
            Some(&format!("PORT=1\n\n{line}\n")),
            true,
            "match EnvFile.load() { Ok(_) => stdout.println(\"loaded\"); Error(error) => stdout.println(why(error)); }",
        );
        assert_eq!(output, "line 3\n", "{line}");
    }
}
