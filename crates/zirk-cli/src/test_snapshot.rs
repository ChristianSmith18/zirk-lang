//! The stored values of snapshot assertions. Only the runner reads and writes
//! them: a test program sends its value and never names a file.
//!
//! Test programs run while the runner works, with fewer rights than it may
//! have. Every access is therefore relative to an open directory and follows no
//! link, so that replacing a folder or a file cannot send it elsewhere.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions, OpenOptionsExt};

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

/// The directory of a test file, held open. To be trusted it is opened before
/// any test runs.
pub fn open_base(test_file: &Path) -> std::io::Result<Dir> {
    let base = match test_file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    Dir::open_ambient_dir(base, ambient_authority())
}

/// The snapshots of one test file.
pub struct Snapshots<'a> {
    /// The directory of the test file; `None` if it could not be opened.
    base: Option<&'a Dir>,
    file: OsString,
    update: bool,
    /// Lower-cased names that more than one case has.
    shared: HashSet<String>,
}

impl<'a> Snapshots<'a> {
    /// `names` are the snapshot names of every case of the file. Names that
    /// differ only in case share a file on some systems.
    pub fn new<'n>(
        base: Option<&'a Dir>,
        test_file: &Path,
        update: bool,
        names: impl Iterator<Item = &'n str>,
    ) -> Self {
        let mut seen = HashSet::new();
        let shared = names
            .map(str::to_lowercase)
            .filter(|name| !seen.insert(name.clone()))
            .collect();
        Self {
            base,
            file: test_file.file_name().unwrap_or_default().to_os_string(),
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
        let shown = format!("{DIRECTORY}/{}/{file_name}", self.file.to_string_lossy());
        if actual.len() > SIZE_LIMIT {
            return Err(format!(
                "the value of `{shown}` is larger than {SIZE_LIMIT} bytes"
            ));
        }
        let missing =
            || format!("`{shown}` does not exist: run `zirk test --update-snapshots` to write it");
        let base = self
            .base
            .ok_or_else(|| format!("the folder of `{shown}` could not be opened"))?;
        let Some(directory) = enter(base, DIRECTORY.as_ref(), self.update, &shown)? else {
            return Err(missing());
        };
        let Some(folder) = enter(&directory, &self.file, self.update, &shown)? else {
            return Err(missing());
        };
        match read(&folder, &file_name, &shown)? {
            Some(stored) if stored == actual.as_bytes() => Ok(Outcome::Matches),
            stored if self.update => {
                let existed = stored.is_some();
                write(&folder, &file_name, actual)
                    .map_err(|error| format!("could not write `{shown}`: {error}"))?;
                Ok(Outcome::Written(shown, existed))
            }
            Some(stored) => Ok(Outcome::Differs(
                String::from_utf8_lossy(&stored).into_owned(),
            )),
            None => Err(missing()),
        }
    }
}

/// The folder `name` of `parent`, never through a link; `None` if it is not
/// there and may not be made.
fn enter(
    parent: &Dir,
    name: &std::ffi::OsStr,
    create: bool,
    shown: &str,
) -> Result<Option<Dir>, String> {
    if create {
        match parent.create_dir(name) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => {
                return Err(format!("could not create the folder of `{shown}`: {error}"));
            }
            _ => {}
        }
    }
    match parent.open_dir_nofollow(name) {
        Ok(folder) => Ok(Some(folder)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "`{shown}` goes through something that is not a folder, such as a symbolic link: {error}"
        )),
    }
}

/// The content of the regular file `name` of `folder`, if there is one.
fn read(folder: &Dir, name: &str, shown: &str) -> Result<Option<Vec<u8>>, String> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .follow(FollowSymlinks::No)
        // Opening a pipe must not wait for its other end.
        .custom_flags(libc::O_NONBLOCK);
    let file = match folder.open_with(name, &options) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "`{shown}` could not be opened as a file, without following links: {error}"
            ));
        }
    };
    let failed = |error| format!("could not read `{shown}`: {error}");
    let metadata = file.metadata().map_err(failed)?;
    if !metadata.is_file() {
        return Err(format!("`{shown}` is not a regular file"));
    }
    let mut stored = Vec::new();
    file.take(SIZE_LIMIT as u64 + 1)
        .read_to_end(&mut stored)
        .map_err(failed)?;
    if stored.len() > SIZE_LIMIT {
        return Err(format!("`{shown}` is larger than {SIZE_LIMIT} bytes"));
    }
    Ok(Some(stored))
}

