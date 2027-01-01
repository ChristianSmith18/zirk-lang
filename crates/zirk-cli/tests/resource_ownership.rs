//! A resource closes once, where its owner says: nobody keeps one that
//! `match ... with` closes, and one that nothing closes is pointed out.

#[path = "common/programs.rs"]
mod programs;

use programs::{Outcome, zirk};

const DOOR: &str = r#"import { println } from std.io::stdout;
class DoorError implements Error {
    message(): String { return "jammed"; }
    code(): String { return "DOOR"; }
    suppressed(): List<Error> { return []; }
    cause(): Error? { return null; }
}
class Door implements Resource<DoorError> {
    private mut closed: Boolean = false;
    private mut visits: Int32 = 0;
    construct(private inmut place: String) { }
    enter(): Int32 { this.visits += 1; return this.visits; }
    name(): String { return this.place; }
    shut(): Void { this.closed = true; }
    close(): Result<Void, DoorError> { this.closed = true; return Ok(); }
    is_closed(): Boolean { return this.closed; }
}
class Holder { construct(public inmut door: Door) { } }
class Box { public mut door: Door? = null; keep(door: Door): Void { this.door = door; } }
fn open_door(place: String): Result<Door, DoorError> { return Ok(Door(place)); }
fn same(door: Door): Door { return door; }
fn name_of(door: Door): String { return door.name(); }
"#;

fn check(name: &str, source: &str) -> Outcome {
    let main = format!("{DOOR}{source}");
    zirk(
        &format!("resource_{name}"),
        "check",
        &[("main.zrk", &main)],
        &[],
    )
}

const LEAVES: &str = "`door` leaves the `match ... with` that closes it";

#[test]
fn a_managed_resource_cannot_be_returned() {
    for (name, result, arm) in [
        (
            "return",
            "Door?",
            "Ok(door) => { return door; } Error(error) => { return null; }",
        ),
        (
            "alias",
            "Door?",
            "Ok(door) => { inmut d = door; return d; } Error(error) => { return null; }",
        ),
        (
            "function",
            "Door?",
            "Ok(door) => { return same(door); } Error(error) => { return null; }",
        ),
        (
            "object",
            "Holder?",
            "Ok(door) => { return Holder(door); } Error(error) => { return null; }",
        ),
        (
            "list",
            "List<Door>",
            "Ok(door) => { return [door]; } Error(error) => { return []; }",
        ),
        (
            "closure",
            "Fn() => String",
            "Ok(door) => { return (): String => door.name(); } Error(error) => { return (): String => \"none\"; }",
        ),
    ] {
        check(
            &format!("returned_{name}"),
            &format!("fn take(): {result} {{ match open_door(\"A\") with door {{ {arm} }} }}\n"),
        )
        .refuses("E0464", &[LEAVES, "returned"]);
    }
}

#[test]
fn a_managed_resource_cannot_be_the_value_of_its_match() {
    for (name, result, value) in [
        ("plain", "Door?", "Ok(door) => door; Error(error) => null;"),
        (
            "wrapped",
            "Result<Door, DoorError>",
            "Ok(door) => Ok(door); Error(error) => Error(error);",
        ),
    ] {
        check(
            &format!("value_{name}"),
            &format!(
                "fn take(): {result} {{ return match open_door(\"A\") with door {{ {value} }}; }}\n"
            ),
        )
        .refuses("E0464", &[LEAVES, "the value of the `match`"]);
    }
}

#[test]
fn a_managed_resource_cannot_be_kept_by_something_that_lasts_longer() {
    for (name, before, body) in [
        ("name", "mut kept: Door? = null;", "kept = door;"),
        ("field", "inmut box = Box();", "box.door = door;"),
        (
            "other_name",
            "inmut box = Box();",
            "inmut same_box = box; same_box.door = door;",
        ),
        ("method", "inmut box = Box();", "box.keep(door);"),
        ("list", "mut doors: List<Door> = [];", "doors.add(door);"),
    ] {
        check(
            &format!("kept_{name}"),
            &format!(
                "{before}\nmatch open_door(\"A\") with door {{ Ok(door) => {{ {body} }} Error(error) => {{ }} }}\n"
            ),
        )
        .refuses("E0464", &[LEAVES, "lasts longer"]);
    }
}

