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
            "inner before greet",
            "inner after hello Ada",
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

    let output = run(&["check", "demo/fixtures/52-around-generico-no-soportado.zrk"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("CLI diagnostics are UTF-8");
    assert!(stderr.contains("E0497"), "{stderr}");
    assert!(stderr.contains("cannot preserve the callable contract of `identity` with `Around`"));
    assert!(!stderr.contains("E0508"), "{stderr}");

    let output = run(&[
        "check",
        "demo/fixtures/52-around-variadico-no-soportado.zrk",
    ]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).expect("CLI diagnostics are UTF-8");
    assert!(stderr.contains("E0497"), "{stderr}");
    assert!(stderr.contains("cannot preserve the callable contract of `first` with `Around`"));
    assert!(!stderr.contains("E0508"), "{stderr}");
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
