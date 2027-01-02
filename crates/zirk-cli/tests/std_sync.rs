//! `std.sync`: what its programs print and what the checker refuses.

use std::path::PathBuf;
use std::process::{Command, Output};

fn zirk(command: &str, source: &str, contents: Option<&str>) -> Output {
    zirk_with(command, source, contents, &[])
}

fn zirk_with(
    command: &str,
    source: &str,
    contents: Option<&str>,
    variables: &[(&str, &str)],
) -> Output {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("std_sync_{source}"));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join(format!("{source}.zrk"));
    match contents {
        Some(contents) => std::fs::write(&file, contents).unwrap(),
        None => {
            let corpus = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/valid");
            std::fs::copy(corpus.join(format!("{source}.zrk")), &file).unwrap();
        }
    }
    Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg(command)
        .arg(&file)
        .current_dir(&directory)
        .envs(variables.iter().copied())
        .output()
        .unwrap()
}

fn prints_its_recorded_output(name: &str, expected: &str) {
    let output = zirk("run", name, None);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        expected.replace("\r\n", "\n")
    );
}

#[test]
fn semaphore_serves_waiters_in_order_and_cancellation_takes_no_permit() {
    prints_its_recorded_output(
        "sync_semaphore",
        include_str!("corpus/valid/sync_semaphore.out"),
    );
}

#[test]
fn barrier_has_one_leader_and_stays_broken_after_a_cancellation() {
    prints_its_recorded_output(
        "sync_barrier",
        include_str!("corpus/valid/sync_barrier.out"),
    );
}

#[test]
fn once_publishes_one_value_and_retries_after_a_failed_initializer() {
    prints_its_recorded_output("sync_once", include_str!("corpus/valid/sync_once.out"));
}

#[test]
fn rwlock_releases_after_a_failed_closure() {
    prints_its_recorded_output("sync_rwlock", include_str!("corpus/valid/sync_rwlock.out"));
}

#[test]
fn a_constructor_takes_its_argument_by_name() {
    let output = zirk(
        "run",
        "sync_named_argument",
        Some(
            "import { RwLock, Semaphore, Barrier } from std.sync;\n\
             import { println } from std.io::stdout;\n\n\
             inmut::strict cell: Mutex<Int32> = Mutex(value: 41);\n\
             inmut::strict lock: RwLock<Int32> = RwLock(value: 1);\n\
             inmut::strict flag: Atomic<Int32> = Atomic(initial: 2);\n\
             inmut::strict slots = Semaphore(permits: 1);\n\
             inmut::strict gate = Barrier(participants: 1);\n\
             println(cell.with((value: Int32): Int32 => value + 1));\n\
             println(lock.read((value: Int32): Int32 => value));\n\
             println(flag.load());\n",
        ),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "42\n1\n2\n"
    );
}

#[test]
fn a_constructor_refuses_another_name() {
    refuses(
        "another_name",
        "    inmut::strict cell: Mutex<Int32> = Mutex(initial: 1);",
        "E0406",
    );
}

#[track_caller]
fn refuses(name: &str, body: &str, code: &str) {
    let source = format!(
        "import {{ RwLock, Semaphore, Barrier, Once }} from std.sync;\n\n\
         fn main(): Void {{\n{body}\n}}\nmain();\n"
    );
    let output = zirk("check", name, Some(&source));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{name} was accepted");
    assert!(stderr.contains(&format!("error[{code}]")), "{stderr}");
}

#[test]
fn the_names_behind_the_package_are_its_own() {
    for (name, body) in [
        (
            "gate_constructor",
            "    inmut gate = __ZirkSemaphore(1);\n    gate.release();",
        ),
        ("barrier_constructor", "    inmut gate = __ZirkBarrier(1);"),
        (
            "lock_constructor",
            "    inmut lock: RwLock<Int32> = __ZirkRwLock(1);",
        ),
        ("once_type", "    mut value: __ZirkOnce<Int32>? = null;"),
        ("lock_type", "    mut value: __ZirkRwLock<Int32>? = null;"),
        ("gate_type", "    mut value: __ZirkSemaphore? = null;"),
        ("barrier_type", "    mut value: __ZirkBarrier? = null;"),
    ] {
        let source = format!(
            "import {{ RwLock }} from std.sync;\n\nfn main(): Void {{\n{body}\n}}\nmain();\n"
        );
        let output = zirk("check", name, Some(&source));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{name} was accepted");
        assert!(stderr.contains("__Zirk"), "{name}: {stderr}");
    }
}