/// Replaces `name` as a whole: what is there is renamed over, never opened.
fn write(folder: &Dir, name: &str, text: &str) -> std::io::Result<()> {
    let temporary = format!(".{}.tmp", std::process::id());
    let _ = folder.remove_file(&temporary);
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
    let mut file = folder.open_with(&temporary, &options)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| folder.rename(&temporary, folder, name));
    if written.is_err() {
        let _ = folder.remove_file(&temporary);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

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

    fn check<'n>(
        test: &Path,
        update: bool,
        names: impl Iterator<Item = &'n str>,
        name: &str,
        actual: &str,
    ) -> Outcome {
        let base = open_base(test).expect("open");
        Snapshots::new(Some(&base), test, update, names).check(name, 1, actual)
    }

    #[test]
    fn values_are_written_only_on_request() {
        let root = directory("write");
        let test = root.join("a.spec.zrk");
        let run = |update, actual| check(&test, update, ["case"].into_iter(), "case", actual);
        assert!(refused(run(false, "one")));
        assert!(!root.join(DIRECTORY).exists());

        assert!(matches!(run(true, "one"), Outcome::Written(_, false)));
        assert_eq!(run(true, "one"), Outcome::Matches);
        assert_eq!(run(false, "one"), Outcome::Matches);
        assert_eq!(run(false, "two"), Outcome::Differs("one".into()));
        assert!(matches!(run(true, "two"), Outcome::Written(_, true)));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn names_that_leave_the_folder_are_refused() {
        let root = directory("names");
        let test = root.join("a.spec.zrk");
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
            let names = ["A", "a"].into_iter();
            assert!(
                refused(check(&test, true, names, name, "value")),
                "{name:?}"
            );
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
        let test = root.join("a.spec.zrk");
        let run = |update| check(&test, update, std::iter::empty(), "case", "value");
        let untouched = |expected: usize| {
            assert_eq!(std::fs::read_dir(&outside).expect("read").count(), expected);
        };

        // Either folder, leading outside or within.
        std::fs::create_dir(root.join("inside")).expect("create");
        for target in [&outside, &root.join("inside")] {
            symlink(target, root.join(DIRECTORY)).expect("link");
            assert!(refused(run(true)) && refused(run(false)));
            std::fs::remove_file(root.join(DIRECTORY)).expect("unlink");
            std::fs::create_dir(root.join(DIRECTORY)).expect("create");
            symlink(target, root.join(DIRECTORY).join("a.spec.zrk")).expect("link");
            assert!(refused(run(true)) && refused(run(false)));
            std::fs::remove_dir_all(root.join(DIRECTORY)).expect("remove");
        }
        untouched(0);

        // The file, leading to a value that would match.
        let folder = root.join(DIRECTORY).join("a.spec.zrk");
        std::fs::create_dir_all(&folder).expect("create");
        std::fs::write(outside.join("target"), "value").expect("write");
        symlink(outside.join("target"), folder.join("case.snap")).expect("link");
        assert!(refused(run(true)) && refused(run(false)));
        untouched(1);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(outside);
    }

    /// What a running test does between two snapshots of the runner.
    #[cfg(unix)]
    #[test]
    fn a_folder_replaced_after_the_run_began_is_not_followed() {
        use std::os::unix::fs::symlink;
        let root = directory("swap");
        let outside = directory("swap-outside");
        let tests = root.join("tests");
        std::fs::create_dir(&tests).expect("create");
        let test = tests.join("a.spec.zrk");
        let base = open_base(&test).expect("open");
        let snapshots = Snapshots::new(Some(&base), &test, true, std::iter::empty());

        std::fs::rename(&tests, root.join("moved")).expect("move");
        symlink(&outside, &tests).expect("link");
        assert!(matches!(
            snapshots.check("case", 1, "value"),
            Outcome::Written(..)
        ));
        assert_eq!(std::fs::read_dir(&outside).expect("read").count(), 0);
        assert!(root.join("moved/snapshots/a.spec.zrk/case.snap").is_file());
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(outside);
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_in_place_of_a_snapshot_is_refused_without_waiting() {
        use std::os::unix::ffi::OsStrExt;
        let root = directory("pipe");
        let test = root.join("a.spec.zrk");
        let folder = root.join(DIRECTORY).join("a.spec.zrk");
        std::fs::create_dir_all(&folder).expect("create");
        let path = folder.join("case.snap");
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).expect("a path");
        // SAFETY: `name` is a NUL-terminated string.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        for update in [false, true] {
            let outcome = check(&test, update, std::iter::empty(), "case", "value");
            assert!(refused(outcome));
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
