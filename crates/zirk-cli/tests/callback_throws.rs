//! A collection operation throws what the function it is given declares. Every
//! operation that takes a function is listed here; one the bundled pipeline
//! adds without a row fails `the_table_lists_every_pipeline_operation`.

use std::path::{Path, PathBuf};
use std::process::Command;

const PRELUDE: &str = r#"import { List, Set, Map } from std.collections;
import { RwLock, Once } from std.sync;
class Bad implements Throwable { message(): String { return "b"; } code(): String { return "B"; } cause(): Error? { return null; } stack_trace(): StackTrace { return StackTrace(); } }
fn one(x: Int32): Int32 throws Bad { throw Bad(); }
fn yes(x: Int32): Boolean throws Bad { throw Bad(); }
fn sink(x: Int32): Void throws Bad { throw Bad(); }
fn add(a: Int32, b: Int32): Int32 throws Bad { throw Bad(); }
fn many(x: Int32): List<Int32> throws Bad { throw Bad(); }
fn nothing(): Int32 throws Bad { throw Bad(); }
"#;

/// Operations of arrays, lists and ranges; the sorts do not apply to ranges.
const SEQUENCE: &[(&str, &str)] = &[
    ("map", "map(one)"),
    ("filter", "filter(yes)"),
    ("for_each", "for_each(sink)"),
    ("reduce", "reduce(0, add)"),
    ("reduce_ordered", "reduce_ordered(0, add)"),
    ("any", "any(yes)"),
    ("all", "all(yes)"),
    ("find", "find(yes)"),
    ("position", "position(yes)"),
    ("flat_map", "flat_map(many)"),
];
const SORTS: &[(&str, &str)] = &[("sort_by", "sort_by(add)"), ("sort_with", "sort_with(add)")];
const ITERATOR: &[(&str, &str)] = &[
    ("map", "map(one)"),
    ("filter", "filter(yes)"),
    ("flat_map", "flat_map(many)"),
    ("take_while", "take_while(yes)"),
    ("skip_while", "skip_while(yes)"),
    ("inspect", "inspect(sink)"),
    ("for_each", "for_each(sink)"),
    ("reduce", "reduce(add)"),
    ("fold", "reduce(0, add)"),
    ("find", "find(yes)"),
    ("position", "position(yes)"),
    ("any", "any(yes)"),
    ("all", "all(yes)"),
    ("partition", "partition(yes)"),
    ("group_by", "group_by(one)"),
];

const LIST: &str = "mut c: List<Int32> = [1, 2];";
const SHARED: &str = "inmut::strict c: List<Int32> = [1, 2];";
const SET: &str = "mut c: Set<Int32> = Set(); c.add(1);";
const MAP: &str = "mut c: Map<Int32, Int32> = Map((1, 2));";
const MUTEX: &str = "inmut::strict m: Mutex<Int32> = Mutex(0);";
const RWLOCK: &str = "inmut::strict m: RwLock<Int32> = RwLock(0);";
const ONCE: &str = "inmut::strict m: Once<Int32> = Once();";

/// `(row, declarations, call)`; a row is `<family>_<operation>`.
fn table() -> Vec<(String, &'static str, String)> {
    let mut rows = Vec::new();
    for (family, declaration) in [
        ("list", LIST),
        ("array", "mut c: Array<Int32> = [1, 2];"),
        ("range", "inmut c = 0..3;"),
    ] {
        let sorts: &[(&str, &str)] = if family == "range" { &[] } else { SORTS };
        for (name, call) in SEQUENCE.iter().chain(sorts) {
            rows.push((format!("{family}_{name}"), declaration, format!("c.{call}")));
        }
    }
    for (name, call) in ITERATOR {
        rows.push((format!("iter_{name}"), LIST, format!("c.iterator().{call}")));
    }
    for (row, declaration, call) in [
        ("set_filter", SET, "c.filter(yes)"),
        ("set_map", SET, "c.map(one)"),
        (
            "map_filter",
            MAP,
            "c.filter((k: Int32, v: Int32): Boolean => yes(k))",
        ),
        (
            "map_map_values",
            MAP,
            "c.map_values((k: Int32, v: Int32): Int32 => one(v))",
        ),
        (
            "map_get_or_insert_with",
            MAP,
            "c.get_or_insert_with(3, (): Int32 => one(1))",
        ),
        ("parallel_map", SHARED, "c.parallel.map(one)"),
        ("parallel_for_each", SHARED, "c.parallel.for_each(sink)"),
        (
            "parallel_reduce",
            SHARED,
            "c.parallel.reduce(0, (a: Int32, b: Int32): Int32 => a + one(b))",
        ),
        (
            "parallel_each",
            SHARED,
            "Parallel.each(c, (x: Int32): Int32 => one(x))",
        ),
        (
            "concurrent_each",
            SHARED,
            "Concurrent.each(c, (x: Int32): Int32 => one(x))",
        ),
        // The other built-ins that run a function for their caller.
        ("thread_run", LIST, "Thread.run((): Int32 => one(1))"),
        ("thread_run_named", LIST, "Thread.run(nothing)"),
        (
            "concurrent_protect",
            LIST,
            "Concurrent.protect((): Void => { sink(1); })",
        ),
        (
            "mutex_with",
            MUTEX,
            "m.with((v: Int32): Void => { sink(v); })",
        ),
        (
            "rwlock_read",
            RWLOCK,
            "m.read((v: Int32): Void => { sink(v); })",
        ),
        (
            "rwlock_write",
            RWLOCK,
            "m.write((v: Int32): Void => { sink(v); })",
        ),
        (
            "once_init",
            ONCE,
            "m.get_or_init((): Int32 => one(1), (v: Int32): Void => { })",
        ),
        (
            "once_read",
            ONCE,
            "m.get_or_init((): Int32 => 1, (v: Int32): Void => { sink(v); })",
        ),
    ] {
        rows.push((row.to_string(), declaration, call.to_string()));
    }
    rows
}

#[test]
fn every_operation_requires_the_callback_errors_at_its_call() {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("zirk-callback-throws-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("working directory");
    let mut wrong = Vec::new();
    for (row, declaration, call) in table() {
        let source = format!("{PRELUDE}fn go(): Void {{ {declaration} {call}; }}\n");
        std::fs::write(dir.join(format!("{row}.zrk")), source).expect("write the program");
        let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .arg("check")
            .arg(format!("{row}.zrk"))
            .current_dir(&dir)
            .output()
            .expect("run the compiler");
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.matches("error[").count() != 1
            || !stderr.contains("error[E0434]")
            || !stderr.contains("it throws what its callback throws")
        {
            wrong.push(format!("{row}: {stderr}"));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_table_lists_every_pipeline_operation() {
    let pipeline =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../stdlib/std/collections/pipeline.zrk");
    let source = std::fs::read_to_string(pipeline).expect("the bundled pipeline");
    let rows: Vec<String> = table().into_iter().map(|row| row.0).collect();
    let mut seen = 0;
    for line in source.lines() {
        let Some(declaration) = line.strip_prefix("fn __zirk_") else {
            continue;
        };
        if !declaration.contains(": Fn(") {
            continue;
        }
        let name = declaration
            .split(['<', '('])
            .next()
            .expect("a function name")
            // Variants by the kind of the second sequence share a row.
            .trim_end_matches("_list")
            .trim_end_matches("_array");
        // The helper the sorts share.
        if name == "merge_sorted" {
            continue;
        }
        seen += 1;
        assert!(
            rows.iter().any(|row| row == name),
            "`{name}` takes a function: add a row for it"
        );
    }
    assert!(seen > 20, "the pipeline declarations were not found");
}
