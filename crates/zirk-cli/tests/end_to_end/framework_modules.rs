//! A framework in a package of its own serves the routes of a module: guards
//! run before the parameters are read, and every error becomes a response.

use super::*;
use std::net::SocketAddr;

const FRAMEWORK: &str = r#"
import { HTTPModuleRoutes, HTTPNext, HTTPRequest, HTTPResponder, HTTPResponse, HTTPRouter, HTTPRouteStep, HTTPServer } from std.http;
import { stdout } from std.io;

class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
class RouteParameterDescriptor { construct(public parameter: String, public position: String, public label: String, public type_name: String, public binding: String, public key: String, public validators: Array<String>) {} }
class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
class RouteStepDescriptor { construct(public handler: String, public step: String, public stage: String, public order: Int32) {} }
class RouteGroupDescriptor { construct(public controllers: Array<String>, public imports: Array<String>, public providers: Array<String>, public exports: Array<String>) {} }

share class Refused implements Throwable, HTTPResponder {
    construct() {}
    message(): String { return "refused"; }
    code(): String { return "REFUSED"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
    to_response(): HTTPResponse { return HTTPResponse.from_text(403, "refused"); }
}

share trait Guard implements HTTPRouteStep {
    allows(request: HTTPRequest): Boolean throws Refused;
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse throws Refused {
        if !this.allows(request) { throw Refused(); }
        return next.proceed(request);
    }
}

share contract Controlled {}
share fn no_strings(): Array<String> { return []; }
share fn dec Get(path: String) { method(target) { } }
share fn dec Guards(guard: Class<Guard>) { method(target) { } }
share fn dec Wrap(step: Class<HTTPRouteStep>) { method(target) { } }
share fn dec Path(key: String) { parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, "path", key, no_strings())); } _ => {} } } }
share fn dec Body() { parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, target.position, target.name, target.type_name, "json_body", "", no_strings())); } _ => {} } } }
share fn dec Length(minimum: Int32) { attribute(target) { match target.transform { Augment(builder) => { builder.require_min_length(minimum); } _ => {} } } }
share fn dec Injectable(scope: String = "application") { class(target) { match target.transform { Augment(builder) => {
    mut needs: Array<String> = [];
    for member in target.members { if member.kind == "constructor" { for parameter in member.parameters { needs = [...needs, parameter.type_name]; } } }
    builder.emit_metadata("provider", ProviderDescriptor(target.name, "", target.name, "", scope, needs));
} _ => {} } } }
share fn dec Controller(prefix: String) { class(target) { match target.transform { Augment(builder) => {
    mut needs: Array<String> = [];
    for member in target.members {
        if member.kind == "constructor" { for parameter in member.parameters { needs = [...needs, parameter.type_name]; } }
        for applied in member.decorators { for argument in applied.arguments {
            if applied.name == "Get" { builder.emit_metadata("route", RouteDescriptor("POST", prefix + argument.value, member.name, member.type_name, "text/plain")); }
            if applied.name == "Guards" { builder.emit_metadata("route_step", RouteStepDescriptor(member.name, argument.value, "before", 0)); }
            if applied.name == "Wrap" { builder.emit_metadata("route_step", RouteStepDescriptor(member.name, argument.value, "around", 0)); }
        } }
    }
    builder.emit_metadata("provider", ProviderDescriptor(target.name, "", target.name, "", "request", needs));
} _ => {} } } }
share fn dec Module(controllers: Array<Class<Controlled>>, imports: Array<Class<Controlled>>, providers: Array<Class<Object>>, exports: Array<Class<Object>>) { class(target) { match target.transform { Augment(builder) => {
    mut own: Array<String> = [];
    for controller in controllers { own = [...own, controller.name]; }
    mut others: Array<String> = [];
    for imported in imports { others = [...others, imported.name]; }
    mut owned: Array<String> = [];
    for provider in providers { owned = [...owned, provider.name]; }
    mut offered: Array<String> = [];
    for offer in exports { offered = [...offered, offer.name]; }
    builder.emit_metadata("route_group", RouteGroupDescriptor(own, others, owned, offered));
} _ => {} } } }