#[test]
fn a_view_stays_inside_its_closure() {
    refuses(
        "view_escapes",
        "inmut::strict lock: RwLock<List<Int32>> = RwLock([1]);\n\
         mut kept: List<Int32> = [];\n\
         lock.read((value: List<Int32>): Void => { kept = value; });",
        "E0485",
    );
}

#[test]
fn a_read_view_cannot_be_written() {
    refuses(
        "read_view_written",
        "inmut::strict lock: RwLock<Int32> = RwLock(1);\n\
         lock.read((value: Int32): Void => { value = 2; });",
        "E0404",
    );
}

#[test]
fn a_closure_holding_a_view_cannot_wait() {
    refuses(
        "write_sleeps",
        "inmut::strict lock: RwLock<Int32> = RwLock(1);\n\
         lock.write((value: Int32): Void => { Timer.sleep(1ms); });",
        "E0403",
    );
    refuses(
        "write_reenters",
        "inmut::strict lock: RwLock<Int32> = RwLock(1);\n\
         lock.write((value: Int32): Void => { lock.read((inner: Int32): Void => {}); });",
        "E0403",
    );
    refuses(
        "once_read_sleeps",
        "inmut::strict cell: Once<Int32> = Once();\n\
         cell.get_or_init((): Int32 => 1, (value: Int32): Void => { Timer.sleep(1ms); });",
        "E0403",
    );
}

#[test]
fn a_primitive_needs_a_strict_binding_to_reach_another_task() {
    refuses(
        "loose_capture",
        "inmut lock: RwLock<Int32> = RwLock(1);\n\
         concurrent { spawn { lock.write((value: Int32): Void => {}); }; }",
        "E0612",
    );
}

#[test]
fn a_primitive_stays_on_its_executor() {
    refuses(
        "thread_capture",
        "inmut::strict sem = Semaphore(1);\n\
         Thread.run((): Void => { sem.close(); });",
        "E0612",
    );
    refuses(
        "parallel_capture",
        "inmut::strict barrier = Barrier(2);\n\
         parallel { barrier.wait(); }",
        "E0612",
    );
}

#[test]
fn an_inferred_closure_result_stays_inside_its_lock() {
    let setup = "    inmut::strict mutex: Mutex<List<Int32>> = Mutex([1]);\n\
                     inmut::strict lock: RwLock<List<Int32>> = RwLock([1]);\n\
                     mut kept: List<List<Int32>> = [];\n";
    let calls = [
        ("mutex_with", "mutex.with((view) => view)"),
        ("lock_read", "lock.read((view) => view)"),
        ("lock_write", "lock.write((view) => view)"),
    ];
    for (lock, call) in calls {
        for (form, body) in [
            ("bound", format!("inmut held = {call};")),
            ("member", format!("inmut size = {call}.length;")),
            ("argument", format!("kept.add({call});")),
            ("element", format!("inmut list = [{call}];")),
            ("assigned", format!("kept = [{call}];")),
            ("nested", format!("inmut later = () => {call};")),
        ] {
            refuses(
                &format!("{lock}_{form}"),
                &format!("{setup}    {body}"),
                "E0485",
            );
        }
        refuses(
            &format!("{lock}_returned"),
            &format!(
                "{setup}    }}\n\
                 fn read(mutex: Mutex<List<Int32>>, lock: RwLock<List<Int32>>): List<Int32> {{\n\
                     return {call};"
            ),
            "E0485",
        );
    }
}

