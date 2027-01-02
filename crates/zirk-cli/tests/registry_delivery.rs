use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use base64::Engine as _;
use ring::signature::KeyPair as _;

struct Fixture {
    root: PathBuf,
    config: PathBuf,
    registry: PathBuf,
    package: PathBuf,
    app: PathBuf,
    signing_key: PathBuf,
    public_key: String,
    registry_identity: String,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "zirk-registry-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let config = root.join("config");
        let registry = root.join("registry");
        let package = root.join("producer");
        let app = root.join("consumer");
        fs::create_dir_all(config.join("zirk")).unwrap();
        fs::create_dir_all(&registry).unwrap();
        fs::create_dir_all(package.join("src")).unwrap();
        fs::create_dir_all(app.join("src")).unwrap();

        let pkcs8 =
            ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                .unwrap();
        let key = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let public_key =
            base64::engine::general_purpose::STANDARD.encode(key.public_key().as_ref());
        let signing_key = root.join("release.pk8");
        fs::write(&signing_key, pkcs8.as_ref()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&signing_key, fs::Permissions::from_mode(0o600)).unwrap();
        }

        let registry_identity =
            zirk_cli::registry::normalize_registry_identity(&registry.to_string_lossy()).unwrap();
        fs::write(
            config.join("zirk/registries.conf"),
            format!("test = \"{}\"\n", registry.display()),
        )
        .unwrap();
        write_trust(&config, &registry_identity, &public_key, None);
        fs::write(
            package.join(".zkinit"),
            "project { name: \"acme.widget\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\n",
        )
        .unwrap();
        fs::write(
            package.join("src/package.zrk"),
            "package acme.widget; share mod api from \"./api\";",
        )
        .unwrap();
        fs::write(
            package.join("src/api.zrk"),
            "package acme.widget; share fn answer(): Int32 { return 42; }",
        )
        .unwrap();
        fs::write(
            app.join(".zkinit"),
            "project { name: \"consumer\"; version: \"0.1.0\"; type: application; }\nsource \"src\";\ndependencies { acme.widget: { from: \"registry:test\"; version: \"^1.0\"; } }\n",
        )
        .unwrap();
        fs::write(
            app.join("src/main.zrk"),
            "import { stdout } from std.io; import { answer } from acme.widget::api; fn main(): Void { stdout.println(answer()); } main();",
        )
        .unwrap();

        Self {
            root,
            config,
            registry,
            package,
            app,
            signing_key,
            public_key,
            registry_identity,
        }
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_zirk"))
            .args(args)
            .current_dir(cwd)
            .env("XDG_CONFIG_HOME", &self.config)
            .output()
            .expect("run zirk CLI")
    }

    fn publish(&self) -> Output {
        self.publish_with("release", &self.signing_key)
    }

    fn publish_with(&self, key_id: &str, signing_key: &Path) -> Output {
        self.run(
            &self.package,
            &[
                "publish",
                "--registry",
                "test",
                "--key-id",
                key_id,
                "--signing-key",
                signing_key.to_str().unwrap(),
            ],
        )
    }

    fn release_path(&self) -> PathBuf {
        self.registry.join("packages/acme/widget/1.0.0")
    }

    fn use_bare_git_registry(&mut self) {
        let bare = self.root.join("registry.git");
        let seed = self.root.join("registry-seed");
        fs::create_dir_all(&seed).unwrap();
        let init = Command::new("git")
            .args(["init", "--bare", "--initial-branch=main"])
            .arg(&bare)
            .output()
            .unwrap();
        assert!(
            init.status.success(),
            "{}",
            String::from_utf8_lossy(&init.stderr)
        );
        let init = Command::new("git")
            .args(["init", "--initial-branch=main"])
            .current_dir(&seed)
            .output()
            .unwrap();
        assert!(
            init.status.success(),
            "{}",
            String::from_utf8_lossy(&init.stderr)
        );
        for (key, value) in [
            ("user.name", "Registry Fixture"),
            ("user.email", "registry-fixture@invalid"),
        ] {
            let config = Command::new("git")
                .args(["config", key, value])
                .current_dir(&seed)
                .output()
                .unwrap();
            assert!(config.status.success());
        }
        fs::write(seed.join("README.md"), "deterministic registry fixture\n").unwrap();
        for args in [
            vec!["add", "README.md"],
            vec!["commit", "--quiet", "-m", "initialize registry"],
        ] {
            let output = Command::new("git")
                .args(args)
                .current_dir(&seed)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let remote = Command::new("git")
            .args(["remote", "add", "origin"])
            .arg(&bare)
            .current_dir(&seed)
            .output()
            .unwrap();
        assert!(remote.status.success());
        let push = Command::new("git")
            .args(["push", "--quiet", "origin", "main"])
            .current_dir(&seed)
            .output()
            .unwrap();
        assert!(
            push.status.success(),
            "{}",
            String::from_utf8_lossy(&push.stderr)
        );

        self.registry = bare;
        self.registry_identity =
            zirk_cli::registry::normalize_registry_identity(&self.registry.to_string_lossy())
                .unwrap();
        fs::write(
            self.config.join("zirk/registries.conf"),
            format!("test = \"{}\"\n", self.registry.display()),
        )
        .unwrap();
        write_trust(
            &self.config,
            &self.registry_identity,
            &self.public_key,
            None,
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn write_trust(config: &Path, identity: &str, public_key: &str, revoked_at: Option<u64>) {
    write_trust_keys(config, identity, &[("release", public_key, revoked_at)]);
}

fn write_trust_keys(config: &Path, identity: &str, keys: &[(&str, &str, Option<u64>)]) {
    let trusted_keys = keys
        .iter()
        .map(|(key_id, public_key, revoked_at)| {
            serde_json::json!({
                "key_id": key_id,
                "public_key": public_key,
                "package_prefixes": ["acme."],
                "valid_from_unix": 0,
                "expires_at_unix": null,
                "revoked_at_unix": revoked_at
            })
        })
        .collect::<Vec<_>>();
    let trust = serde_json::json!({
        "schema_version": 1,
        "registries": {
            "test": {
                "identity": identity,
                "endpoint": identity,
                "trusted_keys": trusted_keys
            }
        }
    });
    fs::write(
        config.join("zirk/registry-trust.json"),
        serde_json::to_vec_pretty(&trust).unwrap(),
    )
    .unwrap();
}

#[test]
fn publish_is_signed_immutable_idempotent_and_consumable_without_source() {
    let fixture = Fixture::new("publish-consume");
    let interrupted = fixture.registry.join(".staging/interrupted-upload");
    fs::create_dir_all(&interrupted).unwrap();
    fs::write(interrupted.join("artifact.zpkg"), b"partial artifact").unwrap();
    fs::write(interrupted.join("signature.json"), b"partial envelope").unwrap();
    let unresolved = fixture.run(&fixture.app, &["install"]);
    assert!(!unresolved.status.success());
    let unresolved_error = String::from_utf8_lossy(&unresolved.stderr);
    assert!(
        unresolved_error.contains("no package") || unresolved_error.contains("no version"),
        "{unresolved_error}"
    );

    let artifact_path = fixture.root.join("models.zpkg");
    let local_artifact = fixture.run(
        &fixture.package,
        &[
            "package",
            "create",
            "--output",
            artifact_path.to_str().unwrap(),
        ],
    );
    assert!(
        local_artifact.status.success(),
        "local artifact build failed:\n{}",
        String::from_utf8_lossy(&local_artifact.stderr)
    );
    let local_artifact_bytes = fs::read(&artifact_path).unwrap();

    let first = fixture.publish();
    assert!(
        first.status.success(),
        "publish failed:\n{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let release = fixture.release_path();
    assert!(release.join("artifact.zpkg").is_file());
    assert!(release.join("signature.json").is_file());
    assert_eq!(
        fs::read(release.join("artifact.zpkg")).unwrap(),
        local_artifact_bytes,
        "registry transport or detached signing changed `.zpkg` v1 bytes"
    );
    let artifact_before_retry = fs::read(release.join("artifact.zpkg")).unwrap();

    let retry = fixture.publish();
    assert!(
        retry.status.success(),
        "same-digest retry failed:\n{}",
        String::from_utf8_lossy(&retry.stderr)
    );
    assert_eq!(
        fs::read(release.join("artifact.zpkg")).unwrap(),
        artifact_before_retry
    );

    fs::write(
        fixture.package.join("src/api.zrk"),
        "package acme.widget; share fn answer(): Int32 { return 43; }",
    )
    .unwrap();
    let conflict = fixture.publish();
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("already exists"));
    assert_eq!(
        fs::read(release.join("artifact.zpkg")).unwrap(),
        artifact_before_retry
    );

    fs::remove_dir_all(fixture.package.join("src")).unwrap();
    let install = fixture.run(&fixture.app, &["install"]);
    assert!(
        install.status.success(),
        "registry install failed:\n{}",
        String::from_utf8_lossy(&install.stderr)
    );
    let run = fixture.run(&fixture.app, &["run", "src/main.zrk"]);
    assert!(
        run.status.success(),
        "source-free consumer failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "42");

    let local_app = fixture.root.join("local-consumer");
    fs::create_dir_all(local_app.join("src")).unwrap();
    fs::copy(&artifact_path, local_app.join("models.zpkg")).unwrap();
    fs::write(
        local_app.join(".zkinit"),
        "project { name: \"local-consumer\"; version: \"0.1.0\"; type: application; }\nsource \"src\";\ndependencies { acme.widget: { from: \"path:models.zpkg\"; version: \"^1.0\"; } }\n",
    )
    .unwrap();
    fs::write(
        local_app.join("src/main.zrk"),
        "import { stdout } from std.io; import { answer } from acme.widget::api; fn main(): Void { stdout.println(answer()); } main();",
    )
    .unwrap();
    let local_install = fixture.run(&local_app, &["install"]);
    assert!(
        local_install.status.success(),
        "local artifact install failed:\n{}",
        String::from_utf8_lossy(&local_install.stderr)
    );
    let local_run = fixture.run(&local_app, &["run", "src/main.zrk"]);
    assert!(
        local_run.status.success(),
        "local artifact consumer failed:\n{}",
        String::from_utf8_lossy(&local_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&local_run.stdout).trim(), "42");
}

/// A key file as `openssl genpkey -algorithm ed25519` writes it, and its public
/// key in Base64.
fn write_openssl_key(path: &Path, seed: [u8; 32]) -> String {
    let base64 = base64::engine::general_purpose::STANDARD;
    let start = [
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    let body = base64.encode([&start[..], &seed].concat());
    fs::write(
        path,
        format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
    base64.encode(key.public_key().as_ref())
}

#[test]
fn a_key_made_by_openssl_publishes_only_when_it_is_the_trusted_one() {
    let fixture = Fixture::new("openssl");
    let trusted = fixture.root.join("release.pem");
    let public_key = write_openssl_key(&trusted, [7; 32]);
    write_trust(
        &fixture.config,
        &fixture.registry_identity,
        &public_key,
        None,
    );
    let other = fixture.root.join("other.pem");
    write_openssl_key(&other, [8; 32]);

    let refused = fixture.publish_with("release", &other);
    assert!(!refused.status.success());
    assert!(!fixture.release_path().exists());

    let published = fixture.publish_with("release", &trusted);
    let errors = String::from_utf8_lossy(&published.stderr);
    assert!(published.status.success(), "{errors}");
    let installed = fixture.run(&fixture.app, &["install"]);
    let errors = String::from_utf8_lossy(&installed.stderr);
    assert!(installed.status.success(), "{errors}");
}

#[test]
fn registry_rejects_tampering_revoked_keys_and_secret_credentials() {
    let fixture = Fixture::new("trust-failures");
    let published = fixture.publish();
    assert!(
        published.status.success(),
        "{}",
        String::from_utf8_lossy(&published.stderr)
    );

    let signature_path = fixture.release_path().join("signature.json");
    let artifact_path = fixture.release_path().join("artifact.zpkg");
    let original_signature = fs::read(&signature_path).unwrap();
    let original_artifact = fs::read(&artifact_path).unwrap();

    fs::write(&artifact_path, b"not a valid zpkg").unwrap();
    let malformed = fixture.run(&fixture.app, &["install"]);
    assert!(!malformed.status.success());
    let malformed_error = String::from_utf8_lossy(&malformed.stderr);
    assert!(malformed_error.contains("signature"), "{malformed_error}");
    assert!(
        !malformed_error.contains("zpkg header"),
        "{malformed_error}"
    );
    fs::write(&artifact_path, &original_artifact).unwrap();

    let mut envelope: serde_json::Value = serde_json::from_slice(&original_signature).unwrap();
    envelope["signature"] =
        serde_json::Value::String(base64::engine::general_purpose::STANDARD.encode([0_u8; 64]));
    fs::write(&signature_path, serde_json::to_vec(&envelope).unwrap()).unwrap();
    let tampered = fixture.run(&fixture.app, &["install"]);
    assert!(!tampered.status.success());
    assert!(String::from_utf8_lossy(&tampered.stderr).contains("signature"));

    fs::write(&signature_path, &original_signature).unwrap();
    let mut wrong_identity: serde_json::Value =
        serde_json::from_slice(&original_signature).unwrap();
    wrong_identity["package"] = serde_json::Value::String("acme.other".into());
    fs::write(
        &signature_path,
        serde_json::to_vec(&wrong_identity).unwrap(),
    )
    .unwrap();
    let wrong_identity_result = fixture.run(&fixture.app, &["install"]);
    assert!(!wrong_identity_result.status.success());
    assert!(String::from_utf8_lossy(&wrong_identity_result.stderr).contains("identity"));
    fs::write(&signature_path, &original_signature).unwrap();

    let mut wrong_version: serde_json::Value = serde_json::from_slice(&original_signature).unwrap();
    wrong_version["version"] = serde_json::Value::String("1.0.1".into());
    fs::write(&signature_path, serde_json::to_vec(&wrong_version).unwrap()).unwrap();
    let wrong_version_result = fixture.run(&fixture.app, &["install"]);
    assert!(!wrong_version_result.status.success());
    assert!(String::from_utf8_lossy(&wrong_version_result.stderr).contains("identity"));
    fs::write(&signature_path, &original_signature).unwrap();

    let republished = fixture.publish();
    assert!(republished.status.success());
    let installed = fixture.run(&fixture.app, &["install"]);
    assert!(
        installed.status.success(),
        "{}",
        String::from_utf8_lossy(&installed.stderr)
    );
    write_trust(
        &fixture.config,
        &fixture.registry_identity,
        &fixture.public_key,
        Some(1),
    );
    let revoked = fixture.run(&fixture.app, &["install"]);
    assert!(!revoked.status.success());
    assert!(String::from_utf8_lossy(&revoked.stderr).contains("not active"));

    write_trust(
        &fixture.config,
        &fixture.registry_identity,
        &fixture.public_key,
        None,
    );
    let sentinel = "UNIQUE_PUBLISH_SECRET_SENTINEL_8D71";
    fs::write(&fixture.signing_key, sentinel).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fixture.signing_key, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let bad_credential = fixture.publish();
    assert!(!bad_credential.status.success());
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&bad_credential.stdout),
        String::from_utf8_lossy(&bad_credential.stderr)
    );
    assert!(!output.contains(sentinel));
}

#[test]
fn valid_verified_registry_cache_survives_registry_unavailability() {
    let fixture = Fixture::new("offline-cache");
    let published = fixture.publish();
    assert!(
        published.status.success(),
        "{}",
        String::from_utf8_lossy(&published.stderr)
    );
    let install = fixture.run(&fixture.app, &["install"]);
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );
    fs::remove_dir_all(&fixture.registry).unwrap();
    let cached = fixture.run(&fixture.app, &["install"]);
    assert!(
        cached.status.success(),
        "verified locked cache should resolve offline:\n{}",
        String::from_utf8_lossy(&cached.stderr)
    );
}

#[test]
fn a_changed_materialized_module_is_refused_at_build() {
    let fixture = Fixture::new("changed-module");
    let published = fixture.publish();
    assert!(
        published.status.success(),
        "{}",
        String::from_utf8_lossy(&published.stderr)
    );
    let install = fixture.run(&fixture.app, &["install"]);
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );
    let lock = zirk_cli::project::read_lockfile(&fixture.app.join("zirk.lock")).unwrap();
    let digest = lock.packages["acme.widget"]
        .hash
        .strip_prefix("sha256:")
        .unwrap();
    let module = fixture
        .app
        .join(".zirk/packages/acme.widget/1.0.0")
        .join(digest)
        .join(".zirk/portable.ir.json");
    let mut changed = fs::read(&module).unwrap();
    changed.push(b' ');
    fs::write(&module, changed).unwrap();
    let run = fixture.run(&fixture.app, &["run", "src/main.zrk"]);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(!run.status.success(), "{stderr}");
    assert!(
        stderr.contains("differs from the verified artifact"),
        "{stderr}"
    );
}

#[test]
fn corrupted_registry_cache_is_never_accepted_offline() {
    let fixture = Fixture::new("corrupt-offline-cache");
    let published = fixture.publish();
    assert!(
        published.status.success(),
        "{}",
        String::from_utf8_lossy(&published.stderr)
    );
    let install = fixture.run(&fixture.app, &["install"]);
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );
    let lock = zirk_cli::project::read_lockfile(&fixture.app.join("zirk.lock")).unwrap();
    let digest = lock.packages["acme.widget"]
        .hash
        .strip_prefix("sha256:")
        .unwrap();
    let cached_artifact = fixture
        .app
        .join(".zirk/packages/acme.widget/1.0.0")
        .join(digest)
        .join("artifact.zpkg");
    fs::write(&cached_artifact, b"tampered cache bytes").unwrap();
    fs::remove_dir_all(&fixture.registry).unwrap();
    let offline = fixture.run(&fixture.app, &["install"]);
    assert!(!offline.status.success());
}

#[test]
fn bare_git_registry_commits_and_resolves_signed_versions() {
    let mut fixture = Fixture::new("git-remote");
    fixture.use_bare_git_registry();
    let published = fixture.publish();
    assert!(
        published.status.success(),
        "remote Git publish failed:\n{}",
        String::from_utf8_lossy(&published.stderr)
    );
    let show = Command::new("git")
        .arg("--git-dir")
        .arg(&fixture.registry)
        .args(["show", "main:packages/acme/widget/1.0.0/artifact.zpkg"])
        .output()
        .unwrap();
    assert!(
        show.status.success(),
        "{}",
        String::from_utf8_lossy(&show.stderr)
    );
    let signature = Command::new("git")
        .arg("--git-dir")
        .arg(&fixture.registry)
        .args(["show", "main:packages/acme/widget/1.0.0/signature.json"])
        .output()
        .unwrap();
    assert!(signature.status.success());
    assert!(
        serde_json::from_slice::<zirk_cli::registry::SignatureEnvelope>(&signature.stdout).is_ok()
    );

    let install = fixture.run(&fixture.app, &["install"]);
    assert!(
        install.status.success(),
        "remote Git install failed:\n{}",
        String::from_utf8_lossy(&install.stderr)
    );
    let run = fixture.run(&fixture.app, &["run", "src/main.zrk"]);
    assert!(
        run.status.success(),
        "remote Git consumer failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "42");
}

#[test]
fn key_rotation_requires_explicit_update_and_pins_the_new_signer() {
    let fixture = Fixture::new("key-rotation");
    let first = fixture.publish();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let install = fixture.run(&fixture.app, &["install"]);
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );
    let lock_path = fixture.app.join("zirk.lock");
    let original_lock = zirk_cli::project::read_lockfile(&lock_path).unwrap();
    assert_eq!(
        original_lock.packages["acme.widget"]
            .signing_key_id
            .as_deref(),
        Some("release")
    );

    let pkcs8 =
        ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    let new_key = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let new_public =
        base64::engine::general_purpose::STANDARD.encode(new_key.public_key().as_ref());
    let next_credential = fixture.root.join("release-next.pk8");
    fs::write(&next_credential, pkcs8.as_ref()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&next_credential, fs::Permissions::from_mode(0o600)).unwrap();
    }
    write_trust_keys(
        &fixture.config,
        &fixture.registry_identity,
        &[
            ("release", &fixture.public_key, None),
            ("release-next", &new_public, None),
        ],
    );
    let manifest_path = fixture.package.join(".zkinit");
    let manifest = fs::read_to_string(&manifest_path).unwrap();
    fs::write(
        &manifest_path,
        manifest.replace("version: \"1.0.0\"", "version: \"1.0.1\""),
    )
    .unwrap();
    let rotated = fixture.publish_with("release-next", &next_credential);
    assert!(
        rotated.status.success(),
        "{}",
        String::from_utf8_lossy(&rotated.stderr)
    );

    let still_locked = fixture.run(&fixture.app, &["install"]);
    assert!(
        still_locked.status.success(),
        "{}",
        String::from_utf8_lossy(&still_locked.stderr)
    );
    let unchanged_lock = zirk_cli::project::read_lockfile(&lock_path).unwrap();
    assert_eq!(unchanged_lock.packages["acme.widget"].version, "1.0.0");
    assert_eq!(
        unchanged_lock.packages["acme.widget"]
            .signing_key_id
            .as_deref(),
        Some("release")
    );

    let update = fixture.run(&fixture.app, &["update"]);
    assert!(
        update.status.success(),
        "{}",
        String::from_utf8_lossy(&update.stderr)
    );
    let updated_lock = zirk_cli::project::read_lockfile(&lock_path).unwrap();
    assert_eq!(updated_lock.packages["acme.widget"].version, "1.0.1");
    assert_eq!(
        updated_lock.packages["acme.widget"]
            .signing_key_id
            .as_deref(),
        Some("release-next")
    );
}
