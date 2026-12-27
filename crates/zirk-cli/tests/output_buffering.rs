//! When standard output reaches its reader: line by line on a terminal, in
//! blocks otherwise, and always before the delay could be observed.

use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// Far longer than any step here takes; reaching it means output was held.
const LIMIT: Duration = Duration::from_secs(60);

fn compile(name: &str, body: &str) -> (PathBuf, PathBuf) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("buffering-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let source = format!(
        "import {{ stdin, stdout, stderr }} from std.io;\nfn main() {{\n{body}\n}}\nmain();\n"
    );
    std::fs::write(dir.join("program.zrk"), source).unwrap();
    let built = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(["build", "program.zrk"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let program = dir
        .join("build")
        .join(format!("program{}", std::env::consts::EXE_SUFFIX));
    (program, dir)
}

fn lines(output: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(output)
        .lines()
        .map(str::to_string)
        .collect()
}

/// Reads the child's standard output on another thread, so a test can give up
/// instead of hanging.
fn read_output(child: &mut Child) -> Receiver<Vec<u8>> {
    let mut pipe = child.stdout.take().unwrap();
    let (send, receive) = channel();
    std::thread::spawn(move || {
        let mut chunk = [0; 4096];
        while let Ok(read @ 1..) = pipe.read(&mut chunk) {
            if send.send(chunk[..read].to_vec()).is_err() {
                break;
            }
        }
    });
    receive
}

fn read_until(output: &Receiver<Vec<u8>>, done: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    let mut seen = Vec::new();
    while !done(&seen) {
        seen.extend(
            output
                .recv_timeout(LIMIT)
                .expect("output was not delivered"),
        );
    }
    seen
}

#[test]
fn a_file_receives_every_line_in_order() {
    let (program, dir) = compile(
        "file",
        "for i in 0..50000 { stdout.println(\"line {i}\"); }\nstdout.print(\"end\");",
    );
    let file = dir.join("out.txt");
    let status = Command::new(program)
        .stdout(File::create(&file).unwrap())
        .status()
        .unwrap();
    assert!(status.success());
    let written = lines(&std::fs::read(file).unwrap());
    let mut expected: Vec<String> = (0..50000).map(|i| format!("line {i}")).collect();
    expected.push("end".into());
    assert_eq!(written, expected);
}

#[test]
fn output_that_is_not_a_terminal_is_written_in_blocks() {
    // Prints a little over one block and then never stops computing.
    let (program, _) = compile(
        "blocks",
        "for i in 0..1000 { stdout.println(\"line {i}\"); }\n\
         mut n: Int = 0;\nwhile true { n = n + 1; if n > 1000 { n = 0; } }",
    );
    let mut child = Command::new(program)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = read_output(&mut child);
    let mut seen = read_until(&output, |seen| seen.len() >= 8 * 1024);
    // Time for anything written line by line to arrive as well.
    std::thread::sleep(Duration::from_millis(500));
    child.kill().unwrap();
    child.wait().unwrap();
    seen.extend(output.iter().flatten());
    let seen = lines(&seen);
    assert_eq!(seen.first().map(String::as_str), Some("line 0"));
    assert!(!seen.contains(&"line 999".to_string()), "{seen:?}");
}

#[test]
fn both_streams_keep_program_order_up_to_an_uncaught_failure() {
    let (program, dir) = compile(
        "failure",
        "stdout.println(\"one\");\nstderr.println(\"two\");\nstdout.print(\"three\");\n\
         mut zero: Int = 0;\nstdout.println(\"{1 / zero}\");",
    );
    let file = File::create(dir.join("both.txt")).unwrap();
    let status = Command::new(program)
        .stdout(file.try_clone().unwrap())
        .stderr(file)
        .status()
        .unwrap();
    assert!(!status.success());
    let written = std::fs::read_to_string(dir.join("both.txt")).unwrap();
    let written = written.replace("\r\n", "\n");
    assert!(
        written.starts_with("one\ntwo\nthreefatal error:"),
        "{written:?}"
    );
}

#[test]
fn a_prompt_is_delivered_before_reading_input() {
    let (program, _) = compile(
        "prompt",
        "stdout.print(\"name? \");\ninmut name = stdin.read_line();\nstdout.println(\"got it\");",
    );
    let mut child = Command::new(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = read_output(&mut child);
    read_until(&output, |seen| seen == b"name? ");
    drop(child.stdin.take());
    read_until(&output, |seen| seen.starts_with(b"got it"));
    assert!(child.wait().unwrap().success());
}

#[test]
fn a_waiting_program_has_delivered_what_it_printed() {
    let (program, _) = compile(
        "waiting",
        "stdout.println(\"listening\");\nTimer.sleep(600s);",
    );
    let mut child = Command::new(program)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = read_output(&mut child);
    let seen = output.recv_timeout(LIMIT);
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(
        lines(&seen.expect("output was not delivered")),
        ["listening"]
    );
}