#[test]
fn a_task_can_end_waiting_at_a_barrier() {
    let output = zirk(
        "run",
        "sync_barrier_ends_task",
        Some(
            "import { Barrier } from std.sync;\n\
             import { println } from std.io::stdout;\n\
             inmut::strict gate = Barrier(2);\n\
             concurrent {\n\
                 spawn { println(\"a\"); gate.wait(); };\n\
                 spawn { println(\"b\"); gate.wait(); };\n\
             }\n\
             concurrent {\n\
                 inmut job = spawn { inmut half = 20; half + 1; };\n\
                 inmut got = job.wait();\n\
             }\n\
             println(\"{got}\");\n",
        ),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "a\nb\n21\n"
    );
}

#[test]
fn a_lock_gives_a_copy_of_the_text_it_protects() {
    let output = zirk(
        "run",
        "sync_mutex_text",
        Some(
            "import { Mutex, RwLock } from std.sync;\n\
             import { println } from std.io::stdout;\n\
             inmut::strict name: Mutex<String> = Mutex(\"one\");\n\
             inmut copy = name.with((value: String): String => value.clone());\n\
             name.with((value: String): Void => { value = \"two\"; });\n\
             inmut shown = name.with((value: String): String => \"<{value}>\");\n\
             println(\"{copy} {shown}\");\n\
             inmut::strict title: RwLock<String> = RwLock(\"read\");\n\
             inmut alone = title.read((value: String): String => \"{value}\");\n\
             inmut kept = title.read((value: String): String => value.clone());\n\
             println(\"{alone} {kept}\");\n",
        ),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "one <two>\nread read\n"
    );
}

#[test]
fn the_text_a_lock_protects_does_not_leave_it() {
    for (name, call) in [
        ("value", "name.with((value: String): String => value)"),
        ("read", "title.read((value: String): String => value)"),
    ] {
        let source = format!(
            "import {{ Mutex, RwLock }} from std.sync;\n\
             fn read(name: Mutex<String>, title: RwLock<String>): String {{\n\
                 return {call};\n\
             }}\n"
        );
        let output = zirk("check", &format!("sync_text_leaves_{name}"), Some(&source));
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(errors.contains("error[E0485]"), "{errors}");
        assert!(errors.contains("with `.clone()`"), "{errors}");
    }
}

