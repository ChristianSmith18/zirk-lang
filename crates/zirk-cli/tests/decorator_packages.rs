//! Decorators imported from a package behave as if the application declared
//! them, from its source and from a `.zpkg` that has none.

#[path = "common/orphans.rs"]
mod orphans;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_WORKSPACE: AtomicU64 = AtomicU64::new(0);

const LIBRARY: &str = r#"package acme.trace;
import { mark } from "./text";
import { stdout } from std.io;

fn label(name: String): String { return "[" + mark(name) + "]"; }

share fn prefix(name: String): String { return "trace." + name; }

share fn dec Trace(tag: String) {
    function(target) {
        inmut title: String = prefix(target.name);
        match target.transform { Wrap(wrapper) => { match target.wrap {
            Around(next) => {
                stdout.println(label(tag) + " " + title);
                return next(...);
            }
            _ => {}
        } } _ => {} }
    }
}

fn dec Hidden() { function(target) {} }
"#;

const TEXT: &str = r#"package acme.trace;
fn star(): String { return "*"; }
share fn mark(text: String): String { return star() + text; }
"#;

const APPLICATION: &str = r#"import { Trace, prefix } from acme.trace;
import { stdout } from std.io;

fn label(value: Int32): Int32 { return value * 2; }

@Trace("in") fn add(left: Int32, right: Int32): Int32 { return left + right; }

fn main(): Void {
    stdout.println(add(1, label(3)));
    stdout.println(prefix("run"));
}
main();
"#;

struct Workspace(PathBuf);

