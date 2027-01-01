//! A framework in a package of its own serves the routes of a module: guards
//! run before the parameters are read, and every error becomes a response.

use super::*;
use std::net::SocketAddr;

const FRAMEWORK: &str = include_str!("../support/framework.zrk");

const APPLICATION: &str = r#"
import { From, App, Body, Controlled, Controller, Get, Guard, Guards, Injectable, Length, Module, Path, Refused, Wrap } from "./framework";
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
share class Draft { @Length(3) name: String; amount: Int32 = 1; note: String?; }
@Controller("/items") share class Items implements Controlled {
    construct() {}
    @Guards(KeyGuard) @Get("/guarded/:id") guarded(@Path("id") id: Int32): String { return "item " + id.to_string(); }
    @Wrap(Marker) @Guards(KeyGuard) @Get("/marked") marked(): String { return "plain"; }
    @Wrap(Marker) @Get("/number/:id") number(@Path("id") id: Int32): String { return id.to_string(); }
    @Get("/new") create(@Body() item: NewItem): String { return item.name + " " + item.tag; }
    @Get("/draft") draft(@Body() item: Draft): String { return item.name + " " + item.amount.to_string() + " " + (item.note ?? "-"); }
    @Get("/address") address(@From("client_address", "", "required") address: String): String { return address; }
}
@Controller("/hidden") share class Hidden implements Controlled { construct() {} @Get("/") show(): String { return "hidden"; } }
@Module([], [], [Keys, KeyGuard], [KeyGuard]) share class KeysModule implements Controlled { construct() {} }
@Module([Items], [KeysModule], [Marker], []) share class ItemsModule implements Controlled { construct() {} }
@Module([], [ItemsModule], [], []) share class AppModule implements Controlled { construct() {} }
share class NoModule { construct() {} }

fn main(): Void {
    try { _ = App.create(NoModule); } catch Throwable(error) { stdout.println(error.message()); }
    try { inmut app: App = App.create_loudly(AppModule); app.listen("ADDRESS", REQUESTS); } catch Throwable(_) { stdout.println("not started"); }
}
main();
"#;

fn write_project(name: &str, application: &str, address: &str, requests: usize) -> PathBuf {
    let project = workspace(&format!("framework_modules_{name}"));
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
            .replace("REQUESTS", &requests.to_string())
            .replace("ADDRESS", address),
    )
    .unwrap();
    project
}

/// An application that asks for no permission.
fn write_quiet_project(name: &str, application: &str) -> PathBuf {
    let project = write_project(name, application, "127.0.0.1:1", 0);
    std::fs::write(
        project.join(".zkinit"),
        "project {\n    name: \"framework.modules.fixture\";\n    version: \"0.1.0\";\n    type: application;\n    entry: \"src/main.zrk\";\n}\n",
    )
    .unwrap();
    project
}

