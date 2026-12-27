//! The stored values of snapshot assertions. Only the runner reads and writes
//! them: a test program sends its value and never names a file.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The folder, beside the test files, that holds every snapshot.
const DIRECTORY: &str = "snapshots";
/// Longest value one snapshot holds.
pub const SIZE_LIMIT: usize = 1024 * 1024;
/// Longest name of a snapshot, short enough for every file system.
const NAME_LIMIT: usize = 180;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Matches,
    /// Written because updating was asked for: the path, and whether it was
    /// there before.
    Written(String, bool),
    /// The stored value differs.
    Differs(String),
    /// Nothing is stored and updating was not asked for, or the file may not
    /// be used.
    Refused(String),
}

/// The snapshots of one test file.
pub struct Snapshots {
    /// The directory of the test file.
    base: PathBuf,
    file: String,
    update: bool,
    /// Lower-cased names that more than one case has.
    shared: HashSet<String>,
}

impl Snapshots {
    /// `names` are the snapshot names of every case of the file. Names that
    /// differ only in case share a file on some systems.
    pub fn new<'a>(test_file: &Path, update: bool, names: impl Iterator<Item = &'a str>) -> Self {
        let mut seen = HashSet::new();
        let shared = names
            .map(str::to_lowercase)
            .filter(|name| !seen.insert(name.clone()))
            .collect();
        let base = match test_file.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };
        Self {
            base,
            file: test_file
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
            update,
            shared,
        }
    }

    /// Compares `actual` with the value stored for the `number`th snapshot,
    /// from one, of the case `name`.
    pub fn check(&self, name: &str, number: u32, actual: &str) -> Outcome {
        match self.compare(name, number, actual) {
            Ok(outcome) => outcome,
            Err(reason) => Outcome::Refused(reason),
        }
    }

    fn compare(&self, name: &str, number: u32, actual: &str) -> Result<Outcome, String> {
        if name.is_empty()
            || name.starts_with('.')
            || name.contains("..")
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control)
            || name.len() > NAME_LIMIT
        {
            return Err(format!(
                "`{name}` cannot name a snapshot: it has a path separator, `..` or a control character, or is too long"
            ));
        }
        if self.shared.contains(&name.to_lowercase()) {
            return Err(format!("two cases are named `{name}`"));
        }
        let file_name = match number {
            1 => format!("{name}.snap"),
            _ => format!("{name}.{number}.snap"),
        };
        let shown = format!("{DIRECTORY}/{}/{file_name}", self.file);
        let directory = self.base.join(DIRECTORY);
        let folder = directory.join(&self.file);
        let path = folder.join(&file_name);
        // A link would let a snapshot reach outside the folder.
        for part in [&directory, &folder, &path] {
            if part
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_symlink())
            {
                return Err(format!("`{shown}` goes through a symbolic link"));
            }
        }
        if actual.len() > SIZE_LIMIT {
            return Err(format!(
                "the value of `{shown}` is larger than {SIZE_LIMIT} bytes"
            ));
        }
        let stored = match std::fs::metadata(&path) {
            Ok(metadata) if metadata.len() > SIZE_LIMIT as u64 => {
                return Err(format!("`{shown}` is larger than {SIZE_LIMIT} bytes"));
            }
            Ok(_) => Some(
                std::fs::read(&path)
                    .map_err(|error| format!("could not read `{shown}`: {error}"))?,
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(format!("could not read `{shown}`: {error}")),
        };
        match stored {
            Some(stored) if stored == actual.as_bytes() => Ok(Outcome::Matches),
            stored if self.update => {
                let existed = stored.is_some();
                write(&folder, &path, actual)
                    .map_err(|error| format!("could not write `{shown}`: {error}"))?;
                Ok(Outcome::Written(shown, existed))
            }
            Some(stored) => Ok(Outcome::Differs(
                String::from_utf8_lossy(&stored).into_owned(),
            )),
            None => Err(format!(
                "`{shown}` does not exist: run `zirk test --update-snapshots` to write it"
            )),
        }
    }
}

/// Replaces `path` as a whole, without following what is there.
fn write(folder: &Path, path: &Path, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let temporary = folder.join(format!(".{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&temporary);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| std::fs::rename(&temporary, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("zirk-snapshot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create");
        directory
    }

    fn refused(outcome: Outcome) -> bool {
        matches!(outcome, Outcome::Refused(_))
    }

    #[test]
    fn values_are_written_only_on_request() {
        let root = directory("write");
        let test = root.join("a.spec.zrk");
        let read = Snapshots::new(&test, false, ["case"].into_iter());
        assert!(refused(read.check("case", 1, "one")));
        assert!(!root.join(DIRECTORY).exists());

        let update = Snapshots::new(&test, true, ["case"].into_iter());
        assert!(matches!(
            update.check("case", 1, "one"),
            Outcome::Written(_, false)
        ));
        assert_eq!(update.check("case", 1, "one"), Outcome::Matches);
        assert_eq!(read.check("case", 1, "one"), Outcome::Matches);
        assert_eq!(read.check("case", 1, "two"), Outcome::Differs("one".into()));
        assert!(matches!(
            update.check("case", 1, "two"),
            Outcome::Written(_, true)
        ));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn names_that_leave_the_folder_are_refused() {
        let root = directory("names");
        let update = Snapshots::new(&root.join("a.spec.zrk"), true, ["A", "a"].into_iter());
        for name in [
            "",
            "a/b",
            "a\\b",
            "..",
            "x..y",
            ".hidden",
            "a\nb",
            "A",
            &"n".repeat(200),
        ] {
            assert!(refused(update.check(name, 1, "value")), "{name:?}");
        }
        assert!(!root.join(DIRECTORY).exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed() {
        use std::os::unix::fs::symlink;
        let root = directory("links");
        let outside = directory("links-outside");
        let update = Snapshots::new(&root.join("a.spec.zrk"), true, std::iter::empty());

        symlink(&outside, root.join(DIRECTORY)).expect("link");
        assert!(refused(update.check("case", 1, "value")));
        std::fs::remove_file(root.join(DIRECTORY)).expect("unlink");

        let folder = root.join(DIRECTORY).join("a.spec.zrk");
        std::fs::create_dir_all(&folder).expect("create");
        symlink(outside.join("target"), folder.join("case.snap")).expect("link");
        assert!(refused(update.check("case", 1, "value")));
        assert_eq!(std::fs::read_dir(&outside).expect("read").count(), 0);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(outside);
    }
}
