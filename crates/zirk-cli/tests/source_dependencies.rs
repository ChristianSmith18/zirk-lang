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
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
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

/// Writes a package whose one public function, `name`, returns `body`.
fn library(
    root: &Path,
    directory: &str,
    name: &str,
    dependencies: &str,
    imports: &str,
    body: &str,
) {
    write(
        &root.join(directory).join(".zkinit"),
        &format!(
            "project {{ name: \"acme.{name}\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }}\ndependencies {{ {dependencies} }}\n"
        ),
    );
    write(
        &root.join(directory).join("src/package.zrk"),
        &format!(
            "package acme.{name};\n{imports}\nshare fn {name}(): String {{ return {body}; }}\n"
        ),
    );
}

fn uses(function: &str) -> String {
    format!("import {{ {function} }} from acme.{function};")
}

/// An application that prints what `function` of `acme.{function}` returns.
fn consumer(root: &Path, dependencies: &str, function: &str) {
    application(root, dependencies);
    write(
        &root.join("app/src/main.zrk"),
        &format!(
            "{}\nimport {{ stdout }} from std.io;\nstdout.println({function}());\n",
            uses(function)
        ),
    );
}

fn refused(output: Output, expected: &[&str]) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    for text in expected {
        assert!(stderr.contains(text), "missing `{text}` in: {stderr}");
    }
}

/// A repository holding `acme.open`, tagged `v1` and `v2` with different
/// sources. Returns its locator and the commit of `v1`.
fn repository(root: &Path) -> (String, String) {
    let git = |args: &[&str]| {
        succeed(
            Command::new("git")
                .arg("-C")
                .arg(root.join("repository"))
                .args(["-c", "user.name=Zirk Test", "-c", "user.email=test@invalid"])
                .args(args)
                .output()
                .unwrap(),
        )
    };
    library(root, "repository", "open", "", "", "\"one\"");
    git(&["init", "--quiet"]);
    git(&["add", "."]);
    git(&["commit", "--quiet", "-m", "one"]);
    git(&["tag", "v1"]);
    let first = git(&["rev-parse", "HEAD"]).trim().to_owned();
    library(root, "repository", "open", "", "", "\"two\"");
    git(&["commit", "--quiet", "-am", "two"]);
    git(&["tag", "v2"]);
    let path = root.join("repository").to_string_lossy().replace('\\', "/");
    let slash = if path.starts_with('/') { "" } else { "/" };
    (format!("git+file://{slash}{path}"), first)
}

fn git_dependency(locator: &str, revision: &str) -> String {
    format!("acme.open: {{ from: \"{locator}\"; rev: \"{revision}\"; }}")
}

/// An application that asks for `acme.open` itself and through `acme.wrapper`.
fn two_importers(root: &Path, own: &str, wrappers: &str) {
    library(
        root,
        "wrapper",
        "wrapper",
        wrappers,
        &uses("open"),
        "open()",
    );
    consumer(
        root,
        &format!("acme.wrapper: {{ from: \"path:../wrapper\"; version: \"^1.0\"; }} {own}"),
        "wrapper",
    );
}

#[test]
fn two_importers_asking_for_different_revisions_conflict() {
    let root = workspace("revisions");
    let (locator, _) = repository(&root);
    two_importers(
        &root,
        &git_dependency(&locator, "v2"),
        &git_dependency(&locator, "v1"),
    );
    refused(
        zirk(&root, "app", &["install"]),
        &["two revisions", "`app`", "`acme.wrapper`", "`v1`", "`v2`"],
    );
}

#[test]
fn one_commit_written_two_ways_is_one_request() {
    let root = workspace("spellings");
    let (locator, first) = repository(&root);
    two_importers(
        &root,
        &git_dependency(&locator, "v1"),
        &git_dependency(&locator, &first),
    );
    assert_eq!(run_application(&root), "one\n");
}

