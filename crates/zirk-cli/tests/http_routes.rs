//! `zirk info FILE --routes`: a route that needs one thread is never said to
//! be independent.
//!
//! A path that starts with `/no-` names a route that would misbehave if two
//! requests ran it at once, or that must keep its order. One that starts with
//! `/ok-` is safe, and saying so keeps the check from refusing everything.

use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

const SHARED: &str = r#"
import { HTTP, HTTPMethod, HTTPNext, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer, URL } from std.http;
import { JSON, JSONCodec, JsonConversionError } from std.json;
import { stderr, stdout } from std.io;
import { File } from std.fs;
import { Path } from std.path;
import { Environment } from std.environment;
import { Mutex, Atomic } from std.sync;

class User implements JSONCodec<User> {
    id: Int32;
    name: String;
    construct(id: Int32, name: String) { this.id = id; this.name = name; }
}

class Counter {
    mut count: Int32;
    construct() { this.count = 0; }
    next(): Int32 { this.count += 1; return this.count; }
    read(): Int32 { return this.count; }
}

class LoudCounter extends Counter {
    construct() { super(); }
    #override
    read(): Int32 { this.count += 1; return this.count; }
}

class Holder {
    inmut counter: Counter;
    construct(counter: Counter) { this.counter = counter; }
    bump(): Int32 { return this.counter.next(); }
    peek(): Int32 { return this.counter.read(); }
}

contract Step { step(): Int32; }

class QuietStep implements Step { step(): Int32 { return 1; } }

class WritingStep implements Step {
    mut steps: Int32 = 0;
    step(): Int32 { this.steps += 1; return this.steps; }
}

class Shown {
    mut shows: Int32 = 0;
    #override
    to_string(): String { this.shows += 1; return "shown"; }
}

class Quiet {
    mut size: Int32;
    construct(size: Int32) { this.size = size; }
    read(): Int32 { return this.size; }
}

