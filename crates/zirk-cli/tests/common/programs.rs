//! Runs or checks a program written in a test.

use std::path::PathBuf;
use std::process::Command;

pub struct Outcome {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// `zirk <command> main.zrk <arguments>` in a directory with these files.
pub fn zirk(name: &str, command: &str, files: &[(&str, &str)], arguments: &[&str]) -> Outcome {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    for (file, text) in files {
        std::fs::write(directory.join(file), text).unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args([command, "main.zrk"])
        .args(arguments)
        .current_dir(&directory)
        .output()
        .unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    Outcome {
        success: output.status.success(),
        stdout: text(&output.stdout),
        stderr: text(&output.stderr),
    }
}

impl Outcome {
    pub fn prints(&self, expected: &str) {
        assert!(self.success, "{}", self.stderr);
        assert_eq!(self.stdout, expected, "{}", self.stderr);
    }

    pub fn refuses(&self, code: &str, parts: &[&str]) {
        assert!(!self.success, "an error was expected:\n{}", self.stdout);
        let errors = self.stderr.matches("error[").count();
        assert_eq!(errors, 1, "{}", self.stderr);
        assert!(
            self.stderr.contains(&format!("error[{code}]")),
            "{}",
            self.stderr
        );
        for part in parts {
            assert!(
                self.stderr.contains(part),
                "no `{part}` in:\n{}",
                self.stderr
            );
        }
    }
}