#[test]
fn two_importers_naming_different_directories_conflict() {
    let root = workspace("directories");
    library(&root, "open", "open", "", "", "\"one\"");
    library(&root, "nested/open", "open", "", "", "\"two\"");
    let dependency = "acme.open: { from: \"path:../open\"; version: \"^1.0\"; }";
    library(
        &root,
        "nested/wrapper",
        "wrapper",
        dependency,
        &uses("open"),
        "open()",
    );
    consumer(
        &root,
        &format!(
            "acme.wrapper: {{ from: \"path:../nested/wrapper\"; version: \"^1.0\"; }} {dependency}"
        ),
        "wrapper",
    );
    refused(
        zirk(&root, "app", &["install"]),
        &["two places", "`app`", "`acme.wrapper`"],
    );
}

#[test]
fn a_second_importer_integrity_value_is_checked() {
    let root = workspace("integrity");
    library(&root, "open", "open", "", "", "\"one\"");
    let pinned = format!(
        "acme.open: {{ from: \"path:../open\"; version: \"^1.0\"; integrity: \"sha256:{}\"; }}",
        "0".repeat(64)
    );
    two_importers(
        &root,
        "acme.open: { from: \"path:../open\"; version: \"^1.0\"; }",
        &pinned,
    );
    refused(zirk(&root, "app", &["install"]), &["integrity value"]);
}

/// Publishes `acme.closed` as `closed.zpkg`, built against `dependencies`.
fn publish_closed(root: &Path, dependencies: &str, through: &str) {
    library(
        root,
        "closed",
        "closed",
        dependencies,
        &uses(through),
        &format!("{through}()"),
    );
    succeed(zirk(root, "closed", &["install"]));
    succeed(zirk(
        root,
        ".",
        &["package", "create", "closed", "--output", "closed.zpkg"],
    ));
}

fn consumer_of_closed(root: &Path, others: &str) {
    consumer(
        root,
        &format!("acme.closed: {{ from: \"path:../closed.zpkg\"; version: \"^1.0\"; }} {others}"),
        "closed",
    );
}

#[test]
fn other_content_than_an_artifact_was_built_against_is_refused_at_install() {
    let root = workspace("record-git");
    let (locator, _) = repository(&root);
    let open = git_dependency(&locator, "v1");
    publish_closed(&root, &open, "open");
    consumer_of_closed(&root, &open);
    assert_eq!(run_application(&root), "one\n");

    let moved = root.join("repository");
    succeed(
        Command::new("git")
            .arg("-C")
            .arg(moved)
            .args(["tag", "-f", "v1", "v2"])
            .output()
            .unwrap(),
    );
    fs::remove_dir_all(root.join("app/.zirk")).unwrap();
    fs::remove_file(root.join("app/zirk.lock")).unwrap();
    refused(
        zirk(&root, "app", &["install"]),
        &["`acme.closed` was built against `acme.open` 1.0.0 (content sha256:"],
    );
}

#[test]
fn other_content_than_an_artifact_was_built_against_is_refused_at_build() {
    let root = workspace("record-build");
    let (locator, _) = repository(&root);
    let open = git_dependency(&locator, "v1");
    publish_closed(&root, &open, "open");
    consumer_of_closed(&root, &open);
    assert_eq!(run_application(&root), "one\n");

    // A lock and a cache written for the other revision, without resolving.
    let second = succeed(
        Command::new("git")
            .arg("-C")
            .arg(root.join("repository"))
            .args(["rev-parse", "v2"])
            .output()
            .unwrap(),
    )
    .trim()
    .to_owned();
    let cached = format!("app/.zirk/packages/acme.open/1.0.0/{second}");
    library(&root, &cached, "open", "", "", "\"two\"");
    let manifest = zirk_cli::project::read_manifest(&root.join(&cached).join(".zkinit")).unwrap();
    let hash = zirk_cli::project::package_integrity_hash(&root.join(&cached), &manifest).unwrap();
    let path = root.join("app/zirk.lock");
    let mut lock = zirk_cli::project::read_lockfile(&path).unwrap();
    let locked = lock.packages.get_mut("acme.open").unwrap();
    locked.revision = Some(second);
    locked.hash = format!("sha256:{hash}");
    fs::write(&path, zirk_cli::project::format_lockfile(&lock)).unwrap();
    refused(
        zirk(&root, "app", &["run", "."]),
        &["was built against `acme.open`"],
    );
}

