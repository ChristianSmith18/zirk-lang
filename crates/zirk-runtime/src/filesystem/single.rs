//! Single-file copy, move and removal, and physical identity.
//!
//! A copy is staged in an exclusively created sibling of the destination and
//! published with one rename, so a failed or cancelled copy leaves the
//! destination as it was, and no write ever goes through an existing name.

use std::io::{self, Read, Write};
use std::path::Path as HostPath;

use cap_fs_ext::{DirExt as _, MetadataExt as _};
use cap_std::fs::{Dir, OpenOptions};
use zirk_runtime_core::permission_grant::FilesystemScopeExtent;

use super::{
    FsError, MAX_DIRECTORY_BYTES, ResolvedPath, authorize_operation, map_io, path_scope,
    rename_without_replacement, resolve_entry_for,
};

const COPY_CHUNK: usize = 64 * 1024;

/// Reports whether the caller asked for the running operation to stop.
pub(super) type Cancelled<'a> = &'a dyn Fn() -> bool;

/// Run before every step of a copy: fails on cancellation or lost authority.
type Checkpoint<'a> = &'a dyn Fn() -> Result<(), FsError>;

fn stop_if(cancelled: Cancelled<'_>) -> Result<(), FsError> {
    if cancelled() {
        Err(FsError::Cancelled)
    } else {
        Ok(())
    }
}

fn exact(capability: &str, scope: &str, operation: &str) -> Result<(), FsError> {
    authorize_operation(capability, scope, operation, FilesystemScopeExtent::Exact)
}

fn entry_metadata(path: &ResolvedPath) -> Result<Option<cap_std::fs::Metadata>, FsError> {
    match path.parent.symlink_metadata(&path.name) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(map_io(error)),
    }
}

/// Opens the source entry itself: never its link target, and never blocking
/// on a FIFO.
fn open_source(source: &ResolvedPath) -> Result<cap_std::fs::File, FsError> {
    let entry = entry_metadata(source)?.ok_or(FsError::NotFound)?;
    if !entry.is_file() {
        return Err(FsError::WrongType);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = source
        .parent
        .open_with(&source.name, &options)
        .map_err(map_io)?;
    let opened = file.metadata().map_err(map_io)?;
    if !opened.is_file() || opened.dev() != entry.dev() || opened.ino() != entry.ino() {
        return Err(FsError::InvalidPath);
    }
    Ok(file)
}

/// Whether `path`, following links, is the object described by `object`.
fn names_object(path: &HostPath, object: &cap_std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        std::fs::metadata(path)
            .is_ok_and(|other| other.dev() == object.dev() && other.ino() == object.ino())
    }
    #[cfg(not(unix))]
    {
        std::fs::File::open(path)
            .ok()
            .and_then(|file| cap_std::fs::File::from_std(file).metadata().ok())
            .is_some_and(|other| other.dev() == object.dev() && other.ino() == object.ino())
    }
}

/// An exclusively created sibling that is removed unless it is published.
struct Staged<'a> {
    parent: &'a Dir,
    name: String,
    file: cap_std::fs::File,
    published: bool,
}

