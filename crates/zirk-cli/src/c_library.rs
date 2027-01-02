//! Compiles the C libraries that `native` names.
//!
//! A library is compiled from a private copy of the files that its approval
//! covers, with fixed options and without the variables of the person. What the
//! compiler read, and what it made, are checked before anything is linked.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::c_object;
use crate::c_sources::Files;
use crate::project::ProjectManifest;

/// The time that one C file has.
const PATIENCE: Duration = Duration::from_secs(120);

/// The first one that can be told to read no configuration.
const OLDEST_CLANG: u32 = 16;

/// Everything that is passed to the compiler for a file, besides its name. No
/// tables to unwind: one written in C could say what runs when the program
/// fails. No assembly: it can read any file without the compiler telling.
pub(crate) const OPTIONS: &[&str] = &[
    "--no-default-config",
    "-std=c17",
    "-O2",
    "-fPIC",
    "-fno-lto",
    "-fno-common",
    "-fno-ident",
    "-fno-exceptions",
    "-fno-unwind-tables",
    "-fno-asynchronous-unwind-tables",
    "-fno-gnu-inline-asm",
    // One apart would read what Clang takes as a name.
    "-fintegrated-as",
    "-fstack-protector-strong",
    "-fno-modules",
    "-fno-addrsig",
    "-Qunused-arguments",
    "-fno-color-diagnostics",
];

/// The libraries of one project or package.
pub(crate) struct Libraries<'a> {
    /// Who asks for their permission.
    pub(crate) requester: &'a str,
    pub(crate) manifest: &'a ProjectManifest,
    pub(crate) files: &'a Files,
}

/// A library as it is linked.
#[derive(Clone)]
pub(crate) struct Built {
    pub(crate) requester: String,
    pub(crate) library: String,
    /// One for each of its sources.
    pub(crate) objects: Vec<Vec<u8>>,
    /// What it defines.
    pub(crate) defines: BTreeSet<String>,
}

impl Built {
    /// What comes before the name of everything it defines.
    pub(crate) fn prefix(&self) -> String {
        format!("{}{}${}$", c_object::PREFIX, self.requester, self.library)
    }
}

/// Keeps what was compiled while the compiler stays open.
#[derive(Default)]
pub(crate) struct Kept(HashMap<(String, String), (String, Built)>);

/// Removes the private copy when the work ends.
struct Workspace(PathBuf);

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Workspace {
    fn new() -> std::io::Result<Self> {
        use ring::rand::SecureRandom;
        let mut random = [0u8; 16];
        ring::rand::SystemRandom::new()
            .fill(&mut random)
            .map_err(|_| std::io::Error::other("the system gives no random numbers"))?;
        let name: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let path = std::env::temp_dir().join(format!("zirk-c-{name}"));
        #[cfg(unix)]
        let builder = {
            let mut builder = std::fs::DirBuilder::new();
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder
        };
        #[cfg(not(unix))]
        let builder = std::fs::DirBuilder::new();
        builder.create(&path)?;
        // The compiler tells the real path of what it reads.
        path.canonicalize().map(Self)
    }
}

/// Compiles every library of `all`, or says which one cannot be and why.
pub(crate) fn build(
    all: &[Libraries<'_>],
    project_root: &Path,
    kept: &mut Kept,
) -> Result<Vec<Built>, String> {
    if all.iter().all(|one| one.manifest.native.is_empty()) {
        return Ok(Vec::new());
    }
    // Clang for Windows takes the assembly of `__asm { }` with every option.
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        return Err("C libraries can be built only on macOS and Linux for now".into());
    }
    let mut compiler = None;
    let mut built = Vec::new();
    for of in all {
        // A source can include any file of its own project, so each library
        // depends on all of them.
        let mut text = String::new();
        for (name, content) in of.files {
            text.push_str(&format!(
                "{}:{name}{}",
                name.len(),
                crate::reuse::digest(content)
            ));
        }
        let digest = crate::reuse::digest(text.as_bytes());
        for (library, sources) in &of.manifest.native {
            let key = (of.requester.to_owned(), library.clone());
            let digest = format!("{digest}{sources:?}");
            if let Some((before, one)) = kept.0.get(&key)
                && *before == digest
            {
                built.push(one.clone());
                continue;
            }
            if compiler.is_none() {
                compiler = Some(Compiler::find(project_root)?);
            }
            let compiler = compiler.as_ref().expect("found above");
            let one = compiler
                .library(of, library, sources)
                .map_err(|cause| format!("library `{library}` of {}: {cause}", owner(of)))?;
            kept.0.insert(key, (digest, one.clone()));
            built.push(one);
        }
    }
    Ok(built)
}

