//! Loops that search an array by one comparison a turn, up to a bound, go
//! through blocks of elements in an optimized build. Each shape, with a bound
//! or without one, is compared with a loop that does the same and is left
//! alone, over arrays of every length from 0 to 40.
//!
//! Arithmetic raises rather than hand out a `NaN`, but JSON5 parses one, so
//! the arrays of `Float` elements hold a few and are searched for one too: a
//! block ends at it, and the loop says what follows.
//!
//! A recursive function with such a scan gets a second copy that scans in
//! blocks, taken for an array whose sample says it holds values in no order.
//! Its searches and a sort are compared the same way, over arrays that take
//! either copy.

use std::fmt::Write;
use std::path::PathBuf;
use std::process::Command;

const TYPES: [&str; 6] = ["Int8", "UInt16", "Int32", "UInt64", "Float32", "Float64"];
const OPS: [(&str, &str); 6] = [
    ("eq", "=="),
    ("ne", "!="),
    ("lt", "<"),
    ("le", "<="),
    ("gt", ">"),
    ("ge", ">="),
];
const PIVOT: u32 = 5;
/// The element value written as a `NaN`.
const NAN: u32 = 0;
const LENGTHS: usize = 41;

fn literal(ty: &str, value: u32) -> String {
    if value == NAN {
        format!("nan{ty}()")
    } else if ty == "Float32" {
        format!("{value}.0f as Float32")
    } else if ty == "Float64" {
        format!("{value}.0f")
    } else {
        value.to_string()
    }
}

/// The body of a search of `shape` from `s`, with `extra` written in each
/// turn. It returns the index it ends at, or less than -1000 the index that
/// was outside.
fn search(name: &str, ty: &str, shape: usize, op: &str, extra: &str, after: &str) -> String {
    // Odd shapes go down.
    let step = if shape.is_multiple_of(2) {
        "i = i + 1;"
    } else {
        "i = i - 1;"
    };
    let body = match shape {
        // Up and down with no bound.
        0 | 1 => format!("while a[i] {op} x {{ {step} {extra} }} return i{after};"),
        2 => format!("while i < n && a[i] {op} x {{ {step} {extra} }} return i{after};"),
        3 => format!("while i >= n && a[i] {op} x {{ {step} {extra} }} return i{after};"),
        // The test that leaves the loop from inside it.
        4 => format!(
            "while i <= n {{ if a[i] {op} x {{ return i{after}; }} {step} {extra} }} return 500{after};"
        ),
        _ => format!(
            "while i > n {{ if !(a[i] {op} x) {{ break; }} {step} {extra} }} return i{after};"
        ),
    };
    format!(
        "fn {name}(a: Array<{ty}>, s: Int64, x: {ty}, n: Int64): Int64 {{\n\
         mut i: Int64 = s;\n\
         mut turns: Int64 = 0;\n\
         try {{ {body} }} catch IndexOutOfBoundsError(e) {{ return -1000 - i{after}; }}\n\
         }}\n"
    )
}

