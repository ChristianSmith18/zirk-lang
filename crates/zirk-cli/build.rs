//! The commit `--version` reports.
//!
//! It is read from git, with the commit's own date, so two builds of the same
//! sources report the same thing. Without git, or in a copy of the sources that
//! is not its own repository, it says `unknown`.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it");
    let root = Path::new(&manifest).join("../..");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };

    let own_repository = git(&["rev-parse", "--show-toplevel"])
        .and_then(|top| Path::new(&top).canonicalize().ok())
        .is_some_and(|top| root.canonicalize().is_ok_and(|root| top == root));
    let head = own_repository
        .then(|| git(&["log", "-1", "--abbrev=12", "--format=%h %cs"]))
        .flatten();
    let (commit, date) = head
        .as_deref()
        .and_then(|head| head.split_once(' '))
        .unwrap_or(("unknown", "unknown"));
    println!("cargo:rustc-env=ZIRK_COMMIT={commit}");
    println!("cargo:rustc-env=ZIRK_COMMIT_DATE={date}");

    if !own_repository {
        return;
    }
    // Only what a commit or a checkout rewrites, so nothing else rebuilds.
    let branch = git(&["symbolic-ref", "-q", "HEAD"]);
    for name in ["HEAD", "logs/HEAD", "packed-refs"]
        .into_iter()
        .chain(branch.as_deref())
    {
        if let Some(path) = git(&["rev-parse", "--git-path", name]) {
            // A missing path would rerun this script on every build.
            let path = root.join(path);
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
}
