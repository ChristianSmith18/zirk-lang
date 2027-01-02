//! A program that asks for the generated route table serves every route it
//! declares, or does not compile.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_CASE: AtomicU64 = AtomicU64::new(0);

const FRAMEWORK: &str = r#"import { HTTPModuleRoutes, HTTPNext, HTTPRequest, HTTPResponder, HTTPResponse, HTTPRouteHandler, HTTPRouteStep } from std.http;
class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
class RouteParameterDescriptor { construct(public parameter: String, public position: String, public label: String, public type_name: String, public binding: String, public key: String, public validators: Array<String>) {} }
class RouteErrorDescriptor { construct(public error_type: String, public status: Int32, public public_message: String) {} }
fn no_strings(): Array<String> { return []; }
fn dec Get(path: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", path, target.name, target.type_name, "text/plain")); } _ => {} } } }
fn dec GetMethod(path: String) { method(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", path, target.name, target.type_name, "text/plain")); } _ => {} } } }
fn dec Listed(handler: String) { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", "/listed", handler, "String", "text/plain")); } _ => {} } } }
fn dec Fails(message: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_error", RouteErrorDescriptor("Failure", 409, message)); } _ => {} } } }
fn dec Bind(source: String, key: String, validators: Array<String>) { parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, source, key, validators)); } _ => {} } } }
class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
class RouteMetadataDescriptor { construct(public handler: String, public name: String, public values: Array<String>) {} }
fn dec Needs(role: String) { method(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_metadata", RouteMetadataDescriptor(target.name, "Roles", [role])); } _ => {} } } }
fn dec ClassNeeds(handler: String, role: String) { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_metadata", RouteMetadataDescriptor(handler, "Roles", [role])); } _ => {} } } }
class RouteStepDescriptor { construct(public handler: String, public step: Class<HTTPRouteStep>, public stage: String, public order: Int32) {} }
class RouteGroupDescriptor { construct(public controllers: Array<Class<Controller>>, public imports: Array<Class<Module>>, public providers: Array<String>, public exports: Array<String>) {} }
share contract Controller {}
share contract Module {}
fn dec Provides(token: String) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", "application", no_strings())); } _ => {} } } }
fn dec Injectable(scope: String) { class(target) { match target.transform { Augment(builder) => { mut needs: Array<String> = []; for member in target.members { if member.kind == "constructor" { for parameter in member.parameters { needs = [...needs, parameter.type_name]; } } } builder.emit_metadata("provider", ProviderDescriptor(target.name, "", target.name, "", scope, needs)); } _ => {} } } }
fn dec Step(step: Class<HTTPRouteStep>, stage: String, order: Int32) { method(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_step", RouteStepDescriptor(target.name, step, stage, order)); } _ => {} } } }
fn dec ClassStep(handler: String, step: Class<HTTPRouteStep>, stage: String, order: Int32) { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_step", RouteStepDescriptor(handler, step, stage, order)); } _ => {} } } }
fn dec Group(controllers: Array<Class<Controller>>, imports: Array<Class<Module>>) { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_group", RouteGroupDescriptor(controllers, imports, no_strings(), no_strings())); } _ => {} } } }
fn dec Owner(controllers: Array<Class<Controller>>, imports: Array<Class<Module>>, providers: Array<String>, exports: Array<String>) { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_group", RouteGroupDescriptor(controllers, imports, providers, exports)); } _ => {} } } }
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
        import { Timer } from std.time;
        @Get("/quiet") share fn quiet(): HTTPResponse { return HTTPResponse.from_text(200, "ok"); }
        @Get("/loud") share fn loud(): HTTPResponse { stdout.println("asked"); return HTTPResponse.from_text(200, "ok"); }
        @Get("/waiting") share fn waiting(): HTTPResponse { Timer.sleep(1ms); return HTTPResponse.from_text(200, "ok"); }"#,
        SERVE,
    )
    .expect("the routes compile");
    let independent = |path: &str| {
        let route = (routes.iter())
            .find(|route| route.label.contains(path))
            .unwrap_or_else(|| panic!("no `{path}` in {routes:?}"));
        route.obstacles.is_empty()
    };
    assert_eq!(routes.len(), 3);
    assert!(!independent("/waiting"));
    assert!(independent("/quiet"), "{routes:?}");
    // A whole line is written at once, from any thread.
    assert!(independent("/loud"), "{routes:?}");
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
        "inmut _zirk_route_value = _zirk_framework_route_0(); response = HTTPResponse.from_json_text(200, HTTPResponse._json_document(false, (writer: Dynamic): Void => { Item.__encode_into(writer, _zirk_route_value); }));",
        "inmut _zirk_route_value = _zirk_framework_route_1(); response = HTTPResponse.from_json_text(200, HTTPResponse._json_document(true, (writer: Dynamic): Void => { for item in _zirk_route_value { Item.__encode_into(writer, item); } }));",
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

/// Two steps, the first of which can refuse with its own answer.
const STEPS: &str = r#"
share class Refused implements Throwable, HTTPResponder {
    construct() {}
    message(): String { return "refused"; }
    code(): String { return "REFUSED"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
    to_response(): HTTPResponse { return HTTPResponse.from_text(403, "refused"); }
}
@Injectable("application") share class Guard implements HTTPRouteStep {
    construct() {}
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse throws Refused { return next.proceed(request); }
}
@Injectable("application") share class Stopwatch implements HTTPRouteStep {
    construct() {}
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse { return next.proceed(request); }
}
"#;

fn position(generated: &str, text: &str) -> usize {
    generated
        .find(text)
        .unwrap_or_else(|| panic!("no `{text}` in {generated}"))
}

#[test]
fn steps_run_before_the_parameters_or_around_the_call() {
    let generated = compile(
        &format!(
            r#"{STEPS}
@ClassStep("", Stopwatch, "around", 0) @Injectable("request") share class Items {{
    construct() {{}}
    @Step(Guard, "before", 0) @GetMethod("/items/:id") show(@Bind("path", "id", no_strings()) id: Int32): HTTPResponse {{ return HTTPResponse.from_text(200, id.to_string()); }}
    @GetMethod("/items") list(): HTTPResponse {{ return HTTPResponse.from_text(200, "all"); }}
}}"#
        ),
        SERVE,
    )
    .expect("a route with steps compiles");
    let routes = generated
        .split("HTTPRouteHandler.create(")
        .collect::<Vec<_>>();
    let show = routes
        .iter()
        .find(|route| route.contains("\"/items/:id\""))
        .expect("the route of `show`");
    let list = routes
        .iter()
        .find(|route| route.contains("\"/items\""))
        .expect("the route of `list`");
    let guard = position(show, ".run(request_before_0, HTTPNext.create((request: ");
    let parameter = position(show, "parameters.get(\"id\")");
    let timer = position(show, ".run(request, HTTPNext.create((request_around_1: ");
    let call = position(show, ".show(");
    assert!(
        guard < parameter,
        "a guard runs before the parameters: {show}"
    );
    assert!(
        parameter < timer && timer < call,
        "an interceptor runs around the call: {show}"
    );
    assert!(
        show.contains("catch Refused(error) { response_before_0 = error.to_response(); }"),
        "{show}"
    );
    assert_eq!(list.matches(".run(").count(), 1, "only the class step");
}

/// A guard fails open if the program loses what it reads, so a program without
/// modules keeps it too.
#[test]
fn a_route_keeps_what_its_steps_read_about_it() {
    let items = |class: &str, method: &str| {
        format!(
            r#"{STEPS}
{class} @Injectable("request") share class Items {{
    construct() {{}}
    {method} @GetMethod("/items/:id") show(): HTTPResponse {{ return HTTPResponse.from_text(200, "one"); }}
    @GetMethod("/items") list(): HTTPResponse {{ return HTTPResponse.from_text(200, "all"); }}
}}"#
        )
    };
    let described = |generated: &str, path: &str| {
        let route = generated
            .split("HTTPRouteHandler.create(")
            .find(|route| route.contains(&format!("\"{path}\"")))
            .expect("the route");
        route.find("._described(").map(|start| {
            let end = route[start..].find(", false)").expect("no module");
            route[start + "._described(".len()..start + end].to_owned()
        })
    };
    let roles = |role: &str| Some(format!("[\"Roles\"], [[\"{role}\"]]"));

    let of_method = compile(&items("", r#"@Needs("admin")"#), SERVE).expect("it compiles");
    assert_eq!(described(&of_method, "/items/:id"), roles("admin"));
    assert_eq!(described(&of_method, "/items"), None);

    let of_class = compile(
        &items(r#"@ClassNeeds("", "reader")"#, r#"@Needs("admin")"#),
        SERVE,
    )
    .expect("it compiles");
    assert_eq!(described(&of_class, "/items/:id"), roles("admin"));
    assert_eq!(described(&of_class, "/items"), roles("reader"));

    for (class, method, expected) in [
        (
            r#"@ClassNeeds("show", "reader")"#,
            r#"@Needs("admin")"#,
            "its metadata has `Roles` twice",
        ),
        (
            r#"@ClassNeeds("absent", "reader")"#,
            "",
            "has no such method",
        ),
    ] {
        let diagnostics = compile(&items(class, method), SERVE).expect_err(expected);
        let text = format!("{diagnostics:?}");
        assert!(text.contains(expected), "{text}");
    }
}

#[test]
fn a_step_needs_a_known_stage() {
    let diagnostics = compile(
        &format!(
            r#"{STEPS}
@Injectable("request") share class Items {{
    construct() {{}}
    @Step(Guard, "after", 0) @GetMethod("/items") list(): HTTPResponse {{ return HTTPResponse.from_text(200, "all"); }}
}}"#
        ),
        SERVE,
    )
    .expect_err("`after` is not a stage");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("unknown stage")),
        "{diagnostics:?}"
    );
}

#[test]
fn a_step_that_cannot_run_closes_the_program() {
    let items = |class: &str, method: &str| {
        format!(
            r#"{STEPS}
share class Loose implements HTTPRouteStep {{
    construct() {{}}
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse {{ return next.proceed(request); }}
}}
{class} @Injectable("request") share class Items {{
    construct() {{}}
    {method} @GetMethod("/items") list(): HTTPResponse {{ return HTTPResponse.from_text(200, "all"); }}
}}"#
        )
    };
    assert_rejected(
        &items("", r#"@Step(Loose, "before", 0)"#),
        "list",
        "its step `Loose` needs a provider of `Loose`",
    );
    assert_rejected(
        &items(r#"@ClassStep("missing", Guard, "before", 0)"#, ""),
        "missing",
        "`Items` has no such method",
    );
}

#[test]
fn a_module_serves_the_controllers_it_reaches() {
    let controller = |name: &str| {
        format!(
            r#"@Injectable("request") share class {name} implements Controller {{ construct() {{}} @GetMethod("/{name}") show(): HTTPResponse {{ return HTTPResponse.from_text(200, "ok"); }} }}"#
        )
    };
    let modules = format!(
        "{}\n{}\n{}\n{}",
        controller("Users"),
        controller("Items"),
        controller("Loose"),
        r#"@Group([Users], [ItemsModule]) share class AppModule implements Module { construct() {} }
@Group([Items], [AppModule]) share class ItemsModule implements Module { construct() {} }"#
    );
    let main = r#"
fn main(): Void {
    try { inmut routes: List<HTTPRouteHandler> = HTTPModuleRoutes.of(AppModule); }
    catch Throwable(_) {}
}
main();
"#;
    let generated = compile(&modules, main).expect("modules compile");
    let app = &generated[position(&generated, "if module == AppModule {")..];
    let app = &app[..position(
        app,
        "return HTTPModule.of(\"AppModule\", routes, steps, services, null); }",
    )];
    assert_eq!(app.matches("routes.add(").count(), 2, "{app}");
    let loose = generated
        .lines()
        .find(|line| line.contains("\"/Loose\""))
        .expect("the route of `Loose`");
    let function = loose
        .strip_prefix("fn ")
        .and_then(|line| line.split('(').next())
        .expect("its function");
    assert!(!app.contains(function), "{app}");
    assert!(
        !generated.contains("_zirk_framework_routes_create"),
        "the whole table is written only when the program asks for it"
    );

    let diagnostics = compile(
        &format!(
            r#"{}
share class Plain implements Module {{ construct() {{}} }}
@Group([Users], [Plain]) share class AppModule implements Module {{ construct() {{}} }}"#,
            controller("Users")
        ),
        main,
    )
    .expect_err("`Plain` is not a module");
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic.message == "module `AppModule` cannot be served"
                && diagnostic
                    .cause
                    .as_deref()
                    .is_some_and(|cause| cause.contains("it imports `Plain`"))
        }),
        "{diagnostics:?}"
    );
}

#[test]
fn a_provider_can_fail_when_it_is_built() {
    let store = |scope: &str| {
        format!(
            r#"@Injectable("{scope}") share class Store {{ construct() throws Failure {{ throw Failure(); }} name(): String {{ return "store"; }} }}
@Injectable("request") share class Users {{ construct(private store: Store) {{}} @GetMethod("/users") show(): HTTPResponse {{ return HTTPResponse.from_text(200, this.store.name()); }} }}
@Injectable("request") share class Items {{ construct(private store: Store) {{}} @GetMethod("/items") show(): HTTPResponse {{ return HTTPResponse.from_text(200, this.store.name()); }} }}"#
        )
    };
    let generated = compile(&store("request"), SERVE).expect("a failure in a request is answered");
    assert_eq!(
        generated
            .matches("catch Throwable(_) { response = HTTPResponse.from_text(500, \"Internal Server Error\"); }")
            .count(),
        2,
        "{generated}"
    );
    compile(
        &store("application"),
        "\nfn main(): Void { try { inmut routes: List<HTTPRouteHandler> = _zirk_framework_routes_create(); } catch Failure(_) {} }\nmain();\n",
    )
    .expect("a failure of the application reaches who asks for the routes");
}

#[test]
fn each_class_receives_its_own_transient_provider() {
    let program = |transient: &str| {
        format!(
            r#"{transient}
@Injectable("application") share class Store {{ construct(private stamp: Stamp) {{}} }}
@Injectable("request") share class Items {{ construct(private stamp: Stamp, private store: Store) {{}} @GetMethod("/items") show(): HTTPResponse {{ return HTTPResponse.from_text(200, "ok"); }} }}"#
        )
    };
    let generated = compile(
        &program(r#"@Injectable("transient") share class Stamp { construct() {} }"#),
        SERVE,
    )
    .expect("a transient provider fits in every scope");
    position(&generated, "Store(Stamp())");
    position(&generated, "= Items(_zirk_resolve_provider_");

    let diagnostics = compile(
        &program(
            r#"share class Failed implements Error { construct() {} message(): String { return "failed"; } code(): String { return "FAILED"; } cause(): Error? { return null; } }
@Injectable("transient") share class Stamp implements Resource<Failed> {
    private mut closed: Boolean;
    construct() { this.closed = false; }
    is_closed(): Boolean { return this.closed; }
    close(): Result<Void, Failed> { this.closed = true; return Error(Failed()); }
}"#,
        ),
        SERVE,
    )
    .expect_err("nothing would close the copies");
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| format!("{diagnostic:?}").contains("nothing would close")),
        "{diagnostics:?}"
    );
}

const SERVE_MODULE: &str = r#"
fn main(): Void {
    try { inmut routes: List<HTTPRouteHandler> = HTTPModuleRoutes.of(AppModule); }
    catch Throwable(_) {}
}
main();
"#;

/// `Users` receives `Store`, which `StoreModule` may own and export.
fn store_modules(app: &str, store: &str) -> String {
    format!(
        r#"@Injectable("application") share class Store {{ construct() {{}} }}
@Injectable("request") share class Users implements Controller {{ construct(private store: Store) {{}} @GetMethod("/users") show(): HTTPResponse {{ return HTTPResponse.from_text(200, "ok"); }} }}
@Owner([Users], {app}) share class AppModule implements Module {{ construct() {{}} }}
@Owner([], [], {store}) share class StoreModule implements Module {{ construct() {{}} }}
@Owner([], [StoreModule], [], ["StoreModule"]) share class SharedModule implements Module {{ construct() {{}} }}"#
    )
}

#[test]
fn a_module_receives_what_it_owns_or_imports() {
    for (app, store) in [
        (r#"[], ["Store"], []"#, "[], []"),
        ("[StoreModule], [], []", r#"["Store"], ["Store"]"#),
        // A module can export one it imports.
        ("[SharedModule], [], []", r#"["Store"], ["Store"]"#),
    ] {
        compile(&store_modules(app, store), SERVE_MODULE)
            .unwrap_or_else(|errors| panic!("{app} / {store}: {errors:?}"));
    }
}

#[test]
fn a_provider_outside_the_module_names_the_list_to_complete() {
    for (app, store, cause, help) in [
        (
            "[], [], []",
            "[], []",
            "`Users` receives `Store`",
            "add `Store` to the `providers` of `AppModule`",
        ),
        (
            "[StoreModule], [], []",
            r#"["Store"], []"#,
            "`Users` receives `Store`",
            "add `Store` to the `exports` of `StoreModule`",
        ),
        (
            "[], [], []",
            r#"["Store"], ["Store"]"#,
            "`Users` receives `Store`",
            "add `StoreModule` to the `imports` of `AppModule`",
        ),
        (
            r#"[], ["Store"], []"#,
            r#"["Store"], []"#,
            "already in the `providers` of",
            "and import that module",
        ),
        (
            r#"[], ["Store"], []"#,
            r#"[], ["Store"]"#,
            "it exports `Store`",
            "export only what the module has or imports",
        ),
    ] {
        let diagnostics = compile(&store_modules(app, store), SERVE_MODULE)
            .expect_err("the module cannot use `Store`");
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic
                    .cause
                    .as_deref()
                    .is_some_and(|text| text.contains(cause))
                    && diagnostic
                        .help
                        .as_deref()
                        .is_some_and(|text| text.contains(help))
            }),
            "{app} / {store}: {diagnostics:?}"
        );
    }
}

const PAGES: &str = r#"share contract Pages { first(): String; }
class MemoryPages implements Pages { construct() {} first(): String { return "one"; } }
@Provides("Pages") share fn pages(): Pages { return MemoryPages(); }
@Injectable("request") share class Reader implements Controller { construct(private pages: Pages) {} @GetMethod("/pages") show(): HTTPResponse { return HTTPResponse.from_text(200, this.pages.first()); } }
@Owner([Reader], [], [], []) share class AppModule implements Module { construct() {} }"#;

#[test]
fn a_class_can_receive_a_contract() {
    compile(PAGES, SERVE).expect("the generated file imports the contract");
    compile(PAGES, SERVE_MODULE).expect("no list can name a contract");
}

#[test]
fn a_step_that_nothing_would_close_is_refused() {
    assert_rejected(
        r#"share class Failed implements Error { construct() {} message(): String { return "failed"; } code(): String { return "FAILED"; } cause(): Error? { return null; } }
@Injectable("transient") share class Session implements HTTPRouteStep, Resource<Failed> {
    private mut closed: Boolean;
    construct() { this.closed = false; }
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse { return next.proceed(request); }
    is_closed(): Boolean { return this.closed; }
    close(): Result<Void, Failed> { this.closed = true; return Error(Failed()); }
}
@Injectable("request") share class Items { construct() {} @Step(Session, "before", 0) @GetMethod("/items") show(): HTTPResponse { return HTTPResponse.from_text(200, "ok"); } }"#,
        "show",
        "a `Resource` that nothing would close",
    );
}

/// `Reader` receives the contract `Pages`, which two classes implement.
fn page_modules(app: &str, other: &str) -> String {
    format!(
        r#"share contract Pages {{ first(): String; }}
@Injectable("application") share class MemoryPages implements Pages {{ construct() {{}} first(): String {{ return "memory"; }} }}
@Injectable("application") share class FilePages implements Pages {{ construct() {{}} first(): String {{ return "file"; }} }}
@Injectable("request") share class Reader implements Controller {{ construct(private pages: Pages) {{}} @GetMethod("/pages") show(): HTTPResponse {{ return HTTPResponse.from_text(200, this.pages.first()); }} }}
@Injectable("request") share class Other implements Controller {{ construct(private pages: Pages) {{}} @GetMethod("/other") show(): HTTPResponse {{ return HTTPResponse.from_text(200, this.pages.first()); }} }}
@Owner([Reader], {app}) share class AppModule implements Module {{ construct() {{}} }}
@Owner([Other], {other}) share class OtherModule implements Module {{ construct() {{}} }}"#
    )
}

#[test]
fn a_contract_is_answered_by_the_class_the_module_lists() {
    let generated = compile(
        &page_modules(
            r#"[OtherModule], ["MemoryPages"], []"#,
            r#"[], ["FilePages"], []"#,
        ),
        SERVE_MODULE,
    )
    .expect("each module chooses its class");
    let provider = |class: &str| {
        let line = generated
            .lines()
            .find(|line| line.contains("_value_") && line.contains(&format!("{class}()")))
            .unwrap_or_else(|| panic!("no `{class}` in {generated}"));
        line.split("_value_")
            .nth(1)
            .and_then(|rest| rest.split(':').next())
            .expect("its number")
            .to_owned()
    };
    for (controller, class) in [("Reader", "MemoryPages"), ("Other", "FilePages")] {
        position(
            &generated,
            &format!(
                "{controller}(this._application.provider_{}())",
                provider(class)
            ),
        );
    }
}

#[test]
fn two_classes_for_a_contract_are_an_error() {
    for (app, other) in [
        (r#"[], ["MemoryPages", "FilePages"], []"#, "[], [], []"),
        (
            r#"[OtherModule], ["MemoryPages"], []"#,
            r#"[], ["FilePages"], ["FilePages"]"#,
        ),
    ] {
        let diagnostics = compile(&page_modules(app, other), SERVE_MODULE)
            .expect_err("nothing says which class to use");
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.cause.as_deref().is_some_and(|cause| {
                    cause.contains(
                        "receives `Pages`, and `FilePages` and `MemoryPages` implement it",
                    )
                })
            }),
            "{diagnostics:?}"
        );
    }
}
