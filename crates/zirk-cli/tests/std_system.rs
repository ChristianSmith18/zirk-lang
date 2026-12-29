//! `std.system`: the process snapshots, immediate exit and what stays private.

use std::path::PathBuf;
use std::process::{Command, Output};

fn zirk(command: &str, name: &str, source: &str) -> (PathBuf, Output) {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("std_system_{name}"));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join(format!("{name}.zrk"));
    std::fs::write(&file, source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg(command)
        .arg(&file)
        .current_dir(&directory)
        .output()
        .unwrap();
    (directory, output)
}

#[test]
fn a_program_reads_its_arguments_and_exits_at_once() {
    let (directory, built) = zirk(
        "build",
        "exit",
        "import { stdout } from std.io;\n\
         import { System, exit } from std.system;\n\n\
         fn main(): Void {\n\
             for argument in System.arguments {\n\
                 stdout.println(argument);\n\
             }\n\
             try {\n\
                 stdout.println(\"before\");\n\
                 exit(7);\n\
             } finally {\n\
                 stdout.println(\"not reached\");\n\
             }\n\
         }\n\
         main();\n",
    );
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let program = directory
        .join("build")
        .join(format!("exit{}", std::env::consts::EXE_SUFFIX));
    let output = Command::new(program)
        .args(["one", "two words", "; rm -rf x"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "one\ntwo words\n; rm -rf x\nbefore\n"
    );
}

#[track_caller]
fn refuses(name: &str, body: &str, code: &str) {
    let source = format!(
        "import {{ System, Platform }} from std.system;\n\n\
         fn main(): Void {{\n{body}\n}}\nmain();\n"
    );
    let (_, output) = zirk("check", name, &source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{name} was accepted");
    assert!(stderr.contains(&format!("error[{code}]")), "{stderr}");
}

#[test]
fn what_a_program_reads_cannot_be_changed() {
    refuses("list", "System.arguments.add(\"x\");", "E0430");
}
