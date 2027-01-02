//! Decides whether `zirk run` can start the program it built before.
//!
//! A program is only reused when everything that went into it is the same:
//! the compiler, its options, the environment it reads, the project files, the
//! resolved packages, and the program itself. Each file is compared by its
//! content. Anything that cannot be compared means building again.
//!
//! Records live in a directory private to the user, so nobody else can say
//! that a program was built from these sources. Permissions are not part of a
//! record: they are asked for and checked at every start.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zirk_diagnostics::SourceMap;

use crate::{private_storage, project};

const SCHEMA: u32 = 1;
/// A record larger than this is not one that was written here.
const MAX_RECORD_BYTES: u64 = 16 * 1024 * 1024;

/// What a program is built from, apart from the content of its files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Conditions {
    schema: u32,
    directory: PathBuf,
    /// The path given to the compiler, and the manifest it leads to.
    path: PathBuf,
    manifest: Option<PathBuf>,
    options: Vec<String>,
    compiler: Vec<FileIdentity>,
    environment: BTreeMap<String, String>,
}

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

/// A file the build read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Input {
    path: PathBuf,
    /// Where the path leads, so that a link pointing elsewhere is a change.
    canonical: PathBuf,
    /// `None` when the file must not exist.
    digest: Option<String>,
}

impl Input {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The SHA-256 of the file, if there is one.
    pub(crate) fn digest(&self) -> Option<&str> {
        self.digest.as_deref()
    }

    /// A file whose content was read already.
    pub(crate) fn of(path: &Path, content: &[u8]) -> Option<Self> {
        Some(Self {
            path: path.to_path_buf(),
            canonical: path.canonicalize().ok()?,
            digest: Some(digest(content)),
        })
    }

    pub(crate) fn read(path: &Path) -> Option<Self> {
        Self::read_with_content(path).map(|(input, _)| input)
    }

    /// The content is empty when there is no file.
    pub(crate) fn read_with_content(path: &Path) -> Option<(Self, Vec<u8>)> {
        match std::fs::read(path) {
            Ok(bytes) => Some((
                Self {
                    path: path.to_path_buf(),
                    canonical: path.canonicalize().ok()?,
                    digest: Some(digest(&bytes)),
                },
                bytes,
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some((
                Self {
                    path: path.to_path_buf(),
                    canonical: path.to_path_buf(),
                    digest: None,
                },
                Vec::new(),
            )),
            Err(_) => None,
        }
    }

    /// Whether this is `other` with another content.
    pub(crate) fn is_in_the_place_of(&self, other: &Self) -> bool {
        self.path == other.path
            && self.canonical == other.canonical
            && self.digest.is_some()
            && other.digest.is_some()
    }

    pub(crate) fn is_current(&self) -> bool {
        Self::read(&self.path).as_ref() == Some(self)
    }
}

/// The files the user wrote among those just loaded, by the text that was
/// loaded and not by what the disk holds now.
pub(crate) fn loaded_inputs(sources: &SourceMap) -> Vec<Input> {
    sources
        .files()
        .filter(|(_, source)| zirk_sema::bundled::relative(source.name()).is_none())
        .map(|(_, source)| {
            let path = PathBuf::from(source.name());
            Input {
                canonical: path.canonicalize().unwrap_or_else(|_| path.clone()),
                digest: Some(digest(source.text().as_bytes())),
                path,
            }
        })
        .collect()
}

/// The packages a project resolves to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Packages {
    entries: BTreeMap<String, PathBuf>,
    artifacts: BTreeMap<String, PathBuf>,
    contents: BTreeMap<String, (String, String)>,
}

impl Packages {
    /// Resolves them the way the loader does, with the same checks.
    fn resolve(manifest_path: &Path) -> Option<Self> {
        let root = manifest_path.parent()?;
        let manifest = project::read_manifest(manifest_path).ok()?;
        let lock_path = root.join("zirk.lock");
        let lock = if lock_path.exists() {
            Some(project::read_lockfile(&lock_path).ok()?)
        } else {
            None
        };
        project::validate_lockfile_with_dev(root, &manifest, lock.as_ref(), false).ok()?;
        let lock = lock.unwrap_or(project::Lockfile {
            packages: BTreeMap::new(),
        });
        let resolved = project::resolve_packages_with_dev(root, &manifest, &lock, false).ok()?;
        let entries = resolved
            .entries
            .into_iter()
            .map(|(name, entry)| Some((name, entry.canonicalize().ok()?)))
            .collect::<Option<_>>()?;
        let contents = resolved
            .contents
            .into_iter()
            .map(|(name, content)| (name, (content.version, content.content)))
            .collect();
        Some(Self {
            entries,
            artifacts: resolved.artifacts,
            contents,
        })
    }