share class App {
    private inmut router: HTTPRouter;
    private construct() { this.router = HTTPRouter(); }
    static create<T>(module: Class<T>): App throws Throwable {
        mut app: App = App();
        _ = app.router.register_route_table(HTTPModuleRoutes.of(module));
        return app;
    }
    listen(address: String, requests: UInt64): Void {
        match HTTPServer.bind("tcp://" + address) {
            Error(_) => stdout.println("cannot listen");
            Ok(listener) => { _ = this.router.serve(listener, requests); }
        }
    }
}
"#;

const APPLICATION: &str = r#"
import { App, Body, Controlled, Controller, Get, Guard, Guards, Injectable, Length, Module, Path, Refused, Wrap } from "./framework";
import { HTTPNext, HTTPRequest, HTTPResponse, HTTPRouteStep } from std.http;
import { JSONCodec } from std.json;
import { stdout } from std.io;

share class Broken implements Throwable {
    construct() {}
    message(): String { return "private detail"; }
    code(): String { return "BROKEN"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}
@Injectable() share class Keys { construct() {} valid(key: String): Boolean { return key == "open"; } }
@Injectable() share class KeyGuard implements Guard {
    construct(private keys: Keys) {}
    allows(request: HTTPRequest): Boolean throws Refused {
        match request.header_values("x-key") {
            Ok(values) => { return values.length == 1 && this.keys.valid(values[0]); }
            Error(_) => { throw Refused(); }
        }
    }
}
@Injectable() share class Marker implements HTTPRouteStep {
    construct() {}
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse {
        inmut answer = next.proceed(request);
        return HTTPResponse.from_text(answer.status_code(), "marked");
    }
}
share class NewItem implements JSONCodec<NewItem> {
    @Length(3) public mut name: String;
    @Length(2) public mut tag: String = "none";
    construct(name: String) { this.name = name; }
}
@Controller("/items") share class Items implements Controlled {
    construct() {}
    @Guards(KeyGuard) @Get("/guarded/:id") guarded(@Path("id") id: Int32): String { return "item " + id.to_string(); }
    @Wrap(Marker) @Guards(KeyGuard) @Get("/marked") marked(): String { return "plain"; }
    @Wrap(Marker) @Get("/number/:id") number(@Path("id") id: Int32): String { return id.to_string(); }
    @Get("/new") create(@Body() item: NewItem): String { return item.name + " " + item.tag; }
}
@Controller("/hidden") share class Hidden implements Controlled { construct() {} @Get("/") show(): String { return "hidden"; } }
@Module([], [], [Keys, KeyGuard], [KeyGuard]) share class KeysModule implements Controlled { construct() {} }
@Module([Items], [KeysModule], [Marker], []) share class ItemsModule implements Controlled { construct() {} }
@Module([], [ItemsModule], [], []) share class AppModule implements Controlled { construct() {} }
share class NoModule { construct() {} }

fn main(): Void {
    try { _ = App.create(NoModule); } catch Throwable(error) { stdout.println(error.message()); }
    try { App.create(AppModule).listen("ADDRESS", REQUESTS); } catch Throwable(_) { stdout.println("not started"); }
}
main();
"#;

/// Runs the application for these requests, one after the other. Returns what
/// it printed and the status and the body of each answer.
fn serve(
    name: &str,
    application: &str,
    requests: &[(&str, &str, &str)],
) -> (String, Vec<(u16, String)>) {
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let project = workspace(&format!("framework_modules_{name}"));
    let home = workspace(&format!("framework_modules_{name}_home"));
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(".zkinit"),
        format!(
            "project \"framework.modules.fixture\"\nkind application\nentry \"src/main.zrk\"\npermissions {{\nnetwork {{\nlisten: {{ addresses: [\"{address}\"]; during: runtime; }}\n}}\n}}\n"
        ),
    )
    .unwrap();
    std::fs::write(project.join("src/framework.zrk"), FRAMEWORK).unwrap();
    std::fs::write(
        project.join("src/main.zrk"),
        application
            .replace("REQUESTS", &requests.len().to_string())
            .replace("ADDRESS", &address.to_string()),
    )
    .unwrap();
    seed_exact_test_consent(&project, &home);
    let mut child = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .env("HOME", &home)
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the application");
    let answers = requests
        .iter()
        .map(|(path, headers, body)| send(&mut child, address, path, headers, body))
        .collect::<Result<Vec<_>, _>>();
    if answers.is_err() {
        end_program(&mut child);
    }
    let output = wait_within_limit(child).unwrap();
    let printed = String::from_utf8_lossy(&output.stdout).into_owned();
    let answers = answers.unwrap_or_else(|error| {
        panic!(
            "{error}; stdout: {printed}; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (normalize(&printed), answers)
}

fn send(
    child: &mut std::process::Child,
    address: SocketAddr,
    path: &str,
    headers: &str,
    body: &str,
) -> Result<(u16, String), String> {
    let deadline = std::time::Instant::now() + STARTUP_TIMEOUT;
    let mut stream = loop {
        match std::net::TcpStream::connect(address) {
            Ok(stream) => break stream,
            Err(error) => {
                if child.try_wait().ok().flatten().is_some() {
                    return Err("the application ended before it listened".to_owned());
                }
                if std::time::Instant::now() >= deadline {
                    return Err(format!("could not connect: {error}"));
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    };
    let exchange = |stream: &mut std::net::TcpStream| -> std::io::Result<String> {
        stream.set_read_timeout(Some(std::time::Duration::from_secs(30)))?;
        stream.write_all(
            format!(
                "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}Connection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        Ok(answer)
    };
    let answer = exchange(&mut stream).map_err(|error| error.to_string())?;
    let status = answer
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .ok_or_else(|| format!("no status in {answer:?}"))?;
    let body = answer
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    Ok((status, body))
}

#[test]
fn a_module_serves_guarded_routes_and_checks_the_body() {
    let requests = [
        ("/items/guarded/7", "X-Key: open\r\n", ""),
        // The guard answers before the parameter is read, which is not a number.
        ("/items/guarded/x", "X-Key: closed\r\n", ""),
        ("/items/guarded/x", "X-Key: open\r\n", ""),
        ("/items/marked", "X-Key: open\r\n", ""),
        ("/items/marked", "", ""),
        ("/items/number/7", "", ""),
        // The interceptor never sees a request with an invalid parameter.
        ("/items/number/x", "", ""),
        ("/items/new", "", r#"{"name":"lamp","tag":"home"}"#),
        ("/items/new", "", r#"{"name":"lamp"}"#),
        ("/items/new", "", r#"{"name":"a"}"#),
        // A field with a default obeys its rule too.
        ("/items/new", "", r#"{"name":"lamp","tag":"x"}"#),
        ("/hidden/", "", ""),
    ];
    let (printed, answers) = serve("guards", APPLICATION, &requests);
    assert_eq!(printed, "the class is not a module of this program\n");
    let expected = [
        (200, "item 7"),
        (403, "refused"),
        (400, "Invalid route parameter"),
        (200, "marked"),
        (403, "refused"),
        (200, "marked"),
        (400, "Invalid route parameter"),
        (200, "lamp home"),
        (200, "lamp none"),
        (400, "Invalid JSON request body"),
        (400, "Invalid JSON request body"),
    ];
    for ((answer, expected), request) in answers.iter().zip(expected).zip(requests) {
        assert_eq!((answer.0, answer.1.as_str()), expected, "{request:?}");
    }
    assert_eq!(answers[11].0, 404, "no module reaches `Hidden`");
}

#[test]
fn a_provider_that_fails_answers_500_only_where_it_is_used() {
    let application = APPLICATION
        .replace(
            "@Module([Items], [KeysModule], [Marker], [])",
            r#"@Injectable("request") share class Faulty { construct() throws Broken { throw Broken(); } }
@Controller("/faulty") share class Unlucky implements Controlled {
    construct(private faulty: Faulty) {}
    @Get("/plain") show(): String { return "never"; }
    @Guards(KeyGuard) @Get("/guarded") guarded(): String { return "never"; }
}
@Module([Items, Unlucky], [KeysModule], [Marker, Faulty], [])"#,
        );
    assert_ne!(application, APPLICATION);
    let requests = [
        ("/faulty/plain", "", ""),
        // The guard refuses before the controller is created.
        ("/faulty/guarded", "", ""),
        ("/faulty/guarded", "X-Key: open\r\n", ""),
        ("/items/new", "", r#"{"name":"lamp"}"#),
    ];
    let (_, answers) = serve("faulty", &application, &requests);
    let expected = [
        (500, "Internal Server Error"),
        (403, "refused"),
        (500, "Internal Server Error"),
        (200, "lamp none"),
    ];
    for ((answer, expected), request) in answers.iter().zip(expected).zip(requests) {
        assert_eq!((answer.0, answer.1.as_str()), expected, "{request:?}");
    }
}
