//! Runs one program in the interpreter, the default build, and the release
//! build, each step in a limited child process.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::child::Status;
use crate::faults::Fault;
use crate::process::{Ending, Finished, Invocation, Limits, interrupted};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Interpreter,
    Default,
    Release,
}

impl Engine {
    pub const ALL: [Engine; 3] = [Engine::Interpreter, Engine::Default, Engine::Release];

    pub fn name(self) -> &'static str {
        match self {
            Engine::Interpreter => "interpreter",
            Engine::Default => "default build",
            Engine::Release => "release build",
        }
    }
}

/// Which part of an engine was running when a limit was reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// The compiler, or the interpreter together with the frontend.
    Compile,
    Run,
}

/// How a program that ran ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exit {
    /// The exit status, or the negated signal number.
    pub status: i32,
    /// The kind of runtime failure, when the program reported one.
    pub failure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Ran { stdout: String, exit: Exit },
    Rejected(String),
    InvalidIr(String),
    Crash(String),
    Unsupported(String),
    TimedOut(Stage),
    MemoryExceeded(Stage),
    OutputExceeded(Stage),
}

#[derive(Debug, Clone)]
pub struct Config {
    /// The `zirk-fuzz` executable, used for the limited child processes.
    pub tool: PathBuf,
    /// Wrapped around every child process.
    pub prefix: Vec<String>,
    pub compile: Limits,
    pub run: Limits,
}

impl Config {
    pub fn new(tool: PathBuf) -> Self {
        Self {
            tool,
            prefix: Vec::new(),
            compile: Limits {
                time: Duration::from_secs(60),
                memory: 1 << 30,
                output: 1 << 20,
            },
            run: Limits {
                time: Duration::from_secs(10),
                memory: 512 << 20,
                output: 1 << 20,
            },
        }
    }
}

/// An error that says nothing about the program under test.
#[derive(Debug)]
pub enum Error {
    Interrupted,
    Infrastructure(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Interrupted => f.write_str("interrupted"),
            Error::Infrastructure(detail) => f.write_str(detail),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Infrastructure(error.to_string())
    }
}

/// A private temporary directory, removed when dropped.
#[derive(Debug)]
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new() -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "zirk-fuzz-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const HEADER: &str = "@@guard";

/// The body of the `__guard` process: it limits one child and reports on
/// standard output. It is separate from the tool, so that the limits still
/// hold, and the tree is still ended, if the tool itself is killed.
#[cfg_attr(not(unix), allow(unused_variables))]
pub fn guard(limits: Limits, parent: u32, scratch: &Path, invocation: &Invocation) -> i32 {
    use std::io::Write;
    crate::process::watch_interrupts();
    let finished = crate::process::supervise(invocation, limits, Some(parent));
    #[cfg(unix)]
    if std::os::unix::process::parent_id() != parent {
        let _ = std::fs::remove_dir_all(scratch);
    }
    let finished = match finished {
        Ok(finished) => finished,
        Err(error) => {
            eprintln!(
                "zirk-fuzz: cannot run {}: {error}",
                invocation.program.display()
            );
            return 1;
        }
    };
    let mut out = std::io::stdout().lock();
    let written = writeln!(
        out,
        "{HEADER} {} {} {}",
        finished.ending.encode(),
        finished.peak_memory,
        finished.stdout.len()
    )
    .and_then(|()| out.write_all(&finished.stdout))
    .and_then(|()| out.write_all(&finished.stderr))
    .and_then(|()| out.flush());
    i32::from(written.is_err())
}

fn parse_report(report: &[u8]) -> Option<Finished> {
    let end = report.iter().position(|&byte| byte == b'\n')?;
    let header = std::str::from_utf8(&report[..end]).ok()?;
    let fields: Vec<&str> = header.split(' ').collect();
    let [HEADER, kind, value, peak, length] = fields[..] else {
        return None;
    };
    let body = &report[end + 1..];
    let length: usize = length.parse().ok()?;
    Some(Finished {
        ending: Ending::decode(kind, value.parse().ok()?)?,
        stdout: body.get(..length)?.to_vec(),
        stderr: body.get(length..)?.to_vec(),
        peak_memory: peak.parse().ok()?,
    })
}

