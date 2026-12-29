//! Files on disk for the bundled standard library, for tools that hand a
//! source location to an editor or a debugger to open.
//!
//! The compiler never reads them back: imports are answered from the sources
//! inside the toolchain, so editing a copy changes nothing.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use sha2::{Digest, Sha256};
use zirk_sema::bundled;

/// The file to open for a source name: the name itself, unless it is a bundled
/// file, whose read-only copy is written first. Without a cache directory the
/// name is returned as it is, and names no file.
pub fn path_to_open(name: &str) -> PathBuf {
    bundled::relative(name)
        .and_then(|relative| Some(copies()?.join("stdlib/std").join(relative)))
        .unwrap_or_else(|| PathBuf::from(name))
}

/// Whether `path` is one of the copies [`path_to_open`] hands out, which a tool
/// shows without analyzing it as a program of the user's.
pub fn is_copy(path: &Path) -> bool {
    directory().is_some_and(|directory| path.starts_with(directory))
}

/// One directory per library content, so two toolchains keep their own.
fn directory() -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let cache = absolute("XDG_CACHE_HOME").or_else(|| {
        if cfg!(windows) {
            absolute("LOCALAPPDATA")
        } else if cfg!(target_os = "macos") {
            Some(absolute("HOME")?.join("Library/Caches"))
        } else {
            Some(absolute("HOME")?.join(".cache"))
        }
    })?;
    let mut hasher = Sha256::new();
    for (path, text) in bundled::SOURCES {
        hasher.update([path.as_bytes(), b"\0", text.as_bytes(), b"\0"].concat());
    }
    let digest = hasher.finalize();
    let key: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Some(cache.join("zirk/library").join(key))
}

/// Writes every copy once per process.
fn copies() -> Option<&'static Path> {
    static COPIES: OnceLock<Option<PathBuf>> = OnceLock::new();
    COPIES
        .get_or_init(|| {
            let directory = directory()?;
            for (relative, text) in bundled::SOURCES {
                write_copy(&directory.join("stdlib/std").join(relative), text).ok()?;
            }
            Some(directory)
        })
        .as_deref()
}

fn write_copy(path: &Path, text: &str) -> std::io::Result<()> {
    if std::fs::read(path).is_ok_and(|current| current == text.as_bytes()) {
        return Ok(());
    }
    let parent = path.parent().expect("a bundled file is in a package");
    std::fs::create_dir_all(parent)?;
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&temporary, text)?;
    let mut permissions = std::fs::metadata(&temporary)?.permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&temporary, permissions)?;
    std::fs::rename(&temporary, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}