impl<'a> Staged<'a> {
    fn create(parent: &'a Dir) -> Result<Self, FsError> {
        for _ in 0..32 {
            let mut entropy = [0u8; 16];
            getrandom::getrandom(&mut entropy).map_err(|_| FsError::Io)?;
            let suffix = entropy
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let name = format!(".zirk-tmp-{suffix}");
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW).mode(0o600);
            }
            match parent.open_with(&name, &options) {
                Ok(file) => {
                    return Ok(Self {
                        parent,
                        name,
                        file,
                        published: false,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(map_io(error)),
            }
        }
        Err(FsError::Limit)
    }

    fn set_permissions_of(&self, source: &cap_std::fs::Metadata) -> Result<(), FsError> {
        #[cfg(unix)]
        super::copy_mode(source, &self.file)?;
        #[cfg(not(unix))]
        self.file
            .set_permissions(source.permissions())
            .map_err(map_io)?;
        Ok(())
    }

    fn publish(&mut self, name: &std::ffi::OsStr, replace: bool) -> Result<(), FsError> {
        let temporary = std::ffi::OsStr::new(&self.name);
        if replace {
            self.parent
                .rename(temporary, self.parent, name)
                .map_err(map_io)?;
            self.published = true;
            return Ok(());
        }
        match rename_without_replacement(self.parent, temporary, self.parent, name) {
            Ok(()) => self.published = true,
            // Without a no-replace rename, a hard link is the atomic way to
            // claim an absent name; dropping `self` removes the staged name.
            // Windows always has the no-replace rename, so its errors stand.
            Err(FsError::Unsupported | FsError::InvalidPath | FsError::Io) if !cfg!(windows) => {
                self.parent
                    .hard_link(temporary, self.parent, name)
                    .map_err(map_io)?;
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if !self.published {
            // A read-only source leaves a read-only staged file, which
            // Windows refuses to remove.
            #[cfg(windows)]
            if let Ok(metadata) = self.file.metadata() {
                let mut permissions = metadata.permissions();
                permissions.set_readonly(false);
                let _ = self.file.set_permissions(permissions);
            }
            let _ = self.parent.remove_file(&self.name);
        }
    }
}

/// Publishes an entry, and overwrites the destination only after its
/// replacement was approved.
fn publish_or_replace(
    destination: &ResolvedPath,
    replace: bool,
    approved: bool,
    approve_replace: Checkpoint<'_>,
    mut publish: impl FnMut(bool) -> Result<(), FsError>,
) -> Result<(), FsError> {
    if approved {
        return publish(true);
    }
    match publish(false) {
        // The destination appeared after it was looked up.
        Err(FsError::AlreadyExists) if replace => {
            if entry_metadata(destination)?.is_some_and(|existing| existing.is_dir()) {
                return Err(FsError::WrongType);
            }
            approve_replace()?;
            publish(true)
        }
        other => other,
    }
}

/// Copies one regular file and returns the byte count and the metadata of the
/// copied source object. `approve_replace` runs before an existing destination
/// is replaced, also when it appears while the copy is running.
fn copy_entry(
    source: &ResolvedPath,
    destination: &ResolvedPath,
    replace: bool,
    checkpoint: Checkpoint<'_>,
    approve_replace: Checkpoint<'_>,
) -> Result<(u64, cap_std::fs::Metadata), FsError> {
    checkpoint()?;
    let mut input = open_source(source)?;
    let metadata = input.metadata().map_err(map_io)?;
    if destination.canonical == source.canonical || names_object(&destination.canonical, &metadata)
    {
        return Err(FsError::InvalidPath);
    }
    let existing = entry_metadata(destination)?;
    if let Some(existing) = &existing {
        if !replace {
            return Err(FsError::AlreadyExists);
        }
        if existing.is_dir() {
            return Err(FsError::WrongType);
        }
        approve_replace()?;
    }
    checkpoint()?;
    let mut staged = Staged::create(&destination.parent)?;
    let mut buffer = vec![0; COPY_CHUNK];
    let mut copied = 0u64;
    loop {
        checkpoint()?;
        let count = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(map_io(error)),
        };
        copied = copied
            .checked_add(count as u64)
            .filter(|total| *total <= MAX_DIRECTORY_BYTES)
            .ok_or(FsError::Limit)?;
        checkpoint()?;
        staged.file.write_all(&buffer[..count]).map_err(map_io)?;
    }
    staged.set_permissions_of(&metadata)?;
    staged.file.sync_all().map_err(map_io)?;
    checkpoint()?;
    publish_or_replace(
        destination,
        replace,
        existing.is_some(),
        approve_replace,
        |replace| staged.publish(&destination.name, replace),
    )?;
    Ok((copied, metadata))
}

pub(super) fn copy_file(
    source: &str,
    destination: &str,
    replace: bool,
    cancelled: Cancelled<'_>,
) -> Result<u64, FsError> {
    let exactly = FilesystemScopeExtent::Exact;
    let source = resolve_entry_for(source, "filesystem.read", "file.copy.source", exactly)?;
    let source_scope = path_scope(&source.canonical)?;
    // Before the destination, whose own failure would tell that the source exists.
    exact("filesystem.read", &source_scope, "file.copy.source")?;
    let destination = resolve_entry_for(
        destination,
        "filesystem.write",
        "file.copy.destination",
        exactly,
    )?;
    let destination_scope = path_scope(&destination.canonical)?;
    let checkpoint = || {
        stop_if(cancelled)?;
        exact("filesystem.read", &source_scope, "file.copy.source")?;
        exact(
            "filesystem.write",
            &destination_scope,
            "file.copy.destination",
        )
    };
    let approve_replace = || exact("filesystem.write", &destination_scope, "file.copy.replace");
    copy_entry(
        &source,
        &destination,
        replace,
        &checkpoint,
        &approve_replace,
    )
    .map(|(copied, _)| copied)
}

/// Removes the source of a completed copy, unless the name now holds another
/// object.
fn remove_copied_source(
    source: &ResolvedPath,
    copied: &cap_std::fs::Metadata,
) -> Result<(), FsError> {
    let current = entry_metadata(source)?.ok_or(FsError::NotFound)?;
    if current.dev() != copied.dev() || current.ino() != copied.ino() {
        return Err(FsError::InvalidPath);
    }
    source.parent.remove_file(&source.name).map_err(map_io)
}

/// A move between devices: publish a full copy, then remove the source.
fn move_by_copying(
    source: &ResolvedPath,
    destination: &ResolvedPath,
    replace: bool,
    checkpoint: Checkpoint<'_>,
    approve_replace: Checkpoint<'_>,
) -> Result<(), FsError> {
    if entry_metadata(source)?.is_some_and(|metadata| !metadata.is_file()) {
        return Err(FsError::CrossDevice);
    }
    let (_, copied) = copy_entry(source, destination, replace, checkpoint, approve_replace)?;
    checkpoint()?;
    remove_copied_source(source, &copied)
}

fn rename_entry(
    source: &ResolvedPath,
    destination: &ResolvedPath,
    replace: bool,
) -> Result<(), FsError> {
    if replace {
        return source
            .parent
            .rename(&source.name, &destination.parent, &destination.name)
            .map_err(map_io);
    }
    match rename_without_replacement(
        &source.parent,
        &source.name,
        &destination.parent,
        &destination.name,
    ) {
        Err(FsError::Unsupported | FsError::InvalidPath | FsError::Io) if !cfg!(windows) => {
            source
                .parent
                .hard_link(&source.name, &destination.parent, &destination.name)
                .map_err(map_io)?;
            source.parent.remove_file(&source.name).map_err(map_io)
        }
        other => other,
    }
}

pub(super) fn move_file(
    source: &str,
    destination: &str,
    replace: bool,
    cancelled: Cancelled<'_>,
) -> Result<(), FsError> {
    let exactly = FilesystemScopeExtent::Exact;
    let source = resolve_entry_for(source, "filesystem.write", "file.move.source", exactly)?;
    let source_scope = path_scope(&source.canonical)?;
    // Before the destination, whose own failure would tell that the source exists.
    exact("filesystem.write", &source_scope, "file.move.source")?;
    let destination = resolve_entry_for(
        destination,
        "filesystem.write",
        "file.move.destination",
        exactly,
    )?;
    let destination_scope = path_scope(&destination.canonical)?;
    let authorize = || {
        stop_if(cancelled)?;
        exact("filesystem.write", &source_scope, "file.move.source")?;
        exact(
            "filesystem.write",
            &destination_scope,
            "file.move.destination",
        )
    };
    authorize()?;
    let metadata = entry_metadata(&source)?.ok_or(FsError::NotFound)?;
    if metadata.is_dir() {
        return Err(FsError::WrongType);
    }
    if source.canonical == destination.canonical {
        return Ok(());
    }
    let approve_replace = || exact("filesystem.write", &destination_scope, "file.move.replace");
    let existing = entry_metadata(&destination)?;
    if let Some(existing) = &existing {
        // Two names of one file: a rename would succeed and move nothing.
        if existing.dev() == metadata.dev()
            && existing.ino() == metadata.ino()
            && metadata.nlink() > 1
        {
            return Err(FsError::InvalidPath);
        }
        if !replace {
            return Err(FsError::AlreadyExists);
        }
        if existing.is_dir() {
            return Err(FsError::WrongType);
        }
        approve_replace()?;
    }
    authorize()?;
    let renamed = publish_or_replace(
        &destination,
        replace,
        existing.is_some(),
        &approve_replace,
        |replace| rename_entry(&source, &destination, replace),
    );
    match renamed {
        Err(FsError::CrossDevice) => {
            // Only this path reads the content, so only it needs read authority.
            let checkpoint = || {
                authorize()?;
                exact("filesystem.read", &source_scope, "file.move.source")
            };
            move_by_copying(
                &source,
                &destination,
                replace,
                &checkpoint,
                &approve_replace,
            )
        }
        other => other,
    }
}

/// Removes one non-directory entry; a link is removed, not its target.
pub(super) fn remove_file(path: &str, cancelled: Cancelled<'_>) -> Result<(), FsError> {
    let resolved = resolve_entry_for(
        path,
        "filesystem.write",
        "file.remove",
        FilesystemScopeExtent::Exact,
    )?;
    let scope = path_scope(&resolved.canonical)?;
    stop_if(cancelled)?;
    exact("filesystem.write", &scope, "file.remove")?;
    let metadata = entry_metadata(&resolved)?.ok_or(FsError::NotFound)?;
    if metadata.is_dir() {
        return Err(FsError::WrongType);
    }
    exact("filesystem.write", &scope, "file.remove")?;
    resolved
        .parent
        .remove_file_or_symlink(&resolved.name)
        .map_err(map_io)
}

#[cfg(unix)]
mod identity {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt as _;

    use super::super::{
        FsError, authorize, map_io, open_verified_parent, path_scope, requested_path,
        unresolved_scope,
    };
    use super::{Dir, HostPath, io};

    #[cfg(any(target_os = "linux", target_os = "android"))]
    const IDENTITY_FLAGS: libc::c_int = libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    #[cfg(target_os = "macos")]
    const IDENTITY_FLAGS: libc::c_int =
        libc::O_EVTONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
    const IDENTITY_FLAGS: libc::c_int =
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;

    /// The identity of one object, pinned open where the host allows it so
    /// its number cannot be reused before the comparison.
    pub(super) struct Object {
        pub(super) id: (u64, u64),
        _handle: Option<OwnedFd>,
    }

    #[allow(clippy::unnecessary_cast)] // `dev_t` and `ino_t` differ by target.
    fn pinned(parent: &Dir, name: &std::ffi::OsStr) -> Result<Object, FsError> {
        let name = CString::new(name.as_bytes()).map_err(|_| FsError::InvalidPath)?;
        // SAFETY: an all-zero `stat` is a valid output buffer.
        let mut status: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: the parent descriptor and the name outlive the call.
        let raw = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), IDENTITY_FLAGS) };
        // SAFETY: a non-negative result is a descriptor this function owns.
        let handle = (raw >= 0).then(|| unsafe { OwnedFd::from_raw_fd(raw) });
        let result = match &handle {
            // SAFETY: the descriptor is live and `status` is writable.
            Some(handle) => unsafe { libc::fstat(handle.as_raw_fd(), &mut status) },
            // An object that cannot be opened (a socket, or one without
            // permission bits) is still identified by its entry.
            // SAFETY: as above, with a writable output buffer.
            None => unsafe {
                libc::fstatat(
                    parent.as_raw_fd(),
                    name.as_ptr(),
                    &mut status,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            },
        };
        if result != 0 {
            return Err(map_io(io::Error::last_os_error()));
        }
        if status.st_mode & libc::S_IFMT == libc::S_IFLNK {
            return Err(FsError::InvalidPath);
        }
        Ok(Object {
            id: (status.st_dev as u64, status.st_ino as u64),
            _handle: handle,
        })
    }