/// Runs one program under `limits` through a guard process.
pub fn limited(
    config: &Config,
    limits: Limits,
    scratch: &Path,
    program: &Path,
    args: Vec<OsString>,
) -> Result<Finished, Error> {
    if interrupted() {
        return Err(Error::Interrupted);
    }
    let mut command = Command::new(&config.tool);
    command
        .arg("__guard")
        .arg(limits.time.as_millis().to_string())
        .arg(limits.memory.to_string())
        .arg(limits.output.to_string())
        .arg(std::process::id().to_string())
        .arg(scratch)
        .args(&config.prefix)
        .arg(program)
        .args(args)
        // A linker that is killed cannot remove its own temporary files.
        .env("TMPDIR", scratch)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut child = command.spawn()?;
    let mut pipe = child.stdout.take().expect("piped stdout");
    let reader = std::thread::spawn(move || {
        let mut report = Vec::new();
        pipe.read_to_end(&mut report).map(|_| report)
    });
    let mut signalled = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if interrupted() && !signalled {
            signalled = true;
            #[cfg(unix)]
            // SAFETY: the guard has not been reaped, so the id is still its.
            unsafe {
                libc::kill(child.id() as libc::pid_t, libc::SIGTERM)
            };
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let report = reader
        .join()
        .map_err(|_| Error::Infrastructure("the guard reader failed".into()))??;
    if interrupted() {
        return Err(Error::Interrupted);
    }
    let mut finished = parse_report(&report)
        .ok_or_else(|| Error::Infrastructure(format!("the guard failed: {status}")))?;
    if finished.ending == Ending::Interrupted {
        return Err(Error::Interrupted);
    }
    if finished.ending == Ending::Unmeasured {
        return Err(Error::Infrastructure(format!(
            "cannot measure the memory of {}, so its limit cannot be enforced",
            program.display()
        )));
    }
    if !config.prefix.is_empty() {
        // The shared machine's turn script writes its own notes to stdout.
        finished.stdout = String::from_utf8_lossy(&finished.stdout)
            .split_inclusive('\n')
            .filter(|line| !line.starts_with("[turn] "))
            .collect::<String>()
            .into_bytes();
    }
    Ok(finished)
}

fn limit_outcome(finished: &Finished, stage: Stage) -> Option<Outcome> {
    Some(match finished.ending {
        Ending::TimedOut => Outcome::TimedOut(stage),
        Ending::MemoryExceeded => Outcome::MemoryExceeded(stage),
        Ending::OutputExceeded => Outcome::OutputExceeded(stage),
        _ => return None,
    })
}

fn status_of(ending: Ending) -> i32 {
    match ending {
        Ending::Exited(code) => code,
        Ending::Signaled(signal) => -signal,
        _ => i32::MIN,
    }
}

/// The kind of failure in a `fatal error:` report, the same for every engine.
///
/// One difference is by design: a native build reports an exception that
/// leaves the program with a fixed text, while the interpreter names its
/// category, so those categories are folded together.
pub fn failure_kind(stderr: &str) -> Option<String> {
    let report = stderr
        .lines()
        .find_map(|line| line.strip_prefix("fatal error: "))?;
    let lower = report.to_ascii_lowercase();
    let kind = if lower.contains("out of bounds") || lower.contains("outofbounds") {
        "index out of bounds"
    } else if lower.contains("escaped `main` uncaught")
        || lower.contains("arithmetic")
        || lower.contains("overflow")
        || lower.contains("division")
        || lower.contains("throwable")
    {
        "uncaught or arithmetic failure"
    } else {
        return Some(lower);
    };
    Some(kind.to_owned())
}

fn ran(finished: &Finished) -> Outcome {
    let stderr = String::from_utf8_lossy(&finished.stderr);
    Outcome::Ran {
        stdout: String::from_utf8_lossy(&finished.stdout).into_owned(),
        exit: Exit {
            status: status_of(finished.ending),
            failure: failure_kind(&stderr),
        },
    }
}

fn crash_text(finished: &Finished) -> String {
    let stderr = String::from_utf8_lossy(&finished.stderr);
    let text = stderr
        .find("panicked at")
        .map_or(stderr.as_ref(), |start| &stderr[start..]);
    let first: Vec<&str> = text.lines().take(3).collect();
    format!("status {}: {}", status_of(finished.ending), first.join(" "))
}

/// What a child that stopped before running the program reported.
fn refusal(finished: &Finished) -> Result<Outcome, Error> {
    Ok(
        match Status::parse(&String::from_utf8_lossy(&finished.stderr)) {
            Some(Status::Rejected(detail)) => Outcome::Rejected(detail),
            Some(Status::InvalidIr(detail)) => Outcome::InvalidIr(detail),
            Some(Status::Unsupported(detail)) => Outcome::Unsupported(detail),
            Some(Status::Internal(detail)) => Outcome::Crash(detail),
            Some(Status::Infrastructure(detail)) => return Err(Error::Infrastructure(detail)),
            _ => Outcome::Crash(crash_text(finished)),
        },
    )
}

/// The interpreter's outcome and, with a fault, the number of its sites.
pub fn interpret(
    config: &Config,
    scratch: &Path,
    source: &Path,
    fault: Option<Fault>,
) -> Result<(Outcome, usize), Error> {
    let mut args: Vec<OsString> = vec!["__interp".into(), source.into()];
    if let Some(fault) = fault {
        args.push(fault.to_string().into());
    }
    let limits = Limits {
        time: config.compile.time,
        memory: config.compile.memory,
        output: config.run.output,
    };
    let finished = limited(config, limits, scratch, &config.tool, args)?;
    let stderr = String::from_utf8_lossy(&finished.stderr).into_owned();
    let marked: Vec<Status> = stderr.lines().filter_map(Status::parse).collect();
    let sites = marked
        .iter()
        .find_map(|status| match status {
            Status::Sites(sites) => Some(*sites),
            _ => None,
        })
        .unwrap_or(0);
    let outcome = if let Some(outcome) = limit_outcome(&finished, Stage::Run) {
        outcome
    } else if marked.last() == Some(&Status::Ran) {
        ran(&finished)
    } else {
        refusal(&finished)?
    };
    Ok((outcome, sites))
}

/// Builds `source` and runs the executable.
pub fn native(
    config: &Config,
    scratch: &Path,
    source: &Path,
    release: bool,
) -> Result<Outcome, Error> {
    let output_dir = scratch.join(if release { "release" } else { "default" });
    let mut args: Vec<OsString> = vec!["__compile".into(), source.into(), (&output_dir).into()];
    if release {
        args.push("--release".into());
    }
    let built = limited(config, config.compile, scratch, &config.tool, args)?;
    if let Some(outcome) = limit_outcome(&built, Stage::Compile) {
        return Ok(outcome);
    }
    let status = Status::parse(&String::from_utf8_lossy(&built.stderr));
    if status != Some(Status::Built) || built.ending != Ending::Exited(0) {
        return refusal(&built);
    }
    let stem = source.file_stem().unwrap_or_default();
    let executable = output_dir.join(stem);
    let finished = limited(config, config.run, scratch, &executable, Vec::new())?;
    Ok(limit_outcome(&finished, Stage::Run).unwrap_or_else(|| ran(&finished)))
}

/// Runs a program in all three engines. A `fault` changes what the
/// interpreter runs.
pub fn run_all(
    config: &Config,
    source_text: &str,
    fault: Option<Fault>,
) -> Result<Vec<(Engine, Outcome)>, Error> {
    let scratch = Scratch::new()?;
    let source = scratch.path().join("program.zrk");
    std::fs::write(&source, source_text)?;
    Ok(vec![
        (
            Engine::Interpreter,
            interpret(config, scratch.path(), &source, fault)?.0,
        ),
        (
            Engine::Default,
            native(config, scratch.path(), &source, false)?,
        ),
        (
            Engine::Release,
            native(config, scratch.path(), &source, true)?,
        ),
    ])
}

/// Asks the checker alone about a program: `None` when it is accepted.
pub fn check(config: &Config, source_text: &str) -> Result<Option<Outcome>, Error> {
    let scratch = Scratch::new()?;
    let source = scratch.path().join("program.zrk");
    std::fs::write(&source, source_text)?;
    let args: Vec<OsString> = vec!["__check".into(), source.into()];
    let finished = limited(config, config.compile, scratch.path(), &config.tool, args)?;
    if let Some(outcome) = limit_outcome(&finished, Stage::Compile) {
        return Ok(Some(outcome));
    }
    if Status::parse(&String::from_utf8_lossy(&finished.stderr)) == Some(Status::Accepted) {
        return Ok(None);
    }
    refusal(&finished).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stopped(status: i32, stderr: &str) -> Outcome {
        refusal(&Finished {
            ending: Ending::Exited(status),
            stdout: Vec::new(),
            stderr: stderr.into(),
            peak_memory: 0,
        })
        .expect("not an infrastructure error")
    }

    #[test]
    fn a_child_that_stopped_is_classified() {
        let crash = stopped(101, "thread 'main' panicked at lower.rs:5:1:\nno type\n");
        assert!(
            matches!(&crash, Outcome::Crash(detail) if detail.contains("lower.rs:5:1")),
            "{crash:?}"
        );
        let invalid = stopped(1, "@@zirk-fuzz invalid-ir E0508\n");
        assert_eq!(invalid, Outcome::InvalidIr("E0508".into()));
    }

    #[test]
    fn a_toolchain_problem_is_not_a_finding() {
        let finished = Finished {
            ending: Ending::Exited(1),
            stdout: Vec::new(),
            stderr: b"@@zirk-fuzz infrastructure E0504\n".to_vec(),
            peak_memory: 0,
        };
        assert!(matches!(refusal(&finished), Err(Error::Infrastructure(_))));
    }
}