fn owner(of: &Libraries<'_>) -> String {
    if of.requester == zirk_runtime_core::permission_grant::APPLICATION_REQUESTER {
        "this project".into()
    } else {
        format!("the package `{}`", of.requester)
    }
}

/// A C compiler that refuses assembly.
struct Compiler {
    program: PathBuf,
    /// The folders with the headers of the system and of the compiler.
    system: Vec<PathBuf>,
}

struct Ran {
    success: bool,
    output: String,
    errors: String,
}

impl Compiler {
    fn find(project_root: &Path) -> Result<Self, String> {
        let root = project_root
            .canonicalize()
            .unwrap_or_else(|_| project_root.to_path_buf());
        let path = std::env::var_os("PATH").unwrap_or_default();
        // Debian names one by its version when it is not the usual one.
        let names = std::iter::once("clang".to_owned()).chain(
            (OLDEST_CLANG..=40)
                .rev()
                .map(|version| format!("clang-{version}")),
        );
        let mut problem = None;
        for name in names {
            let program = std::env::split_paths(&path)
                .filter(|folder| folder.is_absolute())
                .map(|folder| folder.join(&name))
                .find(|program| {
                    // One that came with the project is not the one of the person.
                    program.is_file()
                        && !program.starts_with(&root)
                        && (program.canonicalize()).is_ok_and(|real| !real.starts_with(&root))
                });
            let Some(program) = program else { continue };
            match Self::of(program, &root) {
                Ok(compiler) => return Ok(compiler),
                Err(cause) => problem = problem.or(Some(cause)),
            }
        }
        Err(problem.unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "it needs Clang; run `xcode-select --install`".into()
            } else {
                format!("it needs Clang {OLDEST_CLANG} or newer; install it, such as with `apt install clang`. GCC cannot refuse the assembly that C may hide")
            }
        }))
    }

    /// `program`, if it does what is needed.
    fn of(program: PathBuf, root: &Path) -> Result<Self, String> {
        let mut compiler = Self {
            program,
            system: Vec::new(),
        };
        let workspace = Workspace::new().map_err(|error| error.to_string())?;
        let empty = workspace.0.join("empty.c");
        std::fs::write(&empty, "typedef int nothing;\n").map_err(|error| error.to_string())?;
        let told = compiler.run(&["-E", "-v"], &empty, &workspace)?;
        if !told.success {
            let said = told.errors.lines().find(|line| line.contains("error"));
            return Err(format!(
                "`{}` does not work, and it must be Clang {OLDEST_CLANG} or newer: {}",
                compiler.program.display(),
                said.unwrap_or("it says nothing")
            ));
        }
        // Its name does not say what it refuses.
        for (name, text) in [
            ("outer.c", "__asm__(\".byte 0\");\n"),
            ("inner.c", "void f(void) { __asm__ volatile(\"nop\"); }\n"),
        ] {
            let file = workspace.0.join(name);
            std::fs::write(&file, text).map_err(|error| error.to_string())?;
            if compiler.compile(&[], &file, &workspace)?.success {
                return Err(format!(
                    "`{}` does not refuse assembly in C; install a newer Clang",
                    compiler.program.display()
                ));
            }
        }
        // What is installed by hand is not part of the system, and the approval
        // does not cover it.
        compiler.system = (told.errors.lines())
            .skip_while(|line| !line.starts_with("#include <"))
            .skip(1)
            .take_while(|line| line.starts_with(' '))
            .map(|line| line.trim().trim_end_matches(" (framework directory)"))
            .filter(|folder| !folder.starts_with("/usr/local"))
            .filter_map(|folder| Path::new(folder).canonicalize().ok())
            .filter(|folder| folder.parent().is_some() && !folder.starts_with(root))
            .collect();
        Ok(compiler)
    }

    /// Runs the compiler for `file` with nothing of the environment.
    fn run(&self, more: &[&str], file: &Path, workspace: &Workspace) -> Result<Ran, String> {
        let failed =
            |error: std::io::Error| format!("could not run `{}`: {error}", self.program.display());
        // Files and not pipes, so that much text never stops it.
        let (output, errors) = (workspace.0.join("output"), workspace.0.join("errors"));
        let mut child = Command::new(&self.program)
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("LC_ALL", "C")
            .env("TMPDIR", &workspace.0)
            .current_dir(&workspace.0)
            .args(OPTIONS)
            .args(more)
            .arg(file)
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(&output).map_err(failed)?)
            .stderr(std::fs::File::create(&errors).map_err(failed)?)
            .spawn()
            .map_err(failed)?;
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().map_err(failed)? {
                break status;
            }
            if start.elapsed() > PATIENCE {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the C compiler takes too long".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        let read = |path| {
            let bytes = std::fs::read(path).map_err(failed)?;
            Ok::<_, String>(String::from_utf8_lossy(&bytes).into_owned())
        };
        Ok(Ran {
            success: status.success(),
            output: read(&output)?,
            errors: read(&errors)?,
        })
    }

    /// Makes `object.o` of `file`.
    fn compile(&self, more: &[&str], file: &Path, workspace: &Workspace) -> Result<Ran, String> {
        let object = workspace.0.join("object.o");
        let _ = std::fs::remove_file(&object);
        let object = object.to_str().ok_or("the temporary folder is not UTF-8")?;
        self.run(&[&["-c", "-o", object], more].concat(), file, workspace)
    }

    /// Refuses a list of `make` with a file of elsewhere, or without `file`.
    fn check_included(
        &self,
        rule: &str,
        source: &Path,
        file: &Path,
        copy: &Path,
        workspace: &Workspace,
    ) -> Result<(), String> {
        let mut told = false;
        for path in prerequisites(rule) {
            let real = (workspace.0.join(&path).canonicalize())
                .map_err(|_| format!("`{}` includes `{path}`", source.display()))?;
            told |= real == file;
            // The compiler of macOS also reads what the SDK says of itself.
            let sdk = real.parent().filter(|_| real.ends_with("SDKSettings.json"));
            let allowed = real.starts_with(copy)
                || sdk.is_some_and(|sdk| self.system.iter().any(|one| one.starts_with(sdk)))
                || self.system.iter().any(|folder| real.starts_with(folder));
            if !allowed {
                return Err(format!(
                    "`{}` includes `{path}`, which is not in the folder of the library nor of the system",
                    source.display()
                ));
            }
        }
        if !told {
            return Err(format!(
                "the C compiler does not say what `{}` includes",
                source.display()
            ));
        }
        Ok(())
    }

    fn library(
        &self,
        of: &Libraries<'_>,
        library: &str,
        sources: &[PathBuf],
    ) -> Result<Built, String> {
        let workspace = Workspace::new().map_err(|error| error.to_string())?;
        // Apart from what the compiler writes.
        let copy = workspace.0.join("files");
        for (name, content) in of.files {
            let path = copy.join(name);
            let folder = path.parent().expect("it is in the copy");
            std::fs::create_dir_all(folder)
                .and_then(|()| std::fs::write(&path, content))
                .map_err(|error| error.to_string())?;
        }
        let shown = |text: &str| {
            text.replace(&format!("{}/", copy.display()), "")
                .trim()
                .to_owned()
        };
        // `__FILE__` tells the path in the project, and not that of this copy.
        let map = format!("-ffile-prefix-map={}/=", copy.display());
        let mut objects = Vec::new();
        for source in sources {
            let file = copy.join(source);
            // First only what it includes: an error about a file of elsewhere
            // would show what that file says.
            let included = self.run(&["-M", "-fno-caret-diagnostics"], &file, &workspace)?;
            if !included.success {
                let own = copy.display().to_string();
                let lines: Vec<_> = (included.errors.lines())
                    .filter(|line| line.starts_with(&own))
                    .collect();
                return Err(if lines.is_empty() {
                    format!("`{}` includes what cannot be read", source.display())
                } else {
                    shown(&lines.join("\n"))
                });
            }
            self.check_included(&included.output, source, &file, &copy, &workspace)?;
            // The list of the files that it did read, and not of those that it
            // would: the same rule, before its errors are shown.
            let list = workspace.0.join("included");
            let _ = std::fs::remove_file(&list);
            let to = list.to_str().ok_or("the temporary folder is not UTF-8")?;
            let compiled = self.compile(&[&map, "-MD", "-MF", to], &file, &workspace)?;
            let read = std::fs::read(&list).map_err(|_| {
                format!(
                    "the C compiler does not say what `{}` includes",
                    source.display()
                )
            })?;
            let read = String::from_utf8_lossy(&read);
            self.check_included(&read, source, &file, &copy, &workspace)?;
            if !compiled.success {
                return Err(shown(&compiled.errors));
            }
            let object =
                std::fs::read(workspace.0.join("object.o")).map_err(|error| error.to_string())?;
            objects.push((source, object));
        }
        let refused = |source: &Path, cause: String| {
            format!(
                "`{}` cannot be linked: {cause}. C may have only functions and variables, and nothing that runs by itself",
                source.display()
            )
        };
        let mut defines = BTreeSet::new();
        for (source, object) in &objects {
            for name in c_object::defined(object).map_err(|cause| refused(source, cause))? {
                if !defines.insert(name.clone()) {
                    return Err(format!("it defines `{name}` twice"));
                }
            }
        }
        let mut built = Built {
            requester: of.requester.to_owned(),
            library: library.to_owned(),
            objects: Vec::new(),
            defines,
        };
        let prefix = built.prefix();
        for (source, object) in &objects {
            let renamed = c_object::rename(object, &built.defines, &prefix)
                .map_err(|cause| refused(source, cause))?;
            built.objects.push(renamed);
        }
        Ok(built)
    }
}

