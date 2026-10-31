//! Native/interpreter parity for complete generic and variadic `Around` layers.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_CASE: AtomicUsize = AtomicUsize::new(0);

fn interpreter_runner() -> PathBuf {
    if let Some(path) = std::env::var_os("ZIRK_REPRO") {
        return PathBuf::from(path);
    }
    let test_executable = std::env::current_exe().expect("test executable path");
    let profile = test_executable
        .parent()
        .and_then(Path::parent)
        .expect("Cargo test executable is under <profile>/deps");
    let runner = profile.join("examples").join(if cfg!(windows) {
        "interp_repro.exe"
    } else {
        "interp_repro"
    });
    assert!(
        runner.is_file(),
        "missing interpreter harness at {}; build it with `cargo build -p zirk-browser --example interp_repro` or set ZIRK_REPRO",
        runner.display()
    );
    runner
}

fn run_pair(name: &str, source_text: &str) -> (Output, Output) {
    let case = NEXT_CASE.fetch_add(1, Ordering::Relaxed);
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "decorator_wrapper_parity_{}_{}_{}",
        std::process::id(),
        case,
        name
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("create isolated parity directory");
    let source = directory.join(format!("{name}.zrk"));
    std::fs::write(&source, source_text).expect("write parity source");

    let native = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg("run")
        .arg(&source)
        .current_dir(&directory)
        .output()
        .expect("run native compiler");
    let interpreted = Command::new(interpreter_runner())
        .arg(&source)
        .output()
        .expect("run interpreter harness");
    (native, interpreted)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

#[test]
fn generic_constraints_methods_and_variadic_around_match_both_engines() {
    let (native, interpreted) = run_pair(
        "generic_variadic_around",
        include_str!("../../../demo/57-decorador-around-generico-variadico.zrk"),
    );
    let expected = "generic\nab\nmethod\nmethod:method-default\nnamed:right\nleft:default\nnamed:right\nsuffix!\nsuffix?\nempty\none\none\nempty\nmethod-one\nabc\n";
    assert!(
        native.status.success(),
        "native failed:\n{}\n{}",
        text(&native.stdout),
        text(&native.stderr)
    );
    assert!(
        interpreted.status.success(),
        "interpreter failed:\n{}\n{}",
        text(&interpreted.stdout),
        text(&interpreted.stderr)
    );
    assert_eq!(text(&native.stdout), expected);
    let interpreted_payload = text(&interpreted.stdout)
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with("[completion: "))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(format!("{interpreted_payload}\n"), expected);
}

#[test]
fn repeatable_runtime_wrapper_values_match_both_engines() {
    let (native, interpreted) = run_pair(
        "repeatable_runtime_wrapper",
        include_str!("../../../demo/56-decoradores-repetibles-runtime.zrk"),
    );
    let expected = "local\nouter\nlocal\nbody\n";
    assert!(
        native.status.success(),
        "native failed:\n{}\n{}",
        text(&native.stdout),
        text(&native.stderr)
    );
    assert!(
        interpreted.status.success(),
        "interpreter failed:\n{}\n{}",
        text(&interpreted.stdout),
        text(&interpreted.stderr)
    );
    assert_eq!(text(&native.stdout), expected);
    let interpreted_payload = text(&interpreted.stdout)
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with("[completion: "))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(format!("{interpreted_payload}\n"), expected);
}

#[test]
fn repeatable_before_after_and_catch_values_match_both_engines() {
    let (native, interpreted) = run_pair(
        "repeatable_wrapper_forms",
        include_str!("../../../demo/58-decoradores-repetibles-todas-las-capas.zrk"),
    );
    let expected = "before outer\nbefore inner\nbody\nafter inner\nafter outer\nok\nbefore outer\nbefore inner\nbody\ncatch inner\ncatch outer\nescaped failure\n";
    assert!(
        native.status.success(),
        "native failed:\n{}\n{}",
        text(&native.stdout),
        text(&native.stderr)
    );
    assert!(
        interpreted.status.success(),
        "interpreter failed:\n{}\n{}",
        text(&interpreted.stdout),
        text(&interpreted.stderr)
    );
    assert_eq!(text(&native.stdout), expected);
    let interpreted_payload = text(&interpreted.stdout)
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with("[completion: "))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(format!("{interpreted_payload}\n"), expected);
}

#[test]
fn transparent_around_layers_do_not_emit_runtime_callable_allocations() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../demo/57-decorador-around-generico-variadico.zrk");
    let mut diagnostics = zirk_diagnostics::DiagnosticSink::default();
    let frontend = zirk_cli::frontend::run_frontend(&path, &mut diagnostics)
        .expect("generic and variadic transparent wrappers type-check");
    let module = zirk_ir::lower(&frontend.program, &frontend.checked);
    let callable_allocations = module
        .functions
        .iter()
        .flat_map(|function| &function.blocks)
        .flat_map(|block| &block.instructions)
        .filter(|instruction| matches!(instruction.kind, zirk_ir::InstKind::MakeCallable { .. }))
        .count();
    assert_eq!(
        callable_allocations, 0,
        "transparent generic/variadic Around wrappers must not allocate next callables per invocation"
    );
}
