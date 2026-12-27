//! `zirk test`: find the test files, compile each with the registry of its
//! tests, run it as its own process, and report.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use zirk_diagnostics::RenderStyle;
use zirk_sema::testing::{TestFileKind, TestRegistry, append_test_registry, test_file_kind};

use crate::test_child::{FileRun, run_file};
use crate::test_report::{self, FileReport, Status, summarize};

pub const EXIT_PASSED: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
/// The command or a test file is wrong, so tests could not all be run.
pub const EXIT_INVALID: i32 = 2;
/// The runner itself could not do its work.
pub const EXIT_INFRASTRUCTURE: i32 = 3;

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Human,
    Json,
    Junit,
}

struct Options {
    unit: bool,
    e2e: bool,
    file: Option<PathBuf>,
    tags: Vec<String>,
    seed: Option<u64>,
    jobs: usize,
    format: Format,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        unit: false,
        e2e: false,
        file: None,
        tags: Vec::new(),
        seed: None,
        jobs: std::thread::available_parallelism().map_or(1, usize::from),
        format: Format::Human,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("`{arg}` needs a value"));
        match arg.as_str() {
            "--unit" => options.unit = true,
            "--e2e" => options.e2e = true,
            "--all" => (options.unit, options.e2e) = (true, true),
            "--file" => options.file = Some(value()?.into()),
            "--tag" => options.tags.push(value()?.clone()),
            "--seed" => {
                let text = value()?;
                options.seed =
                    Some(text.parse().map_err(|_| {
                        format!("`{text}` is not a seed: give an unsigned integer")
                    })?);
            }
            "--jobs" => {
                let text = value()?;
                options.jobs = text
                    .parse()
                    .ok()
                    .filter(|&jobs| jobs > 0)
                    .ok_or_else(|| format!("`{text}` is not a number of jobs"))?;
            }
            "--report" => {
                options.format = match value()?.as_str() {
                    "human" => Format::Human,
                    "json" => Format::Json,
                    "junit" => Format::Junit,
                    other => return Err(format!("unknown report format `{other}`")),
                };
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    if !options.unit && !options.e2e {
        (options.unit, options.e2e) = (true, true);
    }
    Ok(options)
}

/// The directory of the project the command was started in, or that directory
/// itself when no manifest is above it.
fn root() -> std::io::Result<PathBuf> {
    let current = std::env::current_dir()?;
    Ok(current
        .ancestors()
        .find(|directory| directory.join(".zkinit").is_file())
        .unwrap_or(&current)
        .to_path_buf())
}

/// The test files under `directory`, in path order. Hidden directories, build
/// output and symbolic links are not followed.
fn discover(directory: &Path, options: &Options, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut entries = std::fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let kind = entry.file_type()?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if kind.is_dir() {
            // A nested project has tests of its own.
            if !name.starts_with('.') && name != "target" && !path.join(".zkinit").is_file() {
                discover(&path, options, found)?;
            }
        } else if kind.is_file() && selects(options, &path) {
            found.push(path);
        }
    }
    Ok(())
}

fn selects(options: &Options, path: &Path) -> bool {
    match test_file_kind(path) {
        Some(TestFileKind::Unit) => options.unit,
        Some(TestFileKind::EndToEnd) => options.e2e,
        _ => false,
    }
}

struct Compiled {
    executable: PathBuf,
    registry: TestRegistry,
}

fn compile(path: &Path, output: &Path) -> Result<Compiled, String> {
    let registry = RefCell::new(TestRegistry::default());
    let Some(kind) = test_file_kind(path) else {
        return Err("this is not a test file".into());
    };
    let compilation = crate::driver::compile_editing(path, output, &|program, sources| {
        *registry.borrow_mut() = append_test_registry(program, sources, kind);
    });
    match compilation.executable {
        Some(executable) => Ok(Compiled {
            executable,
            registry: registry.into_inner(),
        }),
        None => Err(compilation.sink.render(RenderStyle::Human)),
    }
}

/// A repeatable order: the same seed visits the same cases the same way.
fn shuffle(order: &mut [u32], mut state: u64) {
    for last in (1..order.len()).rev() {
        // SplitMix64.
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = state;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^= mixed >> 31;
        order.swap(last, (mixed % (last as u64 + 1)) as usize);
    }
}

