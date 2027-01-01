//! `fn gen` and `yield`, in compiled programs and in the interpreter.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn interpreter_runner() -> PathBuf {
    if let Some(path) = std::env::var_os("ZIRK_REPRO") {
        return PathBuf::from(path);
    }
    let test = std::env::current_exe().expect("test executable path");
    let profile = test
        .parent()
        .and_then(Path::parent)
        .expect("Cargo test executable is under <profile>/deps");
    let runner = profile
        .join("examples")
        .join(format!("interp_repro{}", std::env::consts::EXE_SUFFIX));
    assert!(
        runner.is_file(),
        "build `cargo build -p zirk-browser --example interp_repro` first"
    );
    runner
}

fn case(name: &str, program: &str) -> (PathBuf, PathBuf) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("generators_{}_{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create the case directory");
    let source = dir.join(format!("{name}.zrk"));
    std::fs::write(
        &source,
        format!("import {{ stdout }} from std.io;\n{program}main();\n"),
    )
    .expect("write the program");
    (dir, source)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn describe(output: &Output) -> String {
    format!(
        "{:?}\n{}\n{}",
        output.status,
        text(&output.stdout),
        text(&output.stderr)
    )
}

/// [`prints`], and again collecting at every allocation.
fn prints_while_collecting(name: &str, program: &str, expected: &str) {
    prints(name, program, expected);
    let (dir, source) = case(name, program);
    let stressed = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg("run")
        .arg(&source)
        .current_dir(&dir)
        .env("ZIRK_GC_THRESHOLD", "1")
        .env("ZIRK_GC_STRESS", "1")
        .output()
        .expect("run the compiled program while collecting");
    assert!(stressed.status.success(), "{name}: {}", describe(&stressed));
    assert_eq!(text(&stressed.stdout), expected, "{name}, collecting");
    let _ = std::fs::remove_dir_all(dir);
}

/// Runs `program` both ways and compares what each one writes.
fn prints(name: &str, program: &str, expected: &str) {
    let (dir, source) = case(name, program);
    let native = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg("run")
        .arg(&source)
        .current_dir(&dir)
        .output()
        .expect("run the compiled program");
    assert!(native.status.success(), "{name}: {}", describe(&native));
    assert_eq!(text(&native.stdout), expected, "{name}, compiled");

    let interpreted = Command::new(interpreter_runner())
        .arg(&source)
        .output()
        .expect("run the interpreter");
    assert!(
        interpreted.status.success(),
        "{name}: {}",
        describe(&interpreted)
    );
    let lines: String = text(&interpreted.stdout)
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with("[completion: "))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(lines, expected, "{name}, interpreted");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_body_runs_only_when_a_value_is_asked_for() {
    prints(
        "lazy",
        r#"
fn gen numbers(start: Int32): Int32 {
    stdout.println("start");
    mut at = start;
    while true {
        stdout.println("make {at}");
        yield at;
        at = at + 1;
    }
}
fn main(): Void {
    inmut made = numbers(7);
    stdout.println("made");
    for value in made {
        stdout.println("got {value}");
        if value == 8 { break; }
    }
    stdout.println("end");
}
"#,
        "made\nstart\nmake 7\ngot 7\nmake 8\ngot 8\nend\n",
    );
}

#[test]
fn leaving_an_endless_generator_makes_no_more_values_and_cleans_up_once() {
    prints(
        "five",
        r#"
fn gen naturals(): Int32 {
    mut at = 0;
    try {
        while true {
            stdout.println("make {at}");
            yield at;
            at = at + 1;
        }
    } finally { stdout.println("cleanup"); }
}
fn main(): Void {
    mut seen = 0;
    inmut source = naturals();
    for value in source {
        seen = seen + 1;
        if seen == 5 { break; }
    }
    stdout.println("left {seen}");
    source.close();
    for value in source { stdout.println("never {value}"); }
}
"#,
        "make 0\nmake 1\nmake 2\nmake 3\nmake 4\ncleanup\nleft 5\n",
    );
}

#[test]
fn what_the_body_throws_arrives_after_its_values() {
    prints(
        "throws",
        r#"
fn gen failing(limit: Int32): Int32 {
    mut at = 0;
    try {
        while true {
            if at == limit { inmut wrong = 1 % (at - limit); }
            yield at;
            at = at + 1;
        }
    } finally { stdout.println("cleanup"); }
}
fn main(): Void {
    inmut source = failing(2);
    try {
        for value in source { stdout.println("got {value}"); }
    } catch DivisionByZeroError(failure) { stdout.println("caught"); }
    for value in source { stdout.println("never"); }
    stdout.println("end");
}
"#,
        "got 0\ngot 1\ncleanup\ncaught\nend\n",
    );
}

