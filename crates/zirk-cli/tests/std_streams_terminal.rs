//! Suspending standard streams and `std.terminal`, run as compiled programs
//! against pipes and against a pseudo-terminal of their own. No test reads or
//! changes the terminal of the host running it.
#![cfg(unix)]

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(30);

fn build(name: &str, source: &str) -> PathBuf {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("streams_{name}"));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("main.zrk"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(["build", "main.zrk"])
        .current_dir(&directory)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    directory.join("build").join("main")
}

/// What a child has written so far, filled by a reader thread.
#[derive(Clone, Default)]
struct Transcript(Arc<Mutex<Vec<u8>>>);

impl Transcript {
    fn follow(&self, mut source: impl Read + Send + 'static) -> std::thread::JoinHandle<()> {
        let bytes = self.0.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            // A pseudo-terminal reports an error, not an end, once closed.
            while let Ok(count @ 1..) = source.read(&mut chunk) {
                bytes.lock().unwrap().extend_from_slice(&chunk[..count]);
            }
        })
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).replace("\r\n", "\n")
    }

    fn wait_for(&self, needle: &str) -> String {
        let deadline = Instant::now() + LIMIT;
        loop {
            let text = self.text();
            if text.contains(needle) {
                return text;
            }
            assert!(Instant::now() < deadline, "no {needle:?} in {text:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn wait(child: &mut Child) -> std::process::ExitStatus {
    let deadline = Instant::now() + LIMIT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("the program did not finish");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A pseudo-terminal that outlives the program using it, so that the mode the
/// program leaves behind can be read.
struct Pty {
    master: std::fs::File,
    terminal: OwnedFd,
}

impl Pty {
    fn open() -> Self {
        let mut master = -1;
        let mut terminal = -1;
        let mut size = libc::winsize {
            ws_row: 24,
            ws_col: 80,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: two writable descriptors and a window size.
        let status = unsafe {
            libc::openpty(
                &mut master,
                &mut terminal,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut size,
            )
        };
        assert_eq!(status, 0, "openpty");
        // SAFETY: both descriptors were just opened and are owned here.
        unsafe {
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(terminal, libc::F_SETFD, libc::FD_CLOEXEC);
            Self {
                master: std::fs::File::from_raw_fd(master),
                terminal: OwnedFd::from_raw_fd(terminal),
            }
        }
    }

    /// The parts of the mode raw input changes.
    fn mode(&self) -> (libc::tcflag_t, libc::tcflag_t, libc::tcflag_t) {
        // SAFETY: a terminal descriptor and writable storage.
        unsafe {
            let mut mode: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(self.terminal.as_raw_fd(), &mut mode), 0);
            (mode.c_iflag, mode.c_oflag, mode.c_lflag & !libc::PENDIN)
        }
    }

    fn is_raw(&self) -> bool {
        self.mode().2 & (libc::ICANON | libc::ECHO | libc::ISIG) == 0
    }

    fn spawn(&self, program: &PathBuf, environment: &[(&str, &str)]) -> (Child, Transcript) {
        let stream = || Stdio::from(self.terminal.try_clone().unwrap());
        let child = Command::new(program)
            .env_remove("NO_COLOR")
            .env_remove("COLORTERM")
            .env("TERM", "xterm-256color")
            .envs(environment.iter().copied())
            .stdin(stream())
            .stdout(stream())
            .stderr(stream())
            .spawn()
            .unwrap();
        let output = Transcript::default();
        output.follow(self.master.try_clone().unwrap());
        (child, output)
    }

    fn send(&mut self, bytes: &[u8]) {
        self.master.write_all(bytes).unwrap();
    }
}

fn signal(child: &Child, signal: libc::c_int) {
    // SAFETY: the process was started by this test and has not been reaped.
    assert_eq!(unsafe { libc::kill(child.id() as libc::pid_t, signal) }, 0);
}

fn run_piped(program: &PathBuf, input: &[u8], environment: &[(&str, &str)]) -> (String, String) {
    let mut child = Command::new(program)
        .envs(environment.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let output = Transcript::default();
    let errors = Transcript::default();
    let readers = [
        output.follow(child.stdout.take().unwrap()),
        errors.follow(child.stderr.take().unwrap()),
    ];
    child.stdin.take().unwrap().write_all(input).unwrap();
    let status = wait(&mut child);
    for reader in readers {
        reader.join().unwrap();
    }
    assert!(status.success(), "{status:?}: {}", errors.text());
    (output.text(), errors.text())
}

const MIXED_READS: &str = r#"
import { stdin, stdout, stderr, ReadResult } from std.io;

fn show(value: String?): String {
    return match value { null => "<end>"; text => text; };
}

fn main(): Void {
    stdout.print("1 ");
    stdout.println_async("2", 3);
    stdout.println("4");
    _ = stdout.write_async("5\n");
    stdout.println("6");
    stderr.println_async("e1");
    stderr.println("e2");
    stdout.println(show(stdin.read_line_async()));
    stdout.println(show(stdin.read_line()));
    stdout.println(match stdin.read_char_async() {
        ReadResult.Value(c) => c.to_string();
        ReadResult.End => "<end>";
        ReadResult.Error(e) => e.to_string();
    });
    stdout.println(match stdin.read_bytes_async(3) {
        ReadResult.Value(bytes) => bytes.length.to_string();
        ReadResult.End => "<end>";
        ReadResult.Error(e) => e.to_string();
    });
    stdout.println(match stdin.read_exact_async(4) {
        Ok(bytes) => bytes.length.to_string();
        Error(e) => e.to_string();
    });
    stdout.println(show(stdin.read_line_async()));
    stdout.println(show(stdin.read_line_async()));
    stdout.println(match stdin.read_exact_async(1) {
        Ok(_) => "unexpected";
        Error(e) => e.to_string();
    });
    _ = stdout.flush_async();
    _ = stderr.flush_async();
}

main();
"#;

#[test]
fn suspending_and_synchronous_streams_share_order_and_input() {
    let program = build("mixed", MIXED_READS);
    let (output, errors) = run_piped(&program, "one\ntwo\néabcwxyzlast".as_bytes(), &[]);
    assert_eq!(
        output,
        "1 2 3\n4\n5\n6\none\ntwo\né\n3\n4\nlast\n<end>\nEndOfStream\n"
    );
    assert_eq!(errors, "e1\ne2\n");
}

const SIBLINGS_AND_CANCELLATION: &str = r#"
import { stdin, stdout } from std.io;

fn wait_for_line(): Void {
    inmut line = stdin.read_line_async();
    stdout.println("cancelled reader saw " + (line ?? "nothing"));
}

fn cancel_soon(job: Job<Void>): Boolean {
    Timer.sleep(50ms);
    stdout.println("sibling ran");
    job.cancel();
    return true;
}

fn next(): String {
    return stdin.read_line_async() ?? "nothing";
}

fn main(): Void {
    concurrent {
        inmut reader = spawn wait_for_line();
        inmut cancelled: Boolean = cancel_soon(reader);
        _ = reader;
    }
    stdout.println("cancelled");
    stdout.println("next " + (stdin.read_line() ?? "nothing"));
    concurrent {
        inmut first = next();
        inmut second = next();
    }
    stdout.println("first " + first);
    stdout.println("second " + second);
}

main();
"#;

#[test]
fn a_cancelled_read_leaves_its_input_and_reads_are_served_in_order() {
    let program = build("cancel", SIBLINGS_AND_CANCELLATION);
    let mut child = Command::new(&program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = Transcript::default();
    let reader = output.follow(child.stdout.take().unwrap());
    let mut input = child.stdin.take().unwrap();
    // Half a line reaches the reader that is then cancelled.
    input.write_all(b"par").unwrap();
    output.wait_for("sibling ran");
    output.wait_for("cancelled\n");
    input.write_all(b"tial\nA\nB\n").unwrap();
    drop(input);
    assert!(wait(&mut child).success());
    reader.join().unwrap();
    assert_eq!(
        output.text(),
        "sibling ran\ncancelled\nnext partial\nfirst A\nsecond B\n"
    );
}

const BLOCKED_OUTPUT: &str = r#"
import { stdout, stderr } from std.io;

fn flood(): Void {
    mut line: String = "0123456789012345678901234567890123456789012345678901234567890123";
    mut i: Int32 = 0;
    while i < 12 {
        line = line + line;
        i = i + 1;
    }
    stdout.println_async(line);
}

fn announce(): Boolean {
    Timer.sleep(20ms);
    stderr.println("sibling ran while output was blocked");
    return true;
}

fn main(): Void {
    concurrent {
        inmut writer = spawn flood();
        inmut announced: Boolean = announce();
        _ = writer;
    }
    stdout.println("after");
}

main();
"#;

#[test]
fn a_slow_destination_suspends_only_the_writing_task() {
    let program = build("blocked", BLOCKED_OUTPUT);
    let mut child = Command::new(&program)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let errors = Transcript::default();
    errors.follow(child.stderr.take().unwrap());
    // Nothing reads standard output yet, and the line exceeds a pipe buffer.
    errors.wait_for("sibling ran");
    let output = Transcript::default();
    let reader = output.follow(child.stdout.take().unwrap());
    assert!(wait(&mut child).success());
    reader.join().unwrap();
    let text = output.text();
    assert_eq!(text.len(), (64 << 12) + 1 + "after\n".len());
    assert!(text.ends_with("\nafter\n"));
}

const RAW: &str = r#"
import { stdin, stdout } from std.io;
import { Key, KeyEvent, RawMode, TerminalError } from std.terminal;

fn name(event: KeyEvent): String {
    inmut key: String = match event.key {
        Key.Character(value) => value.to_string();
        Key.Unknown(sequence) => "unknown " + sequence;
        Key.Function(number) => "F" + number.to_string();
        Key.Enter => "enter";
        Key.Escape => "escape";
        Key.Up => "up";
        _ => "other";
    };
    if event.control { return "ctrl " + key; }
    if event.alt { return "alt " + key; }
    return key;
}

fn next(mode: RawMode): String {
    return match mode.read_key() {
        Ok(event) => name(event);
        Error(error) => error.to_string();
    };
}

class Boom implements Throwable {
    message(): String { return "boom"; }
    code(): String { return "BOOM"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}

fn cancel_soon(job: Job<Void>): Boolean {
    Timer.sleep(100ms);
    job.cancel();
    return true;
}

fn cancelled_child(): Void {
    match RawMode.enter() with mode {
        Ok(mode) => {
            stdout.println("child raw");
            _ = mode.read_key_async();
            stdout.println("unreachable");
        }
        Error(error) => stdout.println(error.to_string());
    }
}

fn hold(mode: RawMode, choice: String): Void throws Boom {
    if choice == "t" { throw Boom(); }
    if choice == "d" {
        fatalError("stop now");
    }
    if choice == "w" {
        stdout.println("waiting");
        _ = mode.read_key();
    }
    if choice == "a" {
        stdout.println("waiting");
        _ = mode.read_key_async();
    }
    if choice == "b" {
        stdout.println(match RawMode.enter() {
            Ok(_) => "second";
            Error(error) => error.to_string();
        });
    }
    if choice == "k" {
        mut i: Int32 = 0;
        while i < 7 {
            stdout.println(next(mode));
            i = i + 1;
        }
    }
}

fn main(): Void throws Boom {
    inmut choice: String = stdin.read_line() ?? "";
    if choice == "c" {
        concurrent {
            inmut child = spawn cancelled_child();
            inmut cancelled: Boolean = cancel_soon(child);
            _ = child;
        }
        stdout.println("child gone");
        _ = stdin.read_line();
        return;
    }
    if choice == "n" {
        match RawMode.enter() {
            Ok(mode) => {
                stdout.println("raw");
                _ = mode.read_key();
            }
            Error(error) => stdout.println(error.to_string());
        }
        return;
    }
    match RawMode.enter() with mode {
        Ok(mode) => {
            stdout.println("raw");
            hold(mode, choice);
        }
        Error(error) => stdout.println(error.to_string());
    }
    stdout.println("closed");
    _ = stdin.read_line();
}

try { main(); } catch Boom(error) { stdout.println(error.message()); }
"#;

/// Starts the program on a new pseudo-terminal with the given scenario.
fn start_raw(program: &PathBuf, choice: &str) -> (Pty, Child, Transcript) {
    let mut pty = Pty::open();
    let (child, output) = pty.spawn(program, &[]);
    pty.send(format!("{choice}\n").as_bytes());
    (pty, child, output)
}

#[test]
fn every_exit_path_restores_the_terminal_mode() {
    let program = build("raw", RAW);
    let initial = Pty::open().mode();

    // Scope exit: the program is still running when the mode is checked.
    let (mut pty, mut child, output) = start_raw(&program, "q");
    output.wait_for("closed\n");
    assert_eq!(pty.mode(), initial);
    pty.send(b"\n");
    assert!(wait(&mut child).success());

    let (mut pty, mut child, output) = start_raw(&program, "b");
    let text = output.wait_for("closed\n");
    assert!(text.contains("raw\nBusy\n"), "{text:?}");
    pty.send(b"\n");
    assert!(wait(&mut child).success());

    // A task cancelled while it waits for a key.
    let (mut pty, mut child, output) = start_raw(&program, "c");
    let text = output.wait_for("child gone\n");
    assert!(!text.contains("unreachable"), "{text:?}");
    assert_eq!(pty.mode(), initial);
    pty.send(b"\n");
    assert!(wait(&mut child).success());

    // The program ends without closing the resource.
    let (mut pty, mut child, output) = start_raw(&program, "n");
    output.wait_for("raw\n");
    assert!(pty.is_raw());
    pty.send(b"x");
    assert!(wait(&mut child).success());
    assert_eq!(pty.mode(), initial);

    // A thrown error leaves the scope; a fatal one ends the process.
    let (mut pty, mut child, output) = start_raw(&program, "t");
    output.wait_for("boom\n");
    assert_eq!(pty.mode(), initial);
    pty.send(b"\n");
    wait(&mut child);
    let (pty, mut child, output) = start_raw(&program, "d");
    output.wait_for("stop now");
    assert!(!wait(&mut child).success());
    assert_eq!(pty.mode(), initial);

    for choice in ["w", "a"] {
        for number in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
            let (pty, mut child, output) = start_raw(&program, choice);
            output.wait_for("waiting\n");
            assert!(pty.is_raw());
            signal(&child, number);
            assert!(!wait(&mut child).success(), "signal {number}");
            assert_eq!(pty.mode(), initial, "signal {number}, choice {choice}");
        }
    }
}

#[test]
fn key_events_are_typed() {
    let program = build("keys", RAW);
    let (mut pty, mut child, output) = start_raw(&program, "k");
    output.wait_for("raw\n");
    // Ctrl-C is a key in raw mode, not a signal.
    for (bytes, shown) in [
        (&b"a"[..], "a\n"),
        (b"\x03", "ctrl c\n"),
        (b"\x1b[A", "up\n"),
        (b"\r", "enter\n"),
        (b"\x1bOQ", "F2\n"),
        (b"\x1b", "escape\n"),
        (b"\x1b[99~", "unknown \\u{1b}[99~\n"),
    ] {
        let before = output.text().len();
        pty.send(bytes);
        let deadline = Instant::now() + LIMIT;
        while !output.text()[before..].contains(shown) {
            assert!(Instant::now() < deadline, "{:?}", output.text());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    output.wait_for("closed\n");
    pty.send(b"\n");
    assert!(wait(&mut child).success());
}

const DISPLAY: &str = r#"
import { stdout } from std.io;
import { Color, ColorLevel, Cursor, Progress, RawMode, Screen, StandardStream, Style, Terminal } from std.terminal;

fn describe(): String {
    inmut level: String = match Terminal.color_level(StandardStream.Stdout) {
        ColorLevel.Plain => "plain";
        ColorLevel.Basic => "basic";
        ColorLevel.Ansi256 => "256";
        ColorLevel.TrueColor => "truecolor";
    };
    inmut size: String = match Terminal.size(StandardStream.Stdout) {
        null => "no size";
        value => value.columns.to_string() + "x" + value.rows.to_string();
    };
    return Terminal.is_terminal(StandardStream.Stdout).to_string() + " " + level + " " + size;
}

fn main(): Void {
    stdout.println(describe());
    inmut styled = Style().bold().fg(Color.Rgb(255 as UInt8, 135 as UInt8, 0 as UInt8)).apply("hi\r");
    stdout.println(styled.render(StandardStream.Stdout));
    stdout.println(styled);
    stdout.println(match Cursor.move_to(0 as UInt64, 0 as UInt64) {
        Ok(_) => "moved";
        Error(error) => error.to_string();
    });
    stdout.println(match Screen.clear_line() {
        Ok(_) => "cleared";
        Error(error) => error.to_string();
    });
    stdout.println(match RawMode.enter() {
        Ok(mode) => "raw";
        Error(error) => error.to_string();
    });
    match Progress.start(total: 3 as UInt64, label: "copy", stream: StandardStream.Stdout) with bar {
        Ok(bar) => {
            _ = bar.advance();
            _ = bar.println("note");
            _ = bar.advance(2 as UInt64);
            _ = bar.finish();
        }
        Error(error) => stdout.println(error.to_string());
    }
    match Progress.start(label: "scan", stream: StandardStream.Stdout) with scan {
        Ok(scan) => {
            _ = scan.set(7 as UInt64);
            _ = scan.finish();
        }
        Error(error) => stdout.println(error.to_string());
    }
    _ = Cursor.hide();
    _ = Screen.enter_alternate();
}

main();
"#;

#[test]
fn redirected_output_carries_no_control_sequences() {
    let program = build("redirected", DISPLAY);
    let (output, errors) = run_piped(&program, b"", &[("TERM", "xterm-256color")]);
    assert_eq!(
        output,
        "false plain no size\nhi\\r\nhi\\r\nNotATerminal\nNotATerminal\n\
         NotATerminal\nnote\ncopy: 3/3\nscan: 7 done\n"
    );
    assert_eq!(errors, "");
}

#[test]
fn a_terminal_gets_styles_that_no_color_removes() {
    let program = build("styled", DISPLAY);
    let run = |environment: &[(&str, &str)]| {
        let pty = Pty::open();
        let (mut child, output) = pty.spawn(&program, environment);
        assert!(wait(&mut child).success());
        // The program ends with a hidden cursor on the alternate screen.
        output.wait_for("\x1b[?25h");
        output.wait_for("\x1b[?1049l")
    };
    let plain_content = "hi\\r";

    let color = run(&[]);
    assert!(color.starts_with("true 256 80x24\n"), "{color:?}");
    assert!(color.contains(&format!(
        "\x1b[1;38;5;208m{plain_content}\x1b[0m\n{plain_content}\n"
    )));
    assert!(
        color.contains("\x1b[1;1Hmoved\n\r\x1b[2Kcleared\n"),
        "{color:?}"
    );
    assert!(color.contains("33% (1/3)"), "{color:?}");
    assert!(color.contains("\r\x1b[2Knote\n"), "{color:?}");
    assert!(color.contains("100% (3/3)\n"), "{color:?}");

    let none = run(&[("NO_COLOR", "1")]);
    assert!(none.starts_with("true plain 80x24\n"), "{none:?}");
    assert!(
        none.contains(&format!("\n{plain_content}\n{plain_content}\n")),
        "{none:?}"
    );
}

const UNTRUSTED: &str = r#"
import { stdin, stdout } from std.io;
import { StandardStream, Style } from std.terminal;

stdout.println(Style().bold().apply(stdin.read_line() ?? "").render(StandardStream.Stdout));
"#;

#[test]
fn styled_external_content_cannot_drive_the_terminal() {
    let program = build("untrusted", UNTRUSTED);
    let (output, _) = run_piped(&program, b"a\x1b[2Jb\n", &[]);
    assert_eq!(output, "a\\u{1b}[2Jb\n");
}

/// `program < /dev/tty`, which some hosts cannot poll like other input.
#[test]
fn the_controlling_terminal_is_readable_input() {
    use std::os::unix::process::CommandExt;

    let program = build(
        "controlling_terminal",
        r#"import { stdin, stdout } from std.io;
fn main(): Void {
    stdout.println("ready");
    stdout.println("got {stdin.read_line() ?? "end"}");
    stdout.println("got {stdin.read_line_async() ?? "end"}");
}
main();
"#,
    );
    let mut pty = Pty::open();
    let stream = || Stdio::from(pty.terminal.try_clone().unwrap());
    let mut command = Command::new(&program);
    command.stdin(stream()).stdout(stream()).stderr(stream());
    // SAFETY: only async-signal-safe calls, on the child's own descriptors.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            let terminal = libc::open(c"/dev/tty".as_ptr(), libc::O_RDWR);
            if terminal == -1 || libc::dup2(terminal, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    let output = Transcript::default();
    output.follow(pty.master.try_clone().unwrap());
    output.wait_for("ready");
    std::thread::sleep(Duration::from_millis(100));
    pty.send(b"first\n");
    output.wait_for("got first");
    pty.send(b"second\n");
    output.wait_for("got second");
    assert!(wait(&mut child).success());
}

const ASKING: &str = r#"
import { stdout } from std.io;
import { Env } from std.environment;

fn main(): Void {
    stdout.println("ready");
    Timer.sleep(400ms);
    match Env.get("ZIRK_PROMPT_TEST") {
        Ok(_) => stdout.println("allowed");
        Error(_) => stdout.println("denied");
    }
}

main();
"#;

#[test]
fn only_an_answer_typed_after_a_visible_question_counts() {
    let program = build("asking", ASKING);

    let mut pty = Pty::open();
    let (mut child, output) = pty.spawn(&program, &[]);
    output.wait_for("ready");
    pty.send(b"y\n");
    output.wait_for("[y/N]");
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        child.try_wait().unwrap().is_none(),
        "text typed before the question answered it: {:?}",
        output.text()
    );
    pty.send(b"n\n");
    output.wait_for("denied");
    assert!(wait(&mut child).success());

    let mut pty = Pty::open();
    let stream = || Stdio::from(pty.terminal.try_clone().unwrap());
    let mut child = Command::new(&program)
        .stdin(stream())
        .stdout(stream())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let output = Transcript::default();
    output.follow(pty.master.try_clone().unwrap());
    let errors = Transcript::default();
    let reader = errors.follow(child.stderr.take().unwrap());
    output.wait_for("ready");
    std::thread::sleep(Duration::from_millis(600));
    pty.send(b"y\n");
    output.wait_for("denied");
    assert!(wait(&mut child).success());
    reader.join().unwrap();
    assert!(!errors.text().contains("[y/N]"), "{}", errors.text());
}

const DIRECT: &str = r#"
import { Env } from std.environment;
import { File } from std.fs;
import { stdout } from std.io;
import { Path } from std.path;

fn show(name: String): Void {
    match Env.get(name) {
        Ok(value) => stdout.println("{name} is " + value);
        Error(_) => stdout.println("{name} denied");
    }
}

fn main(): Void {
    show("ZIRK_DIRECT_A");
    show("ZIRK_DIRECT_A");
    show("ZIRK_DIRECT_B");
    match File.read_text(Path(".local/share/zirk/security/permissions.key"), 64) {
        Ok(_) => stdout.println("read the key");
        Error(_) => stdout.println("key denied");
    }
    stdout.println("done");
}

main();
"#;

#[test]
fn an_answer_to_a_program_started_directly_counts_until_it_ends() {
    let program = build("direct", DIRECT);
    let home = program.parent().unwrap().join("home");
    let security = home.join(".local/share/zirk/security");
    std::fs::create_dir_all(&security).unwrap();
    std::fs::write(security.join("permissions.key"), "secret").unwrap();
    let start = |pty: &Pty| {
        let stream = || Stdio::from(pty.terminal.try_clone().unwrap());
        let mut command = Command::new(&program);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("ZIRK_RUNTIME_") {
                command.env_remove(name);
            }
        }
        let child = command
            .current_dir(&home)
            .env("HOME", &home)
            .env("ZIRK_DIRECT_A", "one")
            .env("ZIRK_DIRECT_B", "two")
            .stdin(stream())
            .stdout(stream())
            .stderr(stream())
            .spawn()
            .unwrap();
        let output = Transcript::default();
        output.follow(pty.master.try_clone().unwrap());
        (child, output)
    };

    // The second run asks again: the first left nothing behind.
    for _ in 0..2 {
        let mut pty = Pty::open();
        let (mut child, output) = start(&pty);
        output.wait_for("Allow this exact operation until the program ends? [y/N]");
        pty.send(b"y\n");
        output.wait_for("Resource: ZIRK_DIRECT_B");
        output.wait_for("ZIRK_DIRECT_A is one\nZIRK_DIRECT_A is one\n");
        std::thread::sleep(Duration::from_millis(500));
        pty.send(b"n\n");
        let text = output.wait_for("done");
        assert!(wait(&mut child).success());
        assert!(text.contains("ZIRK_DIRECT_B denied"), "{text}");
        assert!(text.contains("key denied"), "{text}");
        assert_eq!(text.matches("[y/N]").count(), 2, "{text}");
    }
    let left = std::fs::read_dir(&security).unwrap().count();
    assert_eq!(left, 1, "only the key that was there");
    assert_eq!(
        std::fs::read_to_string(security.join("permissions.key")).unwrap(),
        "secret"
    );
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), 1);

    // Nobody to ask.
    let output = Command::new(&program)
        .current_dir(&home)
        .env("HOME", &home)
        .env("ZIRK_DIRECT_A", "one")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("ZIRK_DIRECT_A denied"), "{text}");
}

const NAMED: &str = r#"
import { describe } from plain;
import { Env } from std.environment;
import { stdout } from std.io;
import { File } from std.fs;
import { Path } from std.path;

fn show(name: String): Void {
    match Env.get(name) {
        Ok(value) => stdout.println(name + " is " + value);
        Error(_) => stdout.println(name + " denied");
    }
}

fn main(): Void {
    stdout.println("started");
    show("ZIRK_NAMED_A");
    show("ZIRK_NAMED_B");
    match File.read_text(Path("config.txt"), 64) {
        Ok(text) => stdout.println("file is " + text);
        Error(_) => stdout.println("file denied");
    }
    stdout.println(describe("ZIRK_NAMED_B"));
    stdout.println(describe("ZIRK_NAMED_A"));
    stdout.println(describe("ZIRK_NAMED_C"));
    stdout.println("done");
}

main();
"#;

/// The resources that the manifests name are asked for together, before the
/// program prints anything.
const SHOP: &str = "project { name: \"shop\"; version: \"0.1.0\"; type: application; }\n\
     dependencies { plain: { from: \"path:../plain\"; } }\n\
     requires {\n    environment.read: \"ZIRK_NAMED_A\";\n    \
     environment.read: \"ZIRK_NAMED_B\";\n    filesystem.read: \"config.txt\";\n}\n";

/// An application that names resources, with a package that names one too.
struct Shop {
    root: PathBuf,
    plain: PathBuf,
    home: PathBuf,
}

impl Shop {
    fn new(name: &str) -> Self {
        let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&directory);
        let shop = Self {
            root: directory.join("app"),
            plain: directory.join("plain"),
            home: directory.join("home"),
        };
        let (root, plain) = (&shop.root, &shop.plain);
        for folder in [&root.join("src"), &plain.join("src"), &shop.home] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for (path, text) in [
            (root.join(".zkinit"), SHOP),
            (root.join("src/main.zrk"), NAMED),
            (root.join("config.txt"), "blue"),
            (
                plain.join(".zkinit"),
                "project { name: \"plain\"; version: \"0.1.0\"; type: package; }\n\
             requires { environment.read: \"ZIRK_NAMED_B\"; }\n",
            ),
            (
                plain.join("src/package.zrk"),
                "import { Env } from std.environment;\n\
             share fn describe(name: String): String {\n    return match Env.get(name) {\n        \
             Ok(value) => \"plain read \" + value;\n        \
             Error(_) => \"plain denied\";\n    };\n}\n",
            ),
        ] {
            std::fs::write(path, text).unwrap();
        }
        let installed = shop.zirk(&["install"]).output().unwrap();
        assert!(
            installed.status.success(),
            "{}",
            String::from_utf8_lossy(&installed.stderr)
        );
        shop
    }

    fn zirk(&self, arguments: &[&str]) -> Command {
        let mut command = self.command(Path::new(env!("CARGO_BIN_EXE_zirk")));
        command.args(arguments);
        command
    }

    /// The compiled program.
    fn built(&self) -> Command {
        self.command(&self.root.join("build/shop"))
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.root)
            .env("HOME", &self.home)
            .env_remove("ZIRK_ALLOW_ALL")
            .env("ZIRK_NAMED_A", "one")
            .env("ZIRK_NAMED_B", "two")
            .env("ZIRK_NAMED_C", "three");
        command
    }
}

/// Runs `command` in a terminal until it prints `end`, with one answer for
/// each question, and says whether it succeeded.
fn answered(mut command: Command, answers: &[&[u8]], end: &str) -> (String, bool) {
    let mut pty = Pty::open();
    let stream = || Stdio::from(pty.terminal.try_clone().unwrap());
    let mut child = command
        .stdin(stream())
        .stdout(stream())
        .stderr(stream())
        .spawn()
        .unwrap();
    let output = Transcript::default();
    output.follow(pty.master.try_clone().unwrap());
    for (index, answer) in answers.iter().enumerate() {
        let deadline = Instant::now() + LIMIT;
        while output.text().matches("[y/N]").count() <= index {
            assert!(Instant::now() < deadline, "{}", output.text());
            std::thread::sleep(Duration::from_millis(5));
        }
        pty.send(answer);
    }
    let text = output.wait_for(end);
    let succeeded = wait(&mut child).success();
    (text, succeeded)
}

#[test]
fn the_named_resources_are_asked_for_once_at_the_start() {
    let shop = Shop::new("streams_named");
    let root = shop.root.clone();
    let run = |command: Command, answers: &[&[u8]]| {
        let (text, succeeded) = answered(command, answers, "done");
        assert!(succeeded, "{text}");
        text
    };
    let file = root.canonicalize().unwrap().join("config.txt");
    // `plain` declares no access to files, and it names the other variable.
    let question = |text: &str| {
        let plain = text
            .lines()
            .find_map(|line| line.strip_prefix("  Requested by: plain"))
            .unwrap_or_else(|| panic!("{text}"));
        format!(
            "    filesystem.read: {}\n    environment.read: ZIRK_NAMED_A\n      \
             also for the package plain\n    environment.read: ZIRK_NAMED_B\n  \
             Requested by: plain{plain}\n    environment.read: ZIRK_NAMED_B\n",
            file.display()
        )
    };

    // No: nothing is saved and nothing is asked again, but for what was not
    // named.
    let text = run(shop.zirk(&["run", "."]), &[b"n\n", b"n\n"]);
    assert!(text.contains(&question(&text)), "{text}");
    assert!(
        text.contains("Allow these 4 exact operations? [y/N] "),
        "{text}"
    );
    assert!(text.find("[y/N]") < text.find("started"), "{text}");
    for denied in [
        "ZIRK_NAMED_A denied",
        "ZIRK_NAMED_B denied",
        "file denied",
        "plain denied",
    ] {
        assert!(text.contains(denied), "{text}");
    }
    assert_eq!(text.matches("[y/N]").count(), 2, "{text}");

    // Yes: each requester gets what it named, and the package also what the
    // application did. Nobody named the third variable, so it is asked for.
    let text = run(shop.zirk(&["run", "."]), &[b"y\n", b"n\n"]);
    assert!(
        text.contains("Allow these 4 exact operations? [y/N] "),
        "{text}"
    );
    for read in [
        "ZIRK_NAMED_A is one",
        "ZIRK_NAMED_B is two",
        "file is blue",
        "plain read two",
        "plain read one",
        "plain denied",
    ] {
        assert!(text.contains(read), "{text}");
    }
    assert_eq!(std::fs::read_to_string(root.join(".zkinit")).unwrap(), SHOP);

    // Approved: no question at the start.
    let text = run(shop.zirk(&["run", "."]), &[b"n\n"]);
    assert!(text.find("started") < text.find("[y/N]"), "{text}");
    assert_eq!(text.matches("[y/N]").count(), 1, "{text}");

    // The approval of a package can be taken back alone, and then only that
    // package is asked for.
    let revoked = shop
        .zirk(&["permissions", "revoke", ".", "--only", "plain"])
        .output()
        .unwrap();
    assert!(revoked.status.success());
    let unknown = shop
        .zirk(&["permissions", "revoke", ".", "--only", "other"])
        .output()
        .unwrap();
    assert!(!unknown.status.success());
    let text = run(shop.zirk(&["run", "."]), &[b"n\n", b"n\n"]);
    assert!(
        text.contains(
            "  Requested by: shop (application)\n    environment.read: ZIRK_NAMED_A\n      \
             for the package plain\n  Requested by: plain "
        ) && text
            .contains("    environment.read: ZIRK_NAMED_B\nAllow these 2 exact operations? [y/N] "),
        "{text}"
    );
    for line in ["ZIRK_NAMED_A is one", "file is blue"] {
        assert!(text.contains(line), "{text}");
    }
    assert_eq!(text.matches("plain denied").count(), 3, "{text}");

    // A compiled program asks for the same until it ends. Its relative paths
    // start at the current directory.
    let built = shop.zirk(&["build", "."]).output().unwrap();
    assert!(built.status.success());
    let text = run(shop.built(), &[b"y\n", b"n\n"]);
    assert!(
        text.contains("Allow these 4 exact operations until the program ends? [y/N] "),
        "{text}"
    );
    assert!(text.contains(&question(&text)), "{text}");
    assert!(text.contains("file is blue"), "{text}");

    // Nobody to ask.
    let output = shop.built().stdin(Stdio::null()).output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("ZIRK_NAMED_A denied"), "{text}");
}

