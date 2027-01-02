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
        package_graph: None,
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

fn source_offset(source: &str, line: u32, column: u32) -> u32 {
    let line_start = source
        .split_inclusive('\n')
        .take(line.saturating_sub(1) as usize)
        .map(str::len)
        .sum::<usize>();
    let line_text = source[line_start..]
        .split_once('\n')
        .map_or(&source[line_start..], |(line, _)| line);
    (line_start
        + line_text
            .chars()
            .take(column.saturating_sub(1) as usize)
            .map(char::len_utf8)
            .sum::<usize>()) as u32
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
            "demo/fixtures/54-parametro-rango.zrk",
            "3\n@Range requires `value` to be at most 5\n@Range requires `value` to be at least 2\n",
        ),
        (
            "demo/fixtures/59-parametro-lambda-validation.zrk",
            "function: 3\nfunction: @Minimum requires `value` to be at least 3\ninitializer: 3\ninitializer: @Minimum requires `value` to be at least 3\nmethod: 3\nmethod: @Minimum requires `value` to be at least 3\nlambda: 3\nlambda: @Minimum requires `value` to be at least 3\n",
        ),
        (
            "demo/55-decoradores-framework-repetibles.zrk",
            "Auth@before before\nMetrics@after after\n",
        ),
        (
            "demo/56-decoradores-repetibles-runtime.zrk",
            "local\nouter\nlocal\nbody\n",
        ),
        (
            "demo/fixtures/56-runtime-wrapper-record.zrk",
            "outer\n2\ninner\n1\n",
        ),
        (
            "demo/fixtures/56-runtime-wrapper-nested-aggregate.zrk",
            "outer\n10\nedge\ninner\n1\ncore\nbody\n",
        ),
        (
            "demo/fixtures/56-runtime-wrapper-numeric-record.zrk",
            "0.25\n1.25\n0.5\n2.5\n",
        ),
        (
            "demo/fixtures/56-runtime-wrapper-list.zrk",
            "outer\n2\n1\nfallback\n1\n3\nfallback\n0\nempty\n5\n",
        ),
        (
            "demo/fixtures/56-runtime-wrapper-map.zrk",
            "2\ntrue\n10\n0\nfalse\n0\n1\nfalse\n0\n",
        ),
        (
            "demo/57-decorador-around-generico-variadico.zrk",
            "generic\nab\nmethod\nmethod:method-default\nnamed:right\nleft:default\nnamed:right\nsuffix!\nsuffix?\nempty\none\none\nempty\nmethod-one\nabc\n",
        ),
        (
            "demo/58-decoradores-repetibles-todas-las-capas.zrk",
            "before outer\nbody\nafter outer\nok\nbefore outer\nbody\ncatch outer\nescaped failure\n",
        ),
        (
            "demo/59-decoradores-generacion-completa.zrk",
            "generated field: 0\ngenerated method: ready\ngenerated contract: Ada\ngenerated descriptor: GET /users\n",
        ),
        (
            "demo/fixtures/59-metodo-generado-firma-completa.zrk",
            "42\ntyped\nhello Ada\nhello Lin\none\nnegative\n",
        ),
        (
            "demo/fixtures/59-metodo-generado-llamadas.zrk",
            "user\nhi Ada 2\n8\n14\n7\n7\nuser\nuser\nuser\nuser\n",
        ),
        ("demo/fixtures/61-registry-positive.zrk", ""),
        (
            "demo/fixtures/61-reenvio-argumentos.zrk",
            "enter answer\n42\nenter greet\nhello Ada\nenter greet\nbye Ada\nenter count\n6\nenter same\ntext\n3\n305\n11\nmethod add\n6\n",
        ),
        (
            "demo/fixtures/61-catch-con-around.zrk",
            "enter outside\nrecovered outside: failed\n1\nenter outside\nleave outside\n10\nenter inside\nrecovered inside: failed\nleave inside\n2\nenter load\nrecovered load: failed\n3\n",
        ),
        (
            "demo/fixtures/54-parametro-numerico-matriz.zrk",
            "@IntRange requires `value` to be at least 2\n@IntRange requires `value` to be at most 5\n@IntRange requires `value` to be at least 2\n@IntRange requires `value` to be at most 5\n@IntRange requires `value` to be at most 200\n@IntRange requires `value` to be at least 2\n@IntRange requires `value` to be at most 5\n@IntRange requires `value` to be at least 2\n@IntRange requires `value` to be at most 5\n@IntRange requires `value` to be at most 3\n@Float32Range requires `value` to be at least 1.5\n@IntRange requires `value` to be at least 1\n@Float128Range requires `value` to be at most 3.5\n@DecimalRange requires `value` to be at most 3.75\n@IntRange requires `value` to be at most 5\n@IntRange requires `value` to be at least 2\n@IntRange requires `value` to be at most 5\n",
        ),
        ("demo/fixtures/61-member-initializer.zrk", "41\n2\n"),
        ("demo/fixtures/61-visible-method.zrk", "17\n"),
        ("demo/fixtures/61-string-length-valid.zrk", "ab\nwxyz\né\n"),
        (
            "demo/fixtures/61-string-length-assignment.zrk",
            "@StringLength requires `value` to have at least 2 graphemes\ngood\n@StringLength requires `value` to have at least 2 graphemes\ngood\nupdated\nnew\n@StringLength requires `value` to have at least 2 graphemes\nnew\n@StringLength requires `value` to have at most 4 graphemes\nnew\n",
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
fn a_program_block_writes_code_in_the_browser() {
    let source = r#"import { stdout } from std.io;
import { Code } from std.decorators;
class Command { construct(inmut name: String) { } }
fn dec command(name: String) {
    function(target) { match target.transform { Inspect(context) => { target.attach(Command(name)); } _ => { } } }
    program(program) {
        mut cases = List<Code>();
        for found in program.attached<Command>() {
            cases.add(code { if name == $(found.value.name) { $(found.target.reference)(); } });
        }
        program.write_body("run", code { $(cases) });
    }
}
fn run(name: String): Void { }
@command("hi")
fn hi(): Void { stdout.println("hi!"); }
fn main(): Void { run("hi"); run("other"); }
main();
"#;
    let response = zirk_browser::run(Request {
        api_version: zirk_browser::API_VERSION,
        source: source.into(),
        virtual_name: "main.zrk".into(),
        limits: None,
        trace: None,
        package_graph: None,
    });
    assert_eq!(browser_output(&response, "stdout"), "hi!\n", "{response:?}");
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
        package_graph: None,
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

#[test]
fn browser_and_native_catalog_rejections_keep_stable_diagnostics() {
    // Native diagnostics name files with host paths, so compare them with
    // forward slashes and without the Windows verbatim prefix.
    let portable = |text: &str| text.replace(r"\\?\", "").replace('\\', "/");
    let repository_root = portable(
        &root()
            .canonicalize()
            .expect("workspace root exists")
            .to_string_lossy(),
    );
    for relative_path in [
        "demo/fixtures/61-member-invalid.zrk",
        "demo/fixtures/59-metodo-generado-colision.zrk",
        "demo/fixtures/61-contract-missing.zrk",
        "demo/fixtures/61-descriptor-invalid.zrk",
        "demo/fixtures/61-registry-mixed-type.zrk",
        "demo/fixtures/58-expansion-circular.zrk",
        "demo/fixtures/51-atributo-tipo-invalido.zrk",
        "demo/fixtures/61-string-length-negative-bound.zrk",
        "demo/fixtures/61-string-max-negative-bound.zrk",
        "demo/fixtures/54-parametro-rango-tipo-invalido.zrk",
    ] {
        let path = root().join(relative_path);
        let source = std::fs::read_to_string(&path).expect("read negative catalog fixture");
        let (browser_program, browser_sink) = zirk_browser::check_source(&source, relative_path);
        let mut native_sink = zirk_diagnostics::DiagnosticSink::new();
        let native_program = zirk_cli::frontend::run_frontend(&path, &mut native_sink);
        assert!(
            browser_program.is_none(),
            "browser unexpectedly accepted {relative_path}"
        );
        assert!(
            native_program.is_none(),
            "native unexpectedly accepted {relative_path}"
        );
        // The browser calls `main` itself, so only the native compiler says that
        // nothing does.
        let diagnostic_fingerprint = |sink: &zirk_diagnostics::DiagnosticSink| {
            sink.diagnostics()
                .iter()
                .filter(|diagnostic| diagnostic.code.as_str() != "W0467")
                .map(|diagnostic| {
                    (
                        diagnostic.code.as_str().to_owned(),
                        diagnostic.message.clone(),
                        diagnostic
                            .location
                            .as_ref()
                            .map(|location| (location.line, location.column)),
                        diagnostic.cause.as_ref().map(|cause| {
                            portable(cause)
                                .replace(&repository_root, "")
                                .trim_start_matches('/')
                                .to_owned()
                        }),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            diagnostic_fingerprint(&browser_sink),
            diagnostic_fingerprint(&native_sink),
            "stable catalog rejection for {relative_path}"
        );
        assert!(
            !browser_sink.diagnostics().is_empty(),
            "{relative_path} must fail with a stable source diagnostic"
        );
    }
}

#[test]
fn browser_preserves_inspection_only_methods_and_rejects_unsupported_targets() {
    // Abstract signatures are inspectable, but do not become executable
    // wrappers because they have no body.
    assert_frontend_parity("demo/fixtures/59-method-abstract-inspection.zrk");

    let relative_path = "demo/fixtures/59-unsupported-decorator-target.zrk";
    let source = std::fs::read_to_string(root().join(relative_path)).expect("read fixture");
    let (_browser_frontend, browser_diagnostics) =
        zirk_browser::check_source(&source, relative_path);
    let mut native_diagnostics = zirk_diagnostics::DiagnosticSink::new();
    let native_frontend =
        zirk_cli::frontend::run_frontend(&root().join(relative_path), &mut native_diagnostics);
    assert!(native_frontend.is_none());

    let browser_errors = browser_diagnostics
        .diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity == zirk_diagnostics::Severity::Error)
        .map(|diagnostic| (diagnostic.code.as_str(), diagnostic.message.as_str()))
        .collect::<Vec<_>>();
    let native_errors = native_diagnostics
        .diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity == zirk_diagnostics::Severity::Error)
        .map(|diagnostic| (diagnostic.code.as_str(), diagnostic.message.as_str()))
        .collect::<Vec<_>>();

    assert_eq!(browser_errors, native_errors);
    assert_eq!(
        browser_errors.len(),
        2,
        "both unsupported applications diagnose"
    );
    assert!(browser_errors.iter().all(|(code, _)| *code == "E0320"));
    assert!(browser_errors[0].1.contains("unsupported declaration"));
    assert!(browser_errors[1].1.contains("unsupported declaration"));
}

#[test]
fn browser_rejects_effectful_repeatable_wrapper_arguments_with_native_diagnostic_parity() {
    let relative_path = "demo/fixtures/56-runtime-wrapper-dynamic-no-soportado.zrk";
    let path = root().join(relative_path);
    let source = std::fs::read_to_string(&path).expect("read unsupported aggregate fixture");
    let (_, browser_diagnostics) = zirk_browser::check_source(&source, relative_path);
    let mut native_diagnostics = zirk_diagnostics::DiagnosticSink::new();
    let native = zirk_cli::frontend::run_frontend(&path, &mut native_diagnostics);
    assert!(native.is_none());

    let browser_errors = browser_diagnostics
        .diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity == zirk_diagnostics::Severity::Error)
        .map(|diagnostic| (diagnostic.code.as_str(), diagnostic.message.as_str()))
        .collect::<Vec<_>>();
    let native_errors = native_diagnostics
        .diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.severity == zirk_diagnostics::Severity::Error)
        .map(|diagnostic| (diagnostic.code.as_str(), diagnostic.message.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(browser_errors, native_errors);
    assert!(browser_errors.iter().any(|(code, message)| {
        *code == "E0496" && message.contains("forbidden compile-time operation")
    }));
}

#[test]
fn browser_generated_member_diagnostic_preserves_origin_span() {
    let relative_path = "demo/fixtures/59-metodo-generado-colision.zrk";
    let source = std::fs::read_to_string(root().join(relative_path)).expect("read fixture");
    let browser = zirk_browser::check(Request {
        api_version: zirk_browser::API_VERSION,
        source: source.clone(),
        virtual_name: relative_path.into(),
        limits: None,
        trace: None,
        package_graph: None,
    });
    let browser_diagnostic = browser
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "E0497")
        .expect("browser reports the generated collision");
    assert!(browser_diagnostic.message.contains("method `existing`"));
    assert!(browser_diagnostic.message.contains("class `Factory`"));
    let browser_origin = browser_diagnostic
        .related
        .iter()
        .find(|origin| origin.message.contains("@AddIdentityMethod"))
        .expect("browser includes decorator application provenance");

    let mut native_diagnostics = zirk_diagnostics::DiagnosticSink::new();
    assert!(
        zirk_cli::frontend::run_frontend(&root().join(relative_path), &mut native_diagnostics)
            .is_none()
    );
    let native = native_diagnostics
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.code == zirk_diagnostics::Code::new("E0497"))
        .expect("native reports the generated collision");
    let primary = native.location.as_ref().expect("native primary location");
    let origin = native
        .related
        .iter()
        .find(|origin| origin.message.contains("@AddIdentityMethod"))
        .expect("native includes decorator application provenance");
    assert_eq!(browser_diagnostic.message, native.message);
    assert_eq!(
        browser_diagnostic.start,
        Some(source_offset(&source, primary.line, primary.column))
    );
    assert_eq!(
        browser_origin.start,
        source_offset(&source, origin.location.line, origin.location.column)
    );
    assert!(
        browser_origin
            .file
            .ends_with("59-metodo-generado-colision.zrk")
    );
    assert!(
        origin
            .location
            .file
            .ends_with("59-metodo-generado-colision.zrk")
    );
}
