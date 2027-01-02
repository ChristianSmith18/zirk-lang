//! The files of an upload that are kept on disk while its request lasts.
//!
//! They are in a directory of this process, inside one of the current user
//! below the temporary directory of the system. What a process leaves behind
//! when it ends abruptly is removed by the next one that receives a file.
//!
//! A program can also choose the folder. There, a file that it keeps stays.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::filesystem::UploadFolder;

/// The directory of this process, and the lock that says it is in use.
struct Place {
    directory: PathBuf,
    _in_use: File,
}

static PLACE: Mutex<Option<Place>> = Mutex::new(None);

/// A file that is removed when this is dropped, unless the program moved or
/// kept it.
pub(crate) struct StoredFile {
    path: PathBuf,
    spelling: String,
    /// Kept open, so that it is read even after the program moved it.
    file: Mutex<File>,
    size: u64,
    /// The one that the program chose, and the name there.
    folder: Option<(UploadFolder, String)>,
    kept: AtomicBool,
}

impl StoredFile {
    /// In `folder`, or in the temporary directory of this process.
    pub(crate) fn create(folder: Option<UploadFolder>) -> io::Result<Self> {
        let name = random_name()?;
        let (path, file) = match &folder {
            Some(folder) => (folder.path().join(&name), folder.create(&name)?),
            None => {
                let path = directory()?.join(&name);
                let file = private_file(&path)?;
                (path, file)
            }
        };
        let spelling = path
            .to_str()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidFilename))?
            .to_owned();
        crate::filesystem::own_file(&spelling, &file)?;
        Ok(Self {
            path,
            spelling,
            file: Mutex::new(file),
            size: 0,
            folder: folder.map(|folder| (folder, name)),
            kept: AtomicBool::new(false),
        })
    }

    /// Leaves the file in the folder that the program chose. A temporary one
    /// still goes away.
    pub(crate) fn keep(&self) {
        self.kept.store(self.folder.is_some(), Ordering::Relaxed);
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file().write_all(bytes)?;
        self.size += bytes.len() as u64;
        Ok(())
    }

    /// The bytes from `offset`, `most` at the most; none at the end.
    pub(crate) fn read(&self, offset: u64, most: usize) -> io::Result<Vec<u8>> {
        let mut file = self.file();
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        Read::take(&mut *file, most as u64).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    pub(crate) fn path(&self) -> &str {
        &self.spelling
    }

    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    fn file(&self) -> std::sync::MutexGuard<'_, File> {
        (self.file.lock()).unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for StoredFile {
    fn drop(&mut self) {
        // Its name is random, so nobody else has put another file there.
        if !self.kept.load(Ordering::Relaxed) {
            let _ = match &self.folder {
                Some((folder, name)) => folder.remove(name),
                None => std::fs::remove_file(&self.path),
            };
        }
        crate::filesystem::disown_file(&self.spelling);
    }
}

pub(crate) fn random_name() -> io::Result<String> {
    let mut entropy = [0u8; 16];
    getrandom::getrandom(&mut entropy).map_err(|_| io::Error::other("no random numbers"))?;
    Ok(entropy.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn private_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    crate::private_storage::create_new(&options, path)
}

/// Creates a directory for the current user only. One that exists is accepted
/// if it is already so.
fn private_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        match std::fs::DirBuilder::new().mode(0o700).create(path) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        let found = std::fs::symlink_metadata(path)?;
        // SAFETY: it only asks for the user of this process.
        let user = unsafe { libc::geteuid() };
        if !found.is_dir() || found.uid() != user || found.mode() & 0o077 != 0 {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        crate::private_storage::create_dir_all(path)?;
        crate::private_storage::verify(path)
    }
}

fn user_directory() -> PathBuf {
    #[cfg(unix)]
    // SAFETY: it only asks for the user of this process.
    let name = format!("zirk-uploads-{}", unsafe { libc::geteuid() });
    // The temporary directory of Windows is already the one of the user.
    #[cfg(not(unix))]
    let name = "zirk-uploads".to_owned();
    std::env::temp_dir().join(name)
}

fn directory() -> io::Result<PathBuf> {
    let mut place = PLACE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(place) = &*place
        && place.directory.is_dir()
    {
        return Ok(place.directory.clone());
    }
    let created = place_in(&user_directory())?;
    Ok(place.insert(created).directory.clone())
}

/// Takes a new directory inside `parent`, after removing the ones of processes
/// that ended.
fn place_in(parent: &Path) -> io::Result<Place> {
    private_directory(parent)?;
    let parent = std::fs::canonicalize(parent)?;
    // While it is held, no other process is between creating its directory and
    // locking it.
    let _turn = lock_file(&parent.join("turn"))?;
    _turn.lock()?;
    for entry in std::fs::read_dir(&parent)?.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            remove_abandoned(&entry.path());
        }
    }
    let directory = parent.join(random_name()?);
    private_directory(&directory)?;
    let in_use = lock_file(&directory.join("in-use"))?;
    in_use.lock()?;
    Ok(Place {
        directory,
        _in_use: in_use,
    })
}

