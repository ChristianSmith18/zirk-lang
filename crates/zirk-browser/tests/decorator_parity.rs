use std::path::{Path, PathBuf};
use zirk_browser::contract::{Request, Response};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn browser_run(relative_path: &str) -> Response {
    let source = std::fs::read_to_string(root().join(relative_path)).expect("read demo source");
    zirk_browser::run(Request {
        api_version: zirk_browser::API_VERSION,
        source,
        virtual_name: relative_path.into(),
        limits: None,
        trace: None,
    })
}

fn public_api_fingerprint(index: &zirk_sema::SemanticIndex) -> Vec<String> {
    let mut declarations = index
        .symbols()
        .iter()
        .filter(|symbol| {
            symbol.visibility == zirk_sema::SemanticVisibility::Public
                && !symbol.is_standard_library
                && !symbol.name.starts_with("$zirk.")
        })
        .map(|symbol| {
            format!(
                "{:?}:{}:{}",
                symbol.kind,
                symbol.name,
                symbol.type_text.as_deref().unwrap_or("")
            )
        })
        .collect::<Vec<_>>();
    declarations.sort();
    declarations.dedup();
    declarations
}

fn assert_frontend_parity(relative_path: &str) {
    let path = root().join(relative_path);
    let source = std::fs::read_to_string(&path).expect("read parity source");
    let (browser, browser_diagnostics) = zirk_browser::check_source(&source, relative_path);
    let mut native_diagnostics = zirk_diagnostics::DiagnosticSink::new();
    let native = zirk_cli::frontend::run_frontend(&path, &mut native_diagnostics);
    assert_eq!(
        browser_diagnostics
            .diagnostics()
            .iter()
            .map(|diagnostic| (diagnostic.code.as_str(), diagnostic.message.as_str()))
            .collect::<Vec<_>>(),
        native_diagnostics
            .diagnostics()
            .iter()
            .map(|diagnostic| (diagnostic.code.as_str(), diagnostic.message.as_str()))
            .collect::<Vec<_>>(),
        "diagnostic parity for {relative_path}"
    );
    let browser = browser.unwrap_or_else(|| {
        panic!("browser frontend failed for {relative_path}: {browser_diagnostics:?}")
    });
    let native = native.unwrap_or_else(|| {
        panic!("native frontend failed for {relative_path}: {native_diagnostics:?}")
    });
    assert_eq!(
        public_api_fingerprint(&browser.checked.semantic_index),
        public_api_fingerprint(&native.checked.semantic_index),
        "generated public API parity for {relative_path}"
    );
}

fn browser_output(response: &Response, destination: &str) -> String {
    response
        .output
        .iter()
        .filter(|event| event.destination == destination)
        .map(|event| event.text.as_str())
        .collect()
}

#[test]
fn native_and_browser_execution_match_for_each_decorator_target_and_wrapper_form() {
    // The first five demos exercise class, attribute, function, method, and
    // initialization-parameter targets. The framework and throw fixtures add
    // repeatable groups plus before/after/around/catch/result-transform paths.
    for (relative_path, expected_stdout) in [
        (
            "demo/50-decorador-clase.zrk",
            "generated public id: 0\ngenerated route: GET /users\n",
        ),
        ("demo/51-decorador-atributo.zrk", "Ada\n"),
        (
            "demo/52-decorador-funcion.zrk",
            "outer before greet\naround before greet\naround after greet\nouter after hello Ada\nhello Ada!\n",
        ),
        (
            "demo/53-decorador-metodo.zrk",
            "before greet\nafter hello Ada\nhello Ada\n",
        ),
        ("demo/54-decorador-parametro.zrk", "3\n"),
        (
            "demo/55-decoradores-framework-repetibles.zrk",
            "Auth@before before\nMetrics@after after\n",
        ),
        (
            "demo/fixtures/53-wrapper-throws.zrk",
            "before fail\ncaught wrapper\nstill visible\nrecovered handled\n42\nstill visible alternate\n",
        ),
        (
            "demo/fixtures/56-generic-and-override-expansion.zrk",
            "base wrapper\nbase\nchild\n",
        ),
        ("demo/fixtures/57-expansion-en-rondas.zrk", "0\n"),
    ] {
        assert_frontend_parity(relative_path);
        let browser = browser_run(relative_path);
        assert!(
            browser.failure.is_none(),
            "browser {relative_path}: {:?}",
            browser.diagnostics
        );
        assert_eq!(
            browser.completion,
            Some(zirk_browser::contract::Completion::Completed)
        );
        assert_eq!(
            browser_output(&browser, "stdout"),
            expected_stdout,
            "{relative_path}"
        );
        assert!(
            browser_output(&browser, "stderr").is_empty(),
            "{relative_path}"
        );
    }
}

#[test]
fn native_and_browser_generated_code_errors_keep_the_same_primary_location_and_origin() {
    let relative_path = "demo/fixtures/51-atributo-tipo-invalido.zrk";
    let source = std::fs::read_to_string(root().join(relative_path)).expect("read invalid fixture");
    let browser = zirk_browser::check(Request {
        api_version: zirk_browser::API_VERSION,
        source,
        virtual_name: relative_path.into(),
        limits: None,
        trace: None,
    });
    assert!(!browser.diagnostics.is_empty());
    let generated = browser
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "E0498")
        .expect("generated type error is reported");
    assert!(
        generated
            .related
            .iter()
            .any(|origin| origin.message.contains("@StringAttribute"))
    );

    let path = root().join(relative_path);
    let mut native_diagnostics = zirk_diagnostics::DiagnosticSink::new();
    let native = zirk_cli::frontend::run_frontend(&path, &mut native_diagnostics);
    assert!(native.is_none());
    let native_diagnostic = native_diagnostics
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.code == zirk_diagnostics::Code::new("E0498"))
        .expect("native generated error");
    assert!(
        native_diagnostic
            .related
            .iter()
            .any(|origin| { origin.message.contains("@StringAttribute") })
    );
}
