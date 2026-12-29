//! Every program in `demo/` and `examples/` runs, or is at least checked, and
//! its stdout matches the recording in `demos_expected/`.
//!
//! The single-file programs are discovered, so a new one fails until it has a
//! recording. To record one, run it from the repository root and save its
//! stdout as `demos_expected/<file name without .zrk>`.

#[path = "common/orphans.rs"]
mod orphans;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(600);

/// What to do with a directory under `demo/`.
enum Project {
    /// Run it and compare with the recording of the same name.
    Run,
    /// `zirk check` only, because it cannot run unattended.
    Check(&'static str),
    /// Not a program of its own.
    Skip(&'static str),
}

const PROJECTS: &[(&str, Project)] = &[
    ("29-proyecto-y-modulos", Project::Run),
    ("30-environment", Project::Check("asks for permission")),
    (
        "31-net",
        Project::Check("asks for permission, uses the network"),
    ),
    (
        "32-http-client",
        Project::Check("asks for permission, uses the network"),
    ),
    (
        "33-http-server",
        Project::Check("asks for permission, serves until stopped"),
    ),
    (
        "34-express-like",
        Project::Check("asks for permission, serves until stopped"),
    ),
    ("35-file-io", Project::Check("asks for permission")),
    (
        "60-signed-decorator-package/producer",
        Project::Check("publishes with a generated key; see its run.sh"),
    ),
    ("61-angular-component", Project::Run),
    (
        "61-decorator-delivery",
        Project::Skip("only a README over other demos"),
    ),
    (
        "62-fastapi-service",
        Project::Check("asks for permission, serves requests"),
    ),
    (
        "63-nestjs-modules",
        Project::Check("asks for permission, serves requests"),
    ),
    ("64-spring-service", Project::Run),
    (
        "65-controller-service",
        Project::Check("asks for permission, serves requests"),
    ),
    (
        "fixtures",
        Project::Skip("compiler inputs, many of them meant to fail"),
    ),
];

enum Action {
    Run,
    Check,
}

struct Case {
    /// Relative to the repository root, with `/` separators.
    path: String,
    action: Action,
}

#[test]
fn demos_and_examples_behave_as_recorded() {
    check_demos(&[]);
}

/// Optimization must not change what a program prints.
#[test]
fn demos_and_examples_behave_as_recorded_in_release_builds() {
    check_demos(&["--release"]);
}

fn check_demos(build: &[&str]) {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // Programs write lock files and packages, so they run on a copy.
    let root = std::env::temp_dir().join(format!(
        "zirk-demos{}-{}",
        build.concat(),
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    for folder in ["demo", "examples"] {
        copy_tree(&repository.join(folder), &root.join(folder));
    }

    let mut cases = cases(&root);
    if !build.is_empty() {
        // Checking does not build anything.
        cases.retain(|case| matches!(case.action, Action::Run));
    }
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(2, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(failure) = verify(&root, case, build) {
                        failures
                            .lock()
                            .unwrap()
                            .push(format!("== {}\n{failure}", case.path));
                    }
                }
            });
        }
    });

    let mut failures = failures.into_inner().unwrap();
    failures.sort();
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    let _ = fs::remove_dir_all(&root);
}

fn cases(root: &Path) -> Vec<Case> {
    let mut cases = Vec::new();
    for folder in ["demo", "examples"] {
        for name in entries(&root.join(folder)) {
            if name.ends_with(".zrk") {
                cases.push(Case {
                    path: format!("{folder}/{name}"),
                    action: Action::Run,
                });
            }
        }
    }

    let directories: BTreeSet<String> = entries(&root.join("demo"))
        .into_iter()
        .filter(|name| root.join("demo").join(name).is_dir())
        .collect();
    let listed: BTreeSet<String> = PROJECTS
        .iter()
        .map(|(name, _)| name.split('/').next().unwrap().to_owned())
        .collect();
    assert_eq!(
        directories, listed,
        "list every directory of demo/ in PROJECTS"
    );

    for (name, project) in PROJECTS {
        let action = match project {
            Project::Run => Action::Run,
            Project::Check(_reason) => Action::Check,
            Project::Skip(_reason) => continue,
        };
        cases.push(Case {
            path: format!("demo/{name}"),
            action,
        });
    }
    cases
}

