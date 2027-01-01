//! The limits are what protect the machine, so they are tested first: with
//! shell commands for the runner itself and with Zirk programs for each engine.

#![cfg(unix)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use zirk_fuzz::engines::{Config, Engine, Outcome, Stage, run_all};
use zirk_fuzz::process::{Ending, Invocation, Limits, supervise};

fn shell(script: &str) -> Invocation {
    Invocation {
        program: PathBuf::from("/bin/sh"),
        args: vec![OsString::from("-c"), OsString::from(script)],
    }
}

fn limits() -> Limits {
    Limits {
        time: Duration::from_secs(5),
        memory: 256 << 20,
        output: 64 << 10,
    }
}

/// Processes whose command line contains `marker`.
fn running(marker: &str) -> Vec<String> {
    let listed = Command::new("ps")
        .args(["-axww", "-o", "command="])
        .output()
        .expect("list processes");
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter(|line| line.contains(marker))
        .map(str::to_owned)
        .collect()
}

fn run_shell(script: &str, limits: Limits) -> (Ending, usize, u64) {
    let finished = supervise(&shell(script), limits, None).expect("run the shell");
    (
        finished.ending,
        finished.stdout.len() + finished.stderr.len(),
        finished.peak_memory,
    )
}

#[test]
fn a_loop_ends_at_the_time_limit_with_its_descendants() {
    let marker = format!("zirk-fuzz-test-time-{}", std::process::id());
    let limits = Limits {
        time: Duration::from_millis(600),
        ..limits()
    };
    let script = format!("sh -c 'while :; do :; done' {marker} & while :; do :; done");
    let started = Instant::now();
    let (ending, _, _) = run_shell(&script, limits);
    assert_eq!(ending, Ending::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(running(&marker), Vec::<String>::new());
}

#[test]
fn memory_of_the_whole_tree_is_limited() {
    let marker = format!("zirk-fuzz-test-memory-{}", std::process::id());
    // Two processes that grow without end, neither of them the direct child.
    let grow = "perl -e 'my @kept; push @kept, \"x\" x 1000000 while 1'";
    let script = format!("{grow} {marker} & {grow} {marker} & wait");
    let (ending, _, peak) = run_shell(&script, limits());
    assert_eq!(ending, Ending::MemoryExceeded);
    assert!(peak > 256 << 20, "{peak}");
    assert!(peak < 1 << 30, "sampling let the tree reach {peak} bytes");
    assert_eq!(running(&marker), Vec::<String>::new());
}

#[test]
fn endless_output_is_cut_off() {
    let (ending, kept, _) = run_shell("while :; do echo spam spam spam; done", limits());
    assert_eq!(ending, Ending::OutputExceeded);
    assert!(kept <= 64 << 10, "{kept}");
}

#[test]
fn a_crash_is_reported_and_leftovers_are_ended() {
    let marker = format!("zirk-fuzz-test-left-{}", std::process::id());
    let script = format!("sh -c 'sleep 30; :' {marker} >/dev/null 2>&1 & kill -SEGV $$");
    let (ending, _, _) = run_shell(&script, limits());
    assert_eq!(ending, Ending::Signaled(11));
    assert_eq!(running(&marker), Vec::<String>::new());
}

fn tool() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zirk-fuzz"))
}

fn case(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/cases")
        .join(name);
    std::fs::read_to_string(path).expect("read the prepared case")
}

fn config() -> Config {
    let mut config = Config::new(tool());
    config.run = limits();
    config
}

fn outcomes(name: &str, config: &Config) -> [Outcome; 3] {
    let outcomes = run_all(config, &case(name), None).unwrap_or_else(|error| {
        panic!("{error}\nbuild the runtime first: cargo build -p zirk-runtime")
    });
    assert_eq!(
        outcomes.iter().map(|o| o.0).collect::<Vec<_>>(),
        Engine::ALL
    );
    outcomes
        .into_iter()
        .map(|(_, outcome)| outcome)
        .collect::<Vec<_>>()
        .try_into()
        .expect("three engines")
}

#[test]
fn a_looping_program_is_stopped_in_every_engine() {
    let mut config = config();
    config.run.time = Duration::from_secs(2);
    let [interpreter, default, release] = outcomes("loop.zrk", &config);
    // The interpreter has its own instruction limit, which may come first.
    assert!(
        matches!(
            interpreter,
            Outcome::Unsupported(_) | Outcome::TimedOut(Stage::Run)
        ),
        "{interpreter:?}"
    );
    assert_eq!(default, Outcome::TimedOut(Stage::Run));
    // An optimized build may remove an empty loop's work, but not the loop.
    assert_eq!(release, Outcome::TimedOut(Stage::Run));
}

