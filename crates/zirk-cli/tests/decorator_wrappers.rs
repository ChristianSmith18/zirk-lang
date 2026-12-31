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
fn abstract_method_inspection_succeeds_while_unsupported_targets_fail_explicitly() {
    let inspection = run(&["check", "demo/fixtures/59-method-abstract-inspection.zrk"]);
    assert!(
        inspection.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&inspection.stderr)
    );
    let stderr = String::from_utf8(inspection.stderr).expect("diagnostics are UTF-8");
    assert!(
        stderr.contains("inspected abstract method read"),
        "{stderr}"
    );

    let unsupported = run(&["check", "demo/fixtures/59-unsupported-decorator-target.zrk"]);
    assert!(!unsupported.status.success());
    let stderr = String::from_utf8(unsupported.stderr).expect("diagnostics are UTF-8");
    assert_eq!(stderr.matches("error[E0320]").count(), 2, "{stderr}");
    assert!(stderr.contains("construct` is not one of the five supported decorator targets"));
    assert!(stderr.contains("enum declarations are not decorator targets"));

    let invalid_lambda = run(&[
        "check",
        "demo/fixtures/59-parametro-lambda-tipo-invalido.zrk",
    ]);
    assert!(!invalid_lambda.status.success());
    let stderr = String::from_utf8(invalid_lambda.stderr).expect("diagnostics are UTF-8");
    assert!(stderr.contains("E0497"), "{stderr}");
    assert!(stderr.contains("parameter `value`"), "{stderr}");

    let invalid_method = run(&[
        "check",
        "demo/fixtures/59-parametro-metodo-tipo-invalido.zrk",
    ]);
    assert!(!invalid_method.status.success());
    let stderr = String::from_utf8(invalid_method.stderr).expect("diagnostics are UTF-8");
    assert!(stderr.contains("E0497"), "{stderr}");
    assert!(stderr.contains("parameter `value`"), "{stderr}");

    for (fixture, diagnostic) in [
        (
            "demo/fixtures/59-parametro-funcion-tipo-invalido.zrk",
            "requires an integer, binary-float, or Decimal attribute or non-variadic parameter",
        ),
        (
            "demo/fixtures/59-parametro-metodo-tipo-invalido.zrk",
            "requires an integer, binary-float, or Decimal attribute or non-variadic parameter",
        ),
        (
            "demo/fixtures/59-metodo-around-argumento-invalido.zrk",
            "there is no implicit conversion from String to Int32",
        ),
    ] {
        let invalid = run(&["check", fixture]);
        assert!(!invalid.status.success(), "{fixture} unexpectedly passed");
        let stderr = String::from_utf8(invalid.stderr).expect("diagnostics are UTF-8");
        assert!(stderr.contains(diagnostic), "{fixture}: {stderr}");
    }
}

#[test]
fn a_wrapper_body_instantiates_what_it_uses_for_each_generic_target() {
    let output = run(&["run", "demo/fixtures/52-around-clase-generica.zrk"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout)
            .expect("CLI output is UTF-8")
            .replace("\r\n", "\n"),
        "pair 2\nkept 1\ntext\npair 2\nkept 1\n7\npair 2\nkept 1\ntrue\n"
    );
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
fn numeric_parameter_constraints_compose_minimum_and_maximum_in_order() {
    let output = run(&["run", "demo/fixtures/54-parametro-rango.zrk"]);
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
            "3",
            "@Range requires `value` to be at most 5",
            "@Range requires `value` to be at least 2",
        ]
    );

    let invalid = run(&[
        "check",
        "demo/fixtures/54-parametro-rango-tipo-invalido.zrk",
    ]);
    assert!(!invalid.status.success());
    let stderr = String::from_utf8(invalid.stderr).expect("diagnostics are UTF-8");
    assert!(stderr.contains("E0497"), "{stderr}");
    assert!(stderr.contains("require_at_least"), "{stderr}");
}

#[test]
fn parameter_validation_runs_for_functions_methods_lambdas_and_initializers() {
    let output = run(&["run", "demo/fixtures/59-parametro-lambda-validation.zrk"]);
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
            "function: 3",
            "function: @Minimum requires `value` to be at least 3",
            "initializer: 3",
            "initializer: @Minimum requires `value` to be at least 3",
            "method: 3",
            "method: @Minimum requires `value` to be at least 3",
            "lambda: 3",
            "lambda: @Minimum requires `value` to be at least 3",
        ]
    );
}

#[test]
fn generated_method_copies_a_typed_generic_helper_and_rejects_collisions() {
    let output = run(&["run", "demo/fixtures/59-metodo-generado.zrk"]);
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
        ["42", "typed"]
    );

    let collision = run(&["check", "demo/fixtures/59-metodo-generado-colision.zrk"]);
    assert!(!collision.status.success());
    let stderr = String::from_utf8(collision.stderr).expect("diagnostics are UTF-8");
    assert!(stderr.contains("E0497"), "{stderr}");
    assert!(
        stderr.contains("generated public method `existing`"),
        "{stderr}"
    );
    assert!(stderr.contains("AddIdentityMethod"), "{stderr}");
    assert!(
        stderr.contains("related: generated by `@AddIdentityMethod`"),
        "{stderr}"
    );

    for (fixture, reason) in [
        (
            "demo/fixtures/59-metodo-generado-raw.zrk",
            "incompatible types",
        ),
        (
            "demo/fixtures/59-metodo-generado-visibilidad.zrk",
            "MethodDescriptor",
        ),
    ] {
        let invalid = run(&["check", fixture]);
        assert!(!invalid.status.success(), "{fixture} unexpectedly passed");
        let stderr = String::from_utf8(invalid.stderr).expect("diagnostics are UTF-8");
        assert!(stderr.contains("E0497"), "{fixture}: {stderr}");
        assert!(stderr.contains(reason), "{fixture}: {stderr}");
    }
}