fn lock_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    crate::private_storage::append(&options, path)
}

fn remove_abandoned(directory: &Path) {
    let in_use = directory.join("in-use");
    if in_use.exists() {
        match lock_file(&in_use).map(|file| file.try_lock()) {
            Ok(Ok(())) => {}
            _ => return,
        }
    }
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("zirk-disk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        path
    }

    #[test]
    fn a_stored_file_is_read_by_parts_and_goes_away() {
        let mut stored = StoredFile::create(None).unwrap();
        stored.write(b"hello ").unwrap();
        stored.write(b"world").unwrap();
        assert_eq!(stored.size(), 11);
        assert_eq!(stored.read(6, 100).unwrap(), b"world");
        assert_eq!(stored.read(0, 5).unwrap(), b"hello");
        assert_eq!(stored.read(11, 5).unwrap(), b"");
        let path = PathBuf::from(stored.path());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
            let parent = path.parent().unwrap().metadata().unwrap();
            assert_eq!(parent.mode() & 0o777, 0o700);
        }
        drop(stored);
        assert!(!path.exists());
    }

    #[test]
    fn another_file_in_its_place_is_not_taken_for_it() {
        let stored = StoredFile::create(None).unwrap();
        let path = stored.path().to_owned();
        let is_own = || crate::filesystem::is_own_file("filesystem.read", &path);
        assert!(is_own());
        std::fs::rename(&path, format!("{path}.moved")).unwrap();
        assert!(!is_own());
        std::fs::write(&path, b"another").unwrap();
        assert!(!is_own());
        std::fs::remove_file(format!("{path}.moved")).unwrap();
    }

    #[test]
    fn only_a_kept_file_of_a_chosen_folder_stays() {
        let folder = folder("kept");
        std::fs::create_dir_all(&folder).unwrap();
        let opened = UploadFolder::opened(&folder);
        assert!(opened.is_current());
        let paths = [true, false].map(|keep| {
            let file = StoredFile::create(Some(opened.clone())).unwrap();
            if keep {
                file.keep();
            }
            file.path().to_owned()
        });
        assert!(Path::new(&paths[0]).exists());
        assert!(!Path::new(&paths[1]).exists());
        let temporary = StoredFile::create(None).unwrap();
        temporary.keep();
        let path = temporary.path().to_owned();
        drop(temporary);
        assert!(!Path::new(&path).exists());

        // Another folder takes its place.
        #[cfg(unix)]
        {
            let moved = folder.with_extension("moved");
            std::fs::rename(&folder, &moved).unwrap();
            std::fs::create_dir(&folder).unwrap();
            assert!(!opened.is_current());
            drop(StoredFile::create(Some(opened)).unwrap());
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
            assert_eq!(std::fs::read_dir(&moved).unwrap().count(), 1);
            std::fs::remove_dir_all(moved).unwrap();
        }
        // Windows does not let anyone move a folder that is open.
        #[cfg(windows)]
        {
            assert!(std::fs::rename(&folder, folder.with_extension("moved")).is_err());
            assert!(opened.is_current());
            drop(opened);
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn only_what_an_ended_process_left_is_removed() {
        let parent = folder("left");
        let running = place_in(&parent).unwrap();
        let ended = place_in(&parent).unwrap();
        std::fs::write(running.directory.join("a"), b"a").unwrap();
        std::fs::write(ended.directory.join("b"), b"b").unwrap();
        let left = ended.directory.clone();
        drop(ended);
        let next = place_in(&parent).unwrap();
        assert!(running.directory.join("a").exists());
        assert!(!left.exists());
        assert!(next.directory.exists());
        std::fs::remove_dir_all(&parent).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_others_can_use_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let parent = folder("open");
        std::fs::create_dir(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(place_in(&parent).is_err());
        std::fs::remove_dir_all(&parent).unwrap();
    }
}
