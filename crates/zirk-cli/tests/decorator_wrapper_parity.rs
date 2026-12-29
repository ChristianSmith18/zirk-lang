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

fn run_native_only(name: &str, source_text: &str) -> Output {
    let case = NEXT_CASE.fetch_add(1, Ordering::Relaxed);
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "decorator_wrapper_native_{}_{}_{}",
        std::process::id(),
        case,
        name
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("create isolated native execution directory");
    let source = directory.join(format!("{name}.zrk"));
    std::fs::write(&source, source_text).expect("write native stress source");
    Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg("run")
        .arg(&source)
        .current_dir(&directory)
        .output()
        .expect("run native compiler")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn interpreter_payload(output: &Output) -> String {
    text(&output.stdout)
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with("[completion: ") && !line.starts_with("[diag "))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

fn assert_successful_pair(name: &str, source: &str, expected: &str) {
    let (native, interpreted) = run_pair(name, source);
    assert!(
        native.status.success(),
        "native {name} failed:\n{}\n{}",
        text(&native.stdout),
        text(&native.stderr)
    );
    assert!(
        interpreted.status.success(),
        "interpreter harness {name} failed:\n{}",
        text(&interpreted.stdout)
    );
    assert_eq!(text(&native.stdout), expected, "native output for {name}");
    assert_eq!(
        interpreter_payload(&interpreted),
        expected,
        "interpreter output for {name}"
    );
}

#[test]
fn all_documented_decorator_targets_and_validation_paths_match_both_engines() {
    // These cases jointly cover class, attribute, function, method, and
    // parameter targets; parameter validators on functions, methods, lambdas,
    // and initializers; generated declarations; repeatable applications; and
    // handled wrapper/validation failures.
    let cases = [
        (
            "class_target",
            include_str!("../../../demo/50-decorador-clase.zrk"),
            "generated public id: 0\ngenerated route: GET /users\n",
        ),
        (
            "attribute_target",
            include_str!("../../../demo/51-decorador-atributo.zrk"),
            "Ada\n",
        ),
        (
            "function_target",
            include_str!("../../../demo/52-decorador-funcion.zrk"),
            "outer before greet\naround before greet\naround after greet\nouter after hello Ada\nhello Ada!\n",
        ),
        (
            "method_target",
            include_str!("../../../demo/53-decorador-metodo.zrk"),
            "before greet\nafter hello Ada\nhello Ada\n",
        ),
        (
            "parameter_target",
            include_str!("../../../demo/54-decorador-parametro.zrk"),
            "3\n",
        ),
        (
            "parameter_range",
            include_str!("../../../demo/fixtures/54-parametro-rango.zrk"),
            "3\n@Range requires `value` to be at most 5\n@Range requires `value` to be at least 2\n",
        ),
        (
            "all_parameter_contexts",
            include_str!("../../../demo/fixtures/59-parametro-lambda-validation.zrk"),
            "function: 3\nfunction: @Minimum requires `value` to be at least 3\ninitializer: 3\ninitializer: @Minimum requires `value` to be at least 3\nmethod: 3\nmethod: @Minimum requires `value` to be at least 3\nlambda: 3\nlambda: @Minimum requires `value` to be at least 3\n",
        ),
        (
            "repeatable_framework",
            include_str!("../../../demo/55-decoradores-framework-repetibles.zrk"),
            "Auth@before before\nMetrics@after after\n",
        ),
        (
            "repeatable_runtime_arguments",
            include_str!("../../../demo/56-decoradores-repetibles-runtime.zrk"),
            "local\nouter\nlocal\nbody\n",
        ),
        (
            "repeatable_wrapper_records",
            include_str!("../../../demo/fixtures/56-runtime-wrapper-record.zrk"),
            "outer\n2\ninner\n1\n",
        ),
        (
            "repeatable_wrapper_numeric_records",
            include_str!("../../../demo/fixtures/56-runtime-wrapper-numeric-record.zrk"),
            "0.25\n1.25\n0.5\n2.5\n",
        ),
        (
            "repeatable_wrapper_nested_aggregates",
            include_str!("../../../demo/fixtures/56-runtime-wrapper-nested-aggregate.zrk"),
            "outer\n10\nedge\ninner\n1\ncore\nbody\n",
        ),
        (
            "repeatable_wrapper_lists",
            include_str!("../../../demo/fixtures/56-runtime-wrapper-list.zrk"),
            "outer\n2\n1\nfallback\n1\n3\nfallback\n0\nempty\n5\n",
        ),
        (
            "repeatable_wrapper_capture_hygiene",
            include_str!("../../../demo/fixtures/56-runtime-wrapper-parameter-capture.zrk"),
            "7\n9\n",
        ),
        (
            "repeatable_wrapper_nested_scope",
            include_str!("../../../demo/fixtures/56-runtime-wrapper-shadowing.zrk"),
            "default\n99\n",
        ),
        (
            "repeatable_wrapper_maps",
            include_str!("../../../demo/fixtures/56-runtime-wrapper-map.zrk"),
            "2\ntrue\n10\n0\nfalse\n0\n1\nfalse\n0\n",
        ),
        (
            "generic_variadic_around",
            include_str!("../../../demo/57-decorador-around-generico-variadico.zrk"),
            "generic\nab\nmethod\nmethod:method-default\nnamed:right\nleft:default\nnamed:right\nsuffix!\nsuffix?\nempty\none\none\nempty\nmethod-one\nabc\n",
        ),
        (
            "repeatable_wrapper_forms",
            include_str!("../../../demo/58-decoradores-repetibles-todas-las-capas.zrk"),
            "before outer\nbody\nafter outer\nok\nbefore outer\nbody\ncatch outer\nescaped failure\n",
        ),
        (
            "generated_class_surface",
            include_str!("../../../demo/59-decoradores-generacion-completa.zrk"),
            "generated field: 0\ngenerated method: ready\ngenerated contract: Ada\ngenerated descriptor: GET /users\n",
        ),
        (
            "wrapper_throws",
            include_str!("../../../demo/fixtures/53-wrapper-throws.zrk"),
            "before fail\ncaught wrapper\nstill visible\nrecovered handled\n42\nstill visible alternate\n",
        ),
        (
            "generic_and_override_expansion",
            include_str!("../../../demo/fixtures/56-generic-and-override-expansion.zrk"),
            "base wrapper\nbase\nchild\n",
        ),
        (
            "bounded_expansion_rounds",
            include_str!("../../../demo/fixtures/57-expansion-en-rondas.zrk"),
            "0\n",
        ),
    ];

    for (name, source, expected) in cases {
        assert_successful_pair(name, source, expected);
    }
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
    assert_eq!(interpreter_payload(&interpreted), expected);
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
    assert_eq!(interpreter_payload(&interpreted), expected);
}

#[test]
fn high_volume_variadic_around_stays_within_native_stack_and_matches_interpreter_limit() {
    let stress_source = include_str!("../../../demo/fixtures/58-variadic-sigbus-repro.zrk");
    let (native_limited, interpreted_limited) = run_pair(
        "variadic_around_interpreter_limit",
        &stress_source.replace("2000000", "1000"),
    );
    assert!(
        native_limited.status.success(),
        "native limited workload failed:\n{}",
        text(&native_limited.stderr)
    );
    assert!(
        interpreted_limited.status.success(),
        "interpreter limited workload failed:\n{}",
        text(&interpreted_limited.stdout)
    );
    assert_eq!(text(&native_limited.stdout), "499500\n");
    assert_eq!(interpreter_payload(&interpreted_limited), "499500\n");

    let native_stress = run_native_only("variadic_around_two_million", stress_source);
    assert!(
        native_stress.status.success(),
        "two-million-call native workload failed:\n{}\n{}",
        text(&native_stress.stdout),
        text(&native_stress.stderr)
    );
    assert_eq!(text(&native_stress.stdout), "1999999000000\n");
}

#[test]
fn before_after_and_catch_values_match_both_engines_within_wrapper_cap() {
    let (native, interpreted) = run_pair(
        "repeatable_wrapper_forms",
        include_str!("../../../demo/58-decoradores-repetibles-todas-las-capas.zrk"),
    );
    let expected =
        "before outer\nbody\nafter outer\nok\nbefore outer\nbody\ncatch outer\nescaped failure\n";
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
    assert_eq!(interpreter_payload(&interpreted), expected);
}

/// Callable values the compiled program creates, by static site.
fn callable_allocations(fixture: &str) -> usize {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../demo/fixtures")
        .join(fixture);
    let mut diagnostics = zirk_diagnostics::DiagnosticSink::default();
    let frontend = zirk_cli::frontend::run_frontend(&path, &mut diagnostics).unwrap_or_else(|| {
        panic!(
            "{}",
            diagnostics.render(zirk_diagnostics::RenderStyle::Human)
        )
    });
    zirk_ir::lower(&frontend.program, &frontend.checked)
        .functions
        .iter()
        .flat_map(|function| &function.blocks)
        .flat_map(|block| &block.instructions)
        .filter(|instruction| matches!(instruction.kind, zirk_ir::InstKind::MakeCallable { .. }))
        .count()
}

#[test]
fn wrappers_that_only_call_next_create_no_callable_values() {
    assert_successful_pair(
        "direct_wrappers",
        include_str!("../../../demo/fixtures/60-envoltorios-directos.zrk"),
        "9\nenter layered\n9\n0\n15\nretry\n4\n7\ngeneric\n3\ngeneric\ntext\n5\n-1\n11\n",
    );
    assert_eq!(callable_allocations("60-envoltorios-directos.zrk"), 0);
}

#[test]
fn one_wrapper_forwards_the_arguments_of_any_signature() {
    assert_successful_pair(
        "forwarded_arguments",
        include_str!("../../../demo/fixtures/61-reenvio-argumentos.zrk"),
        "enter answer\n42\nenter greet\nhello Ada\nenter greet\nbye Ada\nenter count\n6\nenter same\ntext\n3\n305\n11\nmethod add\n6\n",
    );
}

#[test]
fn a_catch_wrapper_keeps_its_place_beside_around() {
    assert_successful_pair(
        "catch_with_around",
        include_str!("../../../demo/fixtures/61-catch-con-around.zrk"),
        "enter outside\nrecovered outside: failed\n1\nenter outside\nleave outside\n10\nenter inside\nrecovered inside: failed\nleave inside\n2\nenter load\nrecovered load: failed\n3\n",
    );
}

#[test]
fn wrappers_that_use_next_as_a_value_keep_their_behavior() {
    assert_successful_pair(
        "escaping_wrappers",
        include_str!("../../../demo/fixtures/60-envoltorios-next-escapa.zrk"),
        "9\n50\n",
    );
    assert!(callable_allocations("60-envoltorios-next-escapa.zrk") > 0);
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

#[test]
fn a_wrapper_that_only_forwards_leaves_the_function_as_it_was() {
    let functions = |decorated: bool| {
        let application = if decorated { "@Forward" } else { "" };
        let source = format!(
            "fn dec Forward() {{ function(target) {{ match target.transform {{ Wrap(wrapper) => {{ match target.wrap {{ Around(next) => {{ return next(...); }} _ => {{}} }} }} _ => {{}} }} }} }}\n{application} fn add(left: Int32, right: Int32): Int32 {{ inmut sum: Int32 = left + right; return sum; }}\nfn main(): Void {{ inmut total: Int32 = add(1, 2); }}\nmain();\n"
        );
        let path = std::env::temp_dir().join(format!(
            "zirk-forwarding-{}-{decorated}.zrk",
            std::process::id()
        ));
        std::fs::write(&path, source).expect("write the program");
        let mut diagnostics = zirk_diagnostics::DiagnosticSink::default();
        let frontend = zirk_cli::frontend::run_frontend(&path, &mut diagnostics)
            .unwrap_or_else(|| panic!("{:?}", diagnostics.diagnostics()));
        let _ = std::fs::remove_file(&path);
        zirk_ir::lower(&frontend.program, &frontend.checked)
            .functions
            .iter()
            .map(|function| {
                let instructions = function.blocks.iter().map(|block| block.instructions.len());
                (function.name.clone(), instructions.sum::<usize>())
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(functions(true), functions(false));
}
