//! `Signals.shutdown_events()` with real signals sent to compiled programs.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const HEADER: &str = "import { stdout } from std.io;\n\
    import { Signals, Signal } from std.system;\n\n\
    fn announce(): Void {\n    Timer.sleep(100ms);\n    stdout.println(\"ready\");\n}\n\n\
    fn work(): Void {\n    try {\n        Timer.sleep(30s);\n    } finally {\n        stdout.println(\"worker stopped\");\n    }\n}\n\n";

/// An observer that reports its event, then needs some time to clean up.
const CLEANS_UP: &str = "fn observe(name: String): Void {\n\
    for signal in Signals.shutdown_events() {\n\
        match signal {\n\
            Signal.Interrupt => stdout.println(name + \" interrupt\");\n\
            Signal.Terminate => stdout.println(name + \" terminate\");\n\
        }\n\
        Timer.sleep(400ms);\n\
        stdout.println(name + \" cleaned up\");\n\
    }\n\
    Timer.sleep(30s);\n\
    stdout.println(\"not reached\");\n\
}\n\n\
concurrent {\n    spawn observe(\"one\");\n    spawn observe(\"two\");\n    spawn work();\n    spawn announce();\n}\n";

struct Ended {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    after_signal: Duration,
}

fn project(name: &str, body: &str) -> (PathBuf, PathBuf) {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("signals_{name}"));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join(format!("{name}.zrk"));
    std::fs::write(&file, format!("{HEADER}{body}")).unwrap();
    (directory, file)
}

fn compiled(name: &str, body: &str) -> Command {
    let (directory, file) = project(name, body);
    let built = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg("build")
        .arg(&file)
        .current_dir(&directory)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    Command::new(directory.join("build").join(name))
}

fn send(signal: &str, target: &str) {
    assert!(
        Command::new("kill")
            .args(["-s", signal, "--", target])
            .status()
            .unwrap()
            .success()
    );
}

/// Starts the program, waits for `ready`, sends the signals half a second
/// apart and waits for the end.
fn signalled(mut command: Command, signals: &[&str], whole_group: bool) -> Ended {
    if whole_group {
        command.process_group(0);
    }
    let mut child: Child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap());
    let mut stdout = String::new();
    while !stdout.ends_with("ready\n") {
        assert_ne!(lines.read_line(&mut stdout).unwrap(), 0, "ended: {stdout}");
    }
    let target = if whole_group {
        format!("-{}", child.id())
    } else {
        child.id().to_string()
    };
    let started = Instant::now();
    for (index, signal) in signals.iter().enumerate() {
        if index > 0 {
            std::thread::sleep(Duration::from_millis(500));
        }
        send(signal, &target);
    }
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the program did not end: {stdout}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let after_signal = started.elapsed();
    lines.read_to_string(&mut stdout).unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    Ended {
        code: status.code(),
        stdout,
        stderr,
        after_signal,
    }
}

#[track_caller]
fn assert_lines(ended: &Ended, expected: &[&str]) {
    for line in expected {
        assert!(
            ended.stdout.lines().any(|found| found == *line),
            "missing `{line}`:\n{}\n{}",
            ended.stdout,
            ended.stderr
        );
    }
    assert!(!ended.stdout.contains("not reached"), "{}", ended.stdout);
}

/// Well inside the five seconds of grace.
const SOON: Duration = Duration::from_secs(3);

#[test]
fn every_observer_receives_the_signal_and_finishes_its_cleanup() {
    for (name, signal, word) in [
        ("interrupt", "INT", "interrupt"),
        ("terminate", "TERM", "terminate"),
    ] {
        let ended = signalled(compiled(name, CLEANS_UP), &[signal], false);
        assert_lines(
            &ended,
            &[
                "worker stopped",
                &format!("one {word}"),
                &format!("two {word}"),
                "one cleaned up",
                "two cleaned up",
            ],
        );
        assert!(ended.after_signal < SOON, "{:?}", ended.after_signal);
    }
}

/// A terminal signals the whole group, and `zirk run` forwards what it gets:
/// both together are one request.
#[test]
fn one_interrupt_under_zirk_run_is_one_request() {
    let (directory, file) = project("under_run", CLEANS_UP);
    let mut command = Command::new(env!("CARGO_BIN_EXE_zirk"));
    command.arg("run").arg(&file).current_dir(&directory);
    let ended = signalled(command, &["INT"], true);
    assert_lines(&ended, &["one cleaned up", "two cleaned up"]);
}