/// `t` is the position of `ty` among the types.
fn program(t: usize, ty: &str) -> String {
    let mut out = String::from(
        "import { stdout } from std.io;\n\
         import { JSON } from std.json;\n\
         fn nanFloat64(): Float64 {\n\
         try { return JSON.parse5(\"NaN\") as Float64; }\n\
         catch JsonConversionError(e) { stdout.println(\"no NaN\"); return 0.0f; }\n\
         }\n\
         fn nanFloat32(): Float32 { return nanFloat64() as Float32; }\n",
    );
    // A fixed sequence, so that a failure repeats.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut random = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    let mut calls = String::new();
    // Arrays that mostly hold one of three values, so that every operator
    // has long runs to pass.
    for length in 0..LENGTHS {
        let common = [2, PIVOT, 8][(length + t) % 3];
        let odd = 2 + random(3) * 8;
        let values: Vec<String> = (0..length)
            .map(|_| {
                let value = if ty.starts_with("Float") && random(24) == 0 {
                    NAN
                } else if random(odd) == 0 {
                    [2, PIVOT, 8][random(3) as usize]
                } else {
                    common
                };
                literal(ty, value)
            })
            .collect();
        writeln!(
            out,
            "fn make_{ty}_{length}(): Array<{ty}> {{ return [{}]; }}",
            values.join(", ")
        )
        .unwrap();
    }
    for (op_name, op) in OPS {
        for shape in 0..6 {
            let fast = format!("fast_{ty}_{op_name}_{shape}");
            let slow = format!("slow_{ty}_{op_name}_{shape}");
            out += &search(&fast, ty, shape, op, "", "");
            // Counting the turns keeps a loop from being a scan.
            out += &search(&slow, ty, shape, op, "turns = turns + 1;", " + turns * 0");
        }
    }
    writeln!(
        out,
        "fn run_{ty}(a: Array<{ty}>, length: Int64, x: {ty}): Int64 {{\n\
             mut wrong: Int64 = 0;\n\
             mut s: Int64 = -length - 1;\n\
             while s <= length {{",
    )
    .unwrap();
    for (op_name, _) in OPS {
        for shape in 0..6 {
            let bounds = match shape {
                0 | 1 => "[0]",
                2 | 4 => "[length, length - 3, 7]",
                _ => "[0, 3, -2]",
            };
            writeln!(
                    out,
                    "for n in {bounds} {{\n\
                     inmut got = fast_{ty}_{op_name}_{shape}(a, s, x, n);\n\
                     inmut want = slow_{ty}_{op_name}_{shape}(a, s, x, n);\n\
                     if got != want {{\n\
                     stdout.println(\"{ty} {op_name} {shape} length {{length}} from {{s}} to {{n}}: {{got}}, not {{want}}\");\n\
                     wrong = wrong + 1;\n\
                     }}\n\
                     }}"
                )
                .unwrap();
        }
    }
    out += "s = s + 1;\n}\nreturn wrong;\n}\n";
    for length in 0..LENGTHS {
        writeln!(
            calls,
            "wrong = wrong + run_{ty}(make_{ty}_{length}(), {length}, {});",
            literal(ty, PIVOT)
        )
        .unwrap();
    }
    if ty.starts_with("Float") {
        writeln!(
            calls,
            "wrong = wrong + run_{ty}(make_{ty}_40(), 40, nan{ty}());"
        )
        .unwrap();
    }
    writeln!(
        out,
        "fn main(): Void {{\nmut wrong: Int64 = 0;\n{calls}stdout.println(\"wrong: {{wrong}}\");\n}}\nmain();"
    )
    .unwrap();
    out
}

/// The types a recursive function gets a copy in blocks for.
const WIDE: [&str; 6] = ["Int32", "UInt32", "Int64", "UInt64", "Float32", "Float64"];
/// Elements of each array, above the least that is sampled.
const LONG: u32 = 10_000;

/// A sort with two unbounded scans, and the same with its turns counted.
fn sort(name: &str, ty: &str, extra: &str) -> String {
    format!(
        "fn {name}(a: Array<{ty}>, low: Int64, high: Int64): Void {{\n\
         if low >= high {{ return; }}\n\
         inmut pivot: {ty} = a[(low + high) >> 1];\n\
         mut i: Int64 = low;\n\
         mut j: Int64 = high;\n\
         mut turns: Int64 = 0;\n\
         while i <= j {{\n\
         while a[i] < pivot {{ i = i + 1; {extra} }}\n\
         while a[j] > pivot {{ j = j - 1; {extra} }}\n\
         if i <= j {{\n\
         inmut swap: {ty} = a[i]; a[i] = a[j]; a[j] = swap;\n\
         i = i + 1; j = j - 1;\n\
         }}\n\
         }}\n\
         {name}(a, low, j);\n\
         {name}(a, i, high);\n\
         }}\n"
    )
}

/// A search inside a loop that goes on from where it ended, `depth` times, and
/// ends where the array does.
fn chase(name: &str, ty: &str, down: bool, op: &str, extra: &str, after: &str) -> String {
    let step = if down { "i = i - 1;" } else { "i = i + 1;" };
    format!(
        "fn {name}(a: Array<{ty}>, s: Int64, x: {ty}, depth: Int64): Int64 {{\n\
         mut i: Int64 = s;\n\
         mut turns: Int64 = 0;\n\
         for mut t: Int64 = 0; t < 2; t++ {{\n\
         try {{ while a[i] {op} x {{ {step} {extra} }} }}\n\
         catch IndexOutOfBoundsError(e) {{ return -1000 - i{after}; }}\n\
         {step}\n\
         }}\n\
         if depth == 0 {{ return i{after}; }}\n\
         return {name}(a, i, x, depth - 1);\n\
         }}\n"
    )
}

