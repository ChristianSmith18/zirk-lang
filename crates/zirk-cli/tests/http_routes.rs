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

class App {
    inmut title: String = "app";
    mut answered: Int32 = 0;
    mut hook: Fn() => Int32 = (): Int32 => 1;
    mut last: Scope? = null;
}
class Scope {
    inmut app: App;
    mut seen: Int32 = 0;
    inmut notes: List<String> = [];
    construct(app: App) { this.app = app; }
    note(value: String): Void { this.seen += 1; this.notes.add(value); }
}
class Shop {
    inmut title: String = "shop";
    mut answered: Int32 = 0;
    inmut steps: List<Fn(Visit) => Int32> = [];
    inmut closers: List<Fn(List<String>) => Void> = [];
}
class Visit {
    inmut app: Shop;
    mut seen: Int32 = 0;
    inmut notes: List<String> = [];
    construct(app: Shop) { this.app = app; }
    note(value: String): Void { this.seen += 1; this.notes.add(value); }
}
class Kinds { mut names: List<String>; construct(names: List<String>) { this.names = names; } }
class Notes { mut lines: List<String> = []; add(value: String): Void { this.lines.add(value); } }
class Loud { mut asked: Int32 = 0; _equals(other: Loud): Boolean { this.asked += 1; return true; } }
class Tally { static inmut limit: Int32 = 9; }
class Base { mut level: Int32; construct() { this.level = 0; } }
class Derived extends Base { construct() { super(); } }
class Either { mut value: Counter | Deep; construct(value: Counter | Deep) { this.value = value; } }
class Anything { mut value: Object; construct(value: Object) { this.value = value; } }
class Steps { inmut step: Step; construct(step: Step) { this.step = step; } }
class Kept { inmut run: Fn(List<String>) => Int32; construct(run: Fn(List<String>) => Int32) { this.run = run; } }
class Chosen { inmut run: Fn(List<String>) => Int32; construct(run: Fn(List<String>) => Int32) { this.run = run; } }
class Swapped { mut run: Fn(List<String>) => Int32; construct(run: Fn(List<String>) => Int32) { this.run = run; } }
class Onward { inmut go: Fn(Int32) => Int32; construct(go: Fn(Int32) => Int32) { this.go = go; } }
fn pick(list: List<Fn(List<String>) => Int32>): Fn(List<String>) => Int32 { return list[0]; }
fn call_with(work: Fn(List<String>) => Int32): Int32 { mut own: List<String> = ["a"]; return work(own); }
fn raise(base: Base): Void { base.level += 1; }
fn counting(): Fn() => Int32 { inmut own = Counter(); return (): Int32 => own.next(); }
fn run_visits(app: Shop, scope: Visit): Int32 { mut sum: Int32 = 0; for step in app.steps { sum += step(scope); } return sum; }

fn users_json(): String throws JsonConversionError {
    mut list: List<User> = [];
    mut id: Int32 = 1;
    while id <= 5 { list.add(User(id, "user-" + id.to_string())); id = id + 1; }
    return JSON.stringify(list);
}
"#;

/// What `zirk info --routes --json` answers about each route.
fn verdicts(name: &str, main: &str) -> Vec<Value> {
    answer(name, main)["routes"]
        .as_array()
        .expect("routes")
        .clone()
}

/// The whole answer of `zirk info --routes --json`.
fn answer(name: &str, main: &str) -> Value {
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
    serde_json::from_str(&shown).expect("JSON")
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
        &route("/ok-console", "{ stdout.println(\"asked\"); return text(\"ok\"); }"),
        &route("/no-file", "{ _ = File.exists(Path(\"a.txt\")); return text(\"ok\"); }"),
        &route("/no-client", "{ match URL.parse(\"http://127.0.0.1:1/\") { Ok(url) => { _ = HTTP.get(url); } Error(_) => {} } return text(\"ok\"); }"),
        &route("/no-environment", "text(Environment.get(\"HOME\") ?? \"none\")"),
        &route("/no-sleep", "{ Timer.sleep(1ms); return text(\"ok\"); }"),
        &route("/no-lock", "text(lock.with((value: Int32): Int32 => value).to_string())"),
        &route("/no-channel", "{ _ = channel.try_send(1); return text(\"ok\"); }"),
        &route("/no-spawn", "{ concurrent { _ = spawn { 1 }; } return text(\"ok\"); }"),
        &route("/no-parallel", "text(numbers.parallel.map((value: Int32): Int32 => value + 1).to_list().length.to_string())"),
        &route("/ok-function-value", "text(call_it(changing).to_string())"),
    ]
    .concat();
    check("thread", &main);
}

