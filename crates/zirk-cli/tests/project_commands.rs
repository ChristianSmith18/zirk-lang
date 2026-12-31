//! `zirk new`, `zirk add` and `zirk remove`, run as a user runs them. No test
//! uses the network: dependencies are local paths.

use std::path::{Path, PathBuf};
use std::process::Command;

fn directory(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("zirk-command-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create");
    path.canonicalize().expect("canonicalize")
}

/// The exit status, and standard output followed by standard error.
fn zirk(directory: &Path, args: &[&str]) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(args)
        .current_dir(directory)
        // Nothing a user consented to reaches the tests.
        .env("HOME", directory)
        .output()
        .expect("run zirk");
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status.code().expect("an exit status"), text)
}

fn entries(directory: &Path) -> Vec<String> {
    let mut names = std::fs::read_dir(directory)
        .expect("read")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[cfg(all(feature = "backend", unix))]
#[test]
fn a_new_project_runs_passes_its_test_and_is_canonical() {
    let parent = directory("new");
    let (status, output) = zirk(&parent, &["new", "hello"]);
    assert_eq!(status, 0, "{output}");
    assert_eq!(entries(&parent), ["hello"]);
    let project = parent.join("hello");

    let (status, output) = zirk(&project, &["run"]);
    assert_eq!((status, output.trim()), (0, "Hello from Zirk!"), "{output}");
    let (status, output) = zirk(&project, &["test"]);
    assert_eq!(status, 0, "{output}");
    assert!(output.contains("1 passed"), "{output}");
    let (status, output) = zirk(&project, &["format", "--check", "src"]);
    assert_eq!(status, 0, "{output}");
    let (status, output) = zirk(&project, &["lint"]);
    assert_eq!((status, output.as_str()), (0, ""), "{output}");
    let _ = std::fs::remove_dir_all(parent);
}

#[test]
fn new_refuses_what_is_already_there_and_names_that_are_not_one_folder() {
    let parent = directory("new-refused");
    std::fs::create_dir(parent.join("full")).expect("create");
    std::fs::write(parent.join("full/keep"), "kept").expect("write");
    std::fs::write(parent.join("file"), "kept").expect("write");
    for name in [
        "full", "file", "", " ", "a/b", "..", ".hidden", "-x", "local", "std.io", "a\nb",
    ] {
        let (status, output) = zirk(&parent, &["new", name]);
        assert_ne!(status, 0, "{name:?}: {output}");
    }
    assert_eq!(entries(&parent), ["file", "full"]);
    assert_eq!(entries(&parent.join("full")), ["keep"]);

    std::fs::create_dir(parent.join("empty")).expect("create");
    let (status, output) = zirk(&parent, &["new", "empty"]);
    assert_eq!(status, 0, "{output}");
    assert_eq!(
        entries(&parent.join("empty")),
        [".gitignore", ".zkinit", "src"]
    );
    let _ = std::fs::remove_dir_all(parent);
}

const MANIFEST: &str = "// The application.\nproject {\n  name: \"app\"; # its name\n  version: \"0.1.0\";\n  type: application;\n  entry: \"src/main.zrk\";\n}\nsource \"src\";\n";

fn package(directory: &Path, name: &str, extra: &str) {
    std::fs::create_dir_all(directory.join("src")).expect("create");
    std::fs::write(
        directory.join(".zkinit"),
        format!(
            "project {{ name: \"{name}\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }}\nsource \"src\";\n{extra}"
        ),
    )
    .expect("write");
    std::fs::write(
        directory.join("src/package.zrk"),
        format!("package {name};\nshare class Api {{ }}\n"),
    )
    .expect("write");
}

/// An application beside the packages it may depend on.
fn workspace(name: &str) -> (PathBuf, PathBuf) {
    let root = directory(name);
    let app = root.join("app");
    std::fs::create_dir_all(app.join("src")).expect("create");
    std::fs::write(app.join(".zkinit"), MANIFEST).expect("write");
    std::fs::write(app.join("src/main.zrk"), "").expect("write");
    package(&root.join("plain"), "plain", "");
    package(
        &root.join("online"),
        "online",
        "requires { network.connect }\n",
    );
    (root, app)
}

fn read(app: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(app.join(name)).ok()
}

#[test]
fn add_and_remove_change_the_manifest_and_the_lock_together() {
    let (root, app) = workspace("add");
    let (status, output) = zirk(&app, &["add", "plain", "--path", "../plain"]);
    assert_eq!(status, 0, "{output}");
    assert!(!output.contains("capabilities"), "{output}");
    let manifest = read(&app, ".zkinit").expect("manifest");
    assert_eq!(
        manifest,
        format!("{MANIFEST}\ndependencies {{\n    plain: {{ from: \"path:../plain\"; }}\n}}\n")
    );
    assert!(read(&app, "zirk.lock").expect("lock").contains("plain"));

    let (status, output) = zirk(&app, &["add", "online@^1", "--dev", "--path", "../online"]);
    assert_eq!(status, 0, "{output}");
    assert!(output.contains("network.connect (online)"), "{output}");
    assert!(output.contains("Nothing was granted"), "{output}");
    let lock = read(&app, "zirk.lock").expect("lock");
    assert!(lock.contains("plain") && lock.contains("online"), "{lock}");

    let (status, output) = zirk(&app, &["remove", "online", "--dev"]);
    assert_eq!(status, 0, "{output}");
    let (status, output) = zirk(&app, &["remove", "plain"]);
    assert_eq!(status, 0, "{output}");
    assert_eq!(
        read(&app, ".zkinit").expect("manifest"),
        format!("{MANIFEST}\ndependencies {{\n}}\n\ndev_dependencies {{\n}}\n")
    );
    let lock = read(&app, "zirk.lock").expect("lock");
    assert!(
        !lock.contains("plain") && !lock.contains("online"),
        "{lock}"
    );
    assert_eq!(entries(&app), [".zkinit", "src", "zirk.lock"]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_change_that_fails_leaves_both_files_as_they_were() {
    let (root, app) = workspace("add-fails");
    package(
        &root.join("broken"),
        "broken",
        "dependencies {\n  gone: { from: \"path:../gone\"; }\n}\n",
    );
    let check = |before: (Option<String>, Option<String>)| {
        for args in [
            &["add", "absent", "--path", "../absent"][..],
            &["add", "broken", "--path", "../broken"],
            &["add", "online", "--path", "../plain"],
            &["add", "online", "--path", "../online", "--version", "^2"],
            &["add", "online", "--path", "/absolute"],
            &["add", "online", "--version", "not a version"],
            &["add", "online", "--git", "https://example.invalid/x"],
            &[
                "add",
                "online",
                "--registry",
                "unconfigured",
                "--version",
                "1",
            ],
            &["add", "std.io", "--path", "../plain"],
            &["add", "a: \"1\"; b", "--path", "../plain"],
            &["remove", "absent"],
        ] {
            let (status, output) = zirk(&app, args);
            assert_ne!(status, 0, "{args:?}: {output}");
            assert_eq!(
                (read(&app, ".zkinit"), read(&app, "zirk.lock")),
                before,
                "{args:?}: {output}"
            );
            assert!(
                entries(&app).iter().all(|name| !name.ends_with(".tmp")),
                "{args:?}: {:?}",
                entries(&app)
            );
        }
    };
    check((Some(MANIFEST.into()), None));
    let (status, output) = zirk(&app, &["add", "plain", "--path", "../plain"]);
    assert_eq!(status, 0, "{output}");
    check((read(&app, ".zkinit"), read(&app, "zirk.lock")));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn lint_reports_findings_in_both_forms_and_chooses_what_fails() {
    let project = directory("lint");
    std::fs::write(
        project.join("a.zrk"),
        "fn f(): Void {\n    inmut unread = 1;\n}\n",
    )
    .expect("write");

    let (status, output) = zirk(&project, &["lint"]);
    assert_eq!(status, 1, "{output}");
    assert!(
        output.contains("unused-binding") && output.contains("a.zrk:2:11"),
        "{output}"
    );
    let (status, output) = zirk(&project, &["lint", "--json", "a.zrk"]);
    assert_eq!(status, 1, "{output}");
    assert!(output.contains("\"code\":\"unused-binding\""), "{output}");
    let (status, output) = zirk(&project, &["lint", "--fail-on=error"]);
    assert_eq!(status, 0, "{output}");
    assert!(output.contains("unused-binding"), "{output}");

    std::fs::write(project.join("b.zrk"), "fn (\n").expect("write");
    let (status, output) = zirk(&project, &["lint", "--fail-on=error"]);
    assert_eq!(status, 1, "{output}");
    let _ = std::fs::remove_dir_all(project);
}

#[test]
fn lint_keeps_an_import_that_brings_in_decorators_or_statements() {
    let project = directory("lint-effects");
    for (name, text) in [
        ("plain", "share fn plain(): Int32 { return 1; }\n"),
        (
            "routes",
            "@test\nshare fn routes(): Void { }\nshare fn other(): Void { }\n",
        ),
        ("runs", "share fn runs(): Void { }\nruns();\n"),
        (
            "through",
            "import { routes } from \"./routes\";\nimport { through } from \"./through\";\nshare fn through(): Void { routes(); }\n",
        ),
    ] {
        std::fs::write(project.join(format!("{name}.zrk")), text).expect("write");
    }
    let main = |text: &str| {
        std::fs::write(project.join("main.zrk"), text).expect("write");
        zirk(&project, &["lint", "main.zrk"])
    };
    for name in ["routes", "runs", "through"] {
        let (status, output) = main(&format!("import {{ {name} }} from \"./{name}\";\n"));
        assert_eq!((status, output.as_str()), (0, ""), "{name}: {output}");
    }
    let (status, output) = main("import { plain } from \"./plain\";\n");
    assert_eq!(status, 1, "{output}");
    assert!(output.contains("unused-import"), "{output}");
    // The other name keeps the file.
    let (status, output) = main("import { routes, other } from \"./routes\";\nother();\n");
    assert_eq!(status, 1, "{output}");
    assert!(output.contains("`routes` is imported"), "{output}");

    // A file outside the project, or one that is not regular, is not read.
    let inner = project.join("inner");
    std::fs::create_dir(&inner).expect("create");
    std::fs::write(
        inner.join("main.zrk"),
        "import { routes } from \"../routes\";\n",
    )
    .expect("write");
    let (status, output) = zirk(&inner, &["lint"]);
    assert_eq!(status, 1, "{output}");
    #[cfg(unix)]
    for target in ["/dev/zero", "../routes.zrk"] {
        std::fs::write(
            inner.join("main.zrk"),
            "import { linked } from \"./linked\";\n",
        )
        .expect("write");
        std::os::unix::fs::symlink(target, inner.join("linked.zrk")).expect("link");
        let (status, output) = zirk(&inner, &["lint"]);
        assert_eq!(status, 1, "{target}: {output}");
        std::fs::remove_file(inner.join("linked.zrk")).expect("remove");
    }
    let _ = std::fs::remove_dir_all(project);
}

#[test]
fn openapi_writes_the_version_of_the_project() {
    let parent = directory("openapi-version");
    let (status, output) = zirk(&parent, &["new", "hello"]);
    assert_eq!(status, 0, "{output}");
    let project = parent.join("hello");
    let manifest = std::fs::read_to_string(project.join(".zkinit")).expect("a manifest");
    let changed = manifest.replace("0.1.0", "3.2.1");
    assert_ne!(changed, manifest);
    std::fs::write(project.join(".zkinit"), changed).expect("write");
    let (status, output) = zirk(&project, &["openapi"]);
    assert_eq!(status, 0, "{output}");
    assert!(output.contains("\"version\": \"3.2.1\""), "{output}");
    let _ = std::fs::remove_dir_all(parent);
}

#[cfg(feature = "backend")]
#[test]
fn a_program_is_named_after_its_project_and_stays_in_the_build_folder() {
    let parent = directory("build-name");
    let (status, output) = zirk(&parent, &["new", "hello"]);
    assert_eq!(status, 0, "{output}");
    let project = parent.join("hello");
    let manifest = std::fs::read_to_string(project.join(".zkinit")).expect("a manifest");
    for (name, file) in [
        ("hello", "hello"),
        ("@acme/web.api", "web.api"),
        ("acme.App", "acme_App"),
        ("../../../.out side", "out_side"),
        ("..", "program"),
    ] {
        std::fs::write(
            project.join(".zkinit"),
            manifest.replace("\"hello\"", &format!("\"{name}\"")),
        )
        .expect("write");
        let _ = std::fs::remove_dir_all(project.join("build"));
        let (status, output) = zirk(&project, &["build"]);
        assert_eq!(status, 0, "{output}");
        let program = format!("{file}{}", std::env::consts::EXE_SUFFIX);
        assert!(
            entries(&project.join("build")).contains(&program),
            "{name}: {output}"
        );
        assert!(entries(&parent) == ["hello"], "{name}");
    }
    let _ = std::fs::remove_dir_all(parent);
}

#[test]
fn doc_writes_the_page_of_a_project_inside_its_build_folder() {
    let parent = directory("doc");
    let (status, output) = zirk(&parent, &["new", "hello"]);
    assert_eq!(status, 0, "{output}");
    let project = parent.join("hello");
    let (status, output) = zirk(&project, &["doc"]);
    assert_eq!(status, 0, "{output}");
    let page = std::fs::read_to_string(project.join("build/doc/index.html")).expect("a page");
    assert!(page.contains("share fn greeting(): String"), "{page}");
    assert!(page.contains("<title>hello</title>"), "{page}");
    assert!(!page.contains("greets"), "tests are not the API:\n{page}");
    assert_eq!(entries(&project.join("build/doc")), ["index.html"]);
    let (status, output) = zirk(&project, &["doc", "--out", "site", "."]);
    assert_eq!(status, 0, "{output}");
    assert_eq!(
        std::fs::read_to_string(project.join("site/index.html")).expect("a page"),
        page
    );
    let _ = std::fs::remove_dir_all(parent);
}

#[test]
fn what_a_report_cannot_show_still_fails_and_never_drives_the_terminal() {
    let project = directory("report-limits");
    let many = (0..150)
        .map(|index| format!("    inmut unread{index} = 1;\n"))
        .collect::<String>();
    std::fs::write(
        project.join("a.zrk"),
        format!("fn f(): Void {{\n{many}}}\n"),
    )
    .expect("write");
    std::fs::write(project.join("z.zrk"), "fn (\n").expect("write");
    let (status, output) = zirk(&project, &["lint", "--fail-on=error"]);
    assert_eq!(status, 1, "{output}");
    assert!(
        output.contains("more problem(s) were not shown"),
        "{output}"
    );

    std::fs::write(project.join("e.zrk"), "inmut a: Int32 = \"\u{1b}[2J\";\n").expect("write");
    for command in ["check", "lint"] {
        let (status, output) = zirk(&project, &[command, "e.zrk"]);
        assert_ne!(status, 0, "{output}");
        assert!(!output.contains('\u{1b}'), "{command}: {output:?}");
    }
    let _ = std::fs::remove_dir_all(project);
}

#[cfg(unix)]
#[test]
fn source_text_and_file_names_never_drive_the_terminal() {
    let project = directory("inert");
    let cases = [
        ("import.zrk", "import { a } from \"./\u{1b}[2J\";\n"),
        ("bare.zrk", "inmut a = 1; \u{1b}[2J\n"),
        ("na\u{1b}[2Jme.zrk", "inmut a: Int32 = \"x\";\n"),
    ];
    for (name, text) in cases {
        std::fs::write(project.join(name), text).expect("write");
        for args in [
            vec!["check", name],
            vec!["check", name, "--json"],
            vec!["lint", name],
        ] {
            let (status, output) = zirk(&project, &args);
            assert!(!output.contains('\u{1b}'), "{args:?}: {output:?}");
            if args[0] == "check" {
                assert_ne!(status, 0, "{args:?}: {output:?}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(project);
}