/// Keeps the file of a form in `FOLDER`, and says whether it is there.
const KEEPS: &str = r#"
import { HTTPError, HTTPHeaders, HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPUpload } from std.http;
import { stdout } from std.io;

fn keep(request: HTTPRequest, parameters: HTTPRouteParameters, upload: HTTPUpload): Result<HTTPResponse, HTTPError> {
    match upload.next_part() {
        Error(error) => { return Error(error); }
        Ok(part) => {
            if part == null { return Ok(HTTPResponse.from_text(400, "no part")); }
            match part.store("FOLDER") {
                Error(error) => { return Error(error); }
                Ok(stored) => { stored.keep(); return Ok(HTTPResponse.from_text(201, "kept " + stored.path())); }
            }
        }
    }
    return Ok(HTTPResponse.from_text(500, "-"));
}
fn main(): Void {
    inmut router = HTTPRouter();
    _ = router.route_upload(HTTPMethod.Post, "/files", 1000, keep);
    mut headers = HTTPHeaders.create();
    _ = headers.add("content-type", "multipart/form-data; boundary=XX");
    inmut body = [..."--XX\r\ncontent-disposition: form-data; name=\"a\"; filename=\"b\"\r\n\r\nhello\r\n--XX--\r\n".bytes()];
    for turn in [1, 2] {
        match HTTPRequest.create(HTTPMethod.Post, "/files", headers, body) {
            Error(error) => stdout.println(error.to_string());
            Ok(request) => stdout.println(router.dispatch(request).status_code().to_string() + " answer");
        }
    }
    stdout.println("done");
}
main();
"#;

