//! Loops that search an array by one comparison a turn, up to a bound, go
//! through blocks of elements in an optimized build. Each shape, with a bound
//! or without one, is compared with a loop that does the same and is left
//! alone, over arrays of every length from 0 to 40.
//!
//! Arithmetic raises rather than hand out a `NaN`, but JSON5 parses one, so
//! the arrays of `Float` elements hold a few and are searched for one too: a
//! block ends at it, and the loop says what follows.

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

fn program() -> String {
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
    for (t, ty) in TYPES.iter().enumerate() {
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
    }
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
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("block_scan");
    std::fs::create_dir_all(&directory).expect("create the directory");
    std::fs::write(directory.join("scan.zrk"), program()).expect("write the program");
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