#[test]
fn a_grouped_resource_cannot_be_kept_either() {
    check(
        "grouped",
        "mut kept: Door? = null;\n\
         match open_door(\"A\") with door, open_door(\"B\") with other { kept = door; }\n",
    )
    .refuses("E0464", &[LEAVES]);
}

#[test]
fn what_is_read_from_a_managed_resource_can_leave() {
    let main = format!(
        "{DOOR}\
         fn title(): String {{ return match open_door(\"A\") with door {{ Ok(door) => name_of(door); Error(error) => error.message(); }}; }}\n\
         mut total: Int32 = 0;\n\
         match open_door(\"B\") with door {{\n\
             Ok(door) => {{\n\
                 inmut doors: List<Door> = [door];\n\
                 inmut box = Box();\n\
                 box.keep(door);\n\
                 inmut holder = Holder(same(door));\n\
                 inmut visit = (): Int32 => holder.door.enter();\n\
                 visit();\n\
                 total = doors[0].enter();\n\
             }}\n\
             Error(error) => {{ }}\n\
         }}\n\
         println(\"{{title()}} {{total}}\");\n"
    );
    let outcome = zirk("resource_allowed", "run", &[("main.zrk", &main)], &[]);
    outcome.prints("A 2\n");
    assert!(!outcome.stderr.contains("W0499"), "{}", outcome.stderr);
}

#[test]
fn a_resource_that_nothing_closes_is_pointed_out() {
    for (name, source) in [
        ("created", "inmut door = Door(\"A\");\ndoor.enter();\n"),
        (
            "opened",
            "match open_door(\"A\") { Ok(door) => { door.enter(); } Error(error) => { } }\n",
        ),
        (
            "inside",
            "fn visit(): Int32 { inmut door = Door(\"A\"); return door.enter(); }\n",
        ),
    ] {
        let outcome = check(&format!("leak_{name}"), source);
        assert!(outcome.success, "{}", outcome.stderr);
        assert_eq!(
            outcome.stderr.matches("warning[W0499]").count(),
            1,
            "{}",
            outcome.stderr
        );
        assert!(
            outcome.stderr.contains("`door` is never closed"),
            "{}",
            outcome.stderr
        );
    }
}

#[test]
fn a_resource_that_something_else_may_close_is_not_pointed_out() {
    for (name, source) in [
        (
            "closed",
            "inmut door = Door(\"A\");\ndoor.enter();\ndoor.close();\n",
        ),
        ("shut", "inmut door = Door(\"A\");\ndoor.shut();\n"),
        (
            "returned",
            "fn make(): Door { inmut door = Door(\"A\"); door.enter(); return door; }\n",
        ),
        (
            "given",
            "inmut box = Box();\ninmut door = Door(\"A\");\nbox.keep(door);\n",
        ),
        (
            "managed",
            "inmut door: Result<Door, DoorError> = open_door(\"A\");\nmatch door with d { Ok(d) => { d.enter(); } Error(e) => { } }\n",
        ),
        (
            "held",
            "inmut holder = Holder(Door(\"A\"));\nmatch open_door(\"B\") with d { Ok(d) => { d.enter(); } Error(e) => { } }\n",
        ),
    ] {
        let outcome = check(&format!("no_leak_{name}"), source);
        assert!(outcome.success, "{}", outcome.stderr);
        assert!(
            !outcome.stderr.contains("W0499"),
            "{name}: {}",
            outcome.stderr
        );
    }
}

