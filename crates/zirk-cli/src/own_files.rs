//! Files that only this user can read and write, and names made with them.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::private_storage;

/// A record larger than this is not one that was written here.
const MAX_RECORD_BYTES: u64 = 16 * 1024 * 1024;

/// Tells a replaced file from the one seen before without reading it. Used
/// only for the toolchain, which takes too long to read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileIdentity {
    path: PathBuf,
    length: u64,
    modified: Option<u128>,
    /// Device, file number and time of the last change of any kind, which a
    /// program cannot set back.
    system: Vec<i64>,
}

impl FileIdentity {
    pub(crate) fn of(path: &Path) -> Option<Self> {
        let path = path.canonicalize().ok()?;
        let metadata = std::fs::metadata(&path).ok()?;
        #[cfg(unix)]
        let system = {
            use std::os::unix::fs::MetadataExt;
            vec![
                metadata.dev() as i64,
                metadata.ino() as i64,
                metadata.ctime(),
                metadata.ctime_nsec(),
            ]
        };
        #[cfg(not(unix))]
        let system = Vec::new();
        Some(Self {
            length: metadata.len(),
            modified: metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map(|since| since.as_nanos()),
            path,
            system,
        })
    }
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Where the records of this user are kept.
pub(crate) fn records_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Zirk");
    #[cfg(not(windows))]
    let root = PathBuf::from(std::env::var_os("HOME")?).join(".local/share/zirk");
    root.is_absolute().then(|| root.join("built"))
}

/// Something that only this user can name, for what this compiler keeps about
/// `of`. What a project folder brings from another place never has it. `None`
/// when there is nowhere private to keep the key.
pub(crate) fn private_name(of: &str) -> Option<String> {
    let path = records_directory()?
        .parent()?
        .join("expansions")
        .join("key");
    let key = match read_private(&path) {
        Some(key) if key.len() == 32 => key,
        _ => {
            let mut key = [0; 32];
            getrandom::getrandom(&mut key).ok()?;
            write_private(&path, &key)?;
            // Another process can have written its own at the same time.
            read_private(&path)?
        }
    };
    let compiler = FileIdentity::of(&std::env::current_exe().ok()?)?;
    let named = digest(format!("{compiler:?}\0{of}").as_bytes());
    Some(digest(&[&key[..], named.as_bytes()].concat()))
}

/// Reads a file only if it and its directory are private to the user.
pub(crate) fn read_private(path: &Path) -> Option<Vec<u8>> {
    if !is_private(path.parent()?, true) || !is_private(path, false) {
        return None;
    }
    if std::fs::symlink_metadata(path).ok()?.len() > MAX_RECORD_BYTES {
        return None;
    }
    private_storage::read(path).ok()
}

/// Replaces a private file in one step, so a reader never sees half of it.
pub(crate) fn write_private(path: &Path, contents: &[u8]) -> Option<()> {
    use std::io::Write;

    let directory = path.parent()?;
    if !directory.exists() {
        private_storage::create_dir_all(directory).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let private = std::fs::Permissions::from_mode(0o700);
            std::fs::set_permissions(directory, private).ok()?;
        }
    }
    if !is_private(directory, true) {
        return None;
    }
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&temporary);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = private_storage::create_new(&options, &temporary).ok()?;
    let written = file
        .write_all(contents)
        .and_then(|()| std::fs::rename(&temporary, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written.ok()
}

fn is_private(path: &Path, directory: bool) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let expected = if directory {
        metadata.file_type().is_dir()
    } else {
        metadata.file_type().is_file()
    };
    #[cfg(unix)]
    let private = {
        use std::os::unix::fs::MetadataExt;
        metadata.mode() & 0o077 == 0 && metadata.uid() == unsafe { libc::geteuid() }
    };
    #[cfg(not(unix))]
    let private = private_storage::verify(path).is_ok();
    expected && private
}