fn verify(root: &Path, case: &Case, build: &[&str]) -> Result<(), String> {
    let mut directory = root.to_path_buf();
    let mut target = case.path.clone();
    if case.path == "demo/61-angular-component" {
        // The application consumes the component through its packed artifact.
        let component = root.join(&case.path);
        zirk(root, &component, &["install"])?;
        zirk(
            root,
            &component,
            &["package", "create", "--output", "component.zpkg"],
        )?;
        directory = component.join("app");
        zirk(root, &directory, &["install"])?;
        target = ".".to_owned();
    } else if root.join(&case.path).is_dir() {
        // A project builds into `build/` of the current directory, under the
        // name of its manifest, so projects running at once each need their own.
        directory = root.join(&case.path);
        target = ".".to_owned();
    }

    let command = match case.action {
        Action::Run => "run",
        Action::Check => "check",
    };
    let mut arguments = vec![command, target.as_str()];
    arguments.extend(build);
    let stdout = zirk(root, &directory, &arguments)?;
    if matches!(case.action, Action::Check) {
        return Ok(());
    }

    let name = Path::new(&case.path).file_name().unwrap();
    let recording = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/demos_expected")
        .join(Path::new(name).file_stem().unwrap());
    let expected = fs::read_to_string(&recording)
        .map_err(|error| format!("no recording at {}: {error}", recording.display()))?
        .replace("\r\n", "\n");
    let mut actual = stdout.replace("\r\n", "\n");
    if case.path == "examples/timer_runtime_probe.zrk" {
        actual = normalize_timers(&actual);
    }
    if actual == expected {
        Ok(())
    } else {
        Err(format!("expected:\n{expected}\nactual:\n{actual}"))
    }
}

/// How often `every` ticks before its scope closes, and how ticks interleave
/// with the one-shot `after`, depend on timing. A tick after the scope closed
/// stays in the output and fails the comparison.
fn normalize_timers(output: &str) -> String {
    let (open, closed) = output
        .split_once("scope closed")
        .unwrap_or((output, "\n<the scope never closed>"));
    let mut lines: Vec<&str> = open.lines().filter(|line| *line != "tick").collect();
    lines.sort_by_key(|line| *line != "after");
    lines.push("scope closed");
    format!("{}{closed}", lines.join("\n"))
}

/// Runs the compiler with no terminal and its own configuration directory, and
/// returns stdout if it succeeds.
fn zirk(root: &Path, directory: &Path, arguments: &[&str]) -> Result<String, String> {
    orphans::end_programs_if_interrupted();
    static OUTPUTS: AtomicUsize = AtomicUsize::new(0);
    let id = OUTPUTS.fetch_add(1, Ordering::Relaxed);
    // Files, not pipes, so a chatty program cannot block while being waited on.
    let stdout: PathBuf = root.join(format!("{id}.stdout"));
    let stderr: PathBuf = root.join(format!("{id}.stderr"));
    let mut child = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(arguments)
        .current_dir(directory)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .map_err(|error| error.to_string())?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break status;
        }
        if started.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("`zirk {}` timed out", arguments.join(" ")));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let read = |path| String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned();
    if status.success() {
        Ok(read(&stdout))
    } else {
        Err(format!(
            "`zirk {}` failed with {status}\n{}{}",
            arguments.join(" "),
            read(&stdout),
            read(&stderr)
        ))
    }
}

fn entries(directory: &Path) -> BTreeSet<String> {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            // Build output a local run may have left behind.
            if entry.file_name() != "target" {
                copy_tree(&entry.path(), &target);
            }
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}
