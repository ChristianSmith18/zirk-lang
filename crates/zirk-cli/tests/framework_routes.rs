//! A program that asks for the generated route table serves every route it
//! declares, or does not compile.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_CASE: AtomicU64 = AtomicU64::new(0);

const FRAMEWORK: &str = r#"import { HTTPResponse, HTTPRouteHandler } from std.http;
class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
class RouteParameterDescriptor { construct(public parameter: String, public position: String, public label: String, public type_name: String, public binding: String, public key: String, public validators: Array<String>) {} }
class RouteErrorDescriptor { construct(public error_type: String, public status: Int32, public public_message: String) {} }
fn no_strings(): Array<String> { return []; }
fn dec Get(path: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", path, target.name, target.type_name, "text/plain")); } _ => {} } } }
fn dec GetMethod(path: String) { method(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", path, target.name, target.type_name, "text/plain")); } _ => {} } } }
fn dec Listed(handler: String) { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", "/listed", handler, "String", "text/plain")); } _ => {} } } }
fn dec Fails(message: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_error", RouteErrorDescriptor("Failure", 409, message)); } _ => {} } } }
fn dec Bind(source: String, key: String, validators: Array<String>) { parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, source, key, validators)); } _ => {} } } }
share class Failure implements Throwable {
    construct() {}
    message(): String { return "private detail"; }
    code(): String { return "FAILURE"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}
"#;
const SERVE: &str = r#"
fn main(): Void { inmut routes: List<HTTPRouteHandler> = _zirk_framework_routes_create(); }
main();
"#;

struct Case {
    root: PathBuf,
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Runs the frontend and returns the generated source or the diagnostics.
fn compile(routes: &str, main: &str) -> Result<String, Vec<zirk_diagnostics::Diagnostic>> {
    compile_with_routes(routes, main).map(|(generated, _)| generated)
}

/// The same, with what the compiler knows about each route.
fn compile_with_routes(
    routes: &str,
    main: &str,
) -> Result<(String, Vec<zirk_sema::HttpRoute>), Vec<zirk_diagnostics::Diagnostic>> {
    let case = Case {
        root: std::env::temp_dir().join(format!(
            "zirk-framework-routes-{}-{}",
            std::process::id(),
            NEXT_CASE.fetch_add(1, Ordering::Relaxed)
        )),
    };
    fs::create_dir_all(&case.root).expect("create route fixture");
    let entry = case.root.join("main.zrk");
    fs::write(&entry, format!("{FRAMEWORK}{routes}{main}")).expect("write route fixture");
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    match zirk_cli::frontend::run_frontend(&entry, &mut sink) {
        Some(frontend) => {
            let module = zirk_ir::lower(&frontend.program, &frontend.checked);
            zirk_ir::verify(&module).expect("generated routes lower to valid IR");
            let generated = frontend
                .sources
                .files()
                .find(|(_, file)| file.name().ends_with(".zirk-framework-di.generated.zrk"))
                .map(|(_, file)| file.text().to_owned())
                .unwrap_or_default();
            Ok((generated, frontend.checked.http_routes))
        }
        None => Err(sink.diagnostics().to_vec()),
    }
}

fn assert_rejected(routes: &str, route: &str, cause: &str) {
    let diagnostics = compile(routes, SERVE).expect_err("a route that cannot be served must fail");
    let diagnostic = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.message == format!("route `{route}` cannot be served"))
        .unwrap_or_else(|| panic!("no diagnostic for `{route}`: {diagnostics:?}"));
    assert_eq!(diagnostic.code.as_str(), "E0497");
    assert!(
        diagnostic
            .cause
            .as_deref()
            .is_some_and(|text| text.contains(cause)),
        "expected `{cause}` in {diagnostic:?}"
    );
    assert!(diagnostic.location.is_some(), "the route is located");
    assert!(diagnostic.help.is_some(), "the diagnostic says what to do");
}

#[test]
fn routes_without_providers_are_served() {
    let generated = compile(
        r#"@Get("/health") share fn health(): HTTPResponse { return HTTPResponse.from_text(200, "ok"); }"#,
        SERVE,
    )
    .expect("a route without providers compiles");
    assert!(
        generated.contains("HTTPRouteHandler.create(\"GET\", \"/health\""),
        "{generated}"
    );
}

#[test]
fn a_route_can_declare_the_query_method() {
    let generated = compile(
        r#"fn dec Query(path: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("QUERY", path, target.name, target.type_name, "text/plain")); } _ => {} } } }
        @Query("/search") share fn search(): HTTPResponse { return HTTPResponse.from_text(200, "ok"); }"#,
        SERVE,
    )
    .expect("a QUERY route compiles");
    assert!(
        generated.contains("HTTPRouteHandler.create(\"QUERY\", \"/search\""),
        "{generated}"
    );
}

#[test]
fn a_decorated_route_tells_whether_it_is_independent() {
    let (_, routes) = compile_with_routes(
        r#"import { stdout } from std.io;
        @Get("/quiet") share fn quiet(): HTTPResponse { return HTTPResponse.from_text(200, "ok"); }
        @Get("/loud") share fn loud(): HTTPResponse { stdout.println("asked"); return HTTPResponse.from_text(200, "ok"); }"#,
        SERVE,
    )
    .expect("both routes compile");
    let independent = |path: &str| {
        let route = (routes.iter())
            .find(|route| route.label.contains(path))
            .unwrap_or_else(|| panic!("no `{path}` in {routes:?}"));
        route.obstacles.is_empty()
    };
    assert_eq!(routes.len(), 2);
    assert!(!independent("/loud"));
    assert!(independent("/quiet"), "{routes:?}");
}

#[test]
fn unmapped_errors_are_served_as_a_bounded_internal_error() {
    let generated = compile(
        r#"@Get("/fails") share fn fails(): HTTPResponse throws Failure { throw Failure(); }"#,
        SERVE,
    )
    .expect("a route with an unmapped error compiles");
    assert!(generated.contains("\"/fails\""), "{generated}");
    assert!(
        generated.contains("catch Throwable(_) { response = HTTPResponse.from_text(500"),
        "{generated}"
    );
    assert!(!generated.contains("private detail"));
}

#[test]
fn a_route_answers_with_the_value_its_handler_returns() {
    let generated = compile(
        r#"share class Item { construct(public id: Int32) {} }
        @Get("/one") share fn one(): Item { return Item(1); }
        @Get("/all") share fn all(): List<Item> { return [Item(1)]; }
        @Get("/text") share fn text(): String { return "ok"; }
        @Get("/empty") share fn empty(): Void {}"#,
        SERVE,
    )
    .expect("the values a route can return compile");
    for answer in [
        "inmut _zirk_route_value = _zirk_framework_route_0(); response = HTTPResponse.from_json_text(200, JSON.stringify(_zirk_route_value));",
        "inmut _zirk_route_value = _zirk_framework_route_1(); response = HTTPResponse.from_json_text(200, JSON.stringify(_zirk_route_value));",
        "return HTTPResponse.from_text(200, _zirk_framework_route_2());",
        "_zirk_framework_route_3(); return HTTPResponse.from_bytes(204, []);",
    ] {
        assert!(generated.contains(answer), "{answer}: {generated}");
    }
}

#[test]
fn a_returned_class_is_written_by_its_codec() {
    let generated = compile(
        r#"import { JSONCodec } from std.json;
        share class Item implements JSONCodec<Item> { construct(public id: Int32) {} }
        @Get("/one") share fn one(): Item { return Item(1); }
        @Get("/all") share fn all(): List<Item> { return [Item(1)]; }"#,
        SERVE,
    )
    .expect("a class with a generated codec compiles");
    assert!(
        generated.contains("JSON.encode(_zirk_route_value, _zirk_route_value)"),
        "{generated}"
    );
    assert!(generated.contains("add(item.encode(item))"), "{generated}");
}

#[test]
fn a_returned_class_cannot_show_more_than_it_declares() {
    assert_rejected(
        r#"share class User { construct(public name: String) {} }
        share class Admin extends User { public token: String; construct() { super("a"); this.token = "t"; } }
        @Get("/user") share fn user(): User { return Admin(); }"#,
        "user",
        "`Admin`, which extends `User`, would show more",
    );
    assert_rejected(
        r#"import { JSONCodec } from std.json;
        share class Card implements JSONCodec<Card> { construct(public last: String) {} }
        share class Order { construct(public cards: List<Card>) {} }
        @Get("/order") share fn order(): Order { return Order([Card("1")]); }"#,
        "order",
        "its `JSONCodec` would not be used",
    );
    assert_rejected(
        r#"share contract Owner { name(): String; }
        share class Pet { public owner: Owner?; construct() { this.owner = null; } }
        @Get("/pet") share fn pet(): Pet { return Pet(); }"#,
        "pet",
        "can hold any class",
    );
}

#[test]
fn an_error_that_is_a_responder_chooses_its_answer() {
    let generated = compile(
        r#"import { HTTPResponder } from std.http;
        share class Refused extends Failure implements HTTPResponder {
            construct() { super(); }
            to_response(): HTTPResponse { return HTTPResponse.from_text(403, "refused"); }
        }
        share class Hidden extends Refused { construct() { super(); } }
        @Get("/refused") share fn refused(): HTTPResponse throws Refused | Hidden { throw Hidden(); }"#,
        SERVE,
    )
    .expect("a route with a responder error compiles");
    let position =
        |text: &str| (generated.find(text)).unwrap_or_else(|| panic!("no `{text}` in {generated}"));
    assert!(
        position("catch Hidden(error) { response = error.to_response(); }")
            < position("catch Refused(error) { response = error.to_response(); }")
    );
    assert!(!generated.contains("catch Throwable"), "{generated}");
}

#[test]
fn routes_that_cannot_be_served_are_diagnosed() {
    let response = r#"return HTTPResponse.from_text(200, "ok");"#;
    assert_rejected(
        &format!(
            r#"share class Items {{ @GetMethod("/items") list(): HTTPResponse {{ {response} }} }}"#
        ),
        "list",
        "needs a provider of `Items`",
    );
    assert_rejected(
        r#"@Get("/count") share fn count(): Int32 { return 1; }"#,
        "count",
        "returns `Int32`",
    );
    assert_rejected(
        &format!(r#"@Get("/open") share fn open(id: Int32): HTTPResponse {{ {response} }}"#),
        "open",
        "parameter `id` needs exactly one source",
    );
    assert_rejected(
        &format!(
            r#"@Get("/flag/:on") share fn flag(@Bind("path", "on", no_strings()) on: List<Boolean>): HTTPResponse {{ {response} }}"#
        ),
        "flag",
        "parameter `on` has type `List<Boolean>`",
    );
}

#[test]
fn a_route_parameter_is_written_as_the_router_reads_it() {
    let generated = compile(
        r#"@Get("/items/:id") share fn show(@Bind("path", "id", no_strings()) id: Int32): HTTPResponse { return HTTPResponse.from_text(200, id.to_string()); }"#,
        SERVE,
    )
    .expect("a route with a parameter compiles");
    assert!(generated.contains("\"/items/:id\""), "{generated}");

    let diagnostics = compile(
        r#"@Get("/items/\{id\}") share fn show(): HTTPResponse { return HTTPResponse.from_text(200, "ok"); }"#,
        SERVE,
    )
    .expect_err("braces do not name a parameter");
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code.as_str(), "E0497");
    assert_eq!(diagnostics[0].help.as_deref(), Some("write `/items/:id`"));
}

#[test]
fn a_route_declared_by_a_class_needs_one_of_its_public_methods() {
    let class = |handler: &str| {
        format!(
            r#"@Listed("{handler}") share class Items {{
    construct() {{}}
    private hidden(): HTTPResponse {{ return HTTPResponse.from_text(200, "hidden"); }}
    list(): HTTPResponse {{ return HTTPResponse.from_text(200, "ok"); }}
}}"#
        )
    };
    for handler in ["missing", "hidden"] {
        assert_rejected(
            &class(handler),
            "Items",
            "its handler is not a public method of `Items`",
        );
    }
    // The method is found, and is treated as any other method.
    assert_rejected(&class("list"), "list", "needs a provider of `Items`");
}

#[test]
fn every_unserved_route_is_reported_in_one_run() {
    let diagnostics = compile(
        r#"@Get("/a") share fn first(): Int32 { return 1; }
@Get("/b") share fn second(): Int32 { return 2; }"#,
        SERVE,
    )
    .expect_err("both routes are rejected");
    assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
}

#[test]
fn routes_stay_metadata_when_the_program_does_not_serve_them() {
    compile(
        r#"@Get("/text") share fn text(): String { return "ok"; }"#,
        "\nfn main(): Void {}\nmain();\n",
    )
    .expect("a program without a server may declare routes only as metadata");
}

#[test]
fn metadata_text_cannot_add_code_to_the_generated_table() {
    let generated = compile(
        r#"@Get("/a\"b") @Fails("busy \{stolen()\} \"now\"") share fn quoted(): HTTPResponse throws Failure { throw Failure(); }"#,
        SERVE,
    )
    .expect("quotes and braces are ordinary text");
    assert!(
        generated.contains(r#"create("GET", "/a\"b", -1"#),
        "{generated}"
    );
    assert!(
        generated.contains(r#"from_text(409, "busy \{stolen()\} \"now\"")"#),
        "{generated}"
    );
}