    /// Follows links, authorizes metadata for the canonical result (or for
    /// the place where the lookup stopped), then pins the object.
    pub(super) fn open(path: &str) -> Result<Object, FsError> {
        let requested = requested_path(path)?;
        let canonical = match std::fs::canonicalize(HostPath::new(&requested)) {
            Ok(canonical) => canonical,
            Err(error) => {
                authorize("filesystem.metadata", &unresolved_scope(path)?)?;
                return Err(map_io(error));
            }
        };
        authorize("filesystem.metadata", &path_scope(&canonical)?)?;
        let (Some(parent), Some(name)) = (canonical.parent(), canonical.file_name()) else {
            let root = std::fs::metadata(&canonical).map_err(map_io)?;
            return Ok(Object {
                id: (root.dev(), root.ino()),
                _handle: None,
            });
        };
        let expected = std::fs::metadata(parent).map_err(map_io)?;
        pinned(&open_verified_parent(parent, &expected)?, name)
    }
}

#[cfg(windows)]
mod identity {
    use super::super::{
        FsError, authorize, map_io, open_directory_chain, open_verified_parent, path_scope,
        requested_path, unresolved_scope, win32,
    };
    use super::io;

    /// The identity of one object, held open so its file index cannot be
    /// reused before the comparison.
    pub(super) struct Object {
        pub(super) id: win32::Identity,
        _handle: Option<std::fs::File>,
    }

