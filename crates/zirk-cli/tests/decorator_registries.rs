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
fn repeatable_class_decorators_aggregate_an_ordered_typed_registry() {
    let output = run(&["run", "demo/55-decoradores-framework-repetibles.zrk"]);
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
        ["Auth@before before", "Metrics@after after"]
    );
    let stderr = String::from_utf8(output.stderr).expect("CLI diagnostics are UTF-8");
    assert!(stderr.contains("N0498"), "the class inspection still runs");
    assert!(!stderr.contains("decorator metadata"));
}

#[test]
fn class_decorator_demo_runs_with_generated_typed_members_and_descriptor() {
    let output = run(&["run", "demo/50-decorador-clase.zrk"]);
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
        ["generated public id: 0", "generated route: GET /users"]
    );
}