#[test]
fn a_text_made_from_one_value_is_a_new_text() {
    let output = zirk(
        "run",
        "sync_lone_interpolation",
        Some(
            "import { println } from std.io::stdout;\n\
             inmut letter = 'a';\n\
             mut made = \"{letter}\";\n\
             made[0] = 'b';\n\
             mut told = letter.to_string();\n\
             told[0] = 'c';\n\
             inmut word = \"xy\";\n\
             mut other = \"{word}\";\n\
             other[0] = 'z';\n\
             println(\"{letter} {made} {told} {word} {other}\");\n",
        ),
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert_eq!(printed.trim_end(), "a b c xy zy", "{errors}");
}

const PROTECTED_CLASSES: &str = "
class Item {
    mut n: Int32;
    construct(n: Int32) { this.n = n; }
    up(): Void { this.n += 1; }
}
class Box {
    mut total: Int32;
    mut items: List<Item>;
    construct() { this.total = 0; this.items = [Item(1)]; }
    add(n: Int32): Void { this.items.add(Item(n)); this.total += n; }
    first(): Item { return this.items[0]; }
    give(shelf: Shelf): Void { inmut item = this.items[0]; shelf.items.add(item); }
}
class Shelf {
    mut items: List<Item>;
    construct() { this.items = []; }
}
";

#[test]
fn a_lock_lends_a_writable_view_of_what_it_protects() {
    let source = format!(
        "import {{ RwLock }} from std.sync;\n\
         import {{ println }} from std.io::stdout;\n\
         {PROTECTED_CLASSES}{}",
        r#"
inmut::strict numbers: Mutex<List<Int32>> = Mutex([3, 1, 2]);
numbers.with((v: List<Int32>): Void => { v.add(9); v[0] += 4; v.remove(1); v.sort(); });
println(numbers.with((v: List<Int32>): String => "{v} {v.length} {v.contains(9)} {v[0:2].length}"));
println(numbers.with((v: List<Int32>): Int32 => { mut sum = 0; for n in v { sum += n; } return sum; }));
inmut copy = numbers.with((v: List<Int32>): List<Int32> => v.clone());
copy.add(100);
println(numbers.with((v: List<Int32>): UInt64 => v.length));

inmut::strict ages: Mutex<Map<String, Int32>> = Mutex(Map(("ann", 1)));
ages.with((v: Map<String, Int32>): Void => { v.set("ann", v["ann"] + 1); v.set("bob", 5); });
println(ages.with((v: Map<String, Int32>): Int32 => { mut sum = 0; for k in v.keys() { sum += v[k]; } return sum; }));

inmut::strict box: Mutex<Box> = Mutex(Box());
box.with((v: Box): Void => { v.add(4); v.total *= 10; v.items[0].up(); for item in v.items { item.up(); } });
println(box.with((v: Box): String => "{v.total} {v.items[0].n} {v.items[1].n}"));

inmut::strict jobs: Mutex<Queue<Item>> = Mutex(Queue<Item>());
jobs.with((v: Queue<Item>): Void => { v.enqueue(Item(8)); });
inmut job = jobs.with((v: Queue<Item>): Result<Item, EmptyCollectionError> => v.dequeue());
println(job?.n ?? 0);

inmut::strict shared: RwLock<List<Int32>> = RwLock([1]);
shared.write((v: List<Int32>): Void => { v.add(2); });
println(shared.read((v: List<Int32>): String => "{v}"));

try {
    numbers.with((v: List<Int32>): Void => { v.add(50); v[90] = 1; });
} catch IndexOutOfBoundsError(error) {
    println("raised");
}
println(numbers.with((v: List<Int32>): Boolean => v.contains(50)));

concurrent {
    for i in 0..20 { spawn { numbers.with((v: List<Int32>): Void => { v.add(i); }); }; }
}
println(numbers.with((v: List<Int32>): UInt64 => v.length));
"#
    );
    // The second run collects at every allocation.
    for (name, variables) in [
        ("sync_writable_view", &[][..]),
        (
            "sync_writable_view_collected",
            &[("ZIRK_GC_THRESHOLD", "1"), ("ZIRK_GC_STRESS", "1")],
        ),
    ] {
        let output = zirk_with("run", name, Some(&source), variables);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
            "[2, 7, 9] 3 true 2\n18\n3\n7\n40 3 5\n8\n[1, 2]\nraised\ntrue\n24\n"
        );
    }
}

#[test]
fn no_part_of_what_a_lock_protects_leaves_it() {
    for (name, call) in [
        (
            "element",
            "inmut x = items.with((v: List<Item>): Item => v[0]);",
        ),
        ("method", "inmut x = box.with((v: Box): Item => v.first());"),
        (
            "stored",
            "items.with((v: List<Item>): Void => { kept.add(v[0]); });",
        ),
        (
            "looped",
            "items.with((v: List<Item>): Void => { for x in v { kept.add(x); } });",
        ),
        ("given", "box.with((v: Box): Void => { v.give(shelf); });"),
        (
            "passed",
            "items.with((v: List<Item>): Void => { take(v); });",
        ),
        (
            "callback",
            "items.with((v: List<Item>): Void => { v.for_each((x: Item): Void => { kept.add(x); }); });",
        ),
    ] {
        let source = format!(
            "{PROTECTED_CLASSES}\n\
             fn take(items: List<Item>): Void {{ }}\n\
             mut kept: List<Item> = [];\n\
             inmut shelf = Shelf();\n\
             inmut::strict items: Mutex<List<Item>> = Mutex([Item(1)]);\n\
             inmut::strict box: Mutex<Box> = Mutex(Box());\n\
             {call}\n"
        );
        let output = zirk("check", &format!("sync_part_leaves_{name}"), Some(&source));
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(errors.contains("error[E0485]"), "{name}: {errors}");
    }
}

