//! `zirk new`, run as a user runs it.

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