/// An application that every request reaches, and a scope that each one makes
/// and that keeps the application.
#[test]
fn what_a_request_makes_is_apart_from_what_it_keeps() {
    let main = [
        "    inmut app = Shop();\n    app.steps.add((scope: Visit): Int32 => { scope.note(\"a\"); return scope.seen; });\n    app.steps.add((scope: Visit): Int32 => scope.app.title.length);\n",
        &route("/ok-title", "text(app.title)"),
        &route("/ok-scope", "{ inmut scope = Visit(app); scope.note(\"x\"); return text(scope.seen.to_string() + scope.app.title); }"),
        &route("/ok-steps", "text(run_visits(app, Visit(app)).to_string())"),
        &route("/no-answered", "{ app.answered += 1; return text(\"ok\"); }"),
        &route("/no-answered-read", "text(app.answered.to_string())"),
        &route("/no-answered-through", "{ inmut scope = Visit(app); scope.app.answered += 1; return text(\"ok\"); }"),
    ]
    .concat();
    check("apart", &main);
}

/// Once a scope is kept in the application, what is written in a scope may be
/// in the one that another request reads.
/// Every route here uses a list of texts that all of them share, so only what
/// keeps each list tells apart the ones that a request makes.
#[test]
fn a_list_of_the_request_is_not_the_shared_one_of_its_type() {
    let main = [
        "    inmut state = Kinds([\"a\"]);\n    mut shared: List<String> = [\"a\"];\n",
        &route("/ok-made", "{ mut own: List<String> = []; own.add(state.names[0]); return text(own[0]); }"),
        &route("/ok-made-later", "{ mut own: List<String> = List(); if request.target() == \"x\" { own = state.names.clone(); } own.add(\"y\"); return text(own[0] + state.names[0]); }"),
        &route("/ok-field", "{ inmut own = Notes(); own.add(state.names[0]); return text(own.lines[0]); }"),
    ]
    .concat();
    check("own_lists", &main);

    let main = [
        "    inmut state = Kinds([\"a\"]);\n    inmut notes = Notes();\n    mut kept: List<List<String>> = [];\n",
        &route("/no-read", "text(state.names[0] + notes.lines.length.to_string() + kept.length.to_string())"),
        &route("/no-shared-field", "{ notes.add(\"x\"); return text(\"ok\"); }"),
        &route("/no-condition", "{ mut own: List<String> = []; if request.target() == \"x\" { own = state.names; } own.add(\"x\"); return text(\"ok\"); }"),
        &route("/no-alias", "{ inmut own = state.names; own.add(\"x\"); return text(\"ok\"); }"),
        &route("/no-alias-of-alias", "{ inmut first = state.names; inmut own = first; own.add(\"x\"); return text(\"ok\"); }"),
        &route("/no-left-behind", "{ mut own: List<String> = []; kept.add(own); own.add(\"x\"); return text(\"ok\"); }"),
        &route("/no-replaced", "{ mut own: List<String> = []; state.names = own; own.add(\"x\"); return text(\"ok\"); }"),
        &route("/no-given", "{ push_to(state.names); return text(\"ok\"); }"),
        &route("/no-loop", "{ for own in kept { own.add(\"x\"); } return text(\"ok\"); }"),
        &route("/no-field-given", "{ inmut own = Kinds(state.names); own.names.add(\"x\"); return text(\"ok\"); }"),
    ]
    .concat();
    check("shared_lists", &main);
}

/// A collection compares its values with the method of their class, however
/// deep the class is.
#[test]
fn what_a_collection_compares_is_judged() {
    let main = [
        "    inmut loud = Loud();\n    inmut names: List<String> = [\"a\"];\n    inmut direct: List<Loud> = [loud];\n    inmut pairs: List<Tuple<Int32, Loud>> = [(1, loud)];\n    inmut nested: List<List<Loud>> = [[loud]];\n    inmut either: List<Loud | String> = [loud];\n",
        &route("/ok-names", "text(names.contains(\"a\").to_string())"),
        &route("/no-asked", "text(loud.asked.to_string())"),
        &route("/no-direct", "text(direct.contains(Loud()).to_string())"),
        &route("/no-pairs", "text(pairs.contains((1, Loud())).to_string())"),
        &route("/no-nested", "text(nested.contains([Loud()]).to_string())"),
        &route("/no-either", "text(either.contains(\"a\").to_string())"),
    ]
    .concat();
    check("compares", &main);
}