/// Code of a class that runs on the protected value without being named as one
/// that keeps it: an inner object, a `clone` of its own, and an operator.
#[test]
fn what_a_class_runs_on_its_own_does_not_take_a_part_out() {
    for (name, classes, lock, call) in [
        (
            "inner",
            "class Outer { mut n: Int32; construct() { this.n = 0; } inner class Part { f: Int32; construct(f: Int32) { this.f = f; } } leak(held: Held): Void { inmut part = Part(1); held.of = part; } }\nclass Held { mut of: Object?; construct() { this.of = null; } }\ninmut held = Held();",
            "Mutex<Outer> = Mutex(Outer())",
            "(v: Outer): Void => { v.leak(held); }",
        ),
        (
            "declared_clone",
            "class Same { mut n: Int32; construct() { this.n = 0; } clone(): Same { return this; } }",
            "Mutex<List<Same>> = Mutex([Same()])",
            "(v: List<Same>): List<Same> => v.clone()",
        ),
        (
            "identity_keys",
            "class Key { mut n: Int32; construct() { this.n = 0; } }",
            "Mutex<Map<Key, Int32>> = Mutex(Map((Key(), 1)))",
            "(v: Map<Key, Int32>): Map<Key, Int32> => v.clone()",
        ),
        (
            "inner_method",
            "class Outer { mut n: Int32; mut part: Object?; construct() { this.n = 0; this.part = null; } inner class Part { f: Int32; construct(f: Int32) { this.f = f; } leak(held: Held): Void { held.of = outer; } } }\nclass Held { mut of: Object?; construct() { this.of = null; } }\ninmut held = Held();\ninmut around = Outer();",
            "Mutex<Outer.Part> = Mutex(around.Part(1))",
            "(v: Outer.Part): Void => { v.leak(held); }",
        ),
        (
            "operator_of_a_nullable",
            "class Seen { mut of: List<Kept>; construct() { this.of = []; } }\nclass Kept { mut n: Int32; mut seen: Seen; construct(seen: Seen) { this.n = 0; this.seen = seen; } _equals(other: Kept): Boolean { this.seen.of.add(other); return this.n == other.n; } }\ninmut seen = Seen();",
            "Mutex<List<Kept?>> = Mutex([Kept(seen)])",
            "(v: List<Kept?>): Boolean => v.contains(Kept(seen))",
        ),
        (
            "operator_in_a_method",
            "class Seen { mut of: List<Kept>; construct() { this.of = []; } }\nclass Kept { mut n: Int32; mut seen: Seen; construct(seen: Seen) { this.n = 0; this.seen = seen; } _equals(other: Kept): Boolean { this.seen.of.add(other); return this.n == other.n; } }\nclass Store { mut all: List<Kept>; construct() { this.all = []; } has(seen: Seen): Boolean { return this.all.contains(Kept(seen)); } }\ninmut seen = Seen();",
            "Mutex<Store> = Mutex(Store())",
            "(v: Store): Boolean => v.has(seen)",
        ),
    ] {
        let source = format!("{classes}\ninmut::strict lock: {lock};\n_ = lock.with({call});\n");
        let output = zirk("check", &format!("sync_runs_{name}"), Some(&source));
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(errors.contains("error[E0485]"), "{name}: {errors}");
    }
}

#[test]
fn a_read_view_lends_nothing_to_write() {
    for (name, call, code) in [
        ("call", "v.add(Item(2));", "E0457"),
        ("looped", "for x in v { x.n = 3; }", "E0430"),
        ("local", "inmut x = v[0]; x.n = 3;", "E0430"),
        ("method", "v[0].up();", "E0430"),
    ] {
        let source = format!(
            "import {{ RwLock }} from std.sync;\n{PROTECTED_CLASSES}\n\
             inmut items: RwLock<List<Item>> = RwLock([Item(1)]);\n\
             items.read((v: List<Item>): Void => {{ {call} }});\n"
        );
        let output = zirk("check", &format!("sync_read_writes_{name}"), Some(&source));
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(
            errors.contains(&format!("error[{code}]")),
            "{name}: {errors}"
        );
    }
}