/// A recursive search that returns a `String` or throws one, whichever the
/// index it ends at says, and what a caller sees of it after allocating.
fn thrower(name: &str, extra: &str) -> String {
    format!(
        "fn {name}(a: Array<Int32>, s: Int64, x: Int32, depth: Int64): String throws InvalidArgumentError {{\n\
         mut i: Int64 = s;\n\
         mut turns: Int64 = 0;\n\
         for mut t: Int64 = 0; t < 1; t++ {{ while a[i] != x {{ i = i + 1; {extra} }} }}\n\
         if depth > 0 {{ return {name}(a, s, x, depth - 1); }}\n\
         if i % 2 == 0 {{ throw InvalidArgumentError(\"at \" + i.to_string()); }}\n\
         return \"found \" + i.to_string();\n\
         }}\n\
         fn outcome_{name}(a: Array<Int32>, x: Int32): String {{\n\
         try {{\n\
         inmut found: String = {name}(a, 0, x, 3);\n\
         for mut k: Int64 = 0; k < 20; k++ {{ inmut other: String = \"other \" + k.to_string(); }}\n\
         return found;\n\
         }} catch InvalidArgumentError(e) {{ return \"threw \" + e.message(); }}\n\
         }}\n"
    )
}

fn recursive_program(ty: &str) -> String {
    let mut out = String::from(
        "import { stdout } from std.io;\n\
         import { JSON } from std.json;\n\
         fn nanFloat64(): Float64 {\n\
         try { return JSON.parse5(\"NaN\") as Float64; }\n\
         catch JsonConversionError(e) { stdout.println(\"no NaN\"); return 0.0f; }\n\
         }\n\
         fn nanFloat32(): Float32 { return nanFloat64() as Float32; }\n",
    );
    let mut calls = String::new();
    // What a choice hands back: a managed value or an exception, over values
    // in no order and sorted ones.
    if ty == "Int32" {
        out += &thrower("fast_throw", "");
        out += &thrower("slow_throw", "turns = turns + 1;");
        calls.push_str(
            "for kind in [0, 1] {\n\
             inmut a: Array<Int32> = fill_Int32(kind);\n\
             for p in [0, 1, 2, 3, 33, 34, 5000, 9999] {\n\
             inmut got = outcome_fast_throw(a, a[p]);\n\
             inmut want = outcome_slow_throw(a, a[p]);\n\
             if got != want {\n\
             stdout.println(\"throw kind {kind} at {p}: {got}, not {want}\");\n\
             wrong = wrong + 1;\n\
             }\n\
             }\n\
             }\n",
        );
    }
    let convert = if ty.starts_with("Float") {
        format!("v as {ty}")
    } else {
        format!("{ty}(v)")
    };
    // Kinds: in no order, sorted, reversed, one value, two, sixteen, a
    // saw, and in no order with a `NaN` where the sample does not read.
    let nan = if ty.starts_with("Float") {
        format!("if kind == 7 && i % 156 == 100 {{ a[i] = nan{ty}(); }}\n")
    } else {
        String::new()
    };
    write!(
        out,
        "fn fill_{ty}(kind: Int64): Array<{ty}> {{\n\
             inmut a: Array<{ty}> = Array({LONG});\n\
             mut seed: Int64 = 42;\n\
             for mut i: Int64 = 0; i < {LONG}; i++ {{\n\
             seed = (seed * 16807) % 2147483647;\n\
             mut v: Int64 = seed % 1000000;\n\
             if kind == 1 {{ v = i; }}\n\
             if kind == 2 {{ v = {LONG} - i; }}\n\
             if kind == 3 {{ v = 7; }}\n\
             if kind == 4 {{ v = seed % 2; }}\n\
             if kind == 5 {{ v = seed % 16; }}\n\
             if kind == 6 {{ v = i % 8; }}\n\
             a[i] = {convert};\n\
             {nan}\
             }}\n\
             return a;\n\
             }}\n"
    )
    .unwrap();
    out += &sort(&format!("fast_sort_{ty}"), ty, "");
    out += &sort(&format!("slow_sort_{ty}"), ty, "turns = turns + 1;");
    for (op_name, op) in OPS {
        for (down, way) in [(false, "up"), (true, "down")] {
            let fast = format!("fast_{ty}_{op_name}_{way}");
            let slow = format!("slow_{ty}_{op_name}_{way}");
            out += &chase(&fast, ty, down, op, "", "");
            out += &chase(&slow, ty, down, op, "turns = turns + 1;", " + turns * 0");
            write!(
                    calls,
                    "for kind in [0, 3, 4, 7] {{\n\
                     inmut a: Array<{ty}> = fill_{ty}(kind);\n\
                     for s in [-2, 0, 1, 17, 5000, {LONG} - 40, {LONG} - 1, {LONG}] {{\n\
                     for p in [0, 33, 9999] {{\n\
                     inmut got = {fast}(a, s, a[p], 3);\n\
                     inmut want = {slow}(a, s, a[p], 3);\n\
                     if got != want {{\n\
                     stdout.println(\"{ty} {op_name} {way} kind {{kind}} from {{s}} at {{p}}: {{got}}, not {{want}}\");\n\
                     wrong = wrong + 1;\n\
                     }}\n\
                     }}\n\
                     }}\n\
                     }}\n"
                )
                .unwrap();
        }
    }
    // A `NaN` ends every scan of a sort, which then has no order to reach.
    write!(
        calls,
        "for kind in [0, 1, 2, 3, 4, 5, 6] {{\n\
             inmut fast: Array<{ty}> = fill_{ty}(kind);\n\
             inmut slow: Array<{ty}> = fill_{ty}(kind);\n\
             fast_sort_{ty}(fast, 0, {LONG} - 1);\n\
             slow_sort_{ty}(slow, 0, {LONG} - 1);\n\
             for mut i: Int64 = 0; i < {LONG}; i++ {{\n\
             if fast[i] != slow[i] {{ wrong = wrong + 1; }}\n\
             }}\n\
             }}\n"
    )
    .unwrap();
    writeln!(
        out,
        "fn main(): Void {{\nmut wrong: Int64 = 0;\n{calls}stdout.println(\"wrong: {{wrong}}\");\n}}\nmain();"
    )
    .unwrap();
    out
}

