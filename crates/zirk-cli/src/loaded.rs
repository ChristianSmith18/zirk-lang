//! Runs a program from its objects, without linking an executable.
//!
//! macOS checks every new executable, and every new library, before its first
//! use, which takes longer than building a small program. So a process of the
//! compiler, checked long ago, loads the objects itself. It loads the runtime
//! as a library that is linked once for each compiler.
//!
//! Permissions are the runtime's, as in an executable: it asks the same
//! questions and reads the same approvals.

use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use zirk_diagnostics::Diagnostic;

use crate::driver::Object;
use crate::reuse::{FileIdentity, digest, own_program_digest, records_directory};
use crate::{codes, driver};

/// The hidden subcommand of the process that loads a program.
pub const SUBCOMMAND: &str = "__run-loaded";
/// How long the library of a compiler that is no longer used is kept.
const UNUSED: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// Whether programs can be loaded on this system.
pub fn supported() -> bool {
    cfg!(target_os = "macos")
}

/// The runtime as a library, linked now if this compiler has none yet.
pub(crate) fn runtime_library() -> Result<PathBuf, Box<Diagnostic>> {
    let archive = driver::locate_runtime()?;
    let failed = |cause: String| {
        Diagnostic::error(codes::LINK_FAILED, "could not prepare the Zirk runtime")
            .with_cause(cause)
            .with_help(driver::linker_help())
            .boxed()
    };
    let identity = FileIdentity::of(&archive)
        .and_then(|identity| serde_json::to_vec(&identity).ok())
        .ok_or_else(|| failed(format!("could not read `{}`", archive.display())))?;
    let directory = records_directory()
        .ok_or_else(|| failed("there is no home directory to keep it in".into()))?;
    let library = directory.join(format!("runtime-{}.dylib", digest(&identity)));
    let record = library.with_extension("sha256");
    let known = crate::reuse::read_private(&record);
    if known.is_some() && own_program_digest(&library).map(String::into_bytes) == known {
        // Its age tells the ones in use from the others.
        let _ = std::fs::File::open(&library).and_then(|file| file.set_modified(SystemTime::now()));
        return Ok(library);
    }

    // Writing the record first makes the directory, private to the user.
    crate::reuse::write_private(&record, b"")
        .ok_or_else(|| failed(format!("`{}` is not private", directory.display())))?;
    remove_unused(&directory);
    let temporary = library.with_extension(format!("{}.tmp", std::process::id()));
    let output = Command::new(driver::link_driver())
        .args(["-dynamiclib", "-Wl,-all_load", "-Wl,-dead_strip"])
        .args(["-Wl,-S", "-Wl,-x"])
        .args(["-Wl,-exported_symbol,_zirk_*"])
        .args(["-Wl,-exported_symbol,_ZIRK_*"])
        .arg(&archive)
        .args(driver::runtime_crypto(&archive))
        .args(driver::system_libraries())
        .arg("-o")
        .arg(&temporary)
        .output()
        .map_err(|error| failed(error.to_string()))?;
    let finish = || {
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        let digest = own_program_digest(&temporary)
            .ok_or_else(|| "the linked library can be written by others".to_owned())?;
        std::fs::rename(&temporary, &library).map_err(|error| error.to_string())?;
        crate::reuse::write_private(&record, digest.as_bytes())
            .ok_or_else(|| format!("could not write `{}`", record.display()))
    };
    finish().map_err(|cause| {
        let _ = std::fs::remove_file(&temporary);
        failed(cause)
    })?;
    Ok(library)
}

fn remove_unused(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age > UNUSED));
        if old && name.to_string_lossy().starts_with("runtime-") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The arguments that make this compiler run `objects`.
/// It takes its changes from the descriptor `changes`.
pub(crate) fn arguments(
    library: &Path,
    changes: RawFd,
    objects: &[Object],
) -> std::io::Result<Vec<String>> {
    let mut arguments = vec![SUBCOMMAND.to_owned(), utf8(library)?, changes.to_string()];
    for object in objects {
        arguments.push(utf8(&object.path)?);
        arguments.push(object.digest.clone());
    }
    Ok(arguments)
}

fn utf8(path: &Path) -> std::io::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| std::io::Error::other(format!("`{}` is not valid UTF-8", path.display())))
}

/// Runs what [`arguments`] describes. It must be called on the first thread of
/// the process, before anything else: the program is the process from here on.
pub fn run(arguments: &[String]) -> i32 {
    match load(arguments) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("zirk: could not load the program: {error}");
            1
        }
    }
}

fn load(arguments: &[String]) -> Result<i32, String> {
    let [library, changes, objects @ ..] = arguments else {
        return Err("nothing to load".into());
    };
    let changes = changes.parse().map_err(|_| "no changes to take")?;
    let mut contents = Vec::new();
    for object in objects.chunks(2) {
        let [path, expected] = object else {
            return Err("an object has no digest".into());
        };
        contents.push(read_object(path, expected)?);
    }
    restore_defaults();
    end_with_parent();
    // SAFETY: the library is the one `runtime_library` linked and verified, in
    // a directory only this user can write, and the objects are the ones the
    // compiler that started this process made, by their digest.
    let program = unsafe { zirk_codegen_llvm::loading::load(Path::new(library), &contents)? };
    // Its code runs until the process ends.
    let program = Box::leak(Box::new(program));
    // SAFETY: this process was started with the descriptor for this.
    unsafe { crate::replace::take_changes(program, changes) };
    Ok(program.run())
}

/// The object at `path`, if it is the one with that digest.
pub(crate) fn read_object(path: &str, expected: &str) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("`{path}`: {error}"))?;
    if digest(&bytes) != *expected {
        return Err(format!("`{path}` changed after it was built"));
    }
    Ok(bytes)
}

/// Undoes what the start of this process set up for the compiler, so that the
/// program finds what an executable does.
fn restore_defaults() {
    // SAFETY: these change the dispositions of this process before any other
    // thread exists. The program sees its name and none of the arguments.
    unsafe {
        for signal in [libc::SIGPIPE, libc::SIGSEGV, libc::SIGBUS] {
            libc::signal(signal, libc::SIG_DFL);
        }
        #[cfg(target_os = "macos")]
        {
            unsafe extern "C" {
                fn _NSGetArgc() -> *mut libc::c_int;
            }
            *_NSGetArgc() = 1;
        }
    }
}

/// Asks the program to end when the compiler that started it is gone, however
/// it went.
fn end_with_parent() {
    // SAFETY: both calls only read or signal this process.
    let parent = unsafe { libc::getppid() };
    std::thread::spawn(move || {
        while unsafe { libc::getppid() } == parent {
            std::thread::sleep(Duration::from_millis(500));
        }
        unsafe { libc::raise(libc::SIGTERM) };
    });
}