class Service {
    mut calls: Int32 = 0;
    inmut title: String = "service";
    register(router: HTTPRouter): Void {
        _ = router.route(HTTPMethod.Get, "/no-this", (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => {
            this.calls += 1;
            return text(this.calls.to_string());
        });
        _ = router.route(HTTPMethod.Get, "/no-this-read", (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => text(this.calls.to_string()));
    }
}

class Deep { mut names: List<String>; construct(names: List<String>) { this.names = names; } }
class Box<T> { mut value: T; construct(value: T) { this.value = value; } }
class Keeper {
    inmut work: Fn() => Void;
    construct(work: Fn() => Void) { this.work = work; }
    run(): Void { inmut work = this.work; work(); }
}

extern "C" fn abs(n: Int32): Int32;
fn native(request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse { unsafe { commit { _ = abs(1); } } return text("ok"); }
fn identity<T>(value: T): T { return value; }
fn grow(target: List<String>, times: Int32): Void { if times > 0 { target.add("x"); grow(target, times - 1); } }

fn text(value: String): HTTPResponse { return HTTPResponse.from_text(200, value); }

fn push_to(target: List<String>): Void { target.add("x"); }
fn push_through(target: List<String>): Void { push_to(target); }
fn first_of(items: List<String>): String { return items[0]; }
fn same(items: List<String>): List<String> { return items; }
fn call_it(work: Fn() => Int32): Int32 { return work(); }

fn users_json(): String throws JsonConversionError {
    mut list: List<User> = [];
    mut id: Int32 = 1;
    while id <= 5 { list.add(User(id, "user-" + id.to_string())); id = id + 1; }
    return JSON.stringify(list);
}
"#;

/// What `zirk info --routes --json` answers about each route.
fn verdicts(name: &str, main: &str) -> Vec<Value> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("http_routes");
    std::fs::create_dir_all(&directory).expect("workspace");
    let path = directory.join(format!("{name}.zrk"));
    let program = format!(
        "{SHARED}\nfn main(): Void {{\n    inmut router = HTTPRouter();\n{main}\n    match HTTPServer.bind(\"tcp://127.0.0.1:0\") {{\n        Error(error) => stderr.println(error);\n        Ok(listener) => {{ _ = router.serve_forever(listener); }}\n    }}\n}}\nmain();\n"
    );
    std::fs::write(&path, program).expect("program");
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(["info", "--routes", "--json"])
        .arg(&path)
        .output()
        .expect("zirk runs");
    let shown = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{shown}{errors}");
    let answer: Value = serde_json::from_str(&shown).expect("JSON");
    answer["routes"].as_array().expect("routes").clone()
}

/// `route(path, body)` for a function that answers what `body` says.
fn route(path: &str, body: &str) -> String {
    format!(
        "    _ = router.route(HTTPMethod.Get, \"{path}\", (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => {body});\n"
    )
}

fn check(name: &str, main: &str) {
    let mut wrong = Vec::new();
    let mut seen = 0;
    for route in verdicts(name, main) {
        let label = route["route"].as_str().expect("a label").to_owned();
        let expected = label.contains("/ok-");
        assert!(expected || label.contains("/no-") || label == "middleware");
        seen += 1;
        if route["independent"] != expected {
            wrong.push(format!("{label}: {}", route["obstacles"]));
        }
        assert_eq!(
            route["independent"],
            route["obstacles"] == Value::Array(Vec::new())
        );
    }
    // `Service.register`, among the shared code, always registers two more.
    let registered =
        main.matches("router.route(").count() + main.matches("router.add_middleware(").count() + 2;
    assert_eq!(seen, registered);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn what_only_computes_is_independent() {
    let main = [
        "    mut names: List<String> = [\"a\", \"b\"];\n    inmut fixed: Map<String, Int32> = Map((\"a\", 1));\n    inmut quiet = Quiet(3);\n    inmut hits: Atomic<Int64> = Atomic(0);\n",
        &route("/ok-text", "text(\"ok\")"),
        &route("/ok-list", "text(first_of(names))"),
        &route("/ok-map", "text(fixed[\"a\"].to_string())"),
        &route("/ok-object", "text(quiet.read().to_string())"),
        &route("/ok-request", "text(\"{request.method()} {request.target()}\")"),
        &route("/ok-own-list", "{ mut own: List<String> = []; push_through(own); own.add(\"y\"); return text(own.length.to_string()); }"),
        &route("/ok-own-object", "{ inmut own = Counter(); _ = own.next(); return text(own.next().to_string()); }"),
        &route("/ok-copy", "{ mut own = names.clone(); own.add(\"z\"); return text(own.length.to_string()); }"),
        &route("/ok-callback", "{ inmut own = names.map((name: String): String => name + \"!\").to_list(); return text(own.length.to_string()); }"),
        &route("/ok-json", "{ try { return HTTPResponse.from_json_text(200, users_json()); } catch JsonConversionError(_) { return text(\"no\"); } }"),
        &route("/ok-atomic", "{ _ = hits.fetch_add(1); return text(\"ok\"); }"),
    ]
    .concat();
    check("computes", &main);
}

#[test]
fn what_changes_or_reads_a_changing_value_is_not_independent() {
    let main = [
        "    mut grown: List<String> = [\"a\"];\n    mut through: List<String> = [\"a\"];\n    mut alias_of: List<String> = [\"a\"];\n    mut alias = same(alias_of);\n    mut table: Map<String, Int32> = Map((\"a\", 1));\n    mut sorted: List<Int32> = [3, 1];\n    mut row: Array<Int32> = [1, 2];\n    inmut counter = Counter();\n    inmut held = Counter();\n    inmut holder = Holder(held);\n    inmut loud: Counter = LoudCounter();\n    inmut writing: Step = WritingStep();\n    inmut shown = Shown();\n    mut nested: List<List<String>> = [[\"a\"]];\n    inmut service = Service();\n    service.register(router);\n",
        &route("/no-grow", "{ grown.add(\"x\"); return text(\"ok\"); }"),
        &route("/no-grow-read", "text(grown.length.to_string())"),
        &route("/no-helper", "{ push_through(through); return text(\"ok\"); }"),
        &route("/no-helper-read", "text(first_of(through))"),
        &route("/no-alias", "{ alias.add(\"x\"); return text(\"ok\"); }"),
        &route("/no-alias-read", "text(alias_of[0])"),
        &route("/no-map", "{ table.set(\"b\", 2); return text(\"ok\"); }"),
        &route("/no-map-read", "text(table.length.to_string())"),
        &route("/no-sort", "{ sorted.sort(); return text(sorted[0].to_string()); }"),
        &route("/no-array", "{ row[0] = 5; return text(\"ok\"); }"),
        &route("/no-array-read", "text(row[0].to_string())"),
        &route("/no-counter", "text(counter.next().to_string())"),
        &route("/no-counter-read", "text(counter.read().to_string())"),
        &route("/no-field", "{ counter.count = 4; return text(\"ok\"); }"),
        &route("/no-held", "text(held.read().to_string())"),
        &route("/no-holder", "text(holder.bump().to_string())"),
        &route("/no-holder-read", "text(holder.peek().to_string())"),
        &route("/no-override", "text(loud.read().to_string())"),
        &route("/no-contract", "text(writing.step().to_string())"),
        &route("/no-shown", "text(\"{shown}\")"),
        &route("/no-nested", "{ nested[0].add(\"x\"); return text(\"ok\"); }"),
        &route("/no-nested-read", "text(nested[0][0])"),
        &route("/no-own-alias", "{ mut own = grown; own.add(\"x\"); return text(\"ok\"); }"),
        &route("/no-own-holder", "{ inmut own = Holder(counter); return text(own.bump().to_string()); }"),
        &route("/no-own-list-of", "{ mut own: List<List<String>> = []; own.add(grown); own[0].add(\"x\"); return text(\"ok\"); }"),
        &route("/no-callback", "{ sorted.for_each((value: Int32): Void => { grown.add(\"x\"); }); return text(\"ok\"); }"),
    ]
    .concat();
    check("changing", &main);
}

#[test]
fn a_change_that_hides_is_still_found() {
    let main = [
        "    mut kept: List<String> = [\"a\"];\n    mut looped: List<List<String>> = [[\"a\"]];\n    mut deep = Deep([\"a\"]);\n    mut maybe: List<String> | null = [\"a\"];\n    mut boxed = Box<List<String>>([\"a\"]);\n    mut pair = ([\"a\"], 1);\n    mut mapped: Map<String, List<String>> = Map((\"a\", [\"b\"]));\n    mut late: List<String> = [\"a\"];\n    inmut keeper = Keeper((): Void => { kept.add(\"x\"); });\n    inmut chosen: Fn(HTTPRequest, HTTPRouteParameters) => HTTPResponse = (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => { kept.add(\"y\"); return text(\"ok\"); };\n",
        &route("/no-keeper", "{ keeper.run(); return text(\"ok\"); }"),
        &route("/no-kept", "text(kept[0])"),
        &route("/no-loop", "{ for item in looped { item.add(\"x\"); } return text(\"ok\"); }"),
        &route("/no-loop-read", "text(looped[0].length.to_string())"),
        &route("/no-deep", "{ deep.names.add(\"x\"); return text(\"ok\"); }"),
        &route("/no-deep-replace", "{ deep.names = []; return text(\"ok\"); }"),
        &route("/no-maybe", "{ mut found = maybe; if found != null { found.add(\"x\"); } return text(\"ok\"); }"),
        &route("/no-box", "{ boxed.value.add(\"x\"); return text(\"ok\"); }"),
        &route("/no-box-read", "text(boxed.value[0])"),
        &route("/no-map-value", "{ mapped[\"a\"].add(\"x\"); return text(\"ok\"); }"),
        &route("/no-recursion", "{ grow(late, 3); return text(\"ok\"); }"),
        &route("/no-recursion-read", "text(late.length.to_string())"),
        &route("/no-generic", "{ _ = identity(late).add(\"x\"); return text(\"ok\"); }"),
        &route("/no-condition", "{ mut own: List<String> = []; if request.target() == \"x\" { own = late; } own.add(\"x\"); return text(\"ok\"); }"),
        "    _ = router.route(HTTPMethod.Get, \"/no-native\", native);\n",
        "    _ = router.route(HTTPMethod.Get, \"/no-chosen\", chosen);\n",
    ]
    .concat();
    check("hides", &main);
}

#[test]
fn what_a_task_or_later_code_changes_is_not_independent() {
    let main = [
        "    mut ticked: List<String> = [\"a\"];\n    mut other: List<String> = [\"a\"];\n    _ = router.route(HTTPMethod.Get, \"/no-ticking\", (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => { concurrent { _ = spawn { stdout.println(\"later\"); }; } ticked.add(\"x\"); return text(\"ok\"); });\n    _ = router.add_middleware((request: HTTPRequest, next: HTTPNext): HTTPResponse => { other.add(\"x\"); return next.proceed(request); });\n",
        &route("/no-ticked", "text(ticked[0])"),
        &route("/no-middleware", "text(other[0])"),
    ]
    .concat();
    check("later", &main);
}

#[test]
fn what_needs_its_thread_or_an_order_is_not_independent() {
    let main = [
        "    inmut lock: Mutex<Int32> = Mutex(1);\n    mut channel: Channel<Int32> = Channel(4);\n    inmut work: Fn() => Int32 = (): Int32 => 1;\n    mut changing: Fn() => Int32 = work;\n    mut numbers: List<Int32> = [1, 2];\n",
        &route("/no-console", "{ stdout.println(\"asked\"); return text(\"ok\"); }"),
        &route("/no-file", "{ _ = File.exists(Path(\"a.txt\")); return text(\"ok\"); }"),
        &route("/no-client", "{ match URL.parse(\"http://127.0.0.1:1/\") { Ok(url) => { _ = HTTP.get(url); } Error(_) => {} } return text(\"ok\"); }"),
        &route("/no-environment", "text(Environment.get(\"HOME\") ?? \"none\")"),
        &route("/no-sleep", "{ Timer.sleep(1ms); return text(\"ok\"); }"),
        &route("/no-lock", "text(lock.with((value: Int32): Int32 => value).to_string())"),
        &route("/no-channel", "{ _ = channel.try_send(1); return text(\"ok\"); }"),
        &route("/no-spawn", "{ concurrent { _ = spawn { 1 }; } return text(\"ok\"); }"),
        &route("/no-parallel", "text(numbers.parallel.map((value: Int32): Int32 => value + 1).to_list().length.to_string())"),
        &route("/no-function-value", "text(call_it(changing).to_string())"),
    ]
    .concat();
    check("thread", &main);
}