#[test]
fn a_body_catches_around_a_yield_and_goes_on() {
    prints(
        "catches",
        r#"
fn gen guarded(): Int32 {
    for divisor in [4, 0, 3] {
        try {
            yield 10 % divisor;
            stdout.println("after {divisor}");
        } catch DivisionByZeroError(failure) { yield -1; }
    }
}
fn main(): Void { for value in guarded() { stdout.println("{value}"); } }
"#,
        "2\nafter 4\n-1\n1\nafter 3\n",
    );
}

#[test]
fn every_way_out_of_a_loop_cleans_up_once() {
    prints(
        "exits",
        r#"
fn gen held(name: String): Int32 {
    try { yield 1; yield 2; yield 3; } finally { stdout.println("close {name}"); }
}
fn by_return(): Int32 {
    for value in held("return") { if value == 2 { return value; } }
    return 0;
}
fn by_throw(): Void {
    for value in held("throw") { inmut wrong = 1 % (value - 1); }
}
fn by_nested_return(): Void {
    for a in held("outer") {
        for b in held("inner") { if b == 2 { return; } }
    }
}
fn by_continue(): Int32 {
    mut total = 0;
    for value in held("continue") { if value == 2 { continue; } total = total + value; }
    return total;
}
fn main(): Void {
    stdout.println("{by_return()}");
    try { by_throw(); } catch DivisionByZeroError(failure) { stdout.println("caught"); }
    by_nested_return();
    stdout.println("{by_continue()}");
}
"#,
        "close return\n2\nclose throw\ncaught\nclose inner\nclose outer\nclose continue\n4\n",
    );
}

#[test]
fn operations_that_stop_early_close_what_they_read() {
    prints_while_collecting(
        "operations",
        r#"
fn gen held(name: String): Int32 {
    mut at = 1;
    try { while true { yield at; at = at + 1; } } finally { stdout.println("close {name}"); }
}
fn main(): Void {
    stdout.println("{held("take").take(3).to_list()}");
    stdout.println("{held("map").map((x: Int32) => x * 2).filter((x: Int32) => x > 4).first()}");
    stdout.println("{held("find").find((x: Int32) => x == 4)}");
    stdout.println("{held("any").any((x: Int32) => x == 2)}");
    stdout.println("{held("nth").nth(2)}");
    stdout.println("{held("while").take_while((x: Int32) => x < 3).sum()}");
    stdout.println("{held("zip").zip([7, 8].iterator()).count()}");
    for pair in held("enumerate").enumerate() { if pair[0] == 1 { break; } }
}
"#,
        "close take\n[1, 2, 3]\nclose map\n6\nclose find\n4\nclose any\ntrue\nclose nth\n3\nclose while\n3\nclose zip\n2\nclose enumerate\n",
    );
}

#[test]
fn each_value_keeps_the_locals_of_the_body() {
    prints_while_collecting(
        "locals",
        r#"
import { List } from std.collections;
class Node { public left: Node?; public value: Int32; public right: Node?;
    public construct(left: Node?, value: Int32, right: Node?) { this.left = left; this.value = value; this.right = right; }
}
fn gen walk(node: Node?): Int32 {
    if node == null { return; }
    for value in walk(node.left) { yield value; }
    yield node.value;
    for value in walk(node.right) { yield value; }
}
fn gen mixed(words: List<String>, scale: Float64 = 1.5): String {
    mut text = "";
    mut big: UInt64 = 1;
    inmut pair = (3, "p");
    for entry in words.iterator().enumerate() {
        inmut index = entry[0];
        text = text + entry[1];
        big = big * 1000;
        inmut join = (tail: String): String => text + tail;
        yield "{index} {join("!")} {big} {scale * 2.0} {pair[0]}{pair[1]}";
    }
}
fn main(): Void {
    inmut tree = Node(Node(null, 1, Node(null, 2, null)), 3, Node(null, 4, null));
    for value in walk(tree) { stdout.println("{value}"); }
    for line in mixed(["a", "b"]) { stdout.println(line); }
}
"#,
        "1\n2\n3\n4\n0 a! 1000 3 3p\n1 ab! 1000000 3 3p\n",
    );
}

#[test]
fn generic_generators_and_several_at_once() {
    prints_while_collecting(
        "generic",
        r#"
import { List } from std.collections;
fn gen repeated<T>(value: T, times: Int32): T {
    for at in 0..{times} { yield value; }
}
fn gen maybe(): Int32? { yield 1; yield null; }
fn total(values: Iterable<Int32>): Int32 {
    mut sum = 0;
    for value in values { sum = sum + value; }
    return sum;
}
fn main(): Void {
    for word in repeated("x", 2) { stdout.println(word); }
    stdout.println("{repeated<Int32>(4, 3).to_list()}");
    for value in maybe() { stdout.println("{value}"); }
    inmut a = repeated(1, 9);
    inmut b = repeated(2, 9);
    stdout.println("{a.next()} {b.next()} {a.next()}");
    stdout.println("{total(a)}");
    stdout.println("{total(b)}");
}
"#,
        "x\nx\n[4, 4, 4]\n1\n<Null>\nItem(1) Item(2) Item(1)\n7\n16\n",
    );
}