#[test]
fn a_block_closes_the_resource_that_nothing_else_closes() {
    let main = r#"import { println } from std.io::stdout;
class Lamp implements Resource<Error> {
    private mut off: Boolean = false;
    construct(private inmut place: String) { }
    glow(): Int32 { println("{this.place}: on"); return 1; }
    close(): Result<Void, Error> { this.off = true; println("{this.place}: off"); return Ok(); }
    is_closed(): Boolean { return this.off; }
}
fn light(place: String): Result<Lamp, Error> { return Ok(Lamp(place)); }
fn early(stop: Boolean): Int32 {
    inmut first = Lamp("first");
    inmut second = Lamp("second");
    if stop { return first.glow(); }
    return second.glow() + 1;
}
fn in_arm(): Int32 { return match light("arm") { Ok(lamp) => lamp.glow(); Error(error) => 0; }; }
println("{early(true)}");
println("{early(false)}");
println("{in_arm()}");
for index in 0..2 {
    inmut each = Lamp("each {index}");
    if index == 0 { continue; }
    each.glow();
}
"#;
    zirk(
        "resource_closed_by_block",
        "run",
        &[("main.zrk", main)],
        &[],
    )
    .prints(
        "first: on\nsecond: off\nfirst: off\n1\n\
         second: on\nsecond: off\nfirst: off\n2\n\
         arm: on\narm: off\n1\n\
         each 0: off\neach 1: on\neach 1: off\n",
    );
}