#[test]
fn an_indirect_dependency_is_part_of_the_record() {
    let root = workspace("record-indirect");
    let (locator, _) = repository(&root);
    library(
        &root,
        "middle",
        "middle",
        &git_dependency(&locator, "v1"),
        &uses("open"),
        "open()",
    );
    let git = |directory: &str, args: &[&str]| {
        succeed(
            Command::new("git")
                .arg("-C")
                .arg(root.join(directory))
                .args(["-c", "user.name=Zirk Test", "-c", "user.email=test@invalid"])
                .args(args)
                .output()
                .unwrap(),
        )
    };
    git("middle", &["init", "--quiet"]);
    git("middle", &["add", "."]);
    git("middle", &["commit", "--quiet", "-m", "middle"]);
    git("middle", &["tag", "v1"]);
    let path = root.join("middle").to_string_lossy().replace('\\', "/");
    let slash = if path.starts_with('/') { "" } else { "/" };
    let middle = format!("acme.middle: {{ from: \"git+file://{slash}{path}\"; rev: \"v1\"; }}");
    publish_closed(&root, &middle, "middle");
    consumer_of_closed(&root, &middle);
    assert_eq!(run_application(&root), "one\n");

    git("repository", &["tag", "-f", "v1", "v2"]);
    fs::remove_dir_all(root.join("app/.zirk")).unwrap();
    fs::remove_file(root.join("app/zirk.lock")).unwrap();
    refused(
        zirk(&root, "app", &["install"]),
        &["was built against `acme.open`"],
    );
}

#[test]
fn an_artifact_without_the_record_has_to_be_rebuilt() {
    let root = workspace("record-absent");
    let (locator, _) = repository(&root);
    let open = git_dependency(&locator, "v1");
    publish_closed(&root, &open, "open");
    let artifact = zirk_cli::zpkg::read(&root.join("closed.zpkg")).unwrap();
    let entries = artifact
        .index
        .entries
        .iter()
        .map(|entry| {
            let mut bytes = artifact.entries[&entry.path].clone();
            if entry.path == "portable.ir.json" {
                let mut module: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                module.as_object_mut().unwrap().remove("built_against");
                bytes = serde_json::to_vec(&module).unwrap();
            }
            (entry.path.clone(), (entry.kind.clone(), bytes))
        })
        .collect();
    let bytes =
        zirk_cli::zpkg::encode("acme.closed", artifact.index.version.clone(), entries).unwrap();
    fs::write(root.join("closed.zpkg"), bytes).unwrap();
    consumer_of_closed(&root, &open);
    refused(
        zirk(&root, "app", &["install"]),
        &["does not record", "`acme.open`", "rebuild `acme.closed`"],
    );
}

#[test]
fn a_fetched_package_cannot_name_a_path_outside_itself() {
    let root = workspace("fetched-path");
    write(
        &root.join("private/.zkinit"),
        "project { name: \"acme.outside\"; version: \"1.0.0\"; type: package; }\n",
    );
    write(
        &root.join("private/src/package.zrk"),
        "package acme.outside;\n",
    );
    // From `app/.zirk/packages/<name>/<version>/<commit>` up to the workspace.
    write(
        &root.join("fetched/.zkinit"),
        "project { name: \"acme.fetched\"; version: \"1.0.0\"; type: package; }\ndependencies { acme.outside: { from: \"path:../../../../../../private\"; version: \"^1.0\"; } }\n",
    );
    write(
        &root.join("fetched/src/package.zrk"),
        "package acme.fetched;\n",
    );
    for args in [
        &["init", "--quiet"][..],
        &["add", "."],
        &["commit", "--quiet", "-m", "fetched"],
        &["tag", "v1"],
    ] {
        succeed(
            Command::new("git")
                .arg("-C")
                .arg(root.join("fetched"))
                .args(["-c", "user.name=Zirk Test", "-c", "user.email=test@invalid"])
                .args(args)
                .output()
                .unwrap(),
        );
    }
    let path = root.join("fetched").to_string_lossy().replace('\\', "/");
    let slash = if path.starts_with('/') { "" } else { "/" };
    write(
        &root.join("app/.zkinit"),
        &format!(
            "project {{ name: \"demo.app\"; version: \"1.0.0\"; type: application; }}\ndependencies {{ acme.fetched: {{ from: \"git+file://{slash}{path}\"; rev: \"v1\"; }} }}\n"
        ),
    );
    write(&root.join("app/src/main.zrk"), "\n");
    refused(
        zirk(&root, "app", &["install"]),
        &["acme.outside", "outside the package"],
    );
}