    /// The files that a build reads besides the sources: those of each package,
    /// and the C of the project of `manifest`.
    fn files(&self, manifest: &Path) -> Option<Vec<Input>> {
        let mut inputs = Vec::new();
        read_c(manifest.parent()?, &mut inputs)?;
        for entry in self.entries.values() {
            let root = entry
                .ancestors()
                .skip(1)
                .find(|directory| directory.join(".zkinit").is_file())?;
            inputs.push(Input::read(&root.join(".zkinit"))?);
            read_c(root, &mut inputs)?;
            for sidecar in crate::driver::COMPILED_PACKAGE_METADATA {
                inputs.push(Input::read(&root.join("build").join(sidecar))?);
            }
        }
        for root in self.artifacts.values() {
            read_tree(&root.join(".zirk"), &mut inputs)?;
        }
        Some(inputs)
    }
}

/// What a build reads besides sources: the manifest, the packages it leads to
/// and their files.
#[derive(PartialEq, Eq)]
pub(crate) struct Surroundings {
    manifest_files: Vec<Input>,
    packages: Option<Packages>,
    package_files: Vec<Input>,
}

impl Surroundings {
    /// `None` when they cannot be known.
    pub(crate) fn of(path: &Path) -> Option<Self> {
        let Some(manifest) = project::discover(path) else {
            return Some(Self {
                manifest_files: Vec::new(),
                packages: None,
                package_files: Vec::new(),
            });
        };
        let manifest_files = vec![
            Input::read(&manifest)?,
            Input::read(&manifest.with_file_name("zirk.lock"))?,
        ];
        let packages = Packages::resolve(&manifest)?;
        Some(Self {
            manifest_files,
            package_files: packages.files(&manifest)?,
            packages: Some(packages),
        })
    }
}

/// Every file of the C libraries in `root`, also one that was not there before.
fn read_c(root: &Path, inputs: &mut Vec<Input>) -> Option<()> {
    let manifest = project::read_manifest(&root.join(".zkinit")).ok()?;
    for (name, content) in crate::c_sources::read(root, &manifest).ok()? {
        inputs.push(Input::of(&root.join(name), &content)?);
    }
    Some(())
}

fn read_tree(directory: &Path, inputs: &mut Vec<Input>) -> Option<()> {
    let mut entries = std::fs::read_dir(directory)
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let kind = entry.file_type().ok()?;
        if kind.is_dir() {
            read_tree(&entry.path(), inputs)?;
        } else if kind.is_file() {
            inputs.push(Input::read(&entry.path())?);
        } else {
            return None;
        }
    }
    Some(())
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    conditions: Conditions,
    inputs: Vec<Input>,
    packages: Option<Packages>,
    package_files: Vec<Input>,
    executable: PathBuf,
    executable_digest: String,
    /// What the compiler wrote about the program, such as its warnings.
    diagnostics: String,
}

/// A program that can be started without building it.
pub struct Reused {
    pub executable: PathBuf,
    pub diagnostics: String,
}

/// One `zirk run`, described before anything is built.
pub struct Launch {
    conditions: Conditions,
    manifest_files: Vec<Input>,
    record: PathBuf,
    started: SystemTime,
}

impl Launch {
    /// `None` when this launch cannot be compared with another one.
    pub fn new(path: &Path, options: &[&str]) -> Option<Self> {
        Self::within(&records_directory()?, path, options)
    }

    fn within(records: &Path, path: &Path, options: &[&str]) -> Option<Self> {
        let started = SystemTime::now();
        let manifest = project::discover(path);
        let conditions = Conditions {
            schema: SCHEMA,
            directory: std::env::current_dir().ok()?,
            path: path.to_path_buf(),
            manifest: manifest.clone(),
            options: options.iter().map(|&option| option.to_owned()).collect(),
            compiler: toolchain()?,
            environment: environment()?,
        };
        let manifest_files = match &manifest {
            Some(manifest) => vec![
                Input::read(manifest)?,
                Input::read(&manifest.with_file_name("zirk.lock"))?,
            ],
            None => Vec::new(),
        };
        // One record for each place and way of running, so they do not pile up
        // as the program changes.
        let place = serde_json::to_vec(&(
            &conditions.directory,
            &conditions.path,
            &conditions.manifest,
            &conditions.options,
        ))
        .ok()?;
        Some(Self {
            conditions,
            manifest_files,
            record: records.join(format!("{}.json", digest(&place))),
            started,
        })
    }

