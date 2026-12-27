//! Running one compiled test program and turning what it sends into case
//! results. Every wait is bounded, and no process the program started outlives
//! it.

use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

use zirk_runtime_core::test_protocol::{self as protocol, Decoder, Record};
use zirk_sema::testing::TestCase;

use crate::test_report::{CaseReport, Failure, Samples, Status};
use crate::test_snapshot::{self, Snapshots};

/// What one case may run for when it declares no timeout, and what the program
/// may spend between cases.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// How long output is read after the program ended.
const DRAIN_LIMIT: Duration = Duration::from_secs(2);
/// Most output of each stream a report keeps per case.
const OUTPUT_LIMIT: usize = 1024 * 1024;
const OUTPUT_TRUNCATED: &str = "\n[output truncated]\n";
/// How many refused operations of a case are kept.
const DENIAL_LIMIT: usize = 100;
/// Cleanup failures of a case, its notes, and the errors of a file.
const MESSAGE_LIMIT: usize = 100;

#[derive(Clone, Copy, PartialEq)]
enum Stream {
    Channel,
    Stdout,
    Stderr,
}

enum Message {
    Data(Stream, Vec<u8>),
    End,
}

#[derive(Default)]
struct Captured {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    denials: Vec<String>,
    denials_omitted: u64,
}

impl Captured {
    /// A program that asks in a loop is refused without end.
    fn deny(&mut self, denial: String) {
        if self.denials.len() < DENIAL_LIMIT {
            self.denials.push(denial);
        } else {
            self.denials_omitted += 1;
        }
    }
}

fn keep(buffer: &mut Vec<u8>, bytes: &[u8]) {
    if buffer.len() >= OUTPUT_LIMIT {
        return;
    }
    let room = OUTPUT_LIMIT - buffer.len();
    if bytes.len() > room {
        buffer.extend_from_slice(&bytes[..room]);
        buffer.extend_from_slice(OUTPUT_TRUNCATED.as_bytes());
    } else {
        buffer.extend_from_slice(bytes);
    }
}

pub struct FileRun<'a> {
    /// How to start the program: executable, permissions and environment.
    pub command: &'a dyn Fn() -> Command,
    pub executable: &'a Path,
    pub cases: &'a [TestCase],
    pub interrupted: &'a AtomicBool,
    pub suites: &'a [String],
    pub snapshots: Option<&'a Snapshots<'a>>,
}

pub struct FileOutcome {
    /// One report per selected case, keyed by case number.
    pub cases: BTreeMap<u32, CaseReport>,
    pub error: Option<String>,
}

/// Messages a test program can make the runner keep, so their number is
/// limited as that of denials is.
#[derive(Default)]
struct Bounded {
    entries: Vec<String>,
    omitted: u64,
}

impl Bounded {
    fn push(&mut self, entry: String) {
        if self.entries.len() < MESSAGE_LIMIT {
            self.entries.push(entry);
        } else {
            self.omitted += 1;
        }
    }

    fn into_entries(mut self, what: &str) -> Vec<String> {
        if self.omitted > 0 {
            self.entries
                .push(format!("{} more {what} not listed", self.omitted));
        }
        self.entries
    }
}

struct Running {
    case: u32,
    started: Instant,
    captured: Captured,
    /// The failure of the test itself, which is the primary one.
    failure: Option<(Status, Failure)>,
    /// What releasing what it used failed with.
    cleanup: Bounded,
    snapshot: String,
    snapshots: u32,
    notes: Bounded,
    samples: Option<Samples>,
}

impl Running {
    fn new(case: u32) -> Self {
        Self {
            case,
            started: Instant::now(),
            captured: Captured::default(),
            failure: None,
            cleanup: Bounded::default(),
            snapshot: String::new(),
            snapshots: 0,
            notes: Bounded::default(),
            samples: None,
        }
    }

    /// Only the first failure of the test itself is kept as such.
    fn fail(&mut self, status: Status, failure: Failure) {
        if self.failure.is_none() {
            self.failure = Some((status, failure));
        }
    }

    /// The status and failure the case ends with, the failures of cleanup
    /// after the test's own.
    fn outcome(&mut self) -> (Status, Option<Failure>) {
        let cleanup = std::mem::take(&mut self.cleanup).into_entries("cleanup failures");
        let (status, mut failure) = match self.failure.take() {
            Some((status, failure)) => (status, Some(failure)),
            None if cleanup.is_empty() => (Status::Passed, None),
            None => (Status::Failed, None),
        };
        for message in cleanup {
            let message = format!("cleanup failed: {message}");
            let failure = failure.get_or_insert_with(Failure::default);
            if !failure.message.is_empty() {
                failure.message.push('\n');
            }
            failure.message.push_str(&message);
        }
        (status, failure)
    }
}