#[test]
fn what_a_request_leaves_behind_is_shared() {
    let main = [
        "    inmut app = App();\n",
        &route("/no-leave", "{ inmut scope = Scope(app); app.last = scope; scope.note(\"x\"); return text(\"ok\"); }"),
        &route("/no-left", "{ inmut last = app.last; if last != null { return text(last.seen.to_string()); } return text(\"none\"); }"),
        &route("/ok-beside", "text(app.title)"),
    ]
    .concat();
    check("leaves", &main);
}

#[test]
fn a_stored_function_is_judged_by_those_it_can_be() {
    let main = [
        "    inmut app = Shop();\n    inmut log = Counter();\n    inmut closing: List<Fn(String) => Void> = [];\n    closing.add((name: String): Void => { if name != \"\" { _ = log.next(); } });\n    app.closers.add((items: List<String>): Void => { items.add(\"x\"); });\n    mut shared: List<String> = [];\n",
        &route("/no-writes", "{ for work in closing { work(\"x\"); } return text(\"ok\"); }"),
        &route("/no-written", "text(log.count.to_string())"),
        &route("/no-gives-shared", "{ for work in app.closers { work(shared); } return text(\"ok\"); }"),
        &route("/no-given", "text(shared.length.to_string())"),
        &route("/ok-gives-own", "{ mut own: List<String> = []; for work in app.closers { work(own); } return text(own.length.to_string()); }"),
    ]
    .concat();
    check("stored", &main);
}

/// Functions of one type are told apart by the field that keeps them, and by
/// who made the object that has it.
#[test]
fn a_function_is_followed_to_where_it_is_kept() {
    let call = |from: &str| {
        format!(
            "{{ mut own: List<String> = [\"a\"]; inmut work = {from}; return text(work(own).to_string()); }}"
        )
    };
    let main = [
        "    inmut log = Counter();\n    inmut logs: List<Fn(List<String>) => Int32> = [];\n    logs.add((items: List<String>): Int32 => log.next());\n    inmut kept = Kept((items: List<String>): Int32 => 1);\n    inmut chosen = Chosen(pick(logs));\n    inmut swapped = Swapped((items: List<String>): Int32 => 1);\n    swapped.run = logs[0];\n    inmut theirs = Onward((value: Int32): Int32 => value + log.next());\n    inmut logged = (items: List<String>): Int32 => log.next();\n    inmut passed = kept.run;\n",
        &route("/ok-kept", &call("kept.run")),
        &route("/ok-passed", "text(passed([\"a\"]).to_string())"),
        &route("/no-listed", &call("logs[0]")),
        &route("/no-chosen", &call("chosen.run")),
        &route("/no-swapped", &call("swapped.run")),
        &route("/no-either", &call("log.count > 3 ? kept.run : logged")),
        &route("/no-argument", "text(call_with(logged).to_string())"),
        &route("/ok-own-onward", "{ inmut mine = Onward((value: Int32): Int32 => value + 1); inmut go = mine.go; return text(go(1).to_string()); }"),
        &route("/no-their-onward", "{ inmut go = theirs.go; return text(go(1).to_string()); }"),
    ]
    .concat();
    check("kept", &main);
}

/// Each call of `counting` makes a counter, and the function made before any
/// request keeps one that all of them share.
#[test]
fn a_function_made_before_keeps_what_it_captured() {
    let main = [
        "    inmut count = counting();\n",
        &route("/no-count", "text(count().to_string())"),
        &route(
            "/no-both",
            "{ inmut own = counting(); return text((own() + count()).to_string()); }",
        ),
    ]
    .concat();
    check("made_before", &main);
}

/// A function that one request leaves is run by another.
#[test]
fn a_function_that_a_request_stores_is_shared() {
    let main = [
        "    inmut app = App();\n    inmut log = Counter();\n",
        &route(
            "/no-store",
            "{ app.hook = (): Int32 => log.next(); return text(\"ok\"); }",
        ),
        &route(
            "/no-stored",
            "{ inmut hook = app.hook; return text(hook().to_string()); }",
        ),
    ]
    .concat();
    check("hooks", &main);
}