#[test]
fn a_program_that_allocates_without_end_is_stopped() {
    let mut config = config();
    config.run.time = Duration::from_secs(60);
    config.run.memory = 128 << 20;
    let [interpreter, default, release] = outcomes("allocate.zrk", &config);
    assert!(
        matches!(
            interpreter,
            Outcome::Unsupported(_) | Outcome::MemoryExceeded(Stage::Run)
        ),
        "{interpreter:?}"
    );
    assert_eq!(default, Outcome::MemoryExceeded(Stage::Run));
    assert_eq!(release, Outcome::MemoryExceeded(Stage::Run));
}

#[test]
fn a_program_that_prints_without_end_is_stopped() {
    let [interpreter, default, release] = outcomes("print.zrk", &config());
    assert!(
        matches!(
            interpreter,
            Outcome::Unsupported(_) | Outcome::OutputExceeded(Stage::Run)
        ),
        "{interpreter:?}"
    );
    assert_eq!(default, Outcome::OutputExceeded(Stage::Run));
    assert_eq!(release, Outcome::OutputExceeded(Stage::Run));
}

#[test]
fn a_fatal_error_is_the_same_failure_in_every_engine() {
    let all = outcomes("crash.zrk", &config());
    for outcome in &all {
        let Outcome::Ran { stdout, exit } = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(stdout, "before\n");
        assert_eq!(exit.status, 70);
        assert_eq!(exit.failure.as_deref(), Some("index out of bounds"));
    }
}

#[test]
fn a_runner_prefix_wraps_every_process() {
    let marker = std::env::temp_dir().join(format!("zirk-fuzz-test-prefix-{}", std::process::id()));
    let mut config = config();
    // Records each command it is given, then runs it.
    config.prefix = vec![
        "/bin/sh".into(),
        "-c".into(),
        format!("echo \"$0\" >> {}; exec \"$0\" \"$@\"", marker.display()),
    ];
    let all = outcomes("crash.zrk", &config);
    assert!(
        all.iter()
            .all(|outcome| matches!(outcome, Outcome::Ran { .. }))
    );
    let recorded = std::fs::read_to_string(&marker).expect("the prefix ran");
    std::fs::remove_file(&marker).expect("remove the record");
    // The interpreter, two compilations, and two executables.
    assert_eq!(recorded.lines().count(), 5, "{recorded}");
}

/// Waits for a condition of another process, within a bound.
fn eventually(what: &str, mut ready: impl FnMut() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(60), "no {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Every file and directory below `root`.
fn files_below(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                pending.push(entry.path());
            }
            found.push(entry.path());
        }
    }
    found
}

fn interrupted_run(signal: libc::c_int) {
    // Every temporary file and compiled program of this run is below `root`.
    let root = std::env::temp_dir().join(format!(
        "zirk-fuzz-test-signal-{}-{signal}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).expect("create the temporary root");
    let marker = root.to_str().expect("a printable path").to_owned();
    let case = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/loop.zrk");
    let mut child = Command::new(tool())
        .args(["run", "--run-seconds", "60", "--run-mb", "256"])
        .arg(case)
        .env("TMPDIR", &root)
        .stdout(Stdio::null())
        .spawn()
        .expect("start the tool");
    // The program itself: the linker and the guard also name it, and between
    // two guards nobody is left to clean up after a killed tool.
    eventually("compiled program running", || {
        running(&marker)
            .iter()
            .any(|line| line.starts_with(&marker) && line.ends_with("/default/program"))
    });
    // SAFETY: the child has not been reaped.
    unsafe { libc::kill(child.id() as libc::pid_t, signal) };
    let status = child.wait().expect("wait for the tool");
    assert!(!status.success());
    eventually("end of every process", || running(&marker).is_empty());
    let started = Instant::now();
    loop {
        let left = files_below(&root);
        if left.is_empty() {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "left behind: {left:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::remove_dir(&root).expect("remove the temporary root");
}

#[test]
fn an_interrupted_tool_leaves_no_process_or_file() {
    interrupted_run(libc::SIGINT);
}

#[test]
fn a_killed_tool_leaves_no_process_or_file() {
    interrupted_run(libc::SIGKILL);
}