/// The suite whose `before_all` or `after_all` is running.
#[derive(Clone, Copy)]
enum Phase {
    Setup(u32),
    Teardown(u32),
}

/// Where one launch of the program stands.
struct Launch<'a> {
    cases: &'a [TestCase],
    pending: &'a mut VecDeque<u32>,
    reports: &'a mut BTreeMap<u32, CaseReport>,
    running: Option<Running>,
    /// Output written outside any case.
    between: Captured,
    suites: &'a [String],
    snapshots: Option<&'a Snapshots<'a>>,
    phase: Option<Phase>,
    /// What went wrong outside every case.
    errors: &'a mut Bounded,
    finished: usize,
    deadline: Instant,
}

impl Launch<'_> {
    fn captured(&mut self) -> &mut Captured {
        match &mut self.running {
            Some(running) => &mut running.captured,
            None => &mut self.between,
        }
    }

    /// Applies one record, or returns `false` when it makes no sense here.
    fn apply(&mut self, record: Record) -> bool {
        let [first, second, third, fourth] = record.fields;
        match record.kind {
            protocol::OUTPUT => keep(&mut self.captured().stdout, first.as_bytes()),
            protocol::ERROR_OUTPUT => keep(&mut self.captured().stderr, first.as_bytes()),
            protocol::DENIED => self.captured().deny(format!("{first} {second}")),
            protocol::STARTED => {
                if self.running.is_some() || !self.pending.contains(&record.case) {
                    return false;
                }
                let timeout = self.cases[record.case as usize]
                    .timeout_nanos
                    .map_or(DEFAULT_TIMEOUT, |nanos| {
                        Duration::from_nanos(nanos.max(0) as u64)
                    });
                let running = Running::new(record.case);
                self.deadline = running.started + timeout;
                self.running = Some(running);
            }
            protocol::SETUP_BEGIN
            | protocol::SETUP_END
            | protocol::SETUP_FAILED
            | protocol::TEARDOWN_BEGIN
            | protocol::TEARDOWN_END
            | protocol::TEARDOWN_FAILED => {
                let suite = self
                    .cases
                    .get(record.case as usize)
                    .and_then(|case| case.suite);
                let Some(suite) = suite.filter(|_| self.running.is_none()) else {
                    return false;
                };
                self.deadline = Instant::now() + DEFAULT_TIMEOUT;
                match record.kind {
                    protocol::SETUP_BEGIN => {
                        self.between = Captured::default();
                        self.phase = Some(Phase::Setup(suite));
                    }
                    protocol::TEARDOWN_BEGIN => self.phase = Some(Phase::Teardown(suite)),
                    protocol::SETUP_END | protocol::TEARDOWN_END => self.phase = None,
                    protocol::SETUP_FAILED => {
                        self.phase = None;
                        self.fail_suite(suite, Status::Failed, &thrown(&first, &second));
                    }
                    _ => {
                        let failed = thrown(&first, &second);
                        self.errors.push(format!(
                            "`@after_all` of suite `{}` failed: {failed}",
                            self.suites[suite as usize]
                        ));
                    }
                }
            }
            kind => {
                let denied = self.ended_by(match kind {
                    protocol::THREW => second == "E_PERMISSION_DENIED",
                    // The standard error types name the refusal so.
                    protocol::RETURNED_ERROR => first.contains("PermissionDenied"),
                    _ => false,
                });
                let cases = self.cases;
                let snapshots = self.snapshots;
                let Some(running) = self
                    .running
                    .as_mut()
                    .filter(|running| running.case == record.case)
                else {
                    return false;
                };
                match kind {
                    protocol::ENDED => {
                        let (status, failure) = running.outcome();
                        self.finish(status, failure);
                        self.deadline = Instant::now() + DEFAULT_TIMEOUT;
                    }
                    protocol::ASSERTION_FAILED => running.fail(
                        Status::Failed,
                        Failure {
                            message: first,
                            location: second,
                            actual: third,
                            expected: fourth,
                        },
                    ),
                    protocol::THREW | protocol::RETURNED_ERROR => running.fail(
                        denied,
                        Failure {
                            message: thrown(&first, &second),
                            ..Failure::default()
                        },
                    ),
                    protocol::CLEANUP_FAILED => running.cleanup.push(thrown(&first, &second)),
                    protocol::SNAPSHOT_PART => {
                        // One byte past the limit is enough to refuse it.
                        if running.snapshot.len() <= test_snapshot::SIZE_LIMIT {
                            running.snapshot.push_str(&first);
                        }
                    }
                    protocol::SNAPSHOT => {
                        let actual = std::mem::take(&mut running.snapshot);
                        running.snapshots += 1;
                        let Some(snapshots) = snapshots else {
                            return false;
                        };
                        let name = &cases[record.case as usize].snapshot;
                        compare(snapshots, name, actual, second, running);
                    }
                    protocol::SAMPLES => {
                        let Some(samples) = Samples::parse(&first, &second) else {
                            return false;
                        };
                        if running.samples.replace(samples).is_some() {
                            running.fail(
                                Status::Failed,
                                Failure {
                                    message: "a benchmark calls `measure` once".into(),
                                    ..Failure::default()
                                },
                            );
                        }
                    }
                    _ => return false,
                }
            }
        }
        true
    }

    /// Reports every case of `suite` that has not run as ended by `reason`.
    fn fail_suite(&mut self, suite: u32, status: Status, reason: &str) {
        let failed = self
            .pending
            .iter()
            .copied()
            .filter(|&case| self.cases[case as usize].suite == Some(suite))
            .collect::<Vec<_>>();
        for case in failed {
            let mut captured = Captured::default();
            captured.stdout.clone_from(&self.between.stdout);
            captured.stderr.clone_from(&self.between.stderr);
            captured.denials.clone_from(&self.between.denials);
            self.reports.insert(
                case,
                report(
                    &self.cases[case as usize],
                    status,
                    Duration::ZERO,
                    Some(Failure {
                        message: format!(
                            "`@before_all` of suite `{}` failed: {reason}",
                            self.suites[suite as usize]
                        ),
                        ..Failure::default()
                    }),
                    captured,
                ),
            );
            self.pending.retain(|&pending| pending != case);
            self.finished += 1;
        }
    }

    /// The status of a case that ended with an error: a denial is what ended
    /// it only when the runtime refused something and the error says so.
    fn ended_by(&self, permission_error: bool) -> Status {
        let refused = self
            .running
            .as_ref()
            .is_some_and(|running| !running.captured.denials.is_empty());
        if refused && permission_error {
            Status::Denied
        } else {
            Status::Failed
        }
    }

    fn finish(&mut self, status: Status, failure: Option<Failure>) {
        let Some(running) = self.running.take() else {
            return;
        };
        self.pending.retain(|&case| case != running.case);
        self.finished += 1;
        let mut report = report(
            &self.cases[running.case as usize],
            status,
            running.started.elapsed(),
            failure,
            running.captured,
        );
        report.notes = running.notes.into_entries("notes");
        report.samples = running.samples;
        self.reports.insert(running.case, report);
    }
}

