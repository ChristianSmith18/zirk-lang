use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(args)
        .current_dir(repository_root())
        .output()
        .expect("run the Zirk CLI")
}

#[test]
fn explicit_generated_applications_run_in_a_later_round_and_are_erased() {
    let output = run(&["run", "demo/fixtures/57-expansion-en-rondas.zrk"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout)
            .expect("CLI output is UTF-8")
            .lines()
            .collect::<Vec<_>>(),
        ["0"]
    );
    let stderr = String::from_utf8(output.stderr).expect("CLI diagnostics are UTF-8");
    assert!(!stderr.contains("decorator metadata"));
}

#[test]
fn recursive_generated_applications_report_a_bounded_cycle_trace() {
    let output = run(&["check", "demo/fixtures/58-expansion-circular.zrk"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("CLI diagnostics are UTF-8");
    assert!(stderr.contains("ZCT010"), "{stderr}");
    assert!(stderr.contains("expansion trace:"), "{stderr}");
    assert!(stderr.contains("Widget"), "{stderr}");
    assert!(stderr.contains("@Recursive"), "{stderr}");
}
