//! A value keeps its type when it goes from a package to the program that uses
//! it, and the other way around.

use std::path::{Path, PathBuf};
use std::process::Command;

const LIBRARY: &str = r#"import { stdout } from std.io;
import { JSON, JsonConversionError } from std.json;

class Item { public secret: Int64; construct(secret: Int64) { this.secret = secret; } }
share class Shared { public names: List<String>; construct(names: List<String>) { this.names = names; } }
share class Broken implements RuntimeError {
    construct() { }
    message(): String { return "broken on purpose"; }
    code(): String { return "BROKEN"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}

share fn own_item(): Dynamic { return Item(77); }
share fn shared(): Dynamic { return Shared(["a", "b"]); }
share fn numbers(): Dynamic { inmut list: List<Int64> = [1, 2, 3]; return list; }
share fn fail(): Void throws Broken { throw Broken(); }
share fn is_own_item(value: Dynamic): Boolean { return value is Item; }
share fn count(value: Dynamic): Int64 {
    try { inmut list: List<String> = value as List<String>; return list.length as Int64; }
    catch RuntimeError(_) { return -1; }
}
share fn text(): String {
    inmut lists: List<List<Int64>> = [[1, 2], [3]];
    try { return JSON.stringify(lists); } catch JsonConversionError(error) { return error.message(); }
}
"#;

const PROGRAM: &str = r#"import { stdout } from std.io;
import { Broken, count, fail, is_own_item, numbers, own_item, shared, Shared, text } from acme.values;

class Item { public text: String; construct(text: String) { this.text = text; } }
class Other { public size: Float64; construct(size: Float64) { this.size = size; } }

fn texts(value: Dynamic): Boolean {
    try { inmut list: List<String> = value as List<String>; return list.length >= 0; }
    catch RuntimeError(_) { return false; }
}
fn total(value: Dynamic): Int64 {
    try {
        inmut list: List<Int64> = value as List<Int64>;
        mut sum: Int64 = 0;
        for (number in list) { sum = sum + number; }
        return sum;
    } catch RuntimeError(_) { return -1; }
}
fn names(value: Dynamic): Int64 {
    try { inmut it: Shared = value as Shared; return it.names.length as Int64; }
    catch RuntimeError(_) { return -1; }
}

inmut mine: Dynamic = Item("own");
inmut other = Other(1.5);
inmut words: List<String> = ["one", "two"];
inmut bools: List<Boolean> = [true];
stdout.println(other.size, bools.length);
stdout.println("their item is mine:", own_item() is Item, own_item() is Other);
stdout.println("my item is theirs:", is_own_item(mine), is_own_item(own_item()));
stdout.println("shared:", shared() is Shared, names(shared()), names(mine));
stdout.println("numbers:", total(numbers()), texts(numbers()));
stdout.println("words:", count(words), count(bools));
stdout.println(text());
try { fail(); } catch Broken(error) { stdout.println("caught", error.message()); }
"#;

const EXPECTED: &str = "1.5 1
their item is mine: false false
my item is theirs: false true
shared: true 2 -1
numbers: 6 false
words: 2 -1
[[1,2],[3]]
caught broken on purpose
";

struct Workspace(PathBuf);

impl Workspace {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("zirk-package-values-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).unwrap();
        Self(root)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn run(&self, directory: &str, program: &Path, arguments: &[&str]) -> String {
        let output = Command::new(program)
            .args(arguments)
            .current_dir(self.0.join(directory))
            .env("HOME", self.0.join("home"))
            .env("LOCALAPPDATA", self.0.join("home"))
            .output()
            .expect("the program starts");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{arguments:?}: {error}");
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const TOOLS: &str = r#"import { Net } from std.net;

share class Names { construct(public first: String, public count: Int32) { } }

fn dec Words(...words: String) {
    class(target) {
        match target.transform {
            Augment(builder) => {
                mut joined: String = "";
                for word in words { joined = joined + word; }
                builder.add_descriptor("words", Names(joined, words.length as Int32));
            }
            _ => { }
        }
    }
}

@Words("a", "b", "c")
share class Marked { construct() { } }

share fn first_number(text: String): String {
    match re'[0-9]+'.find(text) {
        null => { return "none"; }
        found => { return found.text + " at " + found.start.to_string(); }
    }
}
share fn port(): Net.Port? {
    match Net.Port.create(80) { Ok(port) => { return port; } Error(_) => { return null; } }
}
"#;

const TOOLS_USER: &str = r#"import { stdout } from std.io;
import { first_number, Marked, port } from acme.values;

stdout.println(Marked.words.first, Marked.words.count);
stdout.println(first_number("abc 123"));
stdout.println(port()?.number());
"#;

/// Creates a package from `library`, and runs `program` with it in both kinds
/// of build.
fn run_with_package(name: &str, library: &str, program: &str) -> Vec<String> {
    run_with_packages(name, &[("values", library)], program)
}

/// Like [`run_with_package`], with packages that can use the ones before them.
fn run_with_packages(name: &str, libraries: &[(&str, &str)], program: &str) -> Vec<String> {
    let zirk = Path::new(env!("CARGO_BIN_EXE_zirk"));
    let it = Workspace::new(name);
    let dependencies = |libraries: &[(&str, &str)]| {
        let each = libraries.iter().map(|(library, _)| {
            format!("acme.{library}: {{ from: \"path:../{library}.zpkg\"; version: \"=1.0.0\"; }}")
        });
        let each = each.collect::<Vec<_>>().join(" ");
        format!("dependencies {{ {each} }}\n")
    };
    for (at, (library, source)) in libraries.iter().enumerate() {
        it.write(
            &format!("{library}/.zkinit"),
            &format!(
                "project {{ name: \"acme.{library}\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }}\n{}",
                dependencies(&libraries[..at])
            ),
        );
        it.write(&format!("{library}/src/package.zrk"), source);
        if at > 0 {
            it.run(library, zirk, &["install"]);
        }
        let output = format!("../{library}.zpkg");
        it.run(
            library,
            zirk,
            &["package", "create", ".", "--output", &output],
        );
    }
    it.write(
        "app/.zkinit",
        &format!(
            "project {{ name: \"app\"; version: \"1.0.0\"; type: application; entry: \"src/main.zrk\"; }}\n{}",
            dependencies(libraries)
        ),
    );
    it.write("app/src/main.zrk", program);
    it.run("app", zirk, &["install"]);
    let builds = [&["build"][..], &["build", "--release"][..]];
    (builds.iter())
        .map(|arguments| {
            it.run("app", zirk, arguments);
            let program =
                (it.0.join("app/build/app")).with_extension(std::env::consts::EXE_EXTENSION);
            it.run("app", &program, &[])
        })
        .collect()
}

#[test]
fn a_value_keeps_its_type_between_a_package_and_a_program() {
    assert_eq!(
        run_with_package("types", LIBRARY, PROGRAM),
        [EXPECTED, EXPECTED]
    );
}

#[test]
fn a_package_uses_patterns_network_names_and_descriptors() {
    let expected = "abc 3\n123 at 4\n80\n";
    assert_eq!(
        run_with_package("tools", TOOLS, TOOLS_USER),
        [expected, expected]
    );
}

#[test]
fn a_package_with_loose_statements_is_not_created() {
    let it = Workspace::new("statements");
    it.write(
        "values/.zkinit",
        "project { name: \"acme.values\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
    );
    it.write(
        "values/src/package.zrk",
        "mut list: List<Int32> = [1];\nshare fn size(): Int32 { return 1; }\n",
    );
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(["package", "create", ".", "--output", "../values.zpkg"])
        .current_dir(it.0.join("values"))
        .env("HOME", it.0.join("home"))
        .env("LOCALAPPDATA", it.0.join("home"))
        .output()
        .expect("the program starts");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        error.contains("`src/package.zrk` has statements or variables outside of every function"),
        "{error}"
    );
    assert!(!it.0.join("values.zpkg").exists());
}

/// Classes whose members are in an order of their own, with some that only the
/// package can name.
const SHAPES: &str = r#"package acme.values;
class Counter {
    private zeta: String = "z";
    total: Int32 = 5;
    alpha: Int32 = 6;
    construct(extra: Int32) { this.total = this.total + extra; }
    zed(): Int32 { return this.total; }
    add(): Int32 { return this.total + this.alpha; }
}
share class Sizes { size: Int32 = 1; name: String = "n"; construct() { } }
share class Reverse { name: String = "n"; size: Int32 = 1; construct() { } }
share class Hidden {
    private name: String = "secret";
    size: Int32 = 1;
    private counter: Counter = Counter(4);
    label: String = "label";
    construct() { }
    private zero(): String { return this.name; }
    private first(): Int32 { return this.counter.zed(); }
    show(): String { return "{this.zero()} {this.size} {this.first()} {this.label}"; }
    again(): Int32 { return this.counter.add(); }
}
share class Plain {
    private counter: Counter = Counter(1);
    size: Int32 = 7;
    private words: List<String> = ["a", "b"];
    name: String = "plain";
    show(): String { return "{this.counter.add()} {this.size} {this.words.length} {this.name}"; }
}
share class Base {
    private start: Int32 = 10;
    private counter: Counter = Counter(2);
    zone: String = "zone";
    construct(start: Int32) { this.start = start; }
    zeta(): String { return "base zeta {this.start}"; }
    alpha(): String { return "base alpha {this.counter.zed()} {this.zone}"; }
    final both(): String { return "{this.alpha()}, {this.zeta()}"; }
}
class Inside extends Base {
    private extra: Int32 = 3;
    construct() { super(20); }
    #override
    alpha(): String { return "inside alpha {this.extra}"; }
}
share fn inside(): Base { return Inside(); }
share fn speak(base: Base): String { return "{base.alpha()} / {base.zeta()}"; }
share fn grow(sizes: Sizes): Int32 { sizes.size = sizes.size + 1; return sizes.size; }
share class Link {
    private next: Link? = null;
    value: Int32;
    mut text: String = "";
    construct(value: Int32, next: Link? = null) { this.value = value; this.next = next; }
    sum(): Int32 { return this.value + (this.next?.sum() ?? 0); }
}
share enum Step { Zulu(depth: Int32), Alpha(text: String), Mike }
share fn step_text(step: Step): String {
    return match step { Step.Zulu(depth) => "zulu {depth}", Step.Alpha(text) => "alpha {text}", Step.Mike => "mike" };
}
share fn step(at: Int32): Step {
    if at == 0 { return Step.Zulu(4); }
    if at == 1 { return Step.Alpha("x"); }
    return Step.Mike;
}
share contract Shape { zoom(): Int32; area(): Int32; name(): String; }
share fn measure(shape: Shape): String { return "{shape.name()} {shape.area()} {shape.zoom()}"; }
class Square implements Shape {
    private side: Int32 = 3;
    name(): String { return "square"; }
    area(): Int32 { return this.side * this.side; }
    zoom(): Int32 { return 2; }
}
share fn square(): Shape { return Square(); }
"#;

const SHAPES_USER: &str = r#"import { stdout } from std.io;
import { Sizes, Reverse, Hidden, Plain, Base, Link, Step, Shape,
    inside, speak, grow, step, step_text, measure, square } from acme.values;

class Counter { text: String = "own"; }
class Outside extends Base {
    private more: Int32 = 8;
    construct() { super(30); }
    #override
    zeta(): String { return "outside zeta {this.more}"; }
}
class Further extends Plain { last: Int32 = 9; }
class Circle implements Shape {
    name(): String { return "circle"; }
    area(): Int32 { return 12; }
    zoom(): Int32 { return 5; }
}

inmut sizes = Sizes();
inmut reverse = Reverse();
stdout.println("{sizes.size} {sizes.name} {reverse.size} {reverse.name}");
sizes.size = 41;
stdout.println("{grow(sizes)} {sizes.size} {sizes.name}");

inmut hidden = Hidden();
hidden.size = 2;
hidden.label = "other";
stdout.println("{hidden.show()} {hidden.again()} {hidden.size} {hidden.label}");

inmut plain = Plain();
stdout.println("{plain.show()} {plain.size} {plain.name}");
inmut named = Plain(name: "given");
stdout.println("{named.show()} {named.size} {named.name}");
inmut further = Further();
stdout.println("{further.show()} {further.last}");

inmut base = Base(1);
stdout.println("{speak(base)} {base.zone} {base.both()}");
inmut outside = Outside();
stdout.println("{speak(outside)} {outside.zone} {outside.both()}");
inmut within = inside();
stdout.println("{speak(within)} {within.alpha()} {within.zone}");

inmut link = Link(1, Link(2, Link(3)));
link.text = "text";
stdout.println("{link.sum()} {link.value} {link.text}");

stdout.println("{step_text(step(0))} {step_text(step(1))} {step_text(step(2))}");
stdout.println("{step_text(Step.Zulu(9))} {step_text(Step.Alpha("y"))} {step_text(Step.Mike)}");
stdout.println("{measure(square())} {measure(Circle())} {square().area()} {Circle().zoom()}");
stdout.println(Counter().text);
"#;

const SHAPES_EXPECTED: &str = "1 n 1 n
42 42 n
secret 2 9 other 15 2 other
12 7 2 plain 7 plain
12 7 2 given 7 given
12 7 2 plain 9
base alpha 7 zone / base zeta 1 zone base alpha 7 zone, base zeta 1
base alpha 7 zone / outside zeta 8 zone base alpha 7 zone, outside zeta 8
inside alpha 3 / base zeta 20 inside alpha 3 zone
6 1 text
zulu 4 alpha x mike
zulu 9 alpha y mike
square 9 2 circle 12 5 9 5
own
";

#[test]
fn a_class_is_the_same_in_a_package_and_in_a_program() {
    assert_eq!(
        run_with_package("shapes", SHAPES, SHAPES_USER),
        [SHAPES_EXPECTED, SHAPES_EXPECTED]
    );
}

/// A package with what another one and a program extend and fill.
const FAMILY: &str = r#"package acme.family;
class Note { zip: String = "zip"; deep: Int32 = 4; construct() { } }
share class Box<T> {
    private stored: List<T> = [];
    private note: Note = Note();
    size: Int32 = 0;
    private last: T? = null;
    construct() { }
    put(value: T): Void { this.stored.add(value); this.keep(value); this.size = this.size + 1; }
    private keep(value: T): Void { this.last = value; }
    latest(): T? { return this.last; }
    info(): String { return "{this.stored.length} {this.size} {this.note.zip} {this.note.deep}"; }
}
share abstract class Animal {
    abstract zname(): String;
    abstract age(): Int32;
}
share class Dog implements Animal {
    private years: Int32 = 3;
    zname(): String { return "dog"; }
    age(): Int32 { return this.years; }
}
share fn describe(animal: Animal): String { return "{animal.zname()} {animal.age()}"; }
share class Base {
    protected level: Int32 = 2;
    private hidden: String = "h";
    top: String = "top";
    construct() { }
    protected raise(by: Int32): Int32 { this.level = this.level + by; return this.level; }
    show(): String { return "{this.hidden} {this.level} {this.top} {this.kind()}"; }
    kind(): String { return "base"; }
}
share fn show(base: Base): String { return base.show(); }
share class Outer {
    private tag: String = "t";
    class Inner { private zed: Int32 = 8; value: Int32 = 1; construct() { } total(): Int32 { return this.zed + this.value; } }
    private part: Outer.Inner = Outer.Inner();
    construct() { }
    sum(): Int32 { return this.part.total(); }
}
"#;

const MIDDLE: &str = r#"package acme.middle;
import { Base, Box } from acme.family;
class Note { text: String = "mid note"; }
share class Middle extends Base {
    private note: Note = Note();
    width: Int32 = 6;
    construct() { super(); this.raise(10); }
    #override
    kind(): String { return "middle {this.note.text} {this.width}"; }
}
class Secret extends Base {
    private zip: Int32 = 1;
    construct() { super(); }
    #override
    kind(): String { return "secret {this.zip}"; }
}
share fn secret(): Base { return Secret(); }
share fn filled(): Box<String> { inmut box = Box<String>(); box.put("m"); return box; }
"#;

const FAMILY_USER: &str = r#"import { stdout } from std.io;
import { JSON, JsonConversionError } from std.json;
import { Box, Animal, Dog, describe, Base, show, Outer } from acme.family;
import { Middle, filled, secret } from acme.middle;
class Note { a: Int32 = 1; }
class Cat implements Animal { zname(): String { return "cat"; } age(): Int32 { return 5; } }
class Last extends Middle {
    private final_: Int32 = 1;
    construct() { super(); this.raise(100); }
    #override
    kind(): String { return "last {this.level}"; }
}
inmut box = Box<Int32>(); box.put(3); box.put(9);
stdout.println("{box.info()} {box.latest() ?? 0} {box.size}");
inmut other = filled(); other.put("app"); stdout.println("{other.info()} {other.latest() ?? "-"}");
stdout.println("{describe(Dog())} {describe(Cat())} {Dog().zname()}");
stdout.println(show(Base())); stdout.println(show(Middle())); stdout.println(show(Last()));
stdout.println("{Middle().width} {Last().top} {Note().a}");
inmut outer = Outer(); stdout.println("{outer.sum()}");
inmut held = secret(); stdout.println("{held.kind()} {held.show()} {held.top}");
try { stdout.println(JSON.stringify(Base())); } catch JsonConversionError(error) { stdout.println("json failed"); }
"#;

const FAMILY_EXPECTED: &str = "2 2 zip 4 9 2
2 2 zip 4 app
dog 3 cat 5 dog
h 2 top base
h 12 top middle mid note 6
h 112 top last 112
6 top 1
9
secret 1 h 2 top secret 1 top
{\"top\":\"top\"}
";

#[test]
fn packages_share_and_extend_the_classes_of_others() {
    let libraries = [("family", FAMILY), ("middle", MIDDLE)];
    assert_eq!(
        run_with_packages("family", &libraries, FAMILY_USER),
        [FAMILY_EXPECTED, FAMILY_EXPECTED]
    );
}

/// What a class can keep for itself: functions, objects, literals, other
/// classes that copy themselves or use a method of a trait, and generic enums.
/// `name` is a field and a function.
const KINDS: &str = r#"package acme.values;
trait Labelled {
    label(): String;
    shout(): String { return "{this.label()}!"; }
}
share trait Counted {
    count(): Int32;
    thrice() { return this.count() * 3; }
    twice(): Int32 { return this.count() * 2; }
}
type Point = { x: Int32, y: Int32 };
class Part implements Clone, Labelled {
    private zip: Int32 = 1;
    text: String = "part";
    construct() { }
    label(): String { return this.text; }
}
share enum Slot<T> { Full(value: T, size: Int32), Empty }
share class Kinds implements Counted {
    private change: Fn(Int32) => Int32 = (n) => n + 1;
    private point: Point = { x: 2, y: 3 };
    private word: "a" | "b" = "b";
    private part: Part = Part();
    private pair: Tuple<Int32, String> = (6, "pair");
    private slot: Slot<Int32> = Slot.Full(4, 1);
    name: String = "kinds";
    label: Slot<String> = Slot.Full("one", 1);
    construct() { }
    count(): Int32 { inmut change = this.change; return change(this.point.x + this.point.y); }
    show(): String { return "{this.word} {this.part.shout()} {this.part.clone().text} {number(this.slot)} {this.pair[0]} {this.name}"; }
}
share class Plain { construct() { } words() { return "no type"; } both() { return (1, this.words()); } }
class Four implements Counted { private zip: String = "z"; private four: Int32 = 4; count(): Int32 { return this.four; } }
share fn four(): Counted { return Four(); }
share fn name(): String { return "function"; }
share fn number(slot: Slot<Int32>): Int32 {
    return match slot { Slot.Full(value, size) => value, Slot.Empty => 0 };
}
share fn text(slot: Slot<String>): String {
    return match slot { Slot.Full(value, size) => value, Slot.Empty => "-" };
}
share fn pair(number: Int32): Tuple<String, Int32> { return ("two", number); }
share fn full(value: Int32): Slot<Int32> { return Slot.Full(value, 1); }
"#;

const KINDS_USER: &str = r#"import { stdout } from std.io;
import { Counted, Kinds, Slot, name, number, text, full, four, pair, Plain } from acme.values;
class Three implements Counted { count(): Int32 { return 3; } }
inmut other: Slot<Boolean> = Slot.Full(true, 1);
inmut first: Tuple<Boolean, Boolean> = (true, false);
inmut kinds = Kinds();
stdout.println("{kinds.count()} {kinds.twice()} {kinds.show()}");
stdout.println("{kinds.name} {name()} {text(kinds.label)}");
stdout.println("{number(full(7))} {number(Slot.Full(8, 1))} {number(Slot.Empty)} {text(Slot.Full("t", 1))}");
stdout.println("{Three().twice()} {four().count()} {four().twice()} {pair(3)[0]} {pair(3)[1]} {first[0]}");
stdout.println("{Three().thrice()} {four().thrice()} {Plain().words()} {Plain().both()[1]}");
"#;

const KINDS_EXPECTED: &str = "6 12 b part! part 4 6 kinds
kinds function one
7 8 0 t
6 4 8 two 3 true
9 12 no type no type
";

#[test]
fn a_class_keeps_any_kind_of_field_for_itself() {
    assert_eq!(
        run_with_package("kinds", KINDS, KINDS_USER),
        [KINDS_EXPECTED, KINDS_EXPECTED]
    );
}

/// Functions with the name of a field, of what a contract asks for, of a local
/// variable, and of a literal.
const NAMES: &str = r#"package acme.values;
share contract Long { mut length_of: Int32; }
share contract Loud { shout(): String; }
share fn length_of(): Int32 { return 5; }
share fn shout(): String { return "function"; }
share fn open(): String { return "open"; }
class Dog implements Loud { shout(): String { return "dog"; } }
share fn property(): Int32 {
    inmut open: Object = { length_of: 6 };
    inmut it: Long = open;
    return it.length_of;
}
share fn method(): String {
    inmut open: Object = Dog();
    inmut it: Loud = open;
    return it.shout();
}
share fn literal(): String { return "length_of shout"; }
share fn calls(): String { return "{length_of()} {shout()} {open()}"; }
"#;

const NAMES_USER: &str = r#"import { stdout } from std.io;
import { property, method, literal, calls, length_of, shout } from acme.values;
stdout.println("{property()} {method()} {literal()} {calls()}");
stdout.println("{length_of()} {shout()}");
"#;

const NAMES_EXPECTED: &str = "6 dog length_of shout 5 function open\n5 function\n";

#[test]
fn a_function_can_have_the_name_of_something_else() {
    assert_eq!(
        run_with_package("names", NAMES, NAMES_USER),
        [NAMES_EXPECTED, NAMES_EXPECTED]
    );
}