/// What a thrown or returned value is reported as: a returned one has no code.
fn thrown(message: &str, code: &str) -> String {
    if code.is_empty() {
        format!("returned Error: {message}")
    } else {
        format!("uncaught {code}: {message}")
    }
}

fn compare(
    snapshots: &Snapshots<'_>,
    name: &str,
    actual: String,
    location: String,
    running: &mut Running,
) {
    let (message, expected) = match snapshots.check(name, running.snapshots, &actual) {
        test_snapshot::Outcome::Matches => return,
        test_snapshot::Outcome::Written(path, existed) => {
            let done = if existed { "updated" } else { "written" };
            running.notes.push(format!("snapshot {done}: {path}"));
            return;
        }
        test_snapshot::Outcome::Differs(stored) => {
            ("the value differs from its snapshot".to_string(), stored)
        }
        test_snapshot::Outcome::Refused(reason) => (reason, String::new()),
    };
    running.fail(
        Status::Failed,
        Failure {
            message: format!("{message} ({location})"),
            location,
            actual,
            expected,
        },
    );
}

fn report(
    case: &TestCase,
    status: Status,
    duration: Duration,
    failure: Option<Failure>,
    captured: Captured,
) -> CaseReport {
    CaseReport {
        name: case.name.clone(),
        tags: case.tags.clone(),
        status,
        duration,
        failure,
        denials: captured.denials,
        denials_omitted: captured.denials_omitted,
        stdout: String::from_utf8_lossy(&captured.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&captured.stderr).into_owned(),
        notes: Vec::new(),
        samples: None,
    }
}