/// One approval covers the folder that a program keeps its files in, until the
/// program names another one.
#[test]
fn the_folder_of_the_files_is_asked_for_once_until_it_changes() {
    let shop = Shop::new("streams_kept_files");
    let root = shop.root.canonicalize().unwrap();
    std::fs::write(
        root.join(".zkinit"),
        "project { name: \"shop\"; version: \"0.1.0\"; type: application; }\n",
    )
    .unwrap();
    std::fs::remove_file(root.join("zirk.lock")).unwrap();
    let stores_in = |folder: &str| {
        let source = KEEPS.replace("FOLDER", folder);
        std::fs::write(root.join("src/main.zrk"), source).unwrap();
    };
    let run = |answers: &[&[u8]]| {
        let (text, succeeded) = answered(shop.zirk(&["run", "."]), answers, "done");
        assert!(succeeded, "{text}");
        assert_eq!(text.matches("[y/N]").count(), answers.len(), "{text}");
        text
    };
    let kept = |folder: &str| std::fs::read_dir(root.join(folder)).map_or(0, Iterator::count);

    stores_in("kept");
    let text = run(&[b"y\n"]);
    let resource = format!("Resource: {}", root.join("kept").display());
    assert!(text.contains(&resource), "{text}");
    assert_eq!(text.matches("201 answer").count(), 2, "{text}");
    assert_eq!(kept("kept"), 2);
    // The same path, also after the code changes.
    let text = run(&[]);
    assert_eq!(text.matches("201 answer").count(), 2, "{text}");
    stores_in("kept/");
    run(&[]);
    assert_eq!(kept("kept"), 6);

    // Another path, and one that goes through a link.
    stores_in("other");
    // A "no" is not saved.
    let text = run(&[b"n\n", b"n\n"]);
    assert!(!text.contains("201 answer"), "{text}");
    assert!(!root.join("other").exists());
    std::fs::create_dir(root.join("elsewhere")).unwrap();
    std::fs::rename(root.join("kept"), root.join("before")).unwrap();
    std::os::unix::fs::symlink(root.join("elsewhere"), root.join("kept")).unwrap();
    stores_in("kept");
    let text = run(&[b"n\n", b"n\n"]);
    let resource = format!("Resource: {}", root.join("elsewhere").display());
    assert!(text.contains(&resource), "{text}");
    assert!(!text.contains("201 answer"), "{text}");
    assert_eq!(kept("elsewhere"), 0);
}