    /// Follows links, authorizes metadata for the canonical result (or for
    /// the place where the lookup stopped), then opens the object.
    pub(super) fn open(path: &str) -> Result<Object, FsError> {
        let requested = requested_path(path)?;
        let canonical = match std::fs::canonicalize(&requested) {
            Ok(canonical) => canonical,
            Err(error) => {
                authorize("filesystem.metadata", &unresolved_scope(path)?)?;
                return Err(map_io(error));
            }
        };
        authorize("filesystem.metadata", &path_scope(&canonical)?)?;
        let (Some(parent), Some(name)) = (canonical.parent(), canonical.file_name()) else {
            return Ok(Object {
                id: win32::identity(&open_directory_chain(&canonical)?)?,
                _handle: None,
            });
        };
        let expected = std::fs::metadata(parent).map_err(map_io)?;
        let entry = win32::open_entry(&open_verified_parent(parent, &expected)?, name, 0)?;
        // The canonical path had no link left, so one now is a replacement.
        if win32::is_link(&entry)? {
            return Err(FsError::InvalidPath);
        }
        Ok(Object {
            id: win32::identity(&entry)?,
            _handle: Some(entry),
        })
    }
}

/// Whether two paths resolve to the same object. Both are authorized before
/// anything about either is reported, and a denial wins over other errors.
pub(super) fn same_file(left: &str, right: &str) -> Result<bool, FsError> {
    #[cfg(any(unix, windows))]
    {
        match (identity::open(left), identity::open(right)) {
            (Ok(left), Ok(right)) => Ok(left.id == right.id),
            (Err(FsError::PermissionDenied), _) | (_, Err(FsError::PermissionDenied)) => {
                Err(FsError::PermissionDenied)
            }
            (Err(error), _) | (_, Err(error)) => Err(error),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (left, right);
        Err(FsError::Unsupported)
    }
}

#[cfg(all(test, unix))]
#[path = "single_tests.rs"]
mod tests;