/// Runs the cases numbered in `order`, starting the program again with the rest
/// after one crashes or runs out of time. No case runs twice.
pub fn run_file(run: &FileRun<'_>, order: Vec<u32>) -> Result<FileOutcome, String> {
    let mut pending: VecDeque<u32> = order.into();
    let mut reports = BTreeMap::new();
    let mut errors = Bounded::default();
    while !pending.is_empty() && !run.interrupted.load(Ordering::Relaxed) {
        let mut launch = Launch {
            cases: run.cases,
            pending: &mut pending,
            reports: &mut reports,
            running: None,
            between: Captured::default(),
            suites: run.suites,
            snapshots: run.snapshots,
            phase: None,
            errors: &mut errors,
            finished: 0,
            deadline: Instant::now() + DEFAULT_TIMEOUT,
        };
        let (status, fault) = execute(run, &mut launch)?;
        let how = fault.unwrap_or_else(|| describe(status));
        if let Some(running) = &mut launch.running {
            keep(&mut running.captured.stderr, &launch.between.stderr);
            let outcome = match &how {
                Fault::TimedOut => Status::TimedOut,
                _ => Status::Crashed,
            };
            let message = how.message();
            running.fail(
                outcome,
                Failure {
                    message: message.clone(),
                    ..Failure::default()
                },
            );
            // How the program ended outranks what the test had reported.
            let (_, failure) = running.outcome();
            let failure = failure.map(|mut failure| {
                if failure.message != message {
                    failure.message = format!("{message}\n{}", failure.message);
                }
                failure
            });
            launch.finish(outcome, failure);
        } else if let Some(phase) = launch.phase {
            let outcome = match &how {
                Fault::TimedOut => Status::TimedOut,
                _ => Status::Crashed,
            };
            match phase {
                Phase::Setup(suite) => launch.fail_suite(suite, outcome, &how.message()),
                Phase::Teardown(suite) => launch.errors.push(format!(
                    "{} in `@after_all` of suite `{}`",
                    how.message(),
                    run.suites[suite as usize]
                )),
            }
        } else if !launch.pending.is_empty() {
            if launch.finished == 0 {
                // Starting again would end the same way.
                let message = format!("{} before running any case", how.message());
                for case in std::mem::take(launch.pending) {
                    let mut captured = Captured::default();
                    captured.stdout.clone_from(&launch.between.stdout);
                    captured.stderr.clone_from(&launch.between.stderr);
                    launch.reports.insert(
                        case,
                        report(
                            &run.cases[case as usize],
                            Status::Crashed,
                            Duration::ZERO,
                            Some(Failure {
                                message: message.clone(),
                                ..Failure::default()
                            }),
                            captured,
                        ),
                    );
                }
            } else {
                launch
                    .errors
                    .push(format!("{} between two cases", how.message()));
            }
        } else if !matches!(how, Fault::Exited(0)) {
            launch.errors.push(format!(
                "{} after its cases\n{}",
                how.message(),
                String::from_utf8_lossy(&launch.between.stderr)
            ));
        }
    }
    let errors = errors.into_entries("errors");
    let error = (!errors.is_empty()).then(|| errors.join("\n"));
    Ok(FileOutcome {
        cases: reports,
        error,
    })
}

enum Fault {
    TimedOut,
    Protocol,
    Signal(i32),
    Exited(i32),
}

impl Fault {
    fn message(&self) -> String {
        match self {
            Fault::TimedOut => "the test ran out of time".into(),
            Fault::Protocol => "the test program sent a malformed result".into(),
            Fault::Signal(signal) => format!("the test program was ended by signal {signal}"),
            Fault::Exited(code) => format!("the test program exited with status {code}"),
        }
    }
}

fn describe(status: ExitStatus) -> Fault {
    match status.signal() {
        Some(signal) => Fault::Signal(signal),
        None => Fault::Exited(status.code().unwrap_or(-1)),
    }
}

fn kill_group(child: &Child) {
    // SAFETY: signals only the group this child was started as the leader of.
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
}

