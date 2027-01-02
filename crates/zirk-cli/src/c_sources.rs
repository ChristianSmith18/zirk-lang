//! The files of the C libraries that `native` names.
//!
//! What is hashed, what is approved and what is compiled come from here, read
//! once: a file that changes later changes none of them.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;

use crate::project::{ProjectError, ProjectManifest, canonical_child_without_symlinks};

/// More is a mistake, such as a folder with the headers of a whole system.
const MAX_FILES: usize = 4096;
const MAX_BYTES: u64 = 64 << 20;

/// Each file by its path in the project, written with `/`.
pub(crate) type Files = BTreeMap<String, Vec<u8>>;

fn problem(text: impl Into<String>) -> ProjectError {
    ProjectError(text.into())
}

/// The sources of every library of `manifest`, and each `.h` in their folders
/// and below.
pub(crate) fn read(root: &Path, manifest: &ProjectManifest) -> Result<Files, ProjectError> {
    let mut names = BTreeSet::new();
    for source in manifest.native.values().flatten() {
        let name = source.to_string_lossy().into_owned();
        // The headers of the project root would be those of everything in it.
        let Some((folder, _)) = name.rsplit_once('/') else {
            return Err(problem(format!(
                "the C source `{name}` must be in a folder of its own, such as `native/{name}`"
            )));
        };
        headers(root, folder, &mut names)?;
        names.insert(name);
    }
    let mut spelled = BTreeMap::new();
    let mut files = Files::new();
    let mut bytes = 0;
    for name in names {
        // A system that ignores the case, or that joins accents, would take one
        // for the other.
        if !name.is_ascii() || name.chars().any(char::is_control) {
            return Err(problem(format!(
                "the name of the C file `{name}` must have only ASCII letters"
            )));
        }
        if let Some(other) = spelled.insert(name.to_ascii_lowercase(), name.clone()) {
            return Err(problem(format!(
                "the C files `{other}` and `{name}` differ only in capital letters"
            )));
        }
        let path = canonical_child_without_symlinks(root, Path::new(&name), "C file")?;
        let failed = |error| problem(format!("could not read the C file `{name}`: {error}"));
        if !std::fs::symlink_metadata(&path).map_err(failed)?.is_file() {
            return Err(problem(format!(
                "the C file `{name}` is not a regular file"
            )));
        }
        // It may grow while it is read.
        let mut content = Vec::new();
        std::fs::File::open(&path)
            .and_then(|file| file.take(MAX_BYTES + 1 - bytes).read_to_end(&mut content))
            .map_err(failed)?;
        bytes += content.len() as u64;
        if files.len() == MAX_FILES || bytes > MAX_BYTES {
            return Err(problem(
                "the folders of the C sources have too many files; keep them in a folder of their own",
            ));
        }
        files.insert(name, content);
    }
    Ok(files)
}

fn headers(root: &Path, folder: &str, names: &mut BTreeSet<String>) -> Result<(), ProjectError> {
    let path = canonical_child_without_symlinks(root, Path::new(folder), "C folder")?;
    let failed = |error| problem(format!("could not read the C folder `{folder}`: {error}"));
    for entry in std::fs::read_dir(&path).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let kind = entry.file_type().map_err(failed)?;
        let file = entry.file_name();
        let name = format!("{folder}/{}", file.to_string_lossy());
        if kind.is_symlink() {
            return Err(problem(format!(
                "the C folder `{folder}` has the symbolic link `{name}`"
            )));
        }
        if kind.is_dir() {
            headers(root, &name, names)?;
        } else if Path::new(&file).extension().is_some_and(|end| end == "h") {
            names.insert(name);
        }
        if names.len() > MAX_FILES {
            return Err(problem(
                "the folders of the C sources have too many files; keep them in a folder of their own",
            ));
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn reads_the_sources_and_the_headers_and_follows_no_link() {
        let root = std::env::temp_dir().join(format!("zirk-c-sources-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("native/deep")).unwrap();
        let write = |name: &str| std::fs::write(root.join(name), name).unwrap();
        for name in [
            "native/a.c",
            "native/a.h",
            "native/deep/b.h",
            "native/other.c",
            "c.h",
        ] {
            write(name);
        }
        let manifest = |source: &str| {
            crate::project::parse_manifest(&format!(
                "project {{ name: \"shop\"; version: \"1.0.0\"; type: application; }} native {{ a: {{ sources: [\"{source}\"] }} }}"
            ))
            .unwrap()
        };
        let files = read(&root, &manifest("native/a.c")).unwrap();
        assert_eq!(
            files.keys().collect::<Vec<_>>(),
            ["native/a.c", "native/a.h", "native/deep/b.h"]
        );
        write("a.c");
        let error = read(&root, &manifest("a.c")).unwrap_err();
        assert!(error.0.contains("folder of its own"), "{error}");
        std::os::unix::fs::symlink("/etc", root.join("native/deep/etc")).unwrap();
        let error = read(&root, &manifest("native/a.c")).unwrap_err();
        assert!(error.0.contains("symbolic link"), "{error}");
        std::fs::remove_file(root.join("native/deep/etc")).unwrap();
        std::fs::remove_file(root.join("native/a.c")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", root.join("native/a.c")).unwrap();
        let error = read(&root, &manifest("native/a.c")).unwrap_err();
        assert!(error.0.contains("symbolic link"), "{error}");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
