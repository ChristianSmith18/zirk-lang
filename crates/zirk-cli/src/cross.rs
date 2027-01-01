//! Links programs for Linux on any system.
//!
//! A program for Linux carries everything it needs, the C library included, so
//! one file runs on any distribution and in an image with nothing else. Its
//! pieces are beside the compiler, in `targets/<name>`: the Zirk runtime, built
//! with musl, and the few files of musl that start a program.

use std::path::{Path, PathBuf};
use std::process::Command;

use zirk_codegen_llvm::ZirkTarget;
use zirk_diagnostics::Diagnostic;

use crate::codes;

/// What the linker takes before and after the objects, in the order it needs.
const START: [&str; 2] = ["crt1.o", "crti.o"];
const END: [&str; 4] = ["libzirk_runtime.a", "libunwind.a", "libc.a", "crtn.o"];
/// The commit of the compiler that the pieces are for.
const COMMIT: &str = "commit";

/// The pieces of a target, and the program that links them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pieces {
    directory: PathBuf,
    linker: PathBuf,
}

/// Finds what it takes to build for `target`.
pub fn pieces(target: &ZirkTarget) -> Result<Pieces, Box<Diagnostic>> {
    let compiler = std::env::current_exe()
        .map(|path| path.canonicalize().unwrap_or(path))
        .unwrap_or_default();
    let targets = compiler
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("targets");
    let path = std::env::var_os("PATH").unwrap_or_default();
    pieces_in(&targets, target, &path, env!("ZIRK_COMMIT"))
}

fn pieces_in(
    targets: &Path,
    target: &ZirkTarget,
    path: &std::ffi::OsStr,
    commit: &str,
) -> Result<Pieces, Box<Diagnostic>> {
    let name = target.name;
    let unavailable = |cause: String, help: &str| {
        Diagnostic::error(
            codes::NOT_IMPLEMENTED,
            format!("native linking for `{name}` is not available in this installation"),
        )
        .with_cause(cause)
        .with_help(help)
        .boxed()
    };
    let directory = targets.join(name);
    let missing = (START.iter().chain(&END)).find(|file| !directory.join(file).is_file());
    if let Some(file) = missing {
        return Err(unavailable(
            format!("`{}` was not found", directory.join(file).display()),
            "build for the host, or put the pieces of the target beside the compiler; see docs/TOOLCHAIN.md",
        ));
    }
    // Both share an interface that changes from one commit to the next.
    let built_for = std::fs::read_to_string(directory.join(COMMIT)).unwrap_or_default();
    if built_for.trim() != commit {
        return Err(unavailable(
            format!(
                "its pieces are for the compiler of commit `{}`, and this one is `{commit}`",
                built_for.trim()
            ),
            "use the pieces that come with this compiler; see docs/TOOLCHAIN.md",
        ));
    }
    let linker = std::iter::once(targets.to_path_buf())
        .chain(std::env::split_paths(path))
        .map(|directory| directory.join(format!("ld.lld{}", std::env::consts::EXE_SUFFIX)))
        .find(|program| program.is_file())
        .ok_or_else(|| {
            unavailable(
                "`ld.lld` was not found".into(),
                "install LLD, such as with `brew install lld@20`; see docs/TOOLCHAIN.md",
            )
        })?;
    Ok(Pieces { directory, linker })
}

impl Pieces {
    /// Links `objects` into one file that needs nothing else.
    pub fn link(&self, objects: &[PathBuf], executable: &Path) -> Result<(), Box<Diagnostic>> {
        let piece = |file: &&str| self.directory.join(file);
        let output = Command::new(&self.linker)
            .args([
                "-static",
                "--gc-sections",
                "--strip-debug",
                "--eh-frame-hdr",
            ])
            .args(["-z", "noexecstack", "-z", "relro", "-z", "now"])
            .arg("-o")
            .arg(executable)
            .args(START.iter().map(piece))
            .args(objects)
            .args(END.iter().map(piece))
            .output()
            .map_err(|error| {
                failed(format!("`{}`: {error}", self.linker.display()))
                    .with_help("check that the linker can be started")
                    .boxed()
            })?;
        if output.status.success() {
            return Ok(());
        }
        Err(
            failed(String::from_utf8_lossy(&output.stderr).trim().to_owned())
                .with_help(
                    "a program for Linux can only call the native functions of the C library and of its packages",
                )
                .boxed(),
        )
    }
}

fn failed(cause: String) -> Diagnostic {
    Diagnostic::error(codes::LINK_FAILED, "could not link the program").with_cause(cause)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pieces_are_whole_and_of_this_compiler() {
        let root = std::env::temp_dir().join(format!("zirk-pieces-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let target = zirk_codegen_llvm::target_by_name("x86_64-linux").expect("the target");
        let directory = root.join(target.name);
        std::fs::create_dir_all(&directory).expect("a directory");
        let linker = format!("ld.lld{}", std::env::consts::EXE_SUFFIX);
        let cause = |commit: &str| {
            let error = pieces_in(&root, target, "".as_ref(), commit).expect_err("not whole");
            error.cause.clone().unwrap_or_default()
        };
        assert!(cause("one").contains("crt1.o"));
        for file in START.iter().chain(&END) {
            std::fs::write(directory.join(file), "").expect("write");
        }
        std::fs::write(directory.join(COMMIT), "one\n").expect("write");
        assert!(cause("two").contains("commit `one`"));
        assert!(cause("one").contains("ld.lld"));
        std::fs::write(root.join(&linker), "").expect("write");
        let found = pieces_in(&root, target, "".as_ref(), "one").expect("the pieces");
        assert_eq!(found.linker, root.join(linker));
        std::fs::remove_dir_all(&root).expect("clean");
    }
}