/// The files of a rule of `make`.
fn prerequisites(rule: &str) -> Vec<String> {
    let files = rule.split_once(": ").map_or("", |(_, files)| files);
    let mut paths = vec![String::new()];
    let mut letters = files.chars().peekable();
    while let Some(letter) = letters.next() {
        let last = paths.last_mut().expect("never empty");
        match (letter, letters.peek()) {
            ('\\', Some('\n')) => {
                letters.next();
                paths.push(String::new());
            }
            ('\\', Some(' ' | '#')) | ('$', Some('$')) => {
                last.extend(letters.next());
            }
            (' ' | '\n', _) => paths.push(String::new()),
            _ => last.push(letter),
        }
    }
    paths.retain(|path| !path.is_empty());
    paths
}

/// The function of a library that each name of `externs` is, by its owner.
/// `externs` gives who declares each one.
pub(crate) fn bind(
    built: &[Built],
    externs: &BTreeMap<String, String>,
) -> Result<HashMap<String, zirk_sema::NativeLibraryFunction>, String> {
    let mut bound = HashMap::new();
    for (name, requester) in externs {
        let mut own = (built.iter())
            .filter(|library| library.requester == *requester && library.defines.contains(name));
        let Some(library) = own.next() else {
            if let Some(other) = built.iter().find(|library| library.defines.contains(name)) {
                return Err(format!(
                    "`{name}` is a function of the C library `{}` of another part of the program; only who has the library can declare it",
                    other.library
                ));
            }
            continue;
        };
        if let Some(other) = own.next() {
            return Err(format!(
                "the C libraries `{}` and `{}` both define `{name}`",
                library.library, other.library
            ));
        }
        bound.insert(
            name.clone(),
            zirk_sema::NativeLibraryFunction {
                symbol: format!("{}{name}", library.prefix()),
                requester: library.requester.clone(),
                library: library.library.clone(),
            },
        );
    }
    Ok(bound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn another_system_says_that_it_cannot() {
        let manifest = crate::project::parse_manifest("project { name: \"shop\"; version: \"1.0.0\"; type: application; } native { a: { sources: [\"native/a.c\"] } }").unwrap();
        let files = Files::from([("native/a.c".to_owned(), Vec::new())]);
        let all = [Libraries {
            requester: zirk_runtime_core::permission_grant::APPLICATION_REQUESTER,
            manifest: &manifest,
            files: &files,
        }];
        let error = build(&all, Path::new("/"), &mut Kept::default());
        assert!(error.err().unwrap().contains("only on macOS"));
    }

    #[test]
    fn reads_the_files_of_a_rule() {
        assert_eq!(
            prerequisites("prices.o: /tmp/a\\ b/prices.c \\\n  /usr/include/stdio.h x$$y.h\n"),
            ["/tmp/a b/prices.c", "/usr/include/stdio.h", "x$y.h"]
        );
    }
}