/// Christian's rule: what was approved stays approved until something that it
/// depends on changes, and then only that is asked again.
#[test]
fn a_compiled_program_is_approved_once_until_its_code_changes() {
    let shop = Shop::new("streams_approved");
    let program = shop.root.join("build/shop");
    let build = || {
        let output = shop.zirk(&["build", "."]).output().unwrap();
        let errors = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{errors}");
        errors
    };
    let permissions = |command: &str| {
        let output = shop
            .zirk(&["permissions", command, "build/shop"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = [output.stdout, output.stderr].concat();
        (
            String::from_utf8_lossy(&text).into_owned(),
            output.status.success(),
        )
    };
    let approve = |answer: &[u8], end: &str| {
        let command = shop.zirk(&["permissions", "approve", "build/shop"]);
        answered(command, &[answer], end)
    };
    // Nobody to ask: only what is approved works.
    let started = |mut command: Command| {
        let output = command.stdin(Stdio::null()).output().unwrap();
        let text = [output.stdout, output.stderr].concat();
        String::from_utf8_lossy(&text).into_owned()
    };

    build();
    // Only a person in a terminal approves, and a program never approves
    // itself by running.
    let (text, succeeded) = permissions("approve");
    assert!(!succeeded && text.contains("in a terminal"), "{text}");
    let (text, succeeded) = approve(b"n\n", "nothing was approved");
    assert!(!succeeded, "{text}");
    assert!(started(shop.built()).contains("ZIRK_NAMED_A denied"));
    assert!(!permissions("export").1);

    let (text, succeeded) = approve(b"y\n", "Approved:");
    assert!(succeeded, "{text}");
    assert!(
        text.contains("Allow these 4 exact operations whenever this program starts? [y/N] "),
        "{text}"
    );
    assert!(text.contains("also for the package plain"), "{text}");
    let all = ["ZIRK_NAMED_A is one", "ZIRK_NAMED_B is two", "file is blue"];
    let text = started(shop.built());
    for line in all.iter().chain(&["plain read two", "plain read one"]) {
        assert!(text.contains(line), "{line}: {text}");
    }
    // From elsewhere, the relative path of the program is another file.
    let mut elsewhere = shop.built();
    elsewhere.current_dir(&shop.home);
    let text = started(elsewhere);
    assert!(text.contains("ZIRK_NAMED_A is one"), "{text}");
    assert!(!text.contains("file is blue"), "{text}");

    // Built again, also after a change that is undone: nothing is asked.
    let main = shop.root.join("src/main.zrk");
    let code = std::fs::read_to_string(&main).unwrap();
    std::fs::remove_dir_all(shop.root.join("build")).unwrap();
    assert!(!build().contains("changed since"));
    assert!(started(shop.built()).contains("file is blue"));

    // A copy, a changed file and a changed record are not approved.
    let copy = shop.root.join("build/copy");
    std::fs::copy(&program, &copy).unwrap();
    assert!(started(shop.command(&copy)).contains("ZIRK_NAMED_A denied"));
    let (records, mut record) = (shop.home.join(".local/share/zirk/security/programs"), None);
    for entry in std::fs::read_dir(&records).unwrap() {
        record = Some(entry.unwrap().path());
    }
    let record = record.unwrap();
    let signed = std::fs::read_to_string(&record).unwrap();
    std::fs::write(&record, signed.replace("ZIRK_NAMED_A", "ZIRK_NAMED_C")).unwrap();
    let text = started(shop.built());
    assert!(text.contains("was changed, so it is ignored"), "{text}");
    assert!(text.contains("file denied"), "{text}");
    std::fs::write(&record, signed).unwrap();

    // The code of the package: what is for it is asked again, and no more.
    let package = shop.plain.join("src/package.zrk");
    let old = std::fs::read_to_string(&package).unwrap();
    std::fs::write(&package, old.replace("plain read ", "plain also read ")).unwrap();
    assert!(shop.zirk(&["install"]).output().unwrap().status.success());
    let errors = build();
    assert!(errors.contains("changed since it was approved"), "{errors}");
    let text = started(shop.built());
    assert!(text.contains("is not the one that was approved"), "{text}");
    assert!(text.contains("ZIRK_NAMED_A denied"), "{text}");
    let (text, succeeded) = approve(b"y\n", "Approved:");
    assert!(succeeded, "{text}");
    assert!(
        text.contains("the code or the manifest of the package plain changed"),
        "{text}"
    );
    assert!(
        text.contains("Allow these 2 exact operations, and the 3 approved before, whenever"),
        "{text}"
    );
    let (asked, kept) = text.split_once("also for this file:").unwrap();
    assert!(!asked.contains("filesystem.read"), "{text}");
    assert!(kept.contains("filesystem.read"), "{text}");
    assert!(started(shop.built()).contains("plain also read one"));

    // The code of the application.
    std::fs::write(&main, format!("{code}\n// More.\n")).unwrap();
    assert!(build().contains("changed since it was approved"));
    let (text, succeeded) = approve(b"y\n", "Approved:");
    assert!(
        succeeded && text.contains("the code or the manifest of the application changed"),
        "{text}"
    );
    assert!(started(shop.built()).contains("file is blue"));

    // What a server reads names the paths as the manifest does.
    let (text, succeeded) = permissions("export");
    assert!(succeeded, "{text}");
    assert!(text.contains("\"resource\": \"config.txt\""), "{text}");
    assert!(!text.contains(shop.root.to_str().unwrap()), "{text}");

    let (text, succeeded) = permissions("inspect");
    assert!(succeeded && text.contains("Approved, with"), "{text}");
    assert!(permissions("revoke").1);
    assert!(started(shop.built()).contains("ZIRK_NAMED_A denied"));
    let (text, _) = permissions("history");
    assert!(text.contains(" approved filesystem.read"), "{text}");
    assert!(text.contains(" revoked filesystem.read"), "{text}");
}

#[test]
fn everything_is_allowed_only_in_the_run_that_says_so() {
    let shop = Shop::new("streams_allow_all");
    let output = |mut command: Command| {
        let output = command.stdin(Stdio::null()).output().unwrap();
        let text = [output.stdout, output.stderr].concat();
        String::from_utf8_lossy(&text).into_owned()
    };
    let all = |text: &str| {
        for line in ["ZIRK_NAMED_A is one", "file is blue", "plain read three"] {
            assert!(text.contains(line), "{line}: {text}");
        }
        assert!(text.contains("may do everything it asks for"), "{text}");
        assert!(!text.contains("[y/N]"), "{text}");
    };
    all(&output(shop.zirk(&["run", ".", "--allow-all"])));
    let text = output(shop.zirk(&["run", "."]));
    assert!(text.contains("ZIRK_NAMED_A denied"), "{text}");
    // The variable is for a program that is started without `zirk`.
    let mut run = shop.zirk(&["run", "."]);
    run.env("ZIRK_ALLOW_ALL", "1");
    let text = output(run);
    assert!(text.contains("ZIRK_NAMED_A denied"), "{text}");

    assert!(
        shop.zirk(&["build", "."])
            .output()
            .unwrap()
            .status
            .success()
    );
    let with = |value: &str| {
        let mut command = shop.built();
        command.env("ZIRK_ALLOW_ALL", value);
        output(command)
    };
    all(&with("1"));
    for value in ["0", "true", ""] {
        let text = with(value);
        assert!(text.contains("ZIRK_NAMED_A denied"), "{value}: {text}");
    }
    assert!(
        !shop
            .home
            .join(".local/share/zirk/security/programs")
            .exists()
    );
    let text = output(shop.zirk(&["build", ".", "--allow-all"]));
    assert!(text.contains("only for `zirk run`"), "{text}");
}

/// What a command printed, and whether it succeeded, with nobody to answer.
fn unattended(mut command: Command) -> (String, bool) {
    let output = command.stdin(Stdio::null()).output().unwrap();
    let text = [output.stdout, output.stderr].concat();
    let text = String::from_utf8_lossy(&text).into_owned();
    (text, output.status.success())
}

/// An approval is for the manifest that the question came from.
#[test]
fn what_the_manifest_no_longer_names_is_not_allowed() {
    let shop = Shop::new("streams_manifest");
    let build = || unattended(shop.zirk(&["build", "."])).0;
    let approve = || shop.zirk(&["permissions", "approve", "build/shop"]);
    build();
    answered(approve(), &[b"y\n"], "Approved:");
    assert!(unattended(shop.built()).0.contains("file is blue"));

    let manifest = shop.root.join(".zkinit");
    let fewer = SHOP.replace("    filesystem.read: \"config.txt\";\n", "");
    assert_ne!(fewer, SHOP);
    std::fs::write(&manifest, fewer).unwrap();
    let text = build();
    assert!(text.contains("changed since it was approved"), "{text}");
    let (text, _) = unattended(shop.built());
    assert!(text.contains("file denied"), "{text}");
    let (text, succeeded) = answered(approve(), &[b"y\n"], "Approved:");
    assert!(succeeded && !text.contains("config.txt"), "{text}");
    let (text, _) = unattended(shop.built());
    assert!(text.contains("ZIRK_NAMED_A is one"), "{text}");
    assert!(text.contains("file denied"), "{text}");
}

/// A file that `zirk build` did not write says itself what code it has, so a
/// person has to answer for it.
#[test]
fn another_file_with_the_same_list_is_asked_for_again() {
    let shop = Shop::new("streams_other_file");
    let approve = || shop.zirk(&["permissions", "approve", "build/shop"]);
    unattended(shop.zirk(&["build", "."]));
    answered(approve(), &[b"y\n"], "Approved:");
    // The same file: there is nothing to ask.
    let (text, succeeded) = unattended(approve());
    assert!(succeeded && text.contains("Approved:"), "{text}");

    let program = shop.root.join("build/shop");
    let mut contents = std::fs::read(&program).unwrap();
    contents.push(b'x');
    std::fs::write(&program, contents).unwrap();
    let (text, succeeded) = unattended(approve());
    assert!(!succeeded && text.contains("in a terminal"), "{text}");
    assert!(!unattended(shop.zirk(&["permissions", "export", "build/shop"])).1);
    let (text, succeeded) = answered(approve(), &[b"y\n"], "Approved:");
    assert!(succeeded, "{text}");
    assert!(text.contains("another file"), "{text}");
    assert!(text.contains("Allow these 4 exact operations"), "{text}");
}

/// Only what is typed after the question answers it, and only for the record
/// that it was about.
#[test]
fn an_approval_answers_the_question_that_is_on_the_screen() {
    let shop = Shop::new("streams_question");
    unattended(shop.zirk(&["build", "."]));
    let start = |pty: &Pty| {
        let stream = || Stdio::from(pty.terminal.try_clone().unwrap());
        let child = shop
            .zirk(&["permissions", "approve", "build/shop"])
            .stdin(stream())
            .stdout(stream())
            .stderr(stream())
            .spawn()
            .unwrap();
        let output = Transcript::default();
        output.follow(pty.master.try_clone().unwrap());
        (child, output)
    };
    let mut pty = Pty::open();
    pty.send(b"y\n");
    let (mut child, output) = start(&pty);
    output.wait_for("[y/N]");
    std::thread::sleep(Duration::from_millis(500));
    assert!(child.try_wait().unwrap().is_none(), "{}", output.text());
    pty.send(b"y\n");
    output.wait_for("Approved:");
    assert!(wait(&mut child).success());

    // Revoked while the question is open.
    let program = shop.root.join("build/shop");
    let mut contents = std::fs::read(&program).unwrap();
    contents.push(b'x');
    std::fs::write(&program, contents).unwrap();
    let mut pty = Pty::open();
    let (mut child, output) = start(&pty);
    output.wait_for("[y/N]");
    let revoke = || unattended(shop.zirk(&["permissions", "revoke", "build/shop"]));
    assert!(revoke().0.contains("revoked"));
    pty.send(b"y\n");
    let text = output.wait_for("nothing was approved");
    assert!(!wait(&mut child).success(), "{text}");
    assert!(revoke().0.contains("No saved permission approval"));
}

const COVERS: &str = r#"
import { Env } from std.environment;
import { stdout } from std.io;
import { Directory, File } from std.fs;
import { Path } from std.path;

fn save(path: String): Void {
    match File.write_text(Path(path), "cover") {
        Ok(_) => stdout.println("saved " + path);
        Error(_) => stdout.println("refused " + path);
    }
}

fn main(): Void {
    match Env.get("ZIRK_NAMED_A") {
        Ok(folder) => {
            match Directory.create_all(Path(folder)) {
                Ok(_) => stdout.println("created " + folder);
                Error(_) => stdout.println("not created " + folder);
            }
            save(folder + "/1.png");
            save(folder + "/../outside.png");
            save(folder + "-other/1.png");
            save(folder + "/link/1.png");
            match File.read_text(Path(folder + "/1.png"), 64) {
                Ok(_) => stdout.println("read");
                Error(_) => stdout.println("not read");
            }
        }
        Error(_) => stdout.println("no folder");
    }
    stdout.println("done");
}

main();
"#;

/// A manifest can name a folder with everything in it. It is asked for once,
/// until it names another one.
#[test]
fn a_named_folder_is_asked_for_once_with_everything_in_it() {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("streams_folder");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let base = base.canonicalize().unwrap();
    let (root, home) = (base.join("app"), base.join("home"));
    for folder in [&root.join("src"), &home, &root.join("media/covers-other")] {
        std::fs::create_dir_all(folder).unwrap();
    }
    std::fs::write(root.join("src/main.zrk"), COVERS).unwrap();
    let names = |folder: &str| {
        let text = format!(
            "project {{ name: \"covers\"; version: \"0.1.0\"; type: application; }}\n\
             requires {{\n    environment.read: \"ZIRK_NAMED_A\";\n    \
             filesystem.write: \"{folder}/**\";\n}}\n"
        );
        std::fs::write(root.join(".zkinit"), text).unwrap();
    };
    let command = |program: &Path, arguments: &[&str], folder: &str| {
        let mut command = Command::new(program);
        command
            .args(arguments)
            .current_dir(&root)
            .env("HOME", &home)
            .env_remove("ZIRK_ALLOW_ALL")
            .env("ZIRK_NAMED_A", folder);
        command
    };
    let zirk = Path::new(env!("CARGO_BIN_EXE_zirk"));
    let run = |folder: &str| command(zirk, &["run", "."], folder);

    names("media/covers");
    // A yes for the folder, and a no for each of the three that are not in it.
    let once: [&[u8]; 4] = [b"y\n", b"n\n", b"n\n", b"n\n"];
    let asked = |folder: &Path| {
        format!(
            "filesystem.write: the folder {} and everything in it",
            folder.display()
        )
    };
    let (text, _) = answered(run("media/covers"), &once, "done");
    assert!(text.contains("saved media/covers/1.png"), "{text}");
    assert!(text.contains(&asked(&root.join("media/covers"))), "{text}");
    assert!(
        text.contains("Allow these 2 exact operations? [y/N]"),
        "{text}"
    );

    // The same folder: nothing is asked, also for another file in it.
    std::os::unix::fs::symlink(&home, root.join("media/covers/link")).unwrap();
    std::fs::remove_file(root.join("media/covers/1.png")).unwrap();
    let expected = |text: &str, folder: &str| {
        for line in [
            format!("created {folder}"),
            format!("saved {folder}/1.png"),
            format!("refused {folder}/../outside.png"),
            format!("refused {folder}-other/1.png"),
            format!("refused {folder}/link/1.png"),
            "not read".to_owned(),
        ] {
            assert!(text.contains(&line), "{line}: {text}");
        }
    };
    let (text, _) = unattended(run("media/covers"));
    expected(&text, "media/covers");
    assert!(!home.join("1.png").exists());
    let (text, _) = unattended(command(zirk, &["permissions", "inspect", "."], ""));
    assert!(text.contains("and everything in it"), "{text}");

    // Another folder is another approval, and the path of the run adds none.
    let (text, _) = unattended(run("media/new"));
    assert!(text.contains("not created media/new"), "{text}");
    names("../shared/new/covers");
    let (text, _) = unattended(run("../shared/new/covers"));
    assert!(
        text.contains("refused ../shared/new/covers/1.png"),
        "{text}"
    );
    let (text, _) = answered(run("../shared/new/covers"), &once, "done");
    assert!(text.contains("saved ../shared/new/covers/1.png"), "{text}");
    assert!(
        text.contains(&asked(&base.join("shared/new/covers"))),
        "{text}"
    );

    // The compiled program, and the file for a server.
    let built = root.join("build/covers");
    unattended(command(zirk, &["build", "."], ""));
    let approve = command(zirk, &["permissions", "approve", "build/covers"], "");
    let (text, _) = answered(approve, &[b"y\n"], "Approved:");
    assert!(
        text.contains(&asked(&base.join("shared/new/covers"))),
        "{text}"
    );
    std::fs::remove_dir_all(base.join("shared")).unwrap();
    std::fs::create_dir_all(base.join("shared/new/covers-other")).unwrap();
    std::fs::create_dir_all(base.join("shared/new/covers")).unwrap();
    std::os::unix::fs::symlink(&home, base.join("shared/new/covers/link")).unwrap();
    let (text, _) = unattended(command(&built, &[], "../shared/new/covers"));
    expected(&text, "../shared/new/covers");
    let export = command(zirk, &["permissions", "export", "build/covers"], "");
    let (text, succeeded) = unattended(export);
    assert!(
        succeeded && text.contains("\"../shared/new/covers/**\""),
        "{text}"
    );

    // A link where the folder was leads to another folder.
    std::fs::remove_dir_all(base.join("shared/new/covers")).unwrap();
    std::os::unix::fs::symlink(&home, base.join("shared/new/covers")).unwrap();
    let (text, _) = unattended(command(&built, &[], "../shared/new/covers"));
    assert!(
        text.contains("refused ../shared/new/covers/1.png"),
        "{text}"
    );
    assert!(!home.join("1.png").exists());
}

/// A name that leads to this computer or to a private network is refused, unless
/// the manifest names it that way and the person accepts.
#[test]
fn a_name_in_a_private_network_is_asked_for_as_such() {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("streams_private_name");
    let _ = std::fs::remove_dir_all(&base);
    let (root, home) = (base.join("app"), base.join("home"));
    for folder in [&root.join("src"), &home] {
        std::fs::create_dir_all(folder).unwrap();
    }
    // The system completes the connections, without anybody accepting them.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("tcp://localhost:{}", listener.local_addr().unwrap().port());
    let source = format!(
        "import {{ TCPStream }} from std.net;\nimport {{ stdout }} from std.io;\n\
         fn main(): Void {{\n    match TCPStream.connect(\"{origin}\") {{\n        \
         Ok(_) => stdout.println(\"connected\");\n        \
         Error(_) => stdout.println(\"refused\");\n    }}\n}}\nmain();\n"
    );
    std::fs::write(root.join("src/main.zrk"), source).unwrap();
    let names = |resource: &str| {
        let text = format!(
            "project {{ name: \"names\"; version: \"0.1.0\"; type: application; }}\n\
             requires {{ network.connect: \"{resource}\"; }}\n"
        );
        std::fs::write(root.join(".zkinit"), text).unwrap();
    };
    let run = |arguments: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zirk"));
        command
            .args(arguments)
            .current_dir(&root)
            .env("HOME", &home)
            .env_remove("ZIRK_ALLOW_ALL");
        command
    };
    let private = format!("private {origin}");
    let said = format!("network.connect: {origin}, also in a private network or in this computer");

    names(&origin);
    let (text, _) = answered(run(&["run", "."]), &[b"y\n"], "refused");
    assert!(!text.contains("private network or in"), "{text}");
    assert!(
        text.contains(&format!("network.connect: \"{private}\";")),
        "{text}"
    );
    let (text, _) = unattended(run(&["run", ".", "--allow-all"]));
    assert!(text.contains("refused"), "{text}");

    names(&private);
    let (text, _) = unattended(run(&["run", "."]));
    assert!(text.contains("refused"), "{text}");
    let (text, _) = unattended(run(&["run", ".", "--allow-all"]));
    assert!(text.contains("connected"), "{text}");
    let (text, _) = answered(run(&["run", "."]), &[b"n\n"], "refused");
    assert!(text.contains(&said), "{text}");
    let (text, _) = answered(run(&["run", "."]), &[b"y\n"], "connected");
    assert!(text.contains(&said), "{text}");
    let (text, _) = unattended(run(&["run", "."]));
    assert!(text.contains("connected"), "{text}");
}

/// A package without its source leaves the list of permissions in the program.
#[test]
fn a_program_with_a_compiled_package_can_be_approved() {
    let shop = Shop::new("streams_compiled_package");
    let package = ["package", "create", "../plain", "--output", "../plain.zpkg"];
    let (text, succeeded) = unattended(shop.zirk(&package));
    assert!(succeeded, "{text}");
    let manifest = SHOP.replace("path:../plain", "path:../plain.zpkg");
    std::fs::write(shop.root.join(".zkinit"), manifest).unwrap();
    for arguments in [&["install"][..], &["build", "."]] {
        let (text, succeeded) = unattended(shop.zirk(arguments));
        assert!(succeeded, "{text}");
    }
    let approve = shop.zirk(&["permissions", "approve", "build/shop"]);
    let (text, succeeded) = answered(approve, &[b"y\n"], "Approved:");
    assert!(succeeded, "{text}");
    assert!(text.contains("also for the package plain"), "{text}");
    let (text, _) = unattended(shop.built());
    for line in ["ZIRK_NAMED_A is one", "file is blue", "plain read two"] {
        assert!(text.contains(line), "{line}: {text}");
    }
}

/// The approval of a program that was deleted can be forgotten.
#[test]
fn a_program_that_is_gone_can_be_revoked() {
    let shop = Shop::new("streams_gone");
    unattended(shop.zirk(&["build", "."]));
    let approve = shop.zirk(&["permissions", "approve", "build/shop"]);
    answered(approve, &[b"y\n"], "Approved:");
    std::fs::remove_dir_all(shop.root.join("build")).unwrap();
    let revoke = || unattended(shop.zirk(&["permissions", "revoke", "build/shop"]));
    let (text, succeeded) = revoke();
    assert!(succeeded && text.contains("revoked for"), "{text}");
    let records = shop.home.join(".local/share/zirk/security/programs");
    assert_eq!(std::fs::read_dir(records).unwrap().count(), 0);
}

/// A file that runs as the application is in its hash, also when it is between
/// the files of a package.
#[test]
fn what_runs_as_the_application_is_in_its_hash() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("streams_parts");
    let _ = std::fs::remove_dir_all(&root);
    let tool = root.join("vendor/tool");
    for folder in [&root.join("src"), &tool.join("src/inner")] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let beside = tool.join("src/beside.zrk");
    for (path, text) in [
        (
            root.join(".zkinit"),
            "project { name: \"parts\"; version: \"0.1.0\"; type: application; }\n\
             dependencies { tool: { from: \"path:vendor/tool\"; } }\n\
             requires { environment.read: \"ZIRK_NAMED_A\"; }\n",
        ),
        (
            root.join("src/main.zrk"),
            "import { two } from tool;\nimport { one } from \"../vendor/tool/src/beside\";\n\
             import { stdout } from std.io;\n\
             fn main(): Void { stdout.println(one() + two()); }\n",
        ),
        (
            tool.join(".zkinit"),
            "project { name: \"tool\"; version: \"0.1.0\"; type: package; \
             root: \"src/inner/package.zrk\"; }\n",
        ),
        (
            tool.join("src/inner/package.zrk"),
            "share fn two(): Int32 { return 2; }\n",
        ),
        (beside.clone(), "share fn one(): Int32 { return 1; }\n"),
    ] {
        std::fs::write(path, text).unwrap();
    }
    let zirk = |command: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .arg(command)
            .current_dir(&root)
            .env("HOME", root.join("home"))
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{errors}");
    };
    let parts = || {
        zirk("install");
        zirk("build");
        let program = std::fs::read(root.join("build/parts")).unwrap();
        let text = String::from_utf8_lossy(&program).into_owned();
        let list = text.split("zirk-permission-list-v1:").nth(1).unwrap();
        let (_, parts) = list.split_once("\"parts\"").unwrap();
        let (local, tool) = parts.split_once("\"tool\"").unwrap();
        let hash = |part: &str| {
            let (_, hash) = part.split_once("\"hash\":\"").unwrap();
            hash.split_once('"').unwrap().0.to_owned()
        };
        (hash(local), hash(tool))
    };
    let before = parts();
    std::fs::write(&beside, "share fn one(): Int32 { return 3; }\n").unwrap();
    let after = parts();
    assert_ne!(before.0, after.0, "the application");
    assert_ne!(before.1, after.1, "the package");
}

/// `zirk permissions diff . | head -1` ends without a word when `head` does.
#[test]
fn a_closed_reader_ends_the_commands_that_write_permissions() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("streams_closed_reader");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join(".zkinit"),
        "project { name: \"closed\"; version: \"0.1.0\"; type: application; }\n\
         requires { environment.read: \"ZIRK_NAMED_A\"; }\n",
    )
    .unwrap();
    std::fs::write(root.join("src/main.zrk"), "fn main(): Void {}\n").unwrap();
    for command in ["inspect", "diff", "history"] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .args(["permissions", command, "."])
            .current_dir(&root)
            .env("HOME", root.join("home"))
            .stdout(writer)
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(errors.is_empty(), "{command}: {errors}");
    }
}