    /// The program of the last build, if building again would give the same.
    pub fn reuse(&self) -> Option<Reused> {
        let record = self.read()?;
        if record.conditions != self.conditions
            || !self
                .manifest_files
                .iter()
                .all(|file| record.inputs.contains(file))
            || !record.inputs.iter().all(Input::is_current)
        {
            return None;
        }
        let packages = match &self.conditions.manifest {
            Some(manifest) => Some(Packages::resolve(manifest)?),
            None => None,
        };
        let package_files = match (&packages, &self.conditions.manifest) {
            (Some(packages), Some(manifest)) => packages.files(manifest)?,
            _ => Vec::new(),
        };
        if packages != record.packages || package_files != record.package_files {
            return None;
        }
        if own_program_digest(&record.executable)? != record.executable_digest {
            return None;
        }
        Some(Reused {
            executable: record.executable,
            diagnostics: record.diagnostics,
        })
    }

    /// Remembers what was just built. A program that cannot be described is
    /// not remembered, and is built again the next time.
    pub fn remember(&self, inputs: &[Input], executable: &Path, diagnostics: String) {
        // Whatever goes wrong here only costs the next start its time.
        let _ = self.try_remember(inputs, executable, diagnostics);
    }

    fn try_remember(&self, inputs: &[Input], executable: &Path, diagnostics: String) -> Option<()> {
        let _ = std::fs::remove_file(&self.record);
        let mut inputs = inputs.to_vec();
        inputs.extend(self.manifest_files.iter().cloned());
        let (packages, package_files) = match &self.conditions.manifest {
            Some(manifest) => {
                let packages = Packages::resolve(manifest)?;
                let files = packages.files(manifest)?;
                (Some(packages), files)
            }
            None => (None, Vec::new()),
        };
        // A file that changed while the program was built may have been read
        // before or after the change.
        for input in inputs.iter().chain(&package_files) {
            if !input.is_current() || changed_since(&input.path, self.started) {
                return None;
            }
        }
        let record = Record {
            conditions: self.conditions.clone(),
            inputs,
            packages,
            package_files,
            executable_digest: own_program_digest(executable)?,
            executable: executable.to_path_buf(),
            diagnostics,
        };
        write_private(&self.record, &serde_json::to_vec(&record).ok()?)
    }

    fn read(&self) -> Option<Record> {
        serde_json::from_slice(&read_private(&self.record)?).ok()
    }
}

/// Whether a file that exists was written after `start`. The clock of a file
/// can be coarser than the one of the system, so a doubt counts as a change.
fn changed_since(path: &Path, start: SystemTime) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    metadata
        .modified()
        .map_or(true, |modified| modified >= start)
}

/// The compiler, the runtime it links, and the linker it calls.
fn toolchain() -> Option<Vec<FileIdentity>> {
    let compiler = std::env::current_exe().ok()?;
    let runtime = crate::driver::locate_runtime().ok()?;
    let linker = crate::driver::link_driver();
    let linker = if linker.components().count() > 1 {
        linker
    } else {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|directory| directory.join(&linker))
            .find(|candidate| candidate.is_file())?
    };
    [compiler, runtime, linker]
        .iter()
        .map(|path| FileIdentity::of(path))
        .collect()
}

/// The variables that change what the compiler or the linker produce.
fn environment() -> Option<BTreeMap<String, String>> {
    const READ_BY_THE_LINKER: [&str; 8] = [
        "LLVM_SYS_201_PREFIX",
        "SDKROOT",
        "MACOSX_DEPLOYMENT_TARGET",
        "DEVELOPER_DIR",
        "LIBRARY_PATH",
        "LIB",
        "LINK",
        "CCC_OVERRIDE_OPTIONS",
    ];
    let mut relevant = BTreeMap::new();
    for (name, value) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if READ_BY_THE_LINKER.contains(&name.as_ref())
            || name.starts_with("ZIRK_") && !name.starts_with("ZIRK_RUNTIME_")
        {
            relevant.insert(name.into_owned(), value.into_string().ok()?);
        }
    }
    Some(relevant)
}

/// The digest of a program that only this user can have written.
pub(crate) fn own_program_digest(path: &Path) -> Option<String> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
            return None;
        }
    }
    std::fs::read(path).ok().map(|bytes| digest(&bytes))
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