#[test]
fn packaging_warns_about_a_dependency_named_by_a_path() {
    let root = workspace("path-warning");
    package(&root, "pre", &answering("sources"));
    write(
        &root.join("wrapper/.zkinit"),
        "project { name: \"acme.wrapper\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\ndependencies { acme.pre: { from: \"path:../pre\"; version: \"^1.0\"; } }\n",
    );
    write(
        &root.join("wrapper/src/package.zrk"),
        "package acme.wrapper;\nshare fn one(): Int32 { return 1; }\n",
    );
    let create = |label: &str| {
        succeed(zirk(&root, "wrapper", &["install"]));
        let output = zirk(
            &root,
            ".",
            &["package", "create", "wrapper", "--output", label],
        );
        let warning = String::from_utf8_lossy(&output.stderr).into_owned();
        succeed(output);
        warning
    };

    let directory = create("directory.zpkg");
    assert!(
        directory.contains("`acme.pre` as `path:../pre`, a directory"),
        "{directory}"
    );

    // Declaring the same directory does not make the artifact able to read it,
    // so installing says so.
    write(
        &root.join("app/.zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.pre: { from: \"path:../pre\"; version: \"^1.0\"; } acme.wrapper: { from: \"path:../directory.zpkg\"; version: \"^1.0\"; } }\n",
    );
    let refused = zirk(&root, "app", &["install"]);
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success());
    assert!(
        message.contains("package `acme.wrapper` names `acme.pre` as `path:../pre`"),
        "{message}"
    );
    assert!(!root.join("app/zirk.lock").exists());

    succeed(zirk(
        &root,
        ".",
        &["package", "create", "pre", "--output", "pre.zpkg"],
    ));
    write(
        &root.join("wrapper/.zkinit"),
        "project { name: \"acme.wrapper\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\ndependencies { acme.pre: { from: \"path:../pre.zpkg\"; version: \"^1.0\"; } }\n",
    );
    let artifact = create("artifact.zpkg");
    assert!(
        artifact.contains("declare `acme.pre` in its own manifest"),
        "{artifact}"
    );
}

/// A service started by code that arrives precompiled becomes ready, runs
/// beside the application, and ends with it.
#[test]
fn a_precompiled_package_can_spawn_a_service() {
    let root = workspace("service");
    package(
        &root,
        "pre",
        r#"import { stdout } from std.io;
share fn serve(): Void {
    application.spawn_service((context: ServiceContext): Void => {
        context.ready();
        stdout.println("ready");
        while true {
            Timer.sleep(1ms);
        }
    });
}"#,
    );
    succeed(zirk(
        &root,
        ".",
        &["package", "create", "pre", "--output", "pre.zpkg"],
    ));
    application(
        &root,
        "acme.pre: { from: \"path:../pre.zpkg\"; version: \"^1.0\"; }",
    );
    write(
        &root.join("app/src/main.zrk"),
        "import { serve } from acme.pre;\nimport { stdout } from std.io;\nfn main(): Void {\n    serve();\n    Timer.sleep(20ms);\n    stdout.println(\"done\");\n}\nmain();\n",
    );
    assert_eq!(run_application(&root), "ready\ndone\n");
}
