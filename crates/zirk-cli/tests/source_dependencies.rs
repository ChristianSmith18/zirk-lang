//! A source dependency is compiled from its sources; precompiled files are
//! read only from a package materialized from a verified `.zpkg`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn workspace(name: &str) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("source-deps-{name}"));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn zirk(root: &Path, directory: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(args)
        .current_dir(root.join(directory))
        .env("HOME", root.join("home"))
        .env("LOCALAPPDATA", root.join("home/AppData/Local"))
        .env("XDG_CONFIG_HOME", root.join("home/.config"))
        .output()
        .expect("run zirk CLI")
}

fn succeed(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Writes the package `acme.pre` with one public function.
fn package(root: &Path, directory: &str, function: &str) {
    write(
        &root.join(directory).join(".zkinit"),
        "project { name: \"acme.pre\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
    );
    write(
        &root.join(directory).join("src/package.zrk"),
        &format!("package acme.pre;\n{function}\n"),
    );
}

fn answering(value: &str) -> String {
    format!("share fn probe(): String {{ return \"{value}\"; }}")
}

fn application(root: &Path, dependency: &str) {
    write(
        &root.join("app/.zkinit"),
        &format!(
            "project {{ name: \"app\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }}\ndependencies {{ {dependency} }}\n"
        ),
    );
    write(
        &root.join("app/src/main.zrk"),
        "import { probe } from acme.pre;\nimport { stdout } from std.io;\nstdout.println(probe());\n",
    );
}

/// Builds `function` into an artifact and puts the precompiled files the
/// package manager would materialize from it inside the tree at `into`.
fn add_precompiled_files(root: &Path, function: &str, into: &str) {
    package(root, "other", function);
    succeed(zirk(
        root,
        ".",
        &["package", "create", "other", "--output", "other.zpkg"],
    ));
    let artifact = zirk_cli::zpkg::read(&root.join("other.zpkg")).unwrap();
    let materialized = root.join("materialized");
    zirk_cli::zpkg::materialize_api_package(&artifact, &materialized).unwrap();
    let destination = root.join(into).join(".zirk");
    fs::create_dir_all(&destination).unwrap();
    for entry in fs::read_dir(materialized.join(".zirk")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), destination.join(entry.file_name())).unwrap();
    }
}

fn run_application(root: &Path) -> String {
    succeed(zirk(root, "app", &["install"]));
    succeed(zirk(root, "app", &["run", "."]))
}

#[test]
fn a_path_dependency_is_compiled_from_its_sources() {
    let root = workspace("path");
    package(&root, "pre", &answering("sources"));
    add_precompiled_files(&root, &answering("precompiled"), "pre");
    application(
        &root,
        "acme.pre: { from: \"path:../pre\"; version: \"^1.0\"; }",
    );
    assert_eq!(run_application(&root), "sources\n");
}

#[test]
fn a_git_dependency_is_compiled_from_its_sources() {
    let root = workspace("git");
    package(&root, "pre", &answering("sources"));
    add_precompiled_files(&root, &answering("precompiled"), "pre");
    let git = |args: &[&str]| {
        succeed(
            Command::new("git")
                .arg("-C")
                .arg(root.join("pre"))
                .args(["-c", "user.name=Zirk Test", "-c", "user.email=test@invalid"])
                .args(args)
                .output()
                .unwrap(),
        )
    };
    git(&["init", "--quiet"]);
    git(&["add", "-f", "."]);
    git(&["commit", "--quiet", "-m", "package"]);
    git(&["tag", "v1.0.0"]);
    let path = root.join("pre").to_string_lossy().replace('\\', "/");
    let slash = if path.starts_with('/') { "" } else { "/" };
    application(
        &root,
        &format!("acme.pre: {{ from: \"git+file://{slash}{path}\"; rev: \"v1.0.0\"; }}"),
    );
    assert_eq!(run_application(&root), "sources\n");
}

#[test]
fn a_transitive_artifact_is_checked_against_its_digest_at_build() {
    let root = workspace("transitive");
    package(&root, "pre", &answering("locked"));
    succeed(zirk(
        &root,
        ".",
        &["package", "create", "pre", "--output", "wrapper/pre.zpkg"],
    ));
    write(
        &root.join("wrapper/.zkinit"),
        "project { name: \"acme.wrapper\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\ndependencies { acme.pre: { from: \"path:pre.zpkg\"; version: \"^1.0\"; } }\n",
    );
    write(
        &root.join("wrapper/src/package.zrk"),
        "package acme.wrapper;\nimport { probe } from acme.pre;\nshare fn wrapped(): String { return probe(); }\n",
    );
    application(
        &root,
        "acme.wrapper: { from: \"path:../wrapper\"; version: \"^1.0\"; }",
    );
    write(
        &root.join("app/src/main.zrk"),
        "import { wrapped } from acme.wrapper;\nimport { stdout } from std.io;\nstdout.println(wrapped());\n",
    );
    assert_eq!(run_application(&root), "locked\n");

    let lock = zirk_cli::project::read_lockfile(&root.join("app/zirk.lock")).unwrap();
    let digest = lock.packages["acme.pre"]
        .hash
        .strip_prefix("sha256:")
        .unwrap();
    let materialized = format!("app/.zirk/packages/acme.pre/1.0.0/{digest}");
    add_precompiled_files(&root, &answering("changed"), &materialized);
    let output = zirk(&root, "app", &["run", "."]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("differs from the verified artifact"),
        "{stderr}"
    );
}

/// A generator whose single generated file holds `value`.
fn generator(value: &str) -> String {
    format!(
        "import {{ List }} from std.collections;\nshare fn generate_view(inputs: List<Array<UInt8>>, config: String): String {{ return \"\\{{\\\"schema_version\\\":1,\\\"files\\\":[\\{{\\\"path\\\":\\\"view.txt\\\",\\\"content\\\":\\\"{value}\\\"}}]}}\"; }}"
    )
}

#[test]
fn a_source_generator_is_compiled_from_its_sources() {
    let root = workspace("generator");
    package(&root, "pre", &generator("sources"));
    add_precompiled_files(&root, &generator("precompiled"), "pre");
    application(
        &root,
        "acme.pre: { from: \"path:../pre\"; version: \"=1.0.0\"; }",
    );
    let manifest = root.join("app/.zkinit");
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str(
        "generators { view: { package: \"acme.pre\"; version: \"1.0.0\"; inputs: [\"input.txt\"]; output: \"generated/view\"; budget: { max_steps: 10000; max_input_bytes: 100; max_output_bytes: 1000; max_files: 4; }; } }\n",
    );
    fs::write(&manifest, text).unwrap();
    write(&root.join("app/input.txt"), "input");
    write(
        &root.join("app/src/main.zrk"),
        "fn main(): Void {}\nmain();\n",
    );
    succeed(zirk(&root, "app", &["install"]));
    succeed(zirk(&root, "app", &["generate"]));
    assert_eq!(
        fs::read_to_string(root.join("app/generated/view/view.txt")).unwrap(),
        "sources"
    );
}