fn compiler() -> PathBuf {
    let exe = std::env::current_exe().expect("the test executable");
    let profile = exe
        .parent()
        .and_then(|deps| deps.parent())
        .expect("unexpected Cargo layout");
    profile.join(if cfg!(windows) { "zirk.exe" } else { "zirk" })
}

#[test]
fn a_scan_ends_where_the_plain_loop_does() {
    check(
        "block_scan",
        &std::array::from_fn::<_, 6, _>(|t| (TYPES[t], program(t, TYPES[t]))),
    );
}

#[test]
fn a_recursive_scan_ends_where_the_plain_loop_does() {
    check(
        "block_scan_recursive",
        &WIDE.map(|ty| (ty, recursive_program(ty))),
    );
}

/// Checks the programs of every type at once: one program for all of them
/// takes most of a minute to compile.
fn check(name: &str, programs: &[(&str, String)]) {
    std::thread::scope(|scope| {
        for (ty, source) in programs {
            scope.spawn(move || check_program(&format!("{name}_{ty}"), source));
        }
    });
}

/// Builds `source` optimized and expects it to report nothing wrong.
fn check_program(name: &str, source: &str) {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&directory).expect("create the directory");
    std::fs::write(directory.join("scan.zrk"), source).expect("write the program");
    let built = Command::new(compiler())
        .args(["build", "--release", "scan.zrk"])
        .current_dir(&directory)
        .output()
        .expect("run the compiler");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let ran =
        Command::new(
            directory
                .join("build")
                .join(if cfg!(windows) { "scan.exe" } else { "scan" }),
        )
        .output()
        .expect("run the program");
    let stdout = String::from_utf8_lossy(&ran.stdout);
    assert!(ran.status.success(), "{:?}: {stdout}", ran.status);
    assert_eq!(stdout.trim(), "wrong: 0");
}