fn forward(mut source: impl Read + Send + 'static, stream: Stream, sink: SyncSender<Message>) {
    std::thread::spawn(move || {
        let mut buffer = [0; 8192];
        loop {
            match source.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if sink
                        .send(Message::Data(stream, buffer[..read].to_vec()))
                        .is_err()
                    {
                        return;
                    }
                }
            }
        }
        let _ = sink.send(Message::End);
    });
}

/// One launch: returns how the process ended, and why the runner ended it if
/// it did.
fn execute(
    run: &FileRun<'_>,
    launch: &mut Launch<'_>,
) -> Result<(ExitStatus, Option<Fault>), String> {
    let failed =
        |error: std::io::Error| format!("could not run `{}`: {error}", run.executable.display());
    let (channel, sender) = std::io::pipe().map_err(failed)?;
    let descriptor = sender.as_raw_fd();
    let cases = launch
        .pending
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let mut command = (run.command)();
    command
        .env(protocol::CHANNEL_VARIABLE, descriptor.to_string())
        .env(protocol::CASES_VARIABLE, cases)
        // No prompt can be answered, so the runtime refuses without asking.
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    // SAFETY: `fcntl` is async-signal-safe and only changes this descriptor in
    // the child, which inherits it; in the runner it stays close-on-exec, so
    // no other child gets it.
    unsafe {
        command.pre_exec(move || match libc::fcntl(descriptor, libc::F_SETFD, 0) {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        });
    }
    let mut child = command.spawn().map_err(failed)?;
    drop(sender);

    let (sink, messages) = mpsc::sync_channel(64);
    let mut open = 1;
    forward(channel, Stream::Channel, sink.clone());
    if let Some(stdout) = child.stdout.take() {
        open += 1;
        forward(stdout, Stream::Stdout, sink.clone());
    }
    if let Some(stderr) = child.stderr.take() {
        open += 1;
        forward(stderr, Stream::Stderr, sink.clone());
    }
    drop(sink);

    let mut decoder = Decoder::default();
    let mut fault = None;
    let mut ended: Option<(ExitStatus, Instant)> = None;
    loop {
        match messages.recv_timeout(Duration::from_millis(20)) {
            Ok(Message::Data(Stream::Stdout, bytes)) => keep(&mut launch.captured().stdout, &bytes),
            Ok(Message::Data(Stream::Stderr, bytes)) => keep(&mut launch.captured().stderr, &bytes),
            // After a bad record nothing later on the channel is trusted.
            Ok(Message::Data(Stream::Channel, bytes)) if fault.is_none() => {
                decoder.push(&bytes);
                loop {
                    match decoder.next_record() {
                        Ok(None) => break,
                        next => {
                            if !next.is_ok_and(|record| record.is_some_and(|r| launch.apply(r))) {
                                fault = Some(Fault::Protocol);
                                kill_group(&child);
                                break;
                            }
                        }
                    }
                }
            }
            Ok(Message::Data(Stream::Channel, _)) => {}
            Ok(Message::End) => open -= 1,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => open = 0,
        }
        match ended {
            None => {
                if let Some(status) = child.try_wait().map_err(failed)? {
                    // Whatever the program started goes with it.
                    kill_group(&child);
                    ended = Some((status, Instant::now() + DRAIN_LIMIT));
                } else if run.interrupted.load(Ordering::Relaxed)
                    || (fault.is_none() && Instant::now() >= launch.deadline)
                {
                    fault = Some(Fault::TimedOut);
                    kill_group(&child);
                    let _ = child.kill();
                }
            }
            Some((status, limit)) => {
                if open == 0 || Instant::now() >= limit {
                    if fault.is_none() && decoder.is_truncated() {
                        fault = Some(Fault::Protocol);
                    }
                    return Ok((status, fault));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(timeout: Duration) -> TestCase {
        TestCase {
            name: "case".into(),
            timeout_nanos: Some(timeout.as_nanos() as i64),
            ..TestCase::default()
        }
    }

    /// Runs `script` as the test program of one case. The script writes its
    /// records itself, to the descriptor the runner passes.
    fn run(script: String, timeout: Duration) -> CaseReport {
        let cases = [case(timeout)];
        let interrupted = AtomicBool::new(false);
        let command = || {
            let mut command = Command::new("/bin/bash");
            command.arg("-c").arg(&script);
            command
        };
        let mut outcome = run_file(
            &FileRun {
                command: &command,
                executable: Path::new("/bin/bash"),
                cases: &cases,
                interrupted: &interrupted,
                suites: &[],
                snapshots: None,
            },
            vec![0],
        )
        .expect("run the script");
        outcome.cases.remove(&0).expect("the case is reported")
    }

    /// Bash that writes `bytes` to the result channel.
    fn send(bytes: &[u8]) -> String {
        let escaped: String = bytes.iter().map(|byte| format!("\\x{byte:02x}")).collect();
        format!("printf '{escaped}' >&$ZIRK_TEST_CHANNEL\n")
    }

    #[test]
    fn a_case_that_runs_out_of_time_takes_its_processes_with_it() {
        let pid_file = std::env::temp_dir().join(format!("zirk-test-child-{}", std::process::id()));
        let script = format!(
            "{}sleep 30 &\necho $! > '{}'\nwait\n",
            send(&protocol::encode(protocol::STARTED, 0, ["", "", "", ""])),
            pid_file.display()
        );
        let started = Instant::now();
        let report = run(script, Duration::from_secs(1));
        assert_eq!(report.status, Status::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(20));

        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("the script wrote the pid")
            .trim()
            .parse()
            .expect("a pid");
        let _ = std::fs::remove_file(pid_file);
        // The signal is delivered at once; the process may take a moment to go.
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            // SAFETY: signal 0 only asks whether the process exists.
            unsafe { libc::kill(pid, 0) != 0 }
        });
        assert!(gone, "process {pid} outlived its test");
    }

    #[test]
    fn bytes_that_are_not_a_record_fail_the_case_and_nothing_else() {
        let started = protocol::encode(protocol::STARTED, 0, ["", "", "", ""]);
        let passed = protocol::encode(protocol::ENDED, 0, ["", "", "", ""]);
        for broken in [
            u32::MAX.to_le_bytes().to_vec(),
            protocol::encode(protocol::ENDED, 7, ["", "", "", ""]),
            passed[..passed.len() - 1].to_vec(),
        ] {
            let script = format!("{}{}", send(&started), send(&broken));
            let report = run(script, Duration::from_secs(20));
            assert_eq!(report.status, Status::Crashed, "{broken:?}");
        }
    }

    fn record(kind: u8, first: &str, second: &str) -> String {
        send(&protocol::encode(kind, 0, [first, second, "", ""]))
    }

    #[test]
    fn a_case_is_denied_only_when_the_refusal_ended_it() {
        let denial = record(protocol::DENIED, "environment.read", "HOME");
        for (kind, first, second, expected) in [
            (
                protocol::THREW,
                "refused",
                "E_PERMISSION_DENIED",
                Status::Denied,
            ),
            (
                protocol::RETURNED_ERROR,
                "PermissionDenied",
                "",
                Status::Denied,
            ),
            (
                protocol::THREW,
                "refused",
                "E_INVALID_ARGUMENT",
                Status::Failed,
            ),
            (protocol::RETURNED_ERROR, "NotFound", "", Status::Failed),
            (
                protocol::ASSERTION_FAILED,
                "PermissionDenied",
                "",
                Status::Failed,
            ),
        ] {
            let script = format!(
                "{}{denial}{}{}",
                record(protocol::STARTED, "", ""),
                record(kind, first, second),
                record(protocol::ENDED, "", "")
            );
            let report = run(script, Duration::from_secs(20));
            assert_eq!(report.status, expected, "{kind} {first} {second}");
            assert_eq!(report.denials, ["environment.read HOME"]);
        }
    }

    #[test]
    fn refusals_without_end_are_counted_and_not_kept() {
        let script = format!(
            "{}for i in {{1..250}}; do {}done\n{}",
            record(protocol::STARTED, "", ""),
            record(protocol::DENIED, "environment.read", "HOME"),
            record(protocol::ENDED, "", "")
        );
        let report = run(script, Duration::from_secs(20));
        assert_eq!(report.status, Status::Passed);
        assert_eq!(report.denials.len(), DENIAL_LIMIT);
        assert_eq!(report.denials_omitted, 250 - DENIAL_LIMIT as u64);
    }

    #[test]
    fn messages_a_program_can_repeat_are_limited() {
        let mut messages = Bounded::default();
        for number in 0..250 {
            messages.push(number.to_string());
        }
        let entries = messages.into_entries("notes");
        assert_eq!(entries.len(), MESSAGE_LIMIT + 1);
        assert_eq!(entries[MESSAGE_LIMIT], "150 more notes not listed");
    }
}