#[test]
fn leaving_the_loop_releases_the_task() {
    let body = "fn breaks(): Void {\n\
        for signal in Signals.shutdown_events() {\n        break;\n    }\n\
        Timer.sleep(30s);\n    stdout.println(\"not reached\");\n}\n\n\
        fn returns(): Void {\n    first();\n\
        Timer.sleep(30s);\n    stdout.println(\"not reached\");\n}\n\n\
        fn first(): Void {\n\
        for signal in Signals.shutdown_events() {\n        return;\n    }\n}\n\n\
        fn fails(): Void {\n    try {\n\
        for signal in Signals.shutdown_events() {\n\
            throw InvalidArgumentError(\"inside\");\n        }\n\
        } catch InvalidArgumentError(error) {\n        stdout.println(\"caught\");\n    }\n\
        Timer.sleep(30s);\n    stdout.println(\"not reached\");\n}\n\n\
        concurrent {\n    spawn breaks();\n    spawn returns();\n    spawn fails();\n    spawn announce();\n}\n";
    let ended = signalled(compiled("leaving", body), &["INT"], false);
    // Each would sleep until the grace ran out if it still held the shutdown.
    assert_lines(&ended, &[]);
    assert!(ended.after_signal < SOON, "{:?}", ended.after_signal);
}

#[test]
fn what_an_observer_starts_is_cancelled_like_the_rest() {
    let body = "fn observe(): Void {\n\
        for signal in Signals.shutdown_events() {\n\
            concurrent {\n            spawn work();\n        }\n\
            stdout.println(\"observer done\");\n    }\n}\n\n\
        concurrent {\n    spawn observe();\n    spawn announce();\n}\n";
    let ended = signalled(compiled("children", body), &["INT"], false);
    // The child waits thirty seconds unless the shutdown cancels it.
    assert_lines(&ended, &["observer done"]);
    assert!(ended.after_signal < SOON, "{:?}", ended.after_signal);
}

const STUCK: &str = "fn observe(): Void {\n\
    for signal in Signals.shutdown_events() {\n\
        while true {\n            Timer.sleep(20ms);\n        }\n    }\n}\n\n\
    concurrent {\n    spawn observe();\n    spawn work();\n    spawn announce();\n}\n";

#[test]
fn a_stuck_observer_lasts_no_longer_than_the_grace() {
    let ended = signalled(compiled("stuck", STUCK), &["INT"], false);
    assert_lines(&ended, &["worker stopped"]);
    assert_eq!(ended.code, Some(124), "{}", ended.stderr);
    assert!(
        ended.after_signal >= Duration::from_secs(4) && ended.after_signal < Duration::from_secs(9),
        "{:?}",
        ended.after_signal
    );
}

#[test]
fn a_second_signal_forces_the_exit() {
    let ended = signalled(compiled("forced", STUCK), &["INT", "TERM"], false);
    assert_eq!(ended.code, Some(124), "{}", ended.stderr);
    assert!(ended.after_signal < SOON, "{:?}", ended.after_signal);
}

#[test]
fn an_observer_that_throws_ends_with_its_failure() {
    let body = "fn observe(): Void throws InvalidArgumentError {\n\
        for signal in Signals.shutdown_events() {\n\
            throw InvalidArgumentError(\"observer failed\");\n    }\n}\n\n\
        try {\n    concurrent {\n        spawn observe();\n        spawn work();\n        spawn announce();\n    }\n\
        } catch InvalidArgumentError(error) {\n    stdout.println(error.message());\n}\n";
    let ended = signalled(compiled("throwing", body), &["INT"], false);
    assert_lines(&ended, &["worker stopped"]);
    assert!(ended.after_signal < SOON, "{:?}", ended.after_signal);
}

#[test]
fn a_program_that_only_waits_for_the_signal_is_not_a_deadlock() {
    let body = "announce();\n\
        for signal in Signals.shutdown_events() {\n    stdout.println(\"received\");\n}\n";
    // `announce` returns before the loop starts waiting.
    let mut command = compiled("waiting", body);
    command.env_remove("ZIRK_RUNTIME_DIAGNOSTIC_JSON");
    let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(1000));
    assert!(
        child.try_wait().unwrap().is_none(),
        "ended without a signal"
    );
    send("TERM", &child.id().to_string());
    let output = child.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("received"));
}

#[test]
fn a_program_without_observers_is_cancelled_by_the_first_signal() {
    let body = "concurrent {\n    spawn work();\n    spawn announce();\n}\n";
    let ended = signalled(compiled("unobserved", body), &["INT"], false);
    assert_lines(&ended, &["worker stopped"]);
    assert!(ended.after_signal < SOON, "{:?}", ended.after_signal);
}