#[test]
fn a_generator_cannot_ask_itself_for_a_value() {
    prints(
        "itself",
        r#"
class Holder { public mut source: Iterator<Int32>?; public construct() { this.source = null; } }
fn gen looping(holder: Holder): Int32 {
    yield 1;
    inmut source = holder.source;
    if source != null { inmut step = source.next(); }
    yield 2;
}
fn main(): Void {
    mut holder = Holder();
    inmut made = looping(holder);
    holder.source = made;
    try {
        for value in made { stdout.println("{value}"); }
    } catch IteratorInvalidatedError(failure) { stdout.println("refused"); }
}
"#,
        "1\nrefused\n",
    );
}

#[test]
fn cleanup_that_throws_reaches_whoever_left() {
    prints(
        "cleanup_throws",
        r#"
fn gen held(): Int32 {
    try { yield 1; yield 2; } finally { inmut zero = 0; inmut wrong = 1 % zero; }
}
fn main(): Void {
    inmut source = held();
    try { for value in source { break; } } catch DivisionByZeroError(failure) { stdout.println("caught"); }
    source.close();
    stdout.println("end");
}
"#,
        "caught\nend\n",
    );
}

#[test]
fn yields_inside_expressions_and_nested_cleanup() {
    prints(
        "nested",
        r#"
fn gen steps(): Int32 {
    mut kind = 0;
    while kind < 3 {
        inmut label = match kind { 0 => "zero", 1 => { yield 100; "one" }, _ => "more" };
        try {
            try { yield kind; } finally { stdout.println("inner {label}"); }
        } finally { stdout.println("outer {label}"); }
        kind = kind + 1;
    }
}
fn main(): Void {
    for value in steps() { stdout.println("{value}"); if value == 1 { break; } }
}
"#,
        "0\ninner zero\nouter zero\n100\n1\ninner one\nouter one\n",
    );
}

#[test]
fn a_resource_held_across_a_yield_is_closed_when_the_loop_leaves() {
    prints_while_collecting(
        "resource",
        r#"
class DoorError implements Error {
    construct() { }
    #override message(): String { return "stuck"; }
    #override code(): String { return "DOOR"; }
    #override cause(): Error? { return null; }
}
class Door implements Resource<DoorError> {
    inmut name: String;
    mut shut: Boolean;
    construct(name: String) { this.name = name; this.shut = false; stdout.println("open {name}"); }
    nothing(): Void { return; }
    #override close(): Result<Void, DoorError> {
        this.shut = true;
        stdout.println("shut {this.name}");
        return Ok(this.nothing());
    }
    #override is_closed(): Boolean { return this.shut; }
}
fn door(name: String): Result<Door, DoorError> { return Ok(Door(name)); }
fn gen through(name: String): String {
    match door(name) with held {
        Ok(door) => {
            yield door.name;
            yield "{door.name}!";
        },
        Error(failure) => { },
    }
}
fn main(): Void {
    for name in through("a") { stdout.println(name); }
    for name in through("b") { stdout.println(name); break; }
}
"#,
        "open a\na\na!\nshut a\nopen b\nb\nshut b\n",
    );
}

#[test]
fn a_lambda_made_by_the_body_outlives_its_values() {
    prints(
        "shared",
        r#"
fn gen counted(): Int32 {
    mut total = 0;
    inmut step = 2;
    inmut plus = (amount: Int32): Int32 => amount + step;
    while total < 6 { total = plus(total); yield total; }
}
fn main(): Void {
    for value in counted() { stdout.println("{value}"); }
    inmut later: Iterator<Int32> = counted().map((x: Int32) => x + 1);
    for value in later { stdout.println("{value}"); break; }
    for value in later { stdout.println("never {value}"); }
}
"#,
        "2\n4\n6\n3\n",
    );
}

#[test]
fn many_generators_survive_collections() {
    prints_while_collecting(
        "many",
        r#"
import { List } from std.collections;
fn gen words(prefix: String, count: Int32): String {
    mut kept: List<String> = List();
    for at in 0..{count} {
        kept.add("{prefix}{at}");
        yield "{kept[kept.length - 1]}/{kept.length}";
    }
}
fn main(): Void {
    mut open: List<Iterator<String>> = List();
    for at in 0..20 { open.add(words("w{at}-", 30)); }
    mut total: UInt64 = 0;
    for round in 0..30 {
        for source in open {
            match source.next() {
                Iteration.Item(text) => { total = total + UInt64(text.length); },
                Iteration.Done => { stdout.println("early"); },
            }
        }
    }
    stdout.println("{total}");
    stdout.println(open[19].next().to_string());
}
"#,
        "4720\nDone\n",
    );
}