#[test]
fn generated_method_collision_retains_target_application_and_source_spans() {
    let path = repository_root().join("demo/fixtures/59-metodo-generado-colision.zrk");
    let mut diagnostics = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&path, &mut diagnostics).is_none());
    let diagnostic = diagnostics
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.code == zirk_diagnostics::Code::new("E0497"))
        .expect("generated member collision diagnostic");
    let primary = diagnostic
        .location
        .as_ref()
        .expect("primary source location");
    assert!(primary.file.ends_with("59-metodo-generado-colision.zrk"));
    assert_eq!((primary.line, primary.column), (19, 17));
    assert!(diagnostic.message.contains("@AddIdentityMethod"));
    assert!(diagnostic.message.contains("method `existing`"));
    assert!(diagnostic.message.contains("class `Factory`"));
    assert!(!diagnostic.related.is_empty(), "origin chain is retained");
    let application = &diagnostic.related[0];
    assert!(application.message.contains("@AddIdentityMethod"));
    assert!(application.message.contains("class `Factory`"));
    assert!(
        application
            .location
            .file
            .ends_with("59-metodo-generado-colision.zrk")
    );
    assert_eq!(
        (application.location.line, application.location.column),
        (26, 1)
    );
}

#[test]
fn generated_methods_preserve_defaults_variadics_and_declared_errors() {
    let output = run(&["run", "demo/fixtures/59-metodo-generado-firma-completa.zrk"]);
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
        ["42", "typed", "hello Ada", "hello Lin", "one", "negative"]
    );
}

#[test]
fn generated_class_demo_covers_field_method_contract_and_descriptor() {
    let output = run(&["run", "demo/59-decoradores-generacion-completa.zrk"]);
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
            "generated field: 0",
            "generated method: ready",
            "generated contract: Ada",
            "generated descriptor: GET /users",
        ]
    );
}

#[test]
fn invalid_later_repeatable_validator_application_commits_no_runtime_output() {
    let output = run(&["run", "demo/fixtures/59-validator-group-transaction.zrk"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).expect("diagnostics are UTF-8");
    assert_eq!(stderr.matches("error[E0497]").count(), 1, "{stderr}");
    assert!(stderr.contains("cannot apply `builder.require_nonempty` to parameter `value`"));
    assert!(stderr.contains("59-validator-group-transaction.zrk:19:5"));
    assert!(stderr.contains("59-validator-group-transaction.zrk:20:5"));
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
fn repeatable_wrappers_materialize_each_typed_record_layer() {
    let output = run(&["run", "demo/fixtures/56-runtime-wrapper-record.zrk"]);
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
        ["outer", "2", "inner", "1"]
    );
}

#[test]
fn repeatable_wrappers_preserve_float_and_decimal_record_fields() {
    let output = run(&["run", "demo/fixtures/56-runtime-wrapper-numeric-record.zrk"]);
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
        ["0.25", "1.25", "0.5", "2.5"]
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
fn runtime_allocation_instrumentation_reports_gc_managed_objects_separately() {
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args([
            "run",
            "demo/fixtures/56-runtime-wrapper-nested-aggregate.zrk",
        ])
        .env("ZIRK_ALLOC_STATS", "1")
        .current_dir(repository_root())
        .output()
        .expect("run instrumented decorator fixture");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stats = stderr
        .lines()
        .find(|line| line.starts_with("ZIRK_RUNTIME_STATS gc_managed_objects_allocated="))
        .expect("opt-in runtime instrumentation emits a typed allocation counter");
    let count = stats
        .split_once('=')
        .and_then(|(_, value)| value.parse::<u64>().ok())
        .expect("counter is an unsigned allocation count");
    assert!(count > 0, "fixture performs managed runtime allocations");
}

#[test]
fn repeatable_wrapper_materializes_each_list_application() {
    let output = run(&["run", "demo/fixtures/56-runtime-wrapper-list.zrk"]);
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
            "outer", "2", "1", "fallback", "1", "3", "fallback", "0", "empty", "5",
        ]
    );
}

#[test]
fn repeatable_wrapper_materializes_const_map_helpers_per_application() {
    let output = run(&["run", "demo/fixtures/56-runtime-wrapper-map.zrk"]);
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
        ["2", "true", "10", "0", "false", "0", "1", "false", "0",]
    );
}

#[test]
fn const_function_record_alias_support_is_limited_to_structural_objects() {
    let output = run(&[
        "check",
        "demo/fixtures/56-runtime-wrapper-union-alias-unsupported.zrk",
    ]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E0483"), "{stderr}");
    assert!(stderr.contains("invalid const function `echo`"), "{stderr}");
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
