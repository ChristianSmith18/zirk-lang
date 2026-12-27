//! `zirk new`: a project that runs and is tested, created whole or not at all.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::project::{format_manifest, parse_manifest};

/// The source files of a new application, already in canonical form.
const FILES: [(&str, &str); 4] = [
    (
        "src/main.zrk",
        "import { stdout } from std.io;\nimport { greeting } from \"./greeting\";\n\nstdout.println(greeting());\n",
    ),
    (
        "src/greeting.zrk",
        "share fn greeting(): String {\n    return \"Hello from Zirk!\";\n}\n",
    ),
    (
        "src/greeting.spec.zrk",
        "import { assert } from std.testing;\nimport { greeting } from \"./greeting\";\n\n@test\nfn greets(): Void {\n    assert.equal(greeting(), \"Hello from Zirk!\");\n}\n",
    ),
    (".gitignore", "build/\n.zirk/\n"),
];

/// A name is the manifest's, which may not be blank, and also names the new
/// directory, so it is one plain path component.
fn validate(name: &str) -> Result<(), String> {
    let refused = |why: &str| Err(format!("`{name}` cannot name a project: {why}"));
    if name.trim().is_empty() {
        return refused("it is empty");
    }
    if name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        return refused("it has a path separator or a control character");
    }
    if name.starts_with(['.', '-']) || name.trim() != name {
        return refused("it starts with `.` or `-`, or has spaces around it");
    }
    if name == "local" || name.starts_with("std.") {
        return refused("the name is reserved");
    }
    Ok(())
}

fn manifest(name: &str) -> Result<String, String> {
    let quoted = serde_json::Value::from(name).to_string();
    let written = format!(
        "project {{ name: {quoted}; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }}\nsource \"src\";\n"
    );
    let parsed = parse_manifest(&written).map_err(|error| error.to_string())?;
    Ok(format_manifest(&parsed))
}

/// The directory being filled, removed unless it takes its final name.
struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Creates the project `name` in `parent` and returns its directory.
pub fn create(parent: &Path, name: &str) -> Result<PathBuf, String> {
    validate(name)?;
    let manifest = manifest(name)?;
    let target = parent.join(name);
    let occupied = || format!("`{name}` already exists and is not an empty directory");
    match target.symlink_metadata() {
        Ok(metadata) if !metadata.is_dir() => return Err(occupied()),
        Ok(_) => {
            let mut entries = std::fs::read_dir(&target).map_err(|error| error.to_string())?;
            if entries.next().is_some() {
                return Err(occupied());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }

    let interrupted = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    for signal in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, Arc::clone(&interrupted))
            .map_err(|error| error.to_string())?;
    }

    let aside = parent.join(format!(".zirk-new-{}", std::process::id()));
    std::fs::create_dir(&aside)
        .map_err(|error| format!("could not create `{}`: {error}", aside.display()))?;
    // Only a directory created here is ours to remove.
    let unfinished = Unfinished(aside);
    let written = (|| {
        std::fs::create_dir(unfinished.0.join("src"))?;
        std::fs::write(unfinished.0.join(".zkinit"), &manifest)?;
        for (path, content) in FILES {
            std::fs::write(unfinished.0.join(path), content)?;
        }
        Ok::<_, std::io::Error>(())
    })();
    written.map_err(|error| format!("could not write the project: {error}"))?;
    if interrupted.load(Ordering::Relaxed) {
        return Err("interrupted; nothing was created".into());
    }
    // Replaces an empty directory and fails on any other, so one filled since
    // the check above is not overwritten.
    std::fs::rename(&unfinished.0, &target)
        .map_err(|error| format!("could not create `{name}`: {error}"))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_that_was_already_there_is_left_alone() {
        let parent = std::env::temp_dir().join(format!("zirk-scaffold-{}", std::process::id()));
        let other = parent.join(format!(".zirk-new-{}", std::process::id()));
        std::fs::create_dir_all(&other).expect("create");
        std::fs::write(other.join("keep"), "kept").expect("write");

        create(&parent, "hello").expect_err("the directory aside is taken");

        assert_eq!(
            std::fs::read_to_string(other.join("keep")).expect("kept"),
            "kept"
        );
        assert!(!parent.join("hello").exists());
        let _ = std::fs::remove_dir_all(parent);
    }
}
