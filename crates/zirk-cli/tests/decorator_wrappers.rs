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
fn function_wrapper_layers_run_in_source_order_and_transform_the_result() {
    let output = run(&["run", "demo/52-decorador-funcion.zrk"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("CLI output is UTF-8");
    let lines = stdout.lines().collect::<Vec<_>>();
    assert_eq!(
        lines,
        [
            "outer before greet",
            "around before greet",
            "around after greet",
            "outer after hello Ada",
            "hello Ada!",
        ]
    );
}

#[test]
fn concrete_method_wrappers_run_and_bodyless_wrapping_is_rejected() {
    let output = run(&["run", "demo/53-decorador-metodo.zrk"]);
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
        ["before greet", "after hello Ada", "hello Ada"]
    );

    let output = run(&["check", "demo/fixtures/53-decorador-metodo-sin-cuerpo.zrk"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("CLI diagnostics are UTF-8");
    assert!(stderr.contains("E0499"));
    assert!(stderr.contains("wraps bodyless method `read`"));
}

#[test]
fn before_and_around_wrappers_preserve_generic_default_and_variadic_parameters() {
    let output = run(&["run", "demo/fixtures/52-wrapper-firma-completa.zrk"]);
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
        [
            "before identity",
            "generic",
            "before identity",
            "7",
            "hello Ada",
            "hello Lin",
            "before first",
            "A",
        ]
    );

    let output = run(&["run", "demo/fixtures/52-around-generico.zrk"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "7");

    let output = run(&["run", "demo/fixtures/52-around-variadico.zrk"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "one");

    let malformed = run(&["check", "demo/fixtures/52-around-malformado.zrk"]);
    assert!(!malformed.status.success());
    let stderr = String::from_utf8_lossy(&malformed.stderr);
    assert!(stderr.contains("E0406"), "{stderr}");
    assert!(
        !stderr.contains("E0497"),
        "malformed forwarding must use ordinary callable checking: {stderr}"
    );
}

#[test]
fn wrapper_preserves_the_targets_declared_throw_effect() {
    let output = run(&["run", "demo/fixtures/53-wrapper-throws.zrk"]);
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
        [
            "before fail",
            "caught wrapper",
            "still visible",
            "recovered handled",
            "42",
            "still visible alternate",
        ]
    );
}

#[test]
fn attribute_and_initialization_parameter_inspection_validate_declared_types() {
    for (demo, expected) in [
        ("demo/51-decorador-atributo.zrk", "Ada"),
        ("demo/54-decorador-parametro.zrk", "3"),
    ] {
        let output = run(&["run", demo]);
        assert!(
            output.status.success(),
            "{demo}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout)
                .expect("CLI output is UTF-8")
                .lines()
                .collect::<Vec<_>>(),
            [expected]
        );
    }

    for (fixture, expected_message) in [
        (
            "demo/fixtures/51-atributo-valor-invalido.zrk",
            "@NonEmptyAttribute requires `name` to be non-empty",
        ),
        (
            "demo/fixtures/54-parametro-minimo-invalido.zrk",
            "@Minimum requires `value` to be at least 3",
        ),
    ] {
        let output = run(&["run", fixture]);
        assert!(
            output.status.success(),
            "{fixture}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout)
                .expect("CLI output is UTF-8")
                .lines()
                .collect::<Vec<_>>(),
            [expected_message]
        );
    }

    for (fixture, target_name, expected_message, application) in [
        (
            "demo/fixtures/51-atributo-tipo-invalido.zrk",
            "attribute `display_name`",
            "requires a String field",
            "@StringAttribute",
        ),
        (
            "demo/fixtures/54-parametro-tipo-invalido.zrk",
            "parameter `value`",
            "requires an Int32 parameter",
            "@Int32Parameter",
        ),
    ] {
        let output = run(&["check", fixture]);
        assert!(!output.status.success());
        let stderr = String::from_utf8(output.stderr).expect("CLI diagnostics are UTF-8");
        assert!(stderr.contains("E0498"), "{stderr}");
        assert!(stderr.contains(target_name), "{stderr}");
        assert!(stderr.contains(expected_message), "{stderr}");
        assert!(stderr.contains(application), "{stderr}");
    }
}

#[test]
fn generic_targets_expand_once_and_overrides_do_not_inherit_decorators() {
    let output = run(&["run", "demo/fixtures/56-generic-and-override-expansion.zrk"]);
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
        ["base wrapper", "base", "child"]
    );
}

#[test]
fn repeatable_runtime_wrappers_bind_each_typed_application_once() {
    let output = run(&["run", "demo/56-decoradores-repetibles-runtime.zrk"]);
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
        ["local", "outer", "local", "body"]
    );
}

#[test]
fn frontend_exposes_compiler_emitted_framework_metadata() {
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let result = zirk_cli::frontend::run_frontend(
        &repository_root().join("demo/fixtures/framework-metadata-frontend.zrk"),
        &mut sink,
    )
    .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    assert_eq!(result.framework_metadata.len(), 1);
    let emitted = &result.framework_metadata[0];
    assert_eq!(emitted.schema, "route");
    assert_eq!(emitted.record_type, "RouteDescriptor");
    assert_eq!(emitted.target_name, "list_items");
    assert_eq!(emitted.target_reference.declaration(), "list_items");
}

#[test]
fn runtime_wrapper_layers_fail_at_the_fourth_application() {
    let output = run(&["check", "demo/fixtures/56-runtime-wrapper-overflow.zrk"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E0497"), "{stderr}");
    assert!(
        stderr.contains("maximum of 3 runtime wrapper layers"),
        "{stderr}"
    );
}

#[test]
fn repeatable_wrappers_materialize_each_supported_scalar_literal() {
    let output = run(&["run", "demo/fixtures/56-runtime-wrapper-scalars.zrk"]);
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
        ["true", "4", "ready", "Q", "2s", "null"]
    );
}

#[test]
fn repeatable_before_after_and_catch_layers_keep_each_application_value() {
    let output = run(&["run", "demo/58-decoradores-repetibles-todas-las-capas.zrk"]);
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
        [
            "before outer",
            "body",
            "after outer",
            "ok",
            "before outer",
            "body",
            "catch outer",
            "escaped failure",
        ]
    );
}

#[test]
fn repeatable_wrapper_rejects_dynamic_values_without_running_argument_effects() {
    let output = run(&[
        "run",
        "demo/fixtures/56-runtime-wrapper-dynamic-no-soportado.zrk",
    ]);
    assert!(!output.status.success());
    assert!(
        output.stdout.is_empty(),
        "compile-time arguments must not run at runtime"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E0496"), "{stderr}");
    assert!(
        stderr.contains("forbidden compile-time operation"),
        "{stderr}"
    );
}

#[test]
fn repeatable_wrapper_rejects_aggregate_application_values() {
    let output = run(&[
        "check",
        "demo/fixtures/56-runtime-wrapper-aggregate-no-soportado.zrk",
    ]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E0497"), "{stderr}");
    assert!(
        stderr.contains("cannot bind its application values"),
        "{stderr}"
    );
    assert!(
        stderr.contains("aggregates, handles, and dynamic expressions"),
        "{stderr}"
    );
}

#[test]
fn repeatable_wrapper_captures_are_hygienic_when_names_match_target_parameters() {
    let output = run(&[
        "run",
        "demo/fixtures/56-runtime-wrapper-parameter-capture.zrk",
    ]);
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
        ["7", "9"]
    );
}
