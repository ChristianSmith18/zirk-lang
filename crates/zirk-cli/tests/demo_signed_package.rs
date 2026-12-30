//! Demo 60 from an empty home: publish the package signed to a local registry,
//! remove its sources, then install, build and run the consumer natively.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use base64::Engine as _;
use ring::signature::KeyPair as _;

/// Runs the compiler under test with nothing of this user's: an empty
/// environment, and every home and configuration directory inside `root`.
fn isolated(root: &Path, program: &Path, directory: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(program);
    command.args(args).current_dir(directory).env_clear();
    for name in ["PATH", "TMPDIR", "TEMP", "TMP", "SystemRoot", "SDKROOT"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .env("HOME", root.join("home"))
        .env("LOCALAPPDATA", root.join("home/AppData/Local"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("home/.cache"))
        .output()
        .expect("run the program")
}

fn zirk(root: &Path, directory: &Path, args: &[&str]) -> Output {
    isolated(root, Path::new(env!("CARGO_BIN_EXE_zirk")), directory, args)
}

fn succeed(output: Output) -> String {
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn copy_project(from: &Path, to: &Path) {
    fs::create_dir_all(to.join("src")).unwrap();
    fs::copy(from.join(".zkinit"), to.join(".zkinit")).unwrap();
    for entry in fs::read_dir(from.join("src")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), to.join("src").join(entry.file_name())).unwrap();
    }
}

/// Writes a signing key made for this run, and the configuration that trusts it
/// for the registry at `registry`.
fn configure_registry(root: &Path, registry: &Path) -> PathBuf {
    let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .expect("generate a key");
    let pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("read the key");
    let signing_key = root.join("release.pk8");
    fs::write(&signing_key, pkcs8.as_ref()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&signing_key, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let trust = serde_json::json!({
        "schema_version": 1,
        "registries": { "demo": {
            "identity": zirk_cli::registry::normalize_registry_identity(&registry.to_string_lossy())
                .expect("a registry identity"),
            "endpoint": registry,
            "trusted_keys": [{
                "key_id": "demo-release",
                "public_key": base64::engine::general_purpose::STANDARD
                    .encode(pair.public_key().as_ref()),
                "package_prefixes": ["acme."],
                "valid_from_unix": 0,
                "expires_at_unix": null,
                "revoked_at_unix": null,
            }],
        }},
    });
    fs::create_dir_all(root.join("config/zirk")).unwrap();
    fs::write(
        root.join("config/zirk/registries.conf"),
        format!("demo = \"{}\"\n", registry.display()),
    )
    .unwrap();
    fs::write(
        root.join("config/zirk/registry-trust.json"),
        serde_json::to_vec_pretty(&trust).unwrap(),
    )
    .unwrap();
    signing_key
}

#[test]
fn the_signed_package_demo_works_from_a_clean_home() {
    // Outside any checkout, so the registry is a plain directory.
    let root = std::env::temp_dir().join(format!("zirk-demo-signed-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/60-signed-decorator-package");
    let producer = root.join("producer");
    let consumer = root.join("consumer");
    let changed = root.join("changed-consumer");
    let registry = root.join("registry");
    fs::create_dir_all(root.join("home")).unwrap();
    fs::create_dir_all(&registry).unwrap();
    copy_project(&demo.join("producer"), &producer);
    copy_project(&demo.join("consumer"), &consumer);
    copy_project(&demo.join("consumer"), &changed);
    let signing_key = configure_registry(&root, &registry);

    succeed(zirk(
        &root,
        &producer,
        &[
            "publish",
            "--registry",
            "demo",
            "--key-id",
            "demo-release",
            "--signing-key",
            signing_key.to_str().unwrap(),
        ],
    ));
    fs::remove_dir_all(producer.join("src")).unwrap();

    succeed(zirk(&root, &consumer, &["install"]));
    // `build` prints where it left the program.
    let built = succeed(zirk(&root, &consumer, &["build", "."]));
    let program = consumer.join(built.lines().last().expect("the program's path").trim());
    assert_eq!(
        succeed(isolated(&root, &program, &consumer, &[])),
        "generated id: 0\nanswer: 42\n"
    );

    // One changed byte: a project that has not installed the package yet
    // refuses it and records nothing.
    let artifact = registry.join("packages/acme/decorated/1.0.0/artifact.zpkg");
    let mut bytes = fs::read(&artifact).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    let mut permissions = fs::metadata(&artifact).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o600);
    }
    #[cfg(not(unix))]
    #[allow(clippy::permissions_set_readonly_false)] // Only Windows compiles this.
    permissions.set_readonly(false);
    fs::set_permissions(&artifact, permissions).unwrap();
    fs::write(&artifact, bytes).unwrap();
    let refused = zirk(&root, &changed, &["install"]);
    assert!(
        !refused.status.success(),
        "a changed artifact was installed"
    );
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(
        message.contains("digest") || message.contains("signature"),
        "{message}"
    );
    assert!(!changed.join("zirk.lock").exists());
    let _ = fs::remove_dir_all(&root);
}