#[test]
fn an_exception_closes_the_resource_of_each_block_it_leaves() {
    let main = r#"import { println } from std.io::stdout;
class Spill implements Throwable {
    message(): String { return "spill"; }
    code(): String { return "SPILL"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}
class Cup implements Resource<Error> {
    private mut empty: Boolean = false;
    tip(): Void throws Spill { throw Spill(); }
    close(): Result<Void, Error> { this.empty = true; println("closed"); return Ok(); }
    is_closed(): Boolean { return this.empty; }
}
fn pour(): Void throws Spill { inmut cup = Cup(); cup.tip(); println("never"); }
try { pour(); } catch Spill(error) { println(error.message()); }
"#;
    zirk(
        "resource_closed_by_exception",
        "run",
        &[("main.zrk", main)],
        &[],
    )
    .prints("closed\nspill\n");
}

#[test]
fn a_block_that_cannot_close_a_resource_says_so() {
    let main = r#"import { println } from std.io::stdout;
class Jam implements Error {
    message(): String { return "it is jammed"; }
    code(): String { return "JAM"; }
    suppressed(): List<Error> { return []; }
    cause(): Error? { return null; }
}
class Gate implements Resource<Jam> {
    private mut shut: Boolean = false;
    cross(): Void { println("crossed"); }
    close(): Result<Void, Jam> { this.shut = true; return Error(Jam()); }
    is_closed(): Boolean { return this.shut; }
}
class Hatch implements Resource<Error> {
    private mut shut: Boolean = false;
    close(): Result<Void, Error> { this.shut = true; inmut jam: Error = Jam(); return Error(jam); }
    is_closed(): Boolean { return this.shut; }
}
fn pass(): Int32 { inmut gate = Gate(); inmut hatch = Hatch(); gate.cross(); return 1; }
println("{pass()}");
"#;
    let outcome = zirk("resource_close_fails", "run", &[("main.zrk", main)], &[]);
    outcome.prints("crossed\n1\n");
    let lines =
        "`hatch` could not be closed: it is jammed\n`gate` could not be closed: it is jammed\n";
    assert!(outcome.stderr.contains(lines), "{}", outcome.stderr);
}

#[test]
fn a_block_does_not_close_what_a_resource_borrowed() {
    let main = format!(
        "{DOOR}\
         class Visit implements Resource<DoorError> {{\n\
             private mut inner: Door?;\n\
             construct(door: Door?) {{ this.inner = door; }}\n\
             keep(door: Door): Void {{ this.inner = door; }}\n\
             look(): Int32 {{ return 1; }}\n\
             close(): Result<Void, DoorError> {{ inmut held = this.inner; if held != null {{ held.close(); }} return Ok(); }}\n\
             is_closed(): Boolean {{ return false; }}\n\
         }}\n\
         fn visited(door: Door): Visit {{ return Visit(door); }}\n\
         fn peek(door: Door): Int32 {{ inmut visit = Visit(door); return visit.look(); }}\n\
         fn ask(door: Door): Int32 {{ inmut visit = visited(door); return visit.look(); }}\n\
         fn set(door: Door): Int32 {{ inmut visit = Visit(null); visit.keep(door); return visit.look(); }}\n\
         inmut door = Door(\"A\");\n\
         println(\"{{peek(door) + ask(door) + set(door)}} {{door.is_closed()}}\");\n\
         door.close();\n"
    );
    let outcome = zirk("resource_borrowed", "run", &[("main.zrk", &main)], &[]);
    assert!(
        outcome.stdout.contains("3 false\n"),
        "{}{}",
        outcome.stdout,
        outcome.stderr
    );
    assert!(!outcome.stderr.contains("W0499"), "{}", outcome.stderr);
}

const STUCK: &str = r#"import { println } from std.io::stdout;
class Jam implements Error {
    construct(private inmut place: String) { }
    message(): String { return this.place + " is jammed"; }
    code(): String { return "JAM"; }
    suppressed(): List<Error> { return []; }
    cause(): Error? { return null; }
}
class Hatch implements Resource<Error> {
    construct(private inmut place: String) { }
    close(): Result<Void, Error> {
        println("closing " + this.place);
        inmut jam: Error = Jam(this.place);
        return Error(jam);
    }
    is_closed(): Boolean { return false; }
}
fn open(place: String): Result<Hatch, Error> { return Ok(Hatch(place)); }
fn report(failure: Throwable): Void {
    println(failure.message());
    inmut other = failure.suppressed();
    if other != null { println("and " + other.message()); }
}
"#;

fn stuck(name: &str, source: &str) -> Outcome {
    let main = format!("{STUCK}{source}");
    zirk(
        &format!("resource_stuck_{name}"),
        "run",
        &[("main.zrk", &main)],
        &[],
    )
}

#[test]
fn a_managed_resource_that_cannot_be_closed_fails_its_match() {
    stuck(
        "ends",
        "try {\n\
             match open(\"A\") with hatch { Ok(hatch) => { println(\"in\"); } Error(e) => { } }\n\
             println(\"never\");\n\
         } catch Throwable(failure) { report(failure); }\n",
    )
    .prints("in\nclosing A\nA is jammed\n");
    stuck(
        "returns",
        "fn visit(): Int32 {\n\
             match open(\"A\") with hatch { Ok(hatch) => { return 1; } Error(e) => { return 2; } }\n\
         }\n\
         try { println(\"{visit()}\"); } catch Throwable(failure) { report(failure); }\n",
    )
    .prints("closing A\nA is jammed\n");
}

#[test]
fn an_exception_carries_what_could_not_be_closed() {
    stuck(
        "throws",
        "fn visit(): Void {\n\
             match open(\"A\") with first {\n\
                 Ok(first) => {\n\
                     match open(\"B\") with second {\n\
                         Ok(second) => { inmut zero = 0; println(\"{1 / zero}\"); }\n\
                         Error(e) => { }\n\
                     }\n\
                 }\n\
                 Error(e) => { }\n\
             }\n\
         }\n\
         try { visit(); } catch Throwable(failure) { report(failure); }\n",
    )
    .prints("closing B\nclosing A\ndivision by zero\nand B is jammed\n");
}

#[test]
fn a_group_closes_every_resource_whatever_fails() {
    stuck(
        "group",
        "fn visit(): Void {\n\
             match open(\"A\") with first, open(\"B\") with second {\n\
                 return;\n\
             } error {\n\
                 _ => { println(\"never\"); }\n\
             }\n\
         }\n\
         try { visit(); } catch Throwable(failure) { report(failure); }\n",
    )
    .prints("closing B\nclosing A\nB is jammed\nand A is jammed\n");
}

#[test]
fn a_safe_call_raises_the_failure_of_the_value_that_is_there() {
    stuck(
        "safe_call",
        "fn end(hatch: Hatch?): Void { hatch?.close(); println(\"nothing to close\"); }\n\
         end(null);\n\
         try { end(Hatch(\"A\")); } catch Throwable(failure) { report(failure); }\n",
    )
    .prints("nothing to close\nclosing A\nA is jammed\n");
}