/// The errors of an application that must not compile.
fn refused(name: &str, application: &str) -> String {
    let project = write_quiet_project(name, application);
    let output = TestCommand::new(compiler())
        .args(["check", "."])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(!output.status.success(), "the application compiled");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Runs the application for these requests, one after the other. Returns what
/// it printed and the status and the body of each answer.
pub(super) fn serve(
    name: &str,
    application: &str,
    requests: &[(&str, &str, &str)],
) -> (String, Vec<(u16, String)>) {
    let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let project = write_project(name, application, &address.to_string(), requests.len());
    let home = workspace(&format!("framework_modules_{name}_home"));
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
    let deadline = std::time::Instant::now() + startup_timeout();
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
    let json = if headers.starts_with("Content-Type") {
        ""
    } else {
        "Content-Type: application/json\r\n"
    };
    let exchange = |stream: &mut std::net::TcpStream| -> std::io::Result<String> {
        stream.set_read_timeout(Some(std::time::Duration::from_secs(30)))?;
        stream.write_all(
            format!(
                "POST {path} HTTP/1.1\r\nHost: localhost\r\n{json}Content-Length: {}\r\n{headers}Connection: close\r\n\r\n{body}",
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
        // A class with fields alone is enough to read a body.
        ("/items/draft", "", r#"{"name":"lamp"}"#),
        (
            "/items/draft",
            "",
            r#"{"name":"lamp","amount":4,"note":"new"}"#,
        ),
        ("/items/draft", "", r#"{"name":"a"}"#),
        ("/items/draft", "", r#"{"amount":4}"#),
        ("/items/address", "", ""),
        ("/hidden/", "", ""),
    ];
    let (printed, answers) = serve("guards", APPLICATION, &requests);
    // Each module follows the ones it imports. `Hidden` is in none.
    assert_eq!(
        printed,
        "the class is not a module of this program\n\
         module KeysModule\n\
         provider Keys of KeysModule\n\
         provider Keys of KeysModule done\n\
         provider KeyGuard of KeysModule\n\
         provider KeyGuard of KeysModule done\n\
         module ItemsModule\n\
         provider Marker of ItemsModule\n\
         provider Marker of ItemsModule done\n\
         module AppModule\n"
    );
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
        (200, "lamp 1 -"),
        (200, "lamp 4 new"),
        (400, "Invalid JSON request body"),
        (400, "Invalid JSON request body"),
        (200, "127.0.0.1"),
    ];
    for ((answer, expected), request) in answers.iter().zip(expected).zip(requests) {
        assert_eq!((answer.0, answer.1.as_str()), expected, "{request:?}");
    }
    assert_eq!(answers[16].0, 404, "no module reaches `Hidden`");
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

/// One guard writes the user in a service of the request, which the controller
/// receives. The other step comes from a function.
const EVERYWHERE: &str = r#"
import { App, Controlled, Controller, Get, Guard, Injectable, Module, Provide, Refused } from "./framework";
import { HTTPNext, HTTPRequest, HTTPResponse, HTTPRouteStep } from std.http;
import { stdout } from std.io;

share class Failed implements Error { construct() {} message(): String { return "failed"; } code(): String { return "FAILED"; } cause(): Error? { return null; } }
@Injectable("request") share class Session implements Resource<Failed> {
    private mut closed: Boolean;
    private mut user_value: String;
    construct() { this.closed = false; this.user_value = "nobody"; stdout.println("open"); }
    enter(user: String): Void { this.user_value = user; }
    user(): String { return this.user_value; }
    is_closed(): Boolean { return this.closed; }
    close(): Result<Void, Failed> { this.closed = true; stdout.println("close " + this.user_value); return Error(Failed()); }
}
@Injectable() share class Visits {
    private mut count: Int32;
    construct() { this.count = 0; }
    add(): Void { this.count = this.count + 1; }
    total(): Int32 { return this.count; }
}
@Injectable("request") share class LoginGuard implements Guard {
    construct(private session: Session, private visits: Visits) {}
    allows(request: HTTPRequest): Boolean throws Refused {
        this.visits.add();
        match request.header_values("x-user") {
            Ok(values) => { if values.length != 1 { return false; } this.session.enter(values[0]); return true; }
            Error(_) => { throw Refused(); }
        }
    }
}
share class Teapot implements HTTPRouteStep {
    construct(private replaced: Int32) {}
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse {
        inmut answer = next.proceed(request);
        if answer.status_code() == this.replaced { return HTTPResponse.from_text(418, "teapot"); }
        return answer;
    }
}
@Provide("Teapot", "application") share fn teapot(): Teapot { return Teapot(404); }
@Controller("/me") share class Me implements Controlled {
    construct(private session: Session, private visits: Visits) {}
    @Get("/who") show(): String { return this.session.user() + " " + this.visits.total().to_string(); }
}
@Injectable() share class Outside implements HTTPRouteStep { construct() {} run(request: HTTPRequest, next: HTTPNext): HTTPResponse { return next.proceed(request); } }
@Module([Me], [], [Session, Visits, LoginGuard, Teapot], []) share class AppModule implements Controlled { construct() {} }

fn main(): Void {
    try {
        mut app: App = App.create(AppModule);
        try { _ = app.everywhere(Outside); } catch InvalidArgumentError(error) { stdout.println(error.message()); }
        app.everywhere(Teapot).everywhere(LoginGuard).listen("ADDRESS", REQUESTS);
    } catch Throwable(error) { stdout.println("not started: " + error.message()); }
}
main();
"#;

#[test]
fn steps_of_the_application_share_the_objects_of_the_request() {
    let requests = [
        ("/me/who", "X-User: ada\r\n", ""),
        ("/me/who", "", ""),
        ("/nothing", "X-User: bob\r\n", ""),
        ("/me/who", "X-User: eve\r\n", ""),
    ];
    let (printed, answers) = serve("everywhere", EVERYWHERE, &requests);
    let expected = [
        (200, "ada 1"),
        (403, "refused"),
        // The first step sees the answer of a path without a route.
        (418, "teapot"),
        (200, "eve 4"),
    ];
    for ((answer, expected), request) in answers.iter().zip(expected).zip(requests) {
        assert_eq!((answer.0, answer.1.as_str()), expected, "{request:?}");
    }
    assert_eq!(
        printed,
        "`Outside` is not a step that `AppModule` has in its `providers` or receives from the modules it imports\n\
         open\nclose ada\nopen\nclose nobody\nopen\nclose bob\nopen\nclose eve\n"
    );
}

/// Steps of the application that know the route: a guard reads `@Roles`, and a
/// step around every handler runs only for valid requests.
const KNOWN_ROUTES: &str = r#"
import { App, Controlled, Controller, From, Get, Guard, Guards, Injectable, Marker, Module, Refused, Wrap } from "./framework";
import { HTTPHeaders, HTTPMethod, HTTPNext, HTTPRequest, HTTPResponse, HTTPRouteStage, HTTPRouteStep } from std.http;
import { Min } from std.data::validate;
import { stdout } from std.io;

enum Role { Reader, Admin -> "boss" }
share fn dec Roles(...roles: Role) implements Marker { method(target) { } }

fn role_of(request: HTTPRequest): String {
    return match request.header_values("x-role") { Ok(values) => values.length == 1 ? values[0] : ""; Error(_) => ""; };
}
fn text_of(response: HTTPResponse): String {
    return match response.text() { Ok(text) => text; Error(_) => "?"; };
}
fn listed(names: List<String>): String {
    mut text = "";
    for name in names { text += (text == "" ? "" : ",") + name; }
    return text;
}
fn describe(request: HTTPRequest): String {
    inmut route = request.route();
    if route == null { return "none"; }
    return route.method() + " " + route.path();
}

@Injectable() share class RolesGuard implements Guard {
    construct() {}
    allows(request: HTTPRequest): Boolean throws Refused {
        inmut roles = request.route()?.metadata("Roles");
        if roles == null { return true; }
        stdout.println("needs " + listed(roles));
        for role in roles { if role_of(request) == role { return true; } }
        return false;
    }
}
// Passes on another request, which is still of the same route.
@Injectable() share class Renewed implements Guard {
    construct() {}
    allows(request: HTTPRequest): Boolean throws Refused { return true; }
    #override run(request: HTTPRequest, next: HTTPNext): HTTPResponse throws Refused {
        mut headers = HTTPHeaders.create();
        _ = headers.add("x-role", role_of(request));
        return match HTTPRequest.create(HTTPMethod.Post, request.target(), headers) {
            Ok(renewed) => next.proceed(renewed);
            Error(_) => HTTPResponse.from_text(500, "no request");
        };
    }
}
@Injectable() share class Outside implements HTTPRouteStep {
    construct() {}
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse {
        inmut first = describe(request);
        inmut response = next.proceed(request);
        stdout.println(first + ", then " + describe(request));
        return response;
    }
}
@Injectable() share class Timing implements HTTPRouteStep {
    construct() {}
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse {
        stdout.println("around " + describe(request));
        inmut response = next.proceed(request);
        return HTTPResponse.from_text(response.status_code(), "<" + (text_of(response)) + ">");
    }
}
@Injectable() share class Inner implements HTTPRouteStep {
    construct() {}
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse {
        inmut response = next.proceed(request);
        return HTTPResponse.from_text(response.status_code(), "(" + (text_of(response)) + ")");
    }
}

@Controller("/items") share class Items implements Controlled {
    construct() {}
    @Get("/open") open(): String { return "open"; }
    @Roles(Role.Reader, Role.Admin) @Get("/read") read(): String { return "read"; }
    @Guards(Renewed) @Roles(Role.Admin) @Wrap(Inner) @Get("/:id") show(@From("path", "id", "required") @Min(5) id: Int32): String throws Refused {
        if id == 9 { throw Refused(); }
        return "item " + id.to_string();
    }
}
@Module([Items], [], [RolesGuard, Renewed, Outside, Timing, Inner], []) share class AppModule implements Controlled { construct() {} }

fn main(): Void {
    try {
        App.create(AppModule).everywhere(Outside).in_routes(RolesGuard, HTTPRouteStage.Before).in_routes(Timing, HTTPRouteStage.Around).by_hand().listen("ADDRESS", REQUESTS);
    } catch Throwable(error) { stdout.println(error.message()); }
}
main();
"#;

#[test]
fn a_step_of_the_application_reads_the_route_and_runs_around_every_handler() {
    let requests = [
        ("/items/open", "", ""),
        ("/items/read", "", ""),
        ("/items/read", "X-Role: Reader\r\n", ""),
        ("/items/7", "X-Role: Reader\r\n", ""),
        ("/items/7", "X-Role: boss\r\n", ""),
        ("/items/9", "X-Role: boss\r\n", ""),
        ("/items/2", "X-Role: boss\r\n", ""),
        ("/by/hand", "", ""),
        ("/nothing", "", ""),
    ];
    let (printed, answers) = serve("known_routes", KNOWN_ROUTES, &requests);
    let expected = [
        (200, "<open>"),
        (403, "refused"),
        (200, "<read>"),
        (403, "refused"),
        (200, "<(item 7)>"),
        (403, "<(refused)>"),
        (400, "Invalid route parameter"),
        (200, "<by hand>"),
        (404, "not found"),
    ];
    for ((answer, expected), request) in answers.iter().zip(expected).zip(requests) {
        assert_eq!((answer.0, answer.1.as_str()), expected, "{request:?}");
    }
    assert_eq!(
        printed,
        "around POST /items/open\nnone, then POST /items/open\n\
         needs Reader,boss\nnone, then POST /items/read\n\
         needs Reader,boss\naround POST /items/read\nnone, then POST /items/read\n\
         needs boss\nnone, then POST /items/:id\n\
         needs boss\naround POST /items/:id\nnone, then POST /items/:id\n\
         needs boss\naround POST /items/:id\nnone, then POST /items/:id\n\
         needs boss\nnone, then POST /items/:id\n\
         around POST /by/hand\nnone, then POST /by/hand\n\
         none, then none\n"
    );
}

const DOCUMENTED: &str = r#"
import { App, Controlled, Controller, Documented, From, Get, Module } from "./framework";
import { Ignore, InputOnly, Name, OutputOnly, Strict } from std.data::transform;
import { stdout } from std.io;

share enum Color { Red, Green }
share class Item { id: Int32; name: String; color: Color = Color.Red; }
@Strict share class Account {
    @Name("user_name") user: String;
    @InputOnly password: String = "";
    @OutputOnly id: Int32 = 0;
    @Ignore visits: Int32 = 0;
    item: Item?;
    @OutputOnly @Name("shown_as") label(): String { return this.user; }
}
@Controller("/items") share class Items implements Controlled {
    construct() {}
    @Get("/save") save(@From("json_body", "", "required") sent: Account): List<Account> { return [sent]; }
    @Get("/all") all(@From("json_body", "", "required") sent: List<Item>?): Void { }
    @Get("/:id") show(@From("path", "id", "required") id: Int32): Item { return Item(id: id, name: "one"); }
}
@Controller("/other") share class Others implements Controlled { construct() {} @Get("/one") one(): String { return "one"; } }
@Documented("/docs", "Items \"and\" more") @Module([Items], [], [], []) share class ItemsModule implements Controlled { construct() {} }
@Module([Others], [ItemsModule], [], []) share class AppModule implements Controlled { construct() {} }

fn main(): Void {
    try {
        stdout.println(App.create(ItemsModule).document());
        stdout.println(App.create(AppModule).document());
    } catch Throwable(error) { stdout.println(error.message()); }
}
main();
"#;

#[test]
fn a_module_that_asks_for_it_has_the_document_of_its_routes() {
    let (printed, _) = serve("documented", DOCUMENTED, &[]);
    let lines = printed.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 2, "{printed}");
    assert_eq!(lines[1], "none");
    let document: serde_json::Value =
        serde_json::from_str(lines[0].strip_prefix("/docs ").expect("the path")).unwrap();
    assert_eq!(document["info"]["title"], "Items \"and\" more");
    assert_eq!(document["info"]["version"], "0.1.0");
    let paths = document["paths"].as_object().unwrap();
    assert_eq!(
        paths.keys().collect::<Vec<_>>(),
        ["/items/all", "/items/save", "/items/{id}"]
    );
    // The names, and only the fields, that each direction has.
    let schemas = &document["components"]["schemas"];
    let fields = |class: &str| {
        let mut names = (schemas[class]["properties"].as_object().unwrap().keys())
            .cloned()
            .collect::<Vec<_>>();
        names.sort();
        names
    };
    assert_eq!(fields("AccountInput"), ["item", "password", "user_name"]);
    assert_eq!(fields("Account"), ["id", "item", "shown_as", "user_name"]);
    assert_eq!(fields("Item"), ["color", "id", "name"]);
    assert_eq!(
        schemas["Item"]["properties"]["color"],
        serde_json::json!({ "type": "string", "enum": ["Red", "Green"] })
    );
    assert_eq!(schemas["AccountInput"]["additionalProperties"], false);
    assert!(!lines[0].contains("visits"), "{printed}");
    let save = &paths["/items/save"]["post"];
    assert_eq!(
        save["requestBody"]["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/AccountInput"
    );
    // A body that can be absent is not required.
    let all = &paths["/items/all"]["post"]["requestBody"];
    assert_eq!(all["required"], false);
    let sent = &all["content"]["application/json"]["schema"]["anyOf"][0];
    assert_eq!(sent["type"], "array");
    assert_eq!(sent["items"]["$ref"], "#/components/schemas/Item");

    let error = refused(
        "document_path",
        &DOCUMENTED.replace("@Documented(\"/docs\"", "@Documented(\"docs\""),
    );
    assert!(
        error.contains("the path of its document is `docs`"),
        "{error}"
    );
}

/// `Data` is global: `Users` receives its database without importing it, and
/// `Local` replaces the clock for itself.
const GLOBAL: &str = r#"
import { App, Controlled, Controller, Get, Injectable, Module } from "./framework";
import { stdout } from std.io;

share contract Clocked { now(): String; }
@Injectable() share class RealClock implements Clocked { construct() {} now(): String { return "real"; } }
@Injectable() share class FixedClock implements Clocked { construct() {} now(): String { return "fixed"; } }
@Injectable() share class Database { construct() {} find(): String { return "row"; } }
@Injectable() share class Secret { construct() {} }
@Module([], [], [Database, RealClock, Secret], [Database, RealClock], global: true) share class DataModule implements Controlled { construct() {} }

@Injectable() share class Users { construct(private database: Database, private clock: Clocked) {} show(): String { return this.database.find() + " " + this.clock.now(); } }
@Controller("/users") share class UsersController implements Controlled { construct(private users: Users) {} @Get("/one") one(): String { return this.users.show(); } }
@Module([UsersController], [], [Users], []) share class UsersModule implements Controlled { construct() {} }

@Controller("/local") share class LocalController implements Controlled { construct(private clock: Clocked) {} @Get("/one") one(): String { return this.clock.now(); } }
@Module([LocalController], [], [FixedClock], []) share class LocalModule implements Controlled { construct() {} }
@Module([], [DataModule, UsersModule, LocalModule], [], []) share class AppModule implements Controlled { construct() {} }

fn main(): Void {
    try { App.create_loudly(AppModule).listen("ADDRESS", REQUESTS); }
    catch Throwable(error) { stdout.println(error.message() + " | " + error.code()); }
}
main();
"#;

#[test]
fn a_global_module_offers_its_exports_to_every_module() {
    let requests = [("/users/one", "", ""), ("/local/one", "", "")];
    let (printed, answers) = serve("global", GLOBAL, &requests);
    assert_eq!(answers[0], (200, "row real".to_owned()));
    assert_eq!(answers[1], (200, "fixed".to_owned()));
    let position = |line: &str| {
        printed
            .lines()
            .position(|printed| printed == line)
            .unwrap_or_else(|| panic!("`{line}` is missing in {printed}"))
    };
    let order = [
        "module DataModule global",
        "provider Database of DataModule global",
        "provider Database of DataModule global done",
        "module UsersModule",
        "provider Users of UsersModule",
        "provider Users of UsersModule done",
    ];
    assert!(order.map(position).is_sorted(), "{printed}");
    assert!(
        !printed.contains("Controller"),
        "each request creates them: {printed}"
    );
}

#[test]
fn an_object_that_cannot_be_created_is_named_with_its_module() {
    let application = GLOBAL.replace(
        "class Users { construct(private database: Database, private clock: Clocked) {}",
        "class Users { construct(private database: Database, private clock: Clocked) throws InvalidArgumentError { throw InvalidArgumentError(\"no users\"); }",
    );
    assert_ne!(application, GLOBAL);
    let (printed, _) = serve("unborn", &application, &[]);
    assert!(
        printed.ends_with(
            "provider Users of UsersModule\ncould not create `Users` of `UsersModule`: no users | E_INVALID_ARGUMENT\n"
        ),
        "{printed}"
    );
}

#[test]
fn a_module_that_is_not_global_or_not_imported_offers_nothing() {
    for (from, to) in [
        (", global: true)", ")"),
        (
            "[DataModule, UsersModule, LocalModule]",
            "[UsersModule, LocalModule]",
        ),
    ] {
        let application = GLOBAL.replace(from, to);
        assert_ne!(application, GLOBAL);
        let error = refused("private", &application);
        assert!(error.contains("`Users` has no provider"), "{error}");
    }
    let secret = GLOBAL.replace("private database: Database", "private database: Secret");
    let error = refused("secret", &secret.replace("this.database.find()", "\"\""));
    assert!(error.contains("Secret"), "{error}");
}

#[test]
fn a_provider_that_is_not_shared_is_reported_at_its_class() {
    let application = GLOBAL.replace("share class Secret", "class Secret");
    assert_ne!(application, GLOBAL);
    let error = refused("unshared", &application);
    assert!(error.contains("class `Secret` must be `share`"), "{error}");
    assert!(error.contains("main.zrk"), "{error}");
    assert!(!error.contains("generated"), "{error}");
}

const REJECTING: &str = r#"
import { App, Body, Controlled, Controller, From, Get, Length, Module, Path, Wrap, Injectable } from "./framework";
import { HTTPNext, HTTPRequest, HTTPResponse, HTTPRouteStep } from std.http;
import { JSON, JSONCodec, JsonConversionError } from std.json;
import { ValidationError } from std.data::validate;
import { stdout } from std.io;

share class City { @Length(3) name: String; }
share class NewItem { @Length(3) name: String; amount: Int32 = 1; city: City?; @Length(2) tag: String = "none"; }
share class Manual { public mut text: String; construct(text: String) { this.text = text; } }
share class ManualCodec implements JSONCodec<Manual> {
    construct() {}
    decode(value: Dynamic): Manual throws JsonConversionError { throw JsonConversionError("private detail"); }
    encode(value: Manual): Dynamic { return value.text; }
}
@Injectable() share class Marker implements HTTPRouteStep {
    construct() {}
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse { return HTTPResponse.from_text(200, "marked"); }
}
@Controller("/items") share class Items implements Controlled {
    construct() {}
    @Get("/new") create(@Body() data: NewItem): String { return data.name; }
    @Get("/manual") manual(@Body() data: Manual): String { return data.text; }
    @Get("/by/:id") by(@Path("id") id: Int32): String { return id.to_string(); }
    @Get("/limited/:id") limited(@From("path", "id", "min:1") id: Int32): String { return id.to_string(); }
    @Get("/list") list(@From("query", "page", "max:9") page: Int32 = 1): String { return page.to_string(); }
    @Get("/key") key(@From("header", "x-key", "min_length:4") key: String): String { return key; }
    @Get("/session") session(@From("cookie", "session", "non_empty") session: String): String { return session; }
}
@Module([Items], [], [Marker], []) share class AppModule implements Controlled { construct() {} }

fn main(): Void {
    try { inmut app: App = App.create(AppModule)EXPLAINING; app.listen("ADDRESS", REQUESTS); } catch Throwable(_) { stdout.println("not started"); }
}
main();
"#;

#[test]
fn a_framework_writes_the_answer_to_what_a_route_rejects() {
    let long = format!("{{\"name\":\"{}\"}}", "a".repeat(16 * 1024 * 1024));
    let requests = [
        (
            "/items/new",
            "",
            r#"{"name":"la","amount":0,"city":{"name":"x"},"tag":"y"}"#,
        ),
        ("/items/new", "", r#"{"name":"lamp"}"#),
        ("/items/new", "", r#"{"amount":2}"#),
        ("/items/new", "", "{"),
        ("/items/new", "Content-Type: text/plain\r\n", "{}"),
        // What the program wrote in its own error stays in the server.
        ("/items/manual", "", "{}"),
        ("/items/by/x", "", ""),
        ("/items/limited/0", "", ""),
        ("/items/list?page=10", "", ""),
        ("/items/list?page=x", "", ""),
        ("/items/list", "", ""),
        ("/items/key", "", ""),
        ("/items/key", "X-Key: abc\r\n", ""),
        ("/items/session", "Cookie: session=\r\n", ""),
        ("/items/new", "", long.as_str()),
    ];
    let application = REJECTING.replace("EXPLAINING", ".explaining()");
    let (_, answers) = serve("rejecting", &application, &requests);
    let expected = [
        (
            422,
            "/items/new|body|data|Invalid JSON request body\
             |name Length must have at least 3 characters\
             |city.name Length must have at least 3 characters\
             |tag Length must have at least 2 characters",
        ),
        (200, "lamp"),
        (
            422,
            "/items/new|body|data|Invalid JSON request body|name Required is required",
        ),
        (422, "/items/new|body|data|Invalid JSON request body"),
        (415, "/items/new|body|data|Unsupported media type"),
        (422, "/items/manual|body|data|Invalid JSON request body"),
        (422, "/items/by/x|path|id|Invalid route parameter"),
        (
            422,
            "/items/limited/0|path|id|Invalid route parameter|id Min must be at least 1",
        ),
        (
            422,
            "/items/list|query|page|Invalid query parameter: page|page Max must be at most 9",
        ),
        (422, "/items/list|query|page|Invalid query parameter: page"),
        (200, "1"),
        (
            422,
            "/items/key|header|x-key|Missing header parameter: x-key",
        ),
        (
            422,
            "/items/key|header|x-key|Invalid header parameter: x-key\
             |x-key Length must have a length of at least 4",
        ),
        (
            422,
            "/items/session|cookie|session|Invalid cookie parameter: session\
             |session NotEmpty must not be empty",
        ),
        (413, "/items/new|body||Request body too large"),
    ];
    for ((answer, expected), request) in answers.iter().zip(expected).zip(requests) {
        assert_eq!((answer.0, answer.1.as_str()), expected, "{}", request.0);
    }

    // Without a hook, no answer says more than it did.
    let application = REJECTING.replace("EXPLAINING", "");
    let (_, answers) = serve("rejecting_plainly", &application, &requests);
    let plain = [
        (400, "Invalid JSON request body"),
        (200, "lamp"),
        (400, "Invalid JSON request body"),
        (400, "Invalid JSON request body"),
        (415, "Unsupported media type"),
        (400, "Invalid JSON request body"),
        (400, "Invalid route parameter"),
        (400, "Invalid route parameter"),
        (400, "Invalid query parameter: page"),
        (400, "Invalid query parameter: page"),
        (200, "1"),
        (400, "Missing header parameter: x-key"),
        (400, "Invalid header parameter: x-key"),
        (400, "Invalid cookie parameter: session"),
        (413, "request body too large"),
    ];
    for ((answer, expected), request) in answers.iter().zip(plain).zip(requests) {
        assert_eq!((answer.0, answer.1.as_str()), expected, "{}", request.0);
    }
}

/// Requests and objects of an application that no client reaches.
const IN_MEMORY: &str = r#"
import { App, Body, Controlled, Controller, Get, Injectable, Length, Module, Path, Wrap } from "./framework";
import { HTTPError, HTTPHeaders, HTTPMethod, HTTPNext, HTTPRequest, HTTPResponse, HTTPRouteStep } from std.http;
import { stdout } from std.io;

share class NewItem { @Length(3) name: String; }
@Injectable() share class Store { public mut names: List<String> = ["lamp"]; construct() {} }
@Injectable() share class ItemsService {
    construct(private store: Store) {}
    add(name: String): UInt64 { this.store.names.add(name); return this.store.names.length; }
}
@Injectable() share class Marker implements HTTPRouteStep {
    construct() {}
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse { return next.proceed(request); }
}
@Controller("/items") share class Items implements Controlled {
    construct(private items: ItemsService) {}
    @Get("/count") count(): String { return this.items.add("x").to_string(); }
    @Get("/new") create(@Body() item: NewItem): String { return item.name; }
}
share class Unlisted { construct() {} }
@Module([Items], [], [Store, ItemsService, Marker], []) share class ItemsModule implements Controlled { construct() {} }
@Module([], [ItemsModule], [], []) share class AppModule implements Controlled { construct() {} }
@Module([], [], [], []) share class EmptyModule implements Controlled { construct() {} }

fn bytes(text: String): Array<Byte> {
    inmut read = text.bytes();
    mut all: Array<Byte> = Array(read.length);
    mut at: UInt64 = 0;
    while at < read.length { all[at] = read[at]; at += 1; }
    return all;
}
fn show(app: App, method: HTTPMethod, target: String, headers: HTTPHeaders, body: String): Void {
    match HTTPRequest.create(method, target, headers, bytes(body)) {
        Error(error) => {
            inmut why = match error { HTTPError.InvalidUrl => "url"; HTTPError.InvalidArgument => "argument"; HTTPError.Protocol => "protocol"; _ => "other"; };
            stdout.println("refused " + why);
        }
        Ok(request) => {
            inmut answer = app.answer(request);
            inmut shown = match answer.text() { Ok(text) => text; Error(_) => "-"; };
            stdout.println(request.target() + " " + answer.status_code().to_string() + " " + shown);
        }
    }
}
fn header(name: String, value: String): HTTPHeaders {
    mut headers = HTTPHeaders.create();
    _ = headers.add(name, value);
    return headers;
}
fn main(): Void {
    try {
        inmut app: App = App.create(AppModule);
        stdout.println(app.service(Store).names.length);
        stdout.println(app.service(ItemsService).add("desk"));
        // Each request creates its controller.
        try { _ = app.service(Items); } catch InvalidArgumentError(error) { stdout.println(error.message()); }
        inmut json = header("Content-Type", "application/json");
        show(app, HTTPMethod.Post, "/items/count?a=1", HTTPHeaders.create(), "");
        show(app, HTTPMethod.Post, "/items/new", json, "\{\"name\":\"desk\"}");
        show(app, HTTPMethod.Post, "/items/new", json, "\{\"name\":\"d\"}");
        show(app, HTTPMethod.Post, "/other", HTTPHeaders.create(), "");
        show(app, HTTPMethod.Post, "items", HTTPHeaders.create(), "");
        show(app, HTTPMethod.Post, "/a b", HTTPHeaders.create(), "");
        show(app, HTTPMethod.Post, "/a#b", HTTPHeaders.create(), "");
        show(app, HTTPMethod.Post, "", HTTPHeaders.create(), "");
        show(app, HTTPMethod.Post, "/items/new", header("Content-Encoding", "gzip"), "x");
        show(app, HTTPMethod.Query, "/items/count", HTTPHeaders.create(), "x");
        try { _ = app.service(Unlisted); } catch InvalidArgumentError(error) { stdout.println(error.message()); }
        try { _ = App.create(EmptyModule).service(Store); } catch InvalidArgumentError(error) { stdout.println(error.message()); }
    } catch Throwable(error) { stdout.println("failed " + error.message()); }
}
main();
"#;

#[test]
fn an_application_answers_requests_and_gives_its_objects_without_a_server() {
    let project = write_quiet_project("in_memory", IN_MEMORY);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .output()
        .unwrap();
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "1\n2\n\
         `Items` has no object in the application of `AppModule`: it is not a provider of its modules, or each request creates its own\n\
         /items/count?a=1 200 3\n\
         /items/new 200 desk\n\
         /items/new 400 Invalid JSON request body\n\
         /other 404 not found\n\
         refused url\nrefused url\nrefused url\nrefused url\n\
         refused argument\nrefused protocol\n\
         `Unlisted` has no object in the application of `AppModule`: it is not a provider of its modules, or each request creates its own\n\
         `Store` has no object in the application of `EmptyModule`: it is not a provider of its modules, or each request creates its own\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// An application that only its test file starts.
const TESTED: &str = r#"
import { Body, Controlled, Controller, Get, Injectable, Length, Module } from "./framework";

share class NewItem { @Length(3) name: String; }
@Injectable() share class Store { construct() throws InvalidArgumentError { throw InvalidArgumentError("no store"); } }
@Injectable() share class Names { construct() {} first(): String { return "lamp"; } }
@Controller("/items") share class Items implements Controlled {
    construct(private names: Names) {}
    @Get("/new") create(@Body() item: NewItem): String { return item.name + " " + this.names.first(); }
}
@Module([Items], [], [Names], []) share class ItemsModule implements Controlled { construct() {} }
@Module([], [], [Store], []) share class StoreModule implements Controlled { construct() {} }
"#;

const TEST_FILE: &str = r#"
import { ItemsModule, NewItem } from "./app";
import { App } from "./framework";
import { expect } from std.testing;

@test
fn a_test_creates_the_class_of_a_body(): Void throws Throwable {
    inmut item = NewItem(name: "lamp");
    expect(item.name).to_equal("lamp");
    mut told = "";
    try { _ = App.create(ItemsModule); } catch Throwable(error) { told = error.message(); }
    expect(told).to_equal("could not create `Store` of `StoreModule`: no store");
}
"#;

#[test]
#[cfg_attr(not(unix), ignore = "`zirk test` needs a Unix host")]
fn a_test_file_uses_a_body_class_and_an_error_of_the_language() {
    let project = write_quiet_project("tested", "import { Names } from \"./app\";\n_ = Names();\n");
    std::fs::write(project.join("src/app.zrk"), TESTED).unwrap();
    std::fs::write(project.join("src/app.spec.zrk"), TEST_FILE).unwrap();
    let output = TestCommand::new(compiler())
        .args(["test"])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A class whose decorators of `std.data` say how it is read and written, and
/// a parameter with one of its rules.
const DATA: &str = r#"
import { App, Body, Controlled, Controller, From, Get, Injectable, Module, Path, Wrap } from "./framework";
import { HTTPHeaders, HTTPMethod, HTTPNext, HTTPRequest, HTTPResponse, HTTPResponseEditor, HTTPRouteStep } from std.http;
import { transform } from std.data;
import { Ignore, InputOnly, Name, OutputOnly, Strict, Trim } from std.data::transform;
import { Email, Min, ValidationError } from std.data::validate;
import { stdout } from std.io;

share class Made implements HTTPResponseEditor {
    construct() { }
    edit_response(response: HTTPResponse): HTTPResponse { _ = response.set_status(201); return response; }
}
@Strict share class NewUser {
    @Trim name: String;
    @Name("e_mail") @Email email: String;
    @InputOnly password: String;
    @OutputOnly id: Int32 = 9;
    @Ignore cache: String = "internal";
    @OutputOnly @Name("shown_as") label(): String { return this.name + "!"; }
}
fn example(): NewUser throws ValidationError { return NewUser(name: "Ana", email: "a@b.cl", password: "secret"); }
fn twice(@Min(2) id: Int32): Int32 { return id * 2; }

@Injectable() share class Marker implements HTTPRouteStep {
    construct() {}
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse {
        stdout.println("around " + request.path());
        return next.proceed(request);
    }
}
@Controller("/users") share class Users implements Controlled {
    construct() {}
    @Get("/new") create(@Body() user: NewUser): NewUser { return user; }
    @Get("/all") all(): List<NewUser> throws ValidationError { return [example()]; }
    @Get("/any") any(): HTTPResponse {
        try { return HTTPResponse.from_json(200, example()); } catch Throwable(_) { return HTTPResponse.from_text(500, "no"); }
    }
    @Get("/own") own(): String throws ValidationError { return twice(1).to_string(); }
    @Get("/:id") one(@Path("id") @Min(2) id: Int32): String { return id.to_string(); }
    @Wrap(Marker) @Get("/wrapped/:id") wrapped(@Path("id") @Min(2) id: Int32, @From("created", "", "required") made: Made): String { return id.to_string(); }
}
@Module([Users], [], [Marker], []) share class AppModule implements Controlled { construct() {} }

fn bytes(text: String): Array<Byte> {
    inmut read = text.bytes();
    mut all: Array<Byte> = Array(read.length);
    mut at: UInt64 = 0;
    while at < read.length { all[at] = read[at]; at += 1; }
    return all;
}
fn show(app: App, target: String, body: String): Void {
    mut headers = HTTPHeaders.create();
    _ = headers.add("Content-Type", "application/json");
    match HTTPRequest.create(HTTPMethod.Post, target, headers, bytes(body)) {
        Error(_) => { stdout.println("refused"); }
        Ok(request) => {
            inmut answer = app.answer(request);
            inmut shown = match answer.text() { Ok(text) => text; Error(_) => "-"; };
            stdout.println(answer.status_code().to_string() + " " + shown);
        }
    }
}
fn main(): Void {
    try {
        inmut app: App = App.create(AppModule);
        show(app, "/users/new", "\{\"name\":\" Ana \",\"e_mail\":\"a@b.cl\",\"password\":\"secret\"}");
        show(app, "/users/new", "\{\"name\":\"Ana\",\"e_mail\":\"a\",\"password\":\"secret\"}");
        show(app, "/users/new", "\{\"name\":\"Ana\",\"e_mail\":\"a@b.cl\",\"password\":\"secret\",\"x\":1}");
        show(app, "/users/all", "");
        show(app, "/users/any", "");
        show(app, "/users/3", "");
        // The rule of the handler rejects the request, and the one of another
        // function is a failure of the program.
        show(app, "/users/1", "");
        // Nothing runs around a call that does not happen.
        show(app, "/users/wrapped/1", "");
        show(app, "/users/wrapped/2", "");
        show(app, "/users/own", "");
        stdout.println(transform.to_json(example()));
    } catch Throwable(error) { stdout.println("failed " + error.message()); }
}
main();
"#;

#[test]
fn the_decorators_of_std_data_work_in_the_routes() {
    let project = write_quiet_project("data_rules", DATA);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .output()
        .unwrap();
    let user = r#"{"name":"Ana","e_mail":"a@b.cl","id":9,"shown_as":"Ana!"}"#;
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        format!(
            "200 {user}\n400 Invalid JSON request body\n400 Invalid JSON request body\n200 [{user}]\n\
             200 {{\"name\":\"Ana\",\"e_mail\":\"a@b.cl\",\"id\":9}}\n\
             200 3\n400 Invalid route parameter\n400 Invalid route parameter\naround /users/wrapped/2\n201 2\n500 Internal Server Error\n{user}\n"
        ),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// What a route says about its answer, and the parameters that are not a part
/// of the path.
const ANSWERS: &str = r#"
import { App, Code, Controlled, Controller, From, Get, Header, Module, Path, Status } from "./framework";
import { HTTPFormData, HTTPHeaders, HTTPMethod, HTTPRequest, HTTPResponse, HTTPResponseEditor, HTTPStatus } from std.http;
import { Length, Min } from std.data::validate;
import { Name, Trim } from std.data::transform;
import { stdout } from std.io;

share type Request = HTTPRequest;
type Asked = Request;
type Id = Int32;
type Known = String?;
type Sent = Order;
share enum Color { Red, Blue }
share class Order {
    @Trim name: String;
    @Min(1) amount: Int32;
    @Name("e_mail") email: String?;
    gift: Boolean = false;
    price: Float64?;
    color: Color = Color.Red;
    tags: List<String>;
    sizes: List<Int32>;
}
share class Draft {
    private mut code: Int32;
    construct() { this.code = 200; }
    with_code(code: Int32): Draft { this.code = code; return this; }
    text(value: String): HTTPResponse { return HTTPResponse.from_text(this.code, value); }
}
share class Shown { construct(public code: Int32) { } }
// Changes the answer that the route creates, or gives another one.
share class Reply implements HTTPResponseEditor {
    private mut code: Int32?;
    private mut sent: HTTPResponse?;
    construct() { this.code = null; this.sent = null; }
    status(code: Int32): Reply { this.code = code; return this; }
    send(value: String): Void { this.sent = HTTPResponse.from_text(this.code ?? 200, value); }
    edit_response(response: HTTPResponse): HTTPResponse {
        inmut sent = this.sent;
        if sent != null { return sent; }
        inmut code = this.code;
        if code != null { match response.set_status(code) { Ok(_) => { } Error(_) => { _ = response.set_header("X-Two", "refused"); } } }
        _ = response.set_header("x-one", "edited");
        return response;
    }
}

@Controller("/a") share class Answers implements Controlled {
    @Header("X-One", "declared") @Get("/edited/:code") edited(@Path("code") @Min(100) code: Int32, @From("created", "", "required") reply: Reply): Shown {
        reply.status(code);
        return Shown(code);
    }
    @Header("X-Two", "declared") @Header("Content-Type", "text/csv") @Get("/sent") sent(@From("created", "", "required") reply: Reply): Void { reply.status(202).send("sent"); }
    @Get("/nothing") nothing(@From("created", "", "required") reply: Reply): Void { }
    @Get("/whole") whole(@From("created", "", "required") reply: Reply): HTTPResponse {
        reply.status(202);
        return HTTPResponse.from_text(203, "whole");
    }
    construct() {}
    @Status(201) @Header("X-One", "1") @Header("X-Two", "two words") @Get("/text") text(): String { return "made"; }
    @Code(HTTPStatus.Accepted) @Header("Content-Type", "application/problem+json") @Get("/list") list(): List<Order> { return []; }
    @Status(201) @Get("/empty") empty(): Void { }
    @Header("x-one", "route") @Header("x-two", "route") @Status(201) @Get("/own") own(): HTTPResponse {
        inmut answer = HTTPResponse.from_text(203, "own");
        _ = answer.add_header("X-One", "handler");
        return answer;
    }
    @Get("/request/:id") request(@From("request", "", "required") request: Asked, @Path("id") id: Id): String {
        return request.method() + " " + request.path() + " " + id.to_string();
    }
    @Get("/address") address(
        @From("client_address", "", "required") shown: String,
        @From("client_address", "", "required") known: Known,
    ): String { return "[" + shown + "] " + (known == null).to_string(); }
    @Get("/draft") draft(@From("created", "", "required") draft: Draft): HTTPResponse { return draft.with_code(206).text("draft"); }
    @Get("/form") form(@From("form_body", "", "required") order: Sent): Order { return order; }
    @Get("/raw") raw(@From("body", "", "required") @Length(1, 9) text: String): String { return "<" + text + ">"; }
    @Get("/size") size(@From("body", "", "required") sent: Array<Byte>): String { return sent.length.to_string(); }
    @Get("/fields") fields(@From("form_body", "", "required") form: HTTPFormData): String { mut all: String = ""; for one in form.get_all("a") { all = all + one + "-"; } return all; }
}
@Module([Answers], [], [], []) share class AppModule implements Controlled { construct() {} }

fn bytes(text: String): Array<Byte> {
    inmut read = text.bytes();
    mut all: Array<Byte> = Array(read.length);
    mut at: UInt64 = 0;
    while at < read.length { all[at] = read[at]; at += 1; }
    return all;
}
fn show(app: App, target: String, body: String = "", media: String = "application/x-www-form-urlencoded", client: String? = null): Void {
    mut headers = HTTPHeaders.create();
    _ = headers.add("Content-Type", media);
    match HTTPRequest.create(HTTPMethod.Post, target, headers, bytes(body), client) {
        Error(_) => { stdout.println("refused"); }
        Ok(request) => {
            inmut answer = app.answer(request);
            mut shown = answer.status_code().to_string();
            for name in ["content-type", "x-one", "x-two"] {
                match answer.header_values(name) { Ok(values) => { for value in values { shown += " (" + value + ")"; } } Error(_) => { } }
            }
            stdout.println(shown + " " + (match answer.text() { Ok(text) => text; Error(_) => "-"; }));
        }
    }
}
fn main(): Void {
    try {
        inmut app: App = App.create(AppModule).explaining();
        show(app, "/a/text");
        show(app, "/a/list");
        show(app, "/a/empty");
        show(app, "/a/own");
        show(app, "/a/request/7?x=1");
        show(app, "/a/address");
        show(app, "/a/address", "", "text/plain", "10.0.0.9");
        show(app, "/a/draft");
        show(app, "/a/edited/201");
        show(app, "/a/edited/204");
        show(app, "/a/edited/7");
        show(app, "/a/sent");
        show(app, "/a/nothing");
        show(app, "/a/whole");
        show(app, "/a/form", "name=+Ana+&amount=5&e_mail=a%40b.cl&gift=on&price=2.5&color=Blue&tags=x&tags=y&sizes=1&sizes=2");
        show(app, "/a/form", "name=Ana&amount=5&price=");
        show(app, "/a/form", "name=Ana&amount=0");
        show(app, "/a/form", "name=Ana&amount=five");
        show(app, "/a/form", "name=Ana&amount=1&amount=2");
        show(app, "/a/form", "name=%ZZ");
        show(app, "/a/form", "name=Ana", "application/json");
        show(app, "/a/fields", "a=1&b=2&a=3");
        show(app, "/a/raw", "[ \"a\", 1]", "application/json");
        show(app, "/a/raw", "", "text/plain");
        show(app, "/a/size", "ñandú", "image/png");
    } catch Throwable(error) { stdout.println("failed " + error.message()); }
}
main();
"#;

#[test]
fn a_route_declares_its_status_its_headers_and_other_parameters() {
    let project = write_quiet_project("answers", ANSWERS);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .output()
        .unwrap();
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        concat!(
            "201 (text/plain; charset=utf-8) (1) (two words) made\n",
            "202 (application/problem+json) []\n",
            "201 \n",
            "203 (text/plain; charset=utf-8) (handler) (route) own\n",
            "200 (text/plain; charset=utf-8) POST /a/request/7 7\n",
            "200 (text/plain; charset=utf-8) [] true\n",
            "200 (text/plain; charset=utf-8) [10.0.0.9] false\n",
            "206 (text/plain; charset=utf-8) draft\n",
            "201 (application/json) (edited) {\"code\":201}\n",
            "200 (application/json) (edited) (refused) {\"code\":204}\n",
            "422 (text/plain; charset=utf-8) /a/edited/7|path|code|Invalid route parameter| Min must be at least 100\n",
            "202 (text/plain; charset=utf-8) (declared) sent\n",
            "204 (edited) \n",
            "203 (text/plain; charset=utf-8) whole\n",
            r#"200 (application/json) {"name":"Ana","amount":5,"e_mail":"a@b.cl","gift":true,"price":2.5,"color":"Blue","tags":["x","y"],"sizes":[1,2]}"#,
            "\n",
            r#"200 (application/json) {"name":"Ana","amount":5,"e_mail":null,"gift":false,"price":null,"color":"Red","tags":[],"sizes":[]}"#,
            "\n",
            "422 (text/plain; charset=utf-8) /a/form|body|order|Invalid form|amount Min must be at least 1\n",
            "422 (text/plain; charset=utf-8) /a/form|body|order|Invalid form|amount Type must be an integer\n",
            "422 (text/plain; charset=utf-8) /a/form|body|order|Invalid form|amount Type must be only one value\n",
            "422 (text/plain; charset=utf-8) /a/form|body|order|Invalid form\n",
            "415 (text/plain; charset=utf-8) /a/form|body|order|Unsupported media type\n",
            "200 (text/plain; charset=utf-8) 1-3-\n",
            "200 (text/plain; charset=utf-8) <[ \"a\", 1]>\n",
            "422 (text/plain; charset=utf-8) /a/raw|body|text|Request body validation failed| Length must have a length between 1 and 9\n",
            "200 (text/plain; charset=utf-8) 7\n",
        ),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Bodies of every form, with what each one can have wrong.
const BODIES: &str = r#"
import { App, Body, Controlled, Controller, From, Get, Length, Min, Module } from "./framework";
import { HTTPFormData, HTTPHeaders, HTTPMethod, HTTPRequest } from std.http;
import { JSON, JSONCodec, JsonConversionError } from std.json;
import { ValidationError } from std.data::validate;
import { stdout } from std.io;

share enum Color { Red, Green }
share class Place { city: String; zip: Int32; }
share class Item { @Length(2) name: String; amount: Int32 = 1; place: Place?; color: Color = Color.Red; tags: List<String> = List(); }
share class Plain { name: String; small: Int8 = 0; places: List<Place> = List(); }
share class Manual { public mut text: String; construct(text: String) { this.text = text; } }
share class ManualCodec implements JSONCodec<Manual> {
    construct() {}
    decode(value: Dynamic): Manual throws JsonConversionError {
        inmut text = JSON.stringify(value);
        if text == "1" { throw JsonConversionError("private detail"); }
        return Manual(text);
    }
    encode(value: Manual): Dynamic { return value.text; }
}
@Controller("/a") share class Bodies implements Controlled {
    construct() {}
    @Get("/one") one(@Body() data: Item): String { return data.name; }
    @Get("/plain") plain(@Body() data: Plain): String { return data.name + " " + data.places.length.to_string(); }
    @Get("/many") many(@Body() data: List<Item>): List<Item> { return data; }
    @Get("/plains") plains(@Body() data: List<Plain>): String { return data.length.to_string(); }
    @Get("/manuals") manuals(@Body() data: List<Manual>): String { mut all: String = ""; for one in data { all += one.text; } return all; }
    @Get("/texts") texts(@Body() data: List<String>): List<String> { return data; }
    @Get("/numbers") numbers(@Body() data: List<Int32>): List<Int32> { return data; }
    @Get("/longs") longs(@Body() data: List<Int64>): List<Int64> { return data; }
    @Get("/naturals") naturals(@Body() data: List<UInt64>): List<UInt64> { return data; }
    @Get("/fractions") fractions(@Body() data: List<Float64>): List<Float64> { return data; }
    @Get("/flags") flags(@Body() data: List<Boolean>): List<Boolean> { return data; }
    @Get("/count") count(@Body() data: Int32): String { return data.to_string(); }
    @Get("/maybe") maybe(@Body() data: Item?): String { if data != null { return data.name; } return "nothing"; }
    @Get("/maybe/many") maybe_many(@Body() data: List<Item>?): String { if data != null { return data.length.to_string(); } return "nothing"; }
    @Get("/maybe/count") maybe_count(@Body() data: Int32 = 5): String { return data.to_string(); }
    @Get("/maybe/text") maybe_text(@From("body", "", "required") data: String?): String { if data != null { return data; } return "nothing"; }
    @Get("/maybe/bytes") maybe_bytes(@From("body", "", "required") data: Array<Byte>?): String { if data != null { return data.length.to_string(); } return "nothing"; }
    @Get("/maybe/form") maybe_form(@From("form_body", "", "required") data: Place?): String { if data != null { return data.city; } return "nothing"; }
    @Get("/maybe/fields") maybe_fields(@From("form_body", "", "required") data: HTTPFormData?): String { if data != null { return (data.get("city") ?? "-"); } return "nothing"; }
}
@Module([Bodies], [], [], []) share class AppModule implements Controlled { construct() {} }

fn bytes(text: String): Array<Byte> {
    inmut read = text.bytes();
    mut all: Array<Byte> = Array(read.length);
    mut at: UInt64 = 0;
    while at < read.length { all[at] = read[at]; at += 1; }
    return all;
}
fn show(app: App, target: String, body: String = "", media: String = "application/json"): Void {
    mut headers = HTTPHeaders.create();
    if media != "" { _ = headers.add("Content-Type", media); }
    match HTTPRequest.create(HTTPMethod.Post, "/a" + target, headers, bytes(body)) {
        Error(_) => { stdout.println("refused"); }
        Ok(request) => {
            inmut answer = app.answer(request);
            stdout.println(answer.status_code().to_string() + " " + (match answer.text() { Ok(text) => text; Error(_) => "-"; }));
        }
    }
}
fn main(): Void {
    try {
        inmut app: App = App.create(AppModule).explaining();
        CALLS
    } catch Throwable(error) { stdout.println("failed " + error.message()); }
}
main();
"#;

#[test]
fn a_route_reads_lists_and_optional_bodies_and_names_what_is_wrong() {
    const FORM: &str = "application/x-www-form-urlencoded";
    let json = "application/json";
    let calls = [
        ("/one", r#"{"name":"lamp"}"#, json, "200 lamp"),
        // Every field that is missing or has another type.
        (
            "/one",
            r#"{"amount":"2","place":{"city":"x"},"color":"Blue","tags":["a",1]}"#,
            json,
            "422 /a/one|body|data|Invalid JSON request body\
             |name Required is required\
             |amount Type must be an integer\
             |color OneOf must be one of: Red, Green\
             |tags[1] Type must be text",
        ),
        // Then the ones of what it holds, from the start of the body.
        (
            "/one",
            r#"{"name":"lamp","place":{"city":7}}"#,
            json,
            "422 /a/one|body|data|Invalid JSON request body\
             |place.city Type must be text|place.zip Required is required",
        ),
        (
            "/one",
            r#"{"name":"lamp","amount":3000000000}"#,
            json,
            "422 /a/one|body|data|Invalid JSON request body\
             |amount Type must be an integer between -2147483648 and 2147483647",
        ),
        (
            "/one",
            "[]",
            json,
            "422 /a/one|body|data|Invalid JSON request body| Type must be an object",
        ),
        (
            "/one",
            "{",
            json,
            "422 /a/one|body|data|Invalid JSON request body",
        ),
        (
            "/one",
            "",
            json,
            "422 /a/one|body|data|Invalid JSON request body",
        ),
        (
            "/plain",
            r#"{"name":"a","places":[{"city":"x","zip":1}]}"#,
            json,
            "200 a 1",
        ),
        (
            "/plain",
            r#"{"name":"a","small":200}"#,
            json,
            "422 /a/plain|body|data|Invalid JSON request body\
             |small Type must be an integer between -128 and 127",
        ),
        (
            "/plain",
            r#"{"name":"a","places":[{"city":"x","zip":1},{"city":"y","zip":null}]}"#,
            json,
            "422 /a/plain|body|data|Invalid JSON request body\
             |places[1].zip Type must be an integer",
        ),
        ("/many", "[]", json, "200 []"),
        (
            "/many",
            r#"[{"name":"lamp"},{"name":"desk","tags":["a"]}]"#,
            json,
            r#"200 [{"name":"lamp","amount":1,"place":null,"color":"Red","tags":[]},{"name":"desk","amount":1,"place":null,"color":"Red","tags":["a"]}]"#,
        ),
        // Of every item: what has another type, and the rules that fail.
        (
            "/many",
            r#"[{"name":"lamp"},{"name":"x"},{"name":7},{"name":"desk","place":{"city":"x"}},3]"#,
            json,
            "422 /a/many|body|data|Invalid JSON request body\
             |[1].name Length must have at least 2 characters\
             |[2].name Type must be text\
             |[3].place.zip Required is required\
             |[4] Type must be an object",
        ),
        (
            "/many",
            r#"{"name":"lamp"}"#,
            json,
            "422 /a/many|body|data|Invalid JSON request body| Type must be a list",
        ),
        (
            "/many",
            "[",
            json,
            "422 /a/many|body|data|Invalid JSON request body",
        ),
        (
            "/many",
            "[]",
            "text/plain",
            "415 /a/many|body|data|Unsupported media type",
        ),
        ("/plains", r#"[{"name":"a"},{"name":"b"}]"#, json, "200 2"),
        ("/manuals", r#"["a","b"]"#, json, r#"200 "a""b""#),
        // What the program wrote in its own error stays in the server.
        (
            "/manuals",
            r#"["a",1]"#,
            json,
            "422 /a/manuals|body|data|Invalid JSON request body",
        ),
        ("/texts", r#"["a","\u00f1"]"#, json, r#"200 ["a","ñ"]"#),
        (
            "/texts",
            r#"["a",1,null]"#,
            json,
            "422 /a/texts|body|data|Invalid JSON request body|[1] Type must be text|[2] Type must be text",
        ),
        ("/numbers", "[1,-2]", json, "200 [1,-2]"),
        (
            "/numbers",
            r#"[1,2.5,3000000000,"4"]"#,
            json,
            "422 /a/numbers|body|data|Invalid JSON request body\
             |[1] Type must be an integer\
             |[2] Type must be an integer between -2147483648 and 2147483647\
             |[3] Type must be an integer",
        ),
        (
            "/longs",
            "[-9223372036854775808]",
            json,
            "200 [-9223372036854775808]",
        ),
        (
            "/naturals",
            "[18446744073709551615]",
            json,
            "200 [18446744073709551615]",
        ),
        (
            "/naturals",
            "[-1]",
            json,
            "422 /a/naturals|body|data|Invalid JSON request body\
             |[0] Type must be an integer between 0 and 18446744073709551615",
        ),
        ("/fractions", "[1.5,2]", json, "200 [1.5,2.0]"),
        ("/flags", "[true,false]", json, "200 [true,false]"),
        ("/count", "7", json, "200 7"),
        (
            "/count",
            r#""7""#,
            json,
            "422 /a/count|body|data|Invalid JSON scalar\
             | Type must be an integer between -2147483648 and 2147483647",
        ),
        ("/maybe", "", "", "200 nothing"),
        ("/maybe", "", "text/plain", "200 nothing"),
        ("/maybe", " null ", json, "200 nothing"),
        ("/maybe", r#"{"name":"lamp"}"#, json, "200 lamp"),
        (
            "/maybe",
            "{}",
            json,
            "422 /a/maybe|body|data|Invalid JSON request body|name Required is required",
        ),
        (
            "/maybe",
            "{",
            json,
            "422 /a/maybe|body|data|Invalid JSON request body",
        ),
        (
            "/maybe",
            " ",
            json,
            "422 /a/maybe|body|data|Invalid JSON request body",
        ),
        (
            "/maybe",
            "{}",
            "",
            "415 /a/maybe|body|data|Unsupported media type",
        ),
        ("/maybe/many", "", "", "200 nothing"),
        ("/maybe/many", r#"[{"name":"lamp"}]"#, json, "200 1"),
        (
            "/maybe/many",
            "[{}]",
            json,
            "422 /a/maybe/many|body|data|Invalid JSON request body|[0].name Required is required",
        ),
        ("/maybe/count", "", "", "200 5"),
        ("/maybe/count", "8", json, "200 8"),
        (
            "/maybe/count",
            "null",
            json,
            "422 /a/maybe/count|body|data|Invalid JSON scalar\
             | Type must be an integer between -2147483648 and 2147483647",
        ),
        ("/maybe/text", "", "", "200 nothing"),
        ("/maybe/text", "null", "text/plain", "200 null"),
        ("/maybe/bytes", "", "", "200 nothing"),
        ("/maybe/bytes", "abc", "image/png", "200 3"),
        ("/maybe/form", "", "", "200 nothing"),
        ("/maybe/form", "city=x&zip=1", FORM, "200 x"),
        (
            "/maybe/form",
            "city=x&zip=y",
            FORM,
            "422 /a/maybe/form|body|data|Invalid form|zip Type must be an integer",
        ),
        (
            "/maybe/form",
            "city=x&zip=1&zip=2&other=a&other=b",
            FORM,
            "422 /a/maybe/form|body|data|Invalid form|zip Type must be only one value",
        ),
        ("/maybe/fields", "", "", "200 nothing"),
        ("/maybe/fields", "city=x", FORM, "200 x"),
    ];
    // A long list stops at one hundred failures.
    let many = format!("[{}{{}}]", "{},".repeat(5000));
    let quoted = |text: &str| {
        let text = text
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('{', "\\{");
        format!("\"{text}\"")
    };
    let application = BODIES.replace(
        "CALLS",
        &(calls
            .iter()
            .map(|(target, body, media, _)| {
                format!("show(app, \"{target}\", {}, \"{media}\");\n", quoted(body))
            })
            .collect::<String>()
            + &format!("show(app, \"/many\", {});\n", quoted(&many))),
    );
    let project = write_quiet_project("bodies", &application);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    let printed = normalize(&String::from_utf8_lossy(&output.stdout));
    assert_eq!(
        printed.lines().count(),
        calls.len() + 1,
        "{printed}{errors}"
    );
    let issues = printed.lines().last().unwrap().matches('|').count() - 3;
    assert_eq!(issues, 100);
    let wrong: Vec<_> = (printed.lines().zip(calls))
        .filter(|(line, call)| *line != call.3)
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Forms with files, as `HTTPMultipartPart` and as a class of the program.
const FILES: &str = r#"
import { App, Body, Controlled, Controller, From, Get, Module } from "./framework";
import { Length, ValidationError } from std.data::validate;
import { HTTPFormData, HTTPHeaders, HTTPMethod, HTTPMultipartPart, HTTPRequest } from std.http;
import { stdout } from std.io;

share class Upload {
    inmut name: String;
    private inmut content: Array<Byte>;
    construct(part: HTTPMultipartPart) { this.name = part.filename() ?? ""; this.content = part.bytes(); }
    size(): Int32 { return this.content.length as Int32; }
    shown(): String { return this.name + ":" + this.content.length.to_string(); }
}
fn dec Small() { parameter(target) { match target.transform { Augment(builder) => { builder.require_that("any", "$value.size() <= 1", "must be small", "", true); } _ => { } } } }
share class Album { @Length(2) title: String; year: Int32 = 2000; tags: List<String>; }
fn shown(files: List<Upload>): String { mut all = ""; for file in files { all += file.shown() + " "; } return all; }

@Controller("/a") share class Files implements Controlled {
    construct() {}
    @Get("/one") one(@From("form_file", "cover", "required") file: Upload): String { return file.shown(); }
    @Get("/part") part(@From("form_file", "cover", "required") file: HTTPMultipartPart): String {
        return (file.content_type() ?? "-") + " " + file.has_temporary_upload().to_string();
    }
    @Get("/maybe") maybe(@From("form_file", "cover", "required") file: Upload?): String { if file != null { return file.shown(); } return "nothing"; }
    @Get("/rules") rules(@From("form_file", "photos[]", "required") @Length(0, 1) @Small files: List<Upload>): String { return shown(files); }
    @Get("/list") list(@From("form_file", "photos[]", "required") @Length(0, 2) files: List<Upload>): String { return "<" + shown(files) + ">"; }
    @Get("/all") all(
        @From("form_file", "cover", "required") cover: Upload,
        @From("form_file", "photos", "required") photos: List<Upload>,
        @From("form_body", "", "required") data: Album,
    ): String {
        return data.title + " " + data.year.to_string() + " " + data.tags.length.to_string() + " " + cover.shown() + " " + shown(photos);
    }
    @Get("/fields") fields(@From("form_body", "", "required") data: HTTPFormData): String { return (data.get("title") ?? "-") + (data.get("cover") ?? "-"); }
}
@Module([Files], [], [], []) share class AppModule implements Controlled { construct() {} }

fn bytes(text: String): Array<Byte> {
    inmut read = text.bytes();
    mut all: Array<Byte> = Array(read.length);
    mut at: UInt64 = 0;
    while at < read.length { all[at] = read[at]; at += 1; }
    return all;
}
fn field(name: String, value: String): String { return "--XX\r\nContent-Disposition: form-data; name=\"" + name + "\"\r\n\r\n" + value + "\r\n"; }
fn file(name: String, filename: String, value: String): String {
    return "--XX\r\nContent-Disposition: form-data; name=\"" + name + "\"; filename=\"" + filename + "\"\r\nContent-Type: image/png\r\n\r\n" + value + "\r\n";
}
fn show(app: App, target: String, parts: String, media: String = "multipart/form-data; boundary=XX"): Void {
    mut headers = HTTPHeaders.create();
    _ = headers.add("Content-Type", media);
    inmut body = parts == "" ? "" : parts + "--XX--\r\n";
    match HTTPRequest.create(HTTPMethod.Post, "/a" + target, headers, bytes(body)) {
        Error(_) => { stdout.println("refused"); }
        Ok(request) => {
            inmut answer = app.answer(request);
            stdout.println(answer.status_code().to_string() + " " + (match answer.text() { Ok(text) => text; Error(_) => "-"; }));
        }
    }
}
fn main(): Void {
    try {
        inmut app: App = App.create(AppModule).explaining();
        inmut cover = file("cover", "a.png", "12345");
        show(app, "/one", cover);
        show(app, "/one", file("cover", "", "1"));
        show(app, "/one", field("title", "x"));
        show(app, "/one", file("cover", "", ""));
        show(app, "/one", field("cover", "x"));
        show(app, "/one", cover + cover);
        show(app, "/one", "broken");
        show(app, "/one", "a=1", "application/x-www-form-urlencoded");
        show(app, "/one", "");
        show(app, "/part", cover);
        show(app, "/maybe", "");
        show(app, "/maybe", field("title", "x"));
        show(app, "/maybe", cover);
        show(app, "/maybe", cover + cover);
        show(app, "/maybe", "\{}", "application/json");
        show(app, "/list", "");
        show(app, "/list", field("title", "x"));
        show(app, "/list", file("photos[]", "a", "1") + cover + file("photos[]", "b", "22"));
        show(app, "/list", file("photos[]", "a", "1") + file("photos[]", "b", "1") + file("photos[]", "c", "1"));
        show(app, "/rules", file("photos[]", "a", "1") + file("photos[]", "b", "22"));
        show(app, "/all", field("title", "Sea") + cover + field("tags", "a") + file("photos", "b", "1") + field("tags", "b") + field("year", "2026"));
        show(app, "/all", field("title", "S") + cover);
        show(app, "/all", cover + field("year", "x"));
        show(app, "/fields", field("title", "Sea") + cover);
        show(app, "/fields", "title=Sun&x=", "application/x-www-form-urlencoded");
    } catch Throwable(error) { stdout.println("failed " + error.message()); }
}
main();
"#;

#[test]
fn a_route_receives_the_files_of_a_form() {
    let project = write_quiet_project("files", FILES);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .output()
        .unwrap();
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        concat!(
            "200 a.png:5\n",
            "200 :1\n",
            "422 /a/one|body|cover|Missing file: cover|cover Required is required\n",
            "422 /a/one|body|cover|Missing file: cover|cover Required is required\n",
            "422 /a/one|body|cover|Missing file: cover|cover Required is required\n",
            "422 /a/one|body|cover|More than one file: cover|cover Type must be only one file\n",
            "422 /a/one|body|cover|Invalid form\n",
            "415 /a/one|body|cover|Unsupported media type\n",
            "422 /a/one|body|cover|Invalid form\n",
            "200 image/png true\n",
            "200 nothing\n",
            "200 nothing\n",
            "200 a.png:5\n",
            "422 /a/maybe|body|cover|More than one file: cover|cover Type must be only one file\n",
            "415 /a/maybe|body|cover|Unsupported media type\n",
            "200 <>\n",
            "200 <>\n",
            "200 <a:1 b:2 >\n",
            "422 /a/list|body|photos[]|File validation failed|photos[] Length must have a length between 0 and 2\n",
            "422 /a/rules|body|photos[]|File validation failed|photos[] Length must have a length between 0 and 1|photos[1] Small must be small\n",
            "200 Sea 2026 2 a.png:5 b:1 \n",
            "422 /a/all|body|data|Invalid form|title Length must have a length of at least 2\n",
            "422 /a/all|body|data|Invalid form|title Required is required|year Type must be an integer\n",
            "200 Sea-\n",
            "200 Sun-\n",
        ),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let error = refused(
        "file_and_body",
        &FILES.replace(
            "@From(\"form_body\", \"\", \"required\") data: Album",
            "@Body() data: Album",
        ),
    );
    assert!(
        error.contains("`cover` is a file of a form, and `data` reads the same body"),
        "{error}"
    );
    let error = refused(
        "file_type",
        &FILES.replace(
            "construct(part: HTTPMultipartPart)",
            "construct(part: HTTPMultipartPart, other: String = \"\")",
        ),
    );
    assert!(error.contains("which is not a file of a form"), "{error}");
    // A rule that would check nothing is not ignored.
    let error = refused(
        "file_rule",
        &FILES.replace("\"photos\", \"required\"", "\"photos\", \"min_length:1\""),
    );
    assert!(error.contains("route `all` cannot be served"), "{error}");
}

/// Bodies over 1 MiB: only the server limits their size.
const LARGE_BODIES: &str = r#"
import { App, Body, Controlled, Controller, From, Get, Module } from "./framework";
import { HTTPFormData, HTTPHeaders, HTTPMethod, HTTPMultipartData, HTTPRequest, HTTPStreamChunk } from std.http;
import { stdout } from std.io;

share class Note { text: String; }
@Controller("/a") share class Large implements Controlled {
    construct() {}
    @Get("/bytes") all(@From("body", "", "required") sent: Array<Byte>): String { return sent.length.to_string(); }
    @Get("/text") text(@From("body", "", "required") sent: String): String { return sent.bytes().length.to_string(); }
    @Get("/json") json(@Body() note: Note): String { return note.text.bytes().length.to_string(); }
    @Get("/form") form(@From("form_body", "", "required") note: Note): String { return note.text.bytes().length.to_string(); }
    @Get("/parts") parts(@From("request", "", "required") request: HTTPRequest): String {
        return match HTTPMultipartData.parse(request) {
            Ok(data) => match data.part(0) { null => "no part"; part => part.bytes().length.to_string(); };
            Error(error) => error.to_string();
        };
    }
    @Get("/files") files(@From("request", "", "required") request: HTTPRequest): String {
        return match HTTPMultipartData.parse(request) {
            Ok(data) => match data.part(64) {
                null => "no part";
                part => {
                    inmut first = read(part.read_temporary_upload(1, 9)) + read(part.read_temporary_upload(3, 9));
                    _ = part.close_temporary_upload();
                    data.part_count().to_string() + first + read((data.part(64) ?? part).read_temporary_upload(0, 9));
                }
            };
            Error(error) => error.to_string();
        };
    }
}
fn read(chunk: HTTPStreamChunk): String {
    return match chunk {
        HTTPStreamChunk.Bytes(bytes) => " " + bytes.length.to_string();
        HTTPStreamChunk.End => " end";
        HTTPStreamChunk.Error(error) => " " + error.to_string();
    };
}
@Module([Large], [], [], []) share class AppModule implements Controlled { construct() {} }

fn show(app: App, target: String, media: String, body: String): Void {
    mut headers = HTTPHeaders.create();
    _ = headers.add("Content-Type", media);
    match HTTPRequest.create(HTTPMethod.Post, target, headers, [...body.bytes()]) {
        Error(_) => stdout.println("refused");
        Ok(request) => {
            inmut answer = app.answer(request);
            stdout.println(target + " " + answer.status_code().to_string() + " " + (match answer.text() { Ok(text) => text; Error(_) => "-"; }));
        }
    }
}
fn main(): Void {
    try {
        inmut app: App = App.create(AppModule);
        inmut long: String = "a" * 2000000;
        show(app, "/a/bytes", "image/png", long);
        show(app, "/a/text", "text/plain", long);
        show(app, "/a/json", "application/json", "\{\"text\":\"" + long + "\"}");
        show(app, "/a/form", "application/x-www-form-urlencoded", "text=" + long);
        show(app, "/a/parts", "multipart/form-data; boundary=b", "--b\r\nContent-Disposition: form-data; name=x\r\n\r\n" + long + "\r\n--b--\r\n");
        show(app, "/a/files", "multipart/form-data; boundary=b", "Before.\r\n" + "--b\r\nContent-Disposition: form-data; name=x; filename=f\r\n\r\nabc\r\n" * 65 + "--b--");
    } catch Throwable(error) { stdout.println("failed " + error.message()); }
}
main();
"#;

#[test]
fn a_route_reads_any_body_that_the_server_accepts() {
    let project = write_quiet_project("large_bodies", LARGE_BODIES);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .output()
        .unwrap();
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "/a/bytes 200 2000000\n/a/text 200 2000000\n/a/json 200 2000000\n/a/form 200 2000000\n/a/parts 200 2000000\n/a/files 200 65 2 end BodyConsumed\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_route_says_why_its_answer_or_its_parameter_is_not_possible() {
    for (name, member, expected) in [
        (
            "status",
            r#"@Status(404) @Get("/") run(): String { return ""; }"#,
            "its status is 404",
        ),
        (
            "no_content",
            r#"@Status(204) @Get("/") run(): String { return ""; }"#,
            "whose answer has no content",
        ),
        (
            "cookie",
            r#"@Header("Set-Cookie", "a=b") @Get("/") run(): String { return ""; }"#,
            "its header `set-cookie` cannot be declared",
        ),
        (
            "two_lines",
            r#"@Header("X-A", "a\r\nX-B: b") @Get("/") run(): String { return ""; }"#,
            "its header \"X-A\" is not valid",
        ),
        (
            "request",
            r#"@Get("/") run(@From("request", "", "required") id: Int32): String { return ""; }"#,
            "declare it as `HTTPRequest`",
        ),
        (
            "address",
            r#"@Get("/") run(@From("client_address", "", "required") id: Int32): String { return ""; }"#,
            "declare it as `String` or `String?`",
        ),
        (
            "created",
            r#"@Get("/") run(@From("created", "", "required") id: Needs): String { return ""; }"#,
            "which cannot be created for each request",
        ),
        (
            "form",
            r#"@Get("/") run(@From("body", "", "required") id: Int32): String { return ""; }"#,
            "has type `Int32`, and the body is read as it was sent",
        ),
        (
            "form",
            r#"@Get("/") run(@From("form_body", "", "required") id: Nested): String { return ""; }"#,
            "has the field `inner` of type `Inner`, which a form cannot hold",
        ),
    ] {
        let application = format!(
            r#"import {{ App, Controlled, Controller, From, Get, Header, Module, Status }} from "./framework";
share class Needs {{ construct(text: String) {{}} }}
share class Inner {{ text: String; }}
share class Nested {{ inner: Inner; }}
@Controller("/a") share class Users implements Controlled {{ construct() {{}} {member} }}
@Module([Users], [], [], []) share class AppModule implements Controlled {{ construct() {{}} }}
fn main(): Void {{ try {{ _ = App.create(AppModule); }} catch Throwable(_) {{ }} }}
main();
"#
        );
        let project = write_quiet_project(&format!("answers_{name}"), &application);
        let output = TestCommand::new(compiler())
            .args(["check", "."])
            .current_dir(&project)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{name}");
        assert!(error.contains(expected), "{name}: {error}");
    }
}

#[test]
fn a_decorator_of_a_method_knows_the_ones_of_its_class() {
    let application = r#"import { Controlled, Controller, Get } from "./framework";
@Controller("/a") share class Served implements Controlled { construct() {} @Get("/") run(): String { return ""; } }
share class Alone implements Controlled { construct() {} @Get("/") run(): String { return ""; } }
"#;
    let project = write_quiet_project("owner", application);
    let output = TestCommand::new(compiler())
        .args(["check", "."])
        .current_dir(&project)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert_eq!(
        error.matches("@Get needs a class with @Controller").count(),
        1,
        "{error}"
    );
    assert!(error.contains("main.zrk:3"), "{error}");
}

#[test]
fn a_test_gives_an_object_in_place_of_a_provider() {
    let application = r#"import { App, Controlled, Controller, Get, Injectable, Module } from "./framework";
import { HTTPMethod, HTTPRequest } from std.http;
import { stdout } from std.io;
@Injectable() share class Clock { construct() { stdout.println("real clock"); } now(): String { return "now"; } }
share class StoppedClock extends Clock { construct() { super(); } #override now(): String { return "noon"; } }
@Injectable() share class Store { construct(private clock: Clock) {} last(): String { return "at " + this.clock.now(); } }
@Injectable("request") share class Each { construct() {} }
@Controller("/a") share class Times implements Controlled {
    construct(private store: Store, private clock: Clock) {}
    @Get("/time") time(): String { return this.store.last() + " " + this.clock.now(); }
}
@Module([Times], [], [Clock, Store, Each], []) share class AppModule implements Controlled { construct() {} }
fn show(app: App): Void {
    match HTTPRequest.create(HTTPMethod.Post, "/a/time") {
        Ok(request) => { stdout.println(match app.answer(request).text() { Ok(text) => text; Error(_) => "-"; }); }
        Error(_) => { }
    }
}
fn main(): Void {
    try {
        show(App.create(AppModule));
        inmut stopped = StoppedClock();
        stdout.println("made");
        show(App.create_with(AppModule, Clock, stopped));
        _ = App.create_with(AppModule, Each, Each());
    } catch Throwable(error) { stdout.println(error.message()); }
}
main();
"#;
    let project = write_quiet_project("replace", application);
    let output = TestCommand::new(compiler())
        .args(["run", "."])
        .current_dir(&project)
        .output()
        .unwrap();
    assert_eq!(
        normalize(&String::from_utf8_lossy(&output.stdout)),
        "real clock\nat now now\nreal clock\nmade\nat noon noon\nreal clock\n`Each` cannot be replaced: \
         it is not a provider of the application, or each request creates its own\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