/// The same memory seen through different types.
#[test]
fn a_place_has_more_than_one_type() {
    let main = [
        "    inmut derived = Derived();\n    inmut counted = Counter();\n    inmut either = Either(counted);\n    inmut other = Counter();\n    inmut anything = Anything(other);\n    inmut writing = WritingStep();\n    inmut steps = Steps(writing);\n    inmut boxes: List<Box<Int32>> = [Box<Int32>(1)];\n    inmut words: List<String> = [];\n    inmut objects: List<Object> = [];\n",
        &route("/no-as-base", "{ raise(derived); return text(\"ok\"); }"),
        &route("/no-as-derived", "text(derived.level.to_string())"),
        &route("/no-union", "{ mut value = either.value; if value is Counter { value.count = 3; } return text(\"ok\"); }"),
        &route("/no-union-read", "text(counted.count.to_string())"),
        &route("/no-object-replace", "{ anything.value = Counter(); return text(\"ok\"); }"),
        &route("/no-contract-step", "text(steps.step.step().to_string())"),
        &route("/no-contract-read", "text(writing.steps.to_string())"),
        &route("/no-generic-write", "{ boxes[0].value = 2; return text(\"ok\"); }"),
        &route("/no-generic-read", "text(boxes[0].value.to_string())"),
        &route("/no-list-write", "{ words.add(\"x\"); return text(\"ok\"); }"),
        &route("/no-list-generic", "text(identity<List<String>>(words).length.to_string())"),
        &route("/ok-list-other", "text(objects.length.to_string())"),
        &route("/ok-static-fixed", "text(Tally.limit.to_string())"),
    ]
    .concat();
    check("types", &main);
}

/// Reading a whole value reads everything in it.
#[test]
fn a_whole_value_is_read_with_what_it_holds() {
    let main = [
        "    inmut holders: List<Counter> = [Counter()];\n    inmut pair = (Counter(), 1);\n    inmut named: Map<String, Counter> = Map((\"a\", Counter()));\n",
        &route("/no-grow-inside", "{ holders[0].count += 1; return text(\"ok\"); }"),
        &route("/no-clone", "{ inmut copy = holders.clone(); return text(copy.length.to_string()); }"),
        &route("/no-map-inside", "{ named[\"a\"].count += 1; return text(\"ok\"); }"),
        &route("/no-map-values", "{ mut sum: Int32 = 0; for entry in named { sum += entry[1].count; } return text(sum.to_string()); }"),
        &route("/no-pair", "{ pair[0].count += 1; return text(\"ok\"); }"),
        &route("/no-pair-read", "text(pair[0].count.to_string())"),
    ]
    .concat();
    check("whole", &main);
}

/// What the program changes before it serves is settled when requests arrive.
#[test]
fn what_changes_before_serving_is_fixed() {
    let main = [
        "    mut names: List<String> = [];\n    names.add(\"a\");\n    push_through(names);\n    mut late: List<String> = [];\n    inmut filling: Fn() => Void = (): Void => { late.add(\"x\"); };\n    filling();\n",
        &route("/ok-names", "text(names[0])"),
        &route("/no-late", "text(late.length.to_string())"),
        &route("/no-fills", "{ filling(); return text(\"ok\"); }"),
    ]
    .concat();
    check("before", &main);
}

/// What runs around the routes is judged apart from the routes, which the
/// program runs when they need it.
#[test]
fn what_runs_around_the_routes_is_judged_by_itself() {
    let around = |name, middleware: &str| {
        let main = [
            "    inmut counter = Counter();\n    inmut lock: Mutex<Int32> = Mutex(1);\n    _ = router.add_middleware((request: HTTPRequest, next: HTTPNext): HTTPResponse => { ",
            middleware,
            " return next.proceed(request); });\n",
            &route("/no-count", "text(counter.next().to_string())"),
            &route("/ok-text", "text(\"ok\")"),
        ]
        .concat();
        let answer = answer(name, &main);
        let independent = answer["around"]["independent"]
            .as_bool()
            .expect("a verdict");
        (independent, answer["around"]["obstacles"].to_string())
    };
    for (name, middleware) in [
        ("around_nothing", ""),
        ("around_log", "stdout.println(request.target());"),
        ("around_own", "mut own: List<String> = []; push_to(own);"),
    ] {
        let (independent, obstacles) = around(name, middleware);
        assert!(independent, "{middleware}: {obstacles}");
    }
    for (name, middleware) in [
        ("around_writes", "_ = counter.next();"),
        (
            "around_reads",
            "if counter.read() > 3 { return text(\"no\"); }",
        ),
        ("around_waits", "Timer.sleep(1ms);"),
        (
            "around_locks",
            "_ = lock.with((value: Int32): Int32 => value);",
        ),
    ] {
        assert!(!around(name, middleware).0, "{middleware}");
    }
}