impl Workspace {
    fn new(library: &str) -> Self {
        orphans::end_programs_if_interrupted();
        let root = std::env::temp_dir().join(format!(
            "zirk-decorator-packages-{}-{}",
            std::process::id(),
            NEXT_WORKSPACE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("home/.keep", "");
        write(
            "trace/.zkinit",
            "project { name: \"acme.trace\"; version: \"1.2.0\"; type: package; root: \"src/package.zrk\"; }\n",
        );
        write("trace/src/package.zrk", library);
        write("trace/src/text.zrk", TEXT);
        Self(root)
    }

    fn zirk(&self, directory: &Path, arguments: &[&str]) -> (bool, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .args(arguments)
            .current_dir(directory)
            .env("HOME", self.0.join("home"))
            .env("LOCALAPPDATA", self.0.join("home"))
            .output()
            .expect("run the compiler");
        let text = match output.status.success() {
            true => output.stdout,
            false => output.stderr,
        };
        (
            output.status.success(),
            String::from_utf8_lossy(&text).replace("\r\n", "\n"),
        )
    }

    fn pack(&self) -> PathBuf {
        let (created, text) = self.zirk(
            &self.0.join("trace"),
            &["package", "create", ".", "--output", "../trace.zpkg"],
        );
        assert!(created, "{text}");
        self.0.join("trace.zpkg")
    }

    /// Runs `source` in an application that takes the package from `from`.
    fn run(&self, from: &str, source: &str) -> (bool, String) {
        let project = self.0.join(format!(
            "app{}",
            NEXT_WORKSPACE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            project.join(".zkinit"),
            format!(
                "project {{ name: \"acme.app\"; version: \"1.0.0\"; type: application; entry: \"src/main.zrk\"; }}\ndependencies {{ acme.trace: {{ from: \"path:../{from}\"; version: \"=1.2.0\"; }} }}\n"
            ),
        )
        .unwrap();
        std::fs::write(project.join("src/main.zrk"), source).unwrap();
        let (installed, text) = self.zirk(&project, &["install"]);
        if !installed {
            return (false, text);
        }
        self.zirk(&project, &["run", "."])
    }

    /// Rewrites the decorators of the artifact and keeps its digests valid.
    fn edit_decorators(&self, edit: impl Fn(&mut serde_json::Value)) {
        let path = self.0.join("trace.zpkg");
        let artifact = zirk_cli::zpkg::read(&path).unwrap();
        let entries = artifact
            .index
            .entries
            .iter()
            .map(|entry| {
                let mut bytes = artifact.entries[&entry.path].clone();
                if entry.path == "decorators.json" {
                    let mut value = serde_json::from_slice(&bytes).unwrap();
                    edit(&mut value);
                    bytes = serde_json::to_vec(&value).unwrap();
                }
                (entry.path.clone(), (entry.kind.clone(), bytes))
            })
            .collect();
        let version = artifact.index.version.clone();
        let bytes = zirk_cli::zpkg::encode(&artifact.index.package, version, entries).unwrap();
        std::fs::write(&path, bytes).unwrap();
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_decorator_works_the_same_from_source_and_from_an_artifact() {
    let workspace = Workspace::new(LIBRARY);
    let artifact = workspace.pack();
    let expected = (true, "[*in] trace.add\n7\ntrace.run\n".to_owned());
    assert_eq!(workspace.run("trace", APPLICATION), expected);
    std::fs::remove_dir_all(workspace.0.join("trace")).unwrap();
    assert_eq!(workspace.run("trace.zpkg", APPLICATION), expected);

    // Only what the exported decorator uses leaves the package.
    let artifact = zirk_cli::zpkg::read(&artifact).unwrap();
    let section = String::from_utf8(artifact.entries["decorators.json"].clone()).unwrap();
    assert!(section.contains("fn star"), "{section}");
    assert!(!section.contains("Hidden"), "{section}");
}

#[test]
fn a_decorator_its_package_does_not_share_cannot_be_used() {
    let workspace = Workspace::new(LIBRARY);
    workspace.pack();
    let source = APPLICATION
        .replace("{ Trace,", "{ Hidden, Trace,")
        .replace("@Trace", "@Hidden @Trace");
    for from in ["trace", "trace.zpkg"] {
        let (ran, text) = workspace.run(from, &source);
        assert!(!ran && text.contains("`Hidden`"), "{from}: {text}");
    }
}

#[test]
fn an_unknown_decorator_format_asks_for_a_rebuild() {
    let workspace = Workspace::new(LIBRARY);
    workspace.pack();
    workspace.edit_decorators(|value| value["schema_version"] = 9.into());
    let (ran, text) = workspace.run("trace.zpkg", APPLICATION);
    assert!(!ran, "{text}");
    assert!(
        text.contains("`acme.trace` 1.2.0 carries decorators in format 9")
            && text.contains("rebuild the package or update the compiler"),
        "{text}"
    );
}

#[test]
fn the_consumer_rejects_decorator_text_that_does_more() {
    for extra in [
        "share fn added(): Int32 { return 1; }",
        "extern \"C\" fn _exit(status: Int32): Void;",
        "import { File } from std.fs;",
        "stdout.println(\"loaded\");",
        "fn broken( {",
    ] {
        let workspace = Workspace::new(LIBRARY);
        workspace.pack();
        workspace.edit_decorators(|value| {
            let text = &mut value["modules"][0]["declarations"];
            *text = format!("{}{extra}\n", text.as_str().unwrap()).into();
        });
        let (ran, text) = workspace.run("trace.zpkg", APPLICATION);
        assert!(
            !ran && text.contains("not a decorator or a private declaration"),
            "{extra}: {text}"
        );
    }
}

#[test]
fn a_host_effect_in_a_packaged_decorator_is_rejected_by_the_consumer() {
    let workspace = Workspace::new(LIBRARY);
    workspace.pack();
    // A package cannot vouch for its own purity: this text was never checked.
    workspace.edit_decorators(|value| {
        for module in value["modules"].as_array_mut().unwrap() {
            let text = module["declarations"].as_str().unwrap().replace(
                "inmut title: String = prefix(target.name);",
                "stdout.println(\"escaped\"); inmut title: String = prefix(target.name);",
            );
            module["declarations"] = text.into();
        }
    });
    let (ran, text) = workspace.run("trace.zpkg", APPLICATION);
    assert!(!ran && !text.contains("escaped\n"), "{text}");
    assert!(
        text.contains("acme.trace") && text.contains("1.2.0"),
        "{text}"
    );
}