/// Runs one compiled file's selected cases.
fn run_compiled(
    path: &Path,
    compiled: &Compiled,
    options: &Options,
    interrupted: &AtomicBool,
) -> Result<FileReport, String> {
    let cases = &compiled.registry.cases;
    let mut order = (0..cases.len() as u32)
        .filter(|&case| {
            options.tags.is_empty()
                || cases[case as usize]
                    .tags
                    .iter()
                    .any(|tag| options.tags.contains(tag))
        })
        .collect::<Vec<_>>();
    if let Some(seed) = options.seed {
        shuffle(&mut order, seed);
    }
    let token =
        crate::approvals::runtime_token_for_path(path).map_err(|error| error.to_string())?;
    let environment =
        crate::approvals::runtime_environment_for_path(path).map_err(|error| error.to_string())?;
    let command = || -> Command {
        crate::driver::runtime_command(&compiled.executable, token.as_deref(), environment.as_ref())
    };
    let outcome = run_file(
        &FileRun {
            command: &command,
            executable: &compiled.executable,
            cases,
            interrupted,
        },
        order,
    )?;
    Ok(FileReport {
        path: path.to_path_buf(),
        discovered: cases.len(),
        cases: outcome.cases.into_values().collect(),
        error: compiled
            .registry
            .unsupported
            .iter()
            .cloned()
            .chain(outcome.error)
            .reduce(|all, next| format!("{all}\n{next}")),
    })
}

/// A directory only this user can reach, for the test executables. It is
/// removed when the run ends, however it ends.
struct Scratch(PathBuf);

impl Scratch {
    fn create() -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let directory =
            std::env::temp_dir().join(format!("zirk-test-{}-{nanos}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&directory)?;
        Ok(Self(directory))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn failed_file(path: &Path, error: String) -> FileReport {
    FileReport {
        path: path.to_path_buf(),
        discovered: 0,
        cases: Vec::new(),
        error: Some(error),
    }
}

/// Runs `zirk test` with `args` and returns the process exit status.
pub fn run(args: &[String]) -> i32 {
    let options = match parse(args) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("zirk test: {message}");
            return EXIT_INVALID;
        }
    };
    match execute(&options) {
        Ok(status) => status,
        Err(message) => {
            eprintln!("zirk test: {message}");
            EXIT_INFRASTRUCTURE
        }
    }
}

fn execute(options: &Options) -> Result<i32, String> {
    let paths = match &options.file {
        Some(file) if test_file_kind(file).is_none() || !file.is_file() => {
            eprintln!(
                "zirk test: `{}` is not a test file: tests live in `*.spec.zrk` and `test/*.e2e.zrk`",
                file.display()
            );
            return Ok(EXIT_INVALID);
        }
        Some(file) => vec![file.clone()],
        None => {
            let root = root().map_err(|error| error.to_string())?;
            let mut found = Vec::new();
            discover(&root, options, &mut found)
                .map_err(|error| format!("could not search `{}`: {error}", root.display()))?;
            found
        }
    };

    let interrupted = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(&interrupted))
        .map_err(|error| error.to_string())?;

    let scratch = Scratch::create().map_err(|error| error.to_string())?;
    // Compiling is memory hungry, so it happens one file at a time.
    let compiled = paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            if interrupted.load(Ordering::Relaxed) {
                return Err("interrupted".into());
            }
            let output = scratch.0.join(index.to_string());
            std::fs::create_dir(&output).map_err(|error| error.to_string())?;
            compile(path, &output)
        })
        .collect::<Vec<_>>();
    let invalid = compiled.iter().any(Result::is_err);

    let next = AtomicUsize::new(0);
    let reports = Mutex::new(Vec::new());
    let infrastructure = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..options.jobs.min(paths.len()) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(path) = paths.get(index) else {
                        break;
                    };
                    let report = match &compiled[index] {
                        Err(error) => failed_file(path, error.clone()),
                        Ok(compiled) => run_compiled(path, compiled, options, &interrupted)
                            .unwrap_or_else(|error| {
                                infrastructure.store(true, Ordering::Relaxed);
                                failed_file(path, error)
                            }),
                    };
                    if let Ok(mut reports) = reports.lock() {
                        reports.push((index, report));
                    }
                }
            });
        }
    });
    drop(scratch);
    if interrupted.load(Ordering::Relaxed) {
        return Ok(130);
    }

    let mut reports = reports.into_inner().map_err(|error| error.to_string())?;
    reports.sort_by_key(|(index, _)| *index);
    let reports = reports
        .into_iter()
        .map(|(_, report)| report)
        .collect::<Vec<_>>();
    print!(
        "{}",
        match options.format {
            Format::Human => test_report::human(&reports, options.seed),
            Format::Json => test_report::json(&reports, options.seed),
            Format::Junit => test_report::junit(&reports),
        }
    );

    let summary = summarize(&reports);
    let failures = reports
        .iter()
        .flat_map(|file| &file.cases)
        .any(|case| case.status != Status::Passed);
    Ok(if infrastructure.load(Ordering::Relaxed) {
        EXIT_INFRASTRUCTURE
    } else if invalid {
        EXIT_INVALID
    } else if failures || summary.file_errors > 0 {
        EXIT_FAILED
    } else {
        EXIT_PASSED
    })
}
