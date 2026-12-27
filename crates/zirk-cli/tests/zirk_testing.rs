//! `std.testing`, the testing decorators and `zirk test`.

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "common/orphans.rs"]
mod orphans;

fn fixture(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let directory =
        std::env::temp_dir().join(format!("zirk-testing-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    for (path, text) in files {
        let path = directory.join(path);
        std::fs::create_dir_all(path.parent().expect("a file has a parent")).expect("create");
        std::fs::write(path, text).expect("write fixture");
    }
    directory
}

fn check(directory: &Path, file: &str) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg("check")
        .arg(directory.join(file))
        .output()
        .expect("run zirk");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

const DECLARATIONS: &str = r#"
@test(name: "named", tags: ["a"], timeout: 2s)
fn first(): Void { }

@suite
class Group {
    @before_each prepare(): Void { }
    @test second(): Void { }
}
"#;

#[test]
fn testing_decorators_belong_to_test_files() {
    let directory = fixture(
        "decorators",
        &[
            ("a.spec.zrk", DECLARATIONS),
            ("plain.zrk", DECLARATIONS),
            ("importer.zrk", "import { first } from \"./a.spec\";\n"),
        ],
    );

    let (accepted, errors) = check(&directory, "a.spec.zrk");
    assert!(accepted, "{errors}");

    let (accepted, errors) = check(&directory, "plain.zrk");
    assert!(!accepted);
    assert!(errors.contains("E0540"), "{errors}");
    assert!(errors.contains("belongs in a `.spec.zrk` file"), "{errors}");

    let (accepted, errors) = check(&directory, "importer.zrk");
    assert!(!accepted);
    assert!(errors.contains("E0541"), "{errors}");
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn a_failed_assertion_needs_no_throws_declaration() {
    let directory = fixture(
        "assertion-error",
        &[(
            "a.zrk",
            "import { AssertionError } from std.testing;\n\
             fn fail(): Void { throw AssertionError(\"m\", \"l\", \"a\", \"e\"); }\n\
             try { fail(); } catch AssertionError(e) { }\n",
        )],
    );
    let (accepted, errors) = check(&directory, "a.zrk");
    assert!(accepted, "{errors}");
    let _ = std::fs::remove_dir_all(directory);
}

fn sample(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/testing")
        .join(name)
}

/// Builds and runs a program, returning its standard output.
fn run(path: &Path) -> String {
    orphans::end_programs_if_interrupted();
    // `zirk run` leaves its output in the directory it starts in.
    let name = path.file_stem().expect("a file name").to_string_lossy();
    let directory = fixture(&name, &[(".keep", "")]);
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg("run")
        .arg(path)
        .current_dir(&directory)
        .output()
        .expect("run zirk");
    let _ = std::fs::remove_dir_all(&directory);
    let stdout = String::from_utf8_lossy(&output.stdout).replace('\r', "");
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
}

#[test]
fn assertions_that_hold_are_silent() {
    assert_eq!(run(&sample("assertions_hold.zrk")), "all passed\n");
}

#[test]
fn a_failed_assertion_reports_its_values_and_its_own_line() {
    let path = sample("assertions_fail.zrk");
    let report = run(&path);
    let source = std::fs::read_to_string(&path).expect("read sample");
    // The line of the first occurrence of `text`, as the report writes it.
    let at = |text: &str| {
        let line = source
            .lines()
            .position(|line| line.contains(text))
            .unwrap_or_else(|| panic!("`{text}` is in the sample"));
        format!("assertions_fail.zrk:{}:", line + 1)
    };
    let expectations = [
        (
            "assert.equal(2, 3)",
            "assert.equal failed: expected 3, actual 2",
        ),
        (
            "assert.equal(text",
            "assert.equal failed: expected \"abd\", actual abc",
        ),
        (
            "assert.not_equal(4, 4)",
            "expected a value other than 4, actual 4",
        ),
        ("assert.identical(box, other)", "expected the same instance"),
        (
            "assert.not_identical(box, box)",
            "expected two different instances",
        ),
        ("assert.is_true(1 > 2)", "the condition is false"),
        ("assert.is_false(true)", "the condition is true"),
        ("assert.is_null(present)", "expected null, actual 4"),
        (
            "assert.is_not_null(absent)",
            "expected a value, actual null",
        ),
        ("assert.contains([1, 2], 7)", "[1, 2] does not contain 7"),
        (
            "assert.contains(\"hello\"",
            "\"hello\" does not contain \"zz\"",
        ),
        ("assert.empty([1])", "expected length 0, actual 1"),
        ("assert.length(nothing, 2)", "expected length 2, actual 0"),
        (
            "assert.sequence_equal([1, 2, 3]",
            "expected [1, 5, 3], actual [1, 2, 3]",
        ),
        (
            "assert.sequence_equal([1], [1, 2])",
            "expected [1, 2], actual [1]",
        ),
        ("assert.approx(1.0", "expected 2 within 0.5, actual 1"),
        ("assert.is_ok(bad())", "expected Ok, actual Error: no"),
        ("assert.is_error(good())", "expected Error, actual Ok: 3"),
        ("(): Void => { }),", "expected `NotFound` to be thrown"),
        (
            "code: \"OTHER\"",
            "expected code \"OTHER\", actual NOT_FOUND",
        ),
        ("assert.equal(value, 100)", "expected 100, actual 1"),
        ("to_be_ok(4)", "expected Ok 4, actual Ok 3"),
    ];
    assert!(
        report.contains(&format!("{} of its checks failed", expectations.len())),
        "{report}"
    );
    for (written, failure) in expectations {
        let location = at(written);
        assert!(
            report
                .lines()
                .any(|line| line.contains(failure) && line.contains(&location)),
            "{written}: no `{failure}` at {location} in\n{report}"
        );
    }
}

#[test]
fn secrets_stay_redacted_in_assertion_failures() {
    let report = run(&sample("assertions_redact.zrk"));
    assert!(report.contains("actual (<redacted>, 1)"), "{report}");
    assert!(report.contains("actual <redacted>"), "{report}");
    assert!(!report.contains("hunter2"), "{report}");
}

#[test]
fn assertions_that_cannot_work_are_compile_errors() {
    let directory = fixture(
        "rejected",
        &[(
            "a.zrk",
            r#"import { assert, expect } from std.testing;
class Box { construct() { } }
fn same<T>(a: T, b: T): Void { assert.equal(a, b); }
same(Box(), Box());
inmut twice = (x: Int32): Int32 => x * 2;
assert.equal((twice, 1), (twice, 1));
assert.equal(1, "a");
assert.approx(1.0, 1.0);
assert.approx(1.0, 1.0, tolerance: -1.0);
expect(1);
assert.throws<Int32>((): Void => { });
"#,
        )],
    );
    let (accepted, errors) = check(&directory, "a.zrk");
    assert!(!accepted);
    for expected in [
        "`Box` does not define equality",
        "cannot be asserted equal",
        "cannot compare Int32 with String",
        "`tolerance:` must be given",
        "the tolerance is negative",
        "`expect` does nothing by itself",
        "`Int32` cannot be caught",
    ] {
        assert!(errors.contains(expected), "no `{expected}` in\n{errors}");
    }
    assert!(!errors.contains('$'), "{errors}");
    let _ = std::fs::remove_dir_all(directory);
}

/// Runs `zirk test` in `directory` and returns its status and output.
#[cfg(unix)]
fn zirk_test(directory: &Path, args: &[&str]) -> (i32, String) {
    orphans::end_programs_if_interrupted();
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg("test")
        .args(args)
        .current_dir(directory)
        .output()
        .expect("run zirk");
    (
        output.status.code().expect("an exit status"),
        String::from_utf8(output.stdout).expect("UTF-8 report")
            + &String::from_utf8_lossy(&output.stderr),
    )
}

#[cfg(unix)]
const PASSING: &str = r#"
import { assert } from std.testing;
import { stdout } from std.io;

@test
fn adds(): Void {
    stdout.println("printed by adds");
    assert.equal(1 + 1, 2);
}

@test(name: "returns ok", tags: ["result"])
fn ok(): Result<Void, String> { return Ok(nothing()); }

fn nothing(): Void { }
"#;

#[cfg(unix)]
const FAILING: &str = r#"
import { assert } from std.testing;
import { Environment, EnvironmentError } from std.environment;
import { stdout, stderr } from std.io;

@test
fn mismatch(): Void {
    stdout.println("before failing");
    stderr.println("on stderr");
    assert.equal(2 + 2, 5);
}

@test
fn error(): Result<Void, String> { return Error("went wrong"); }

@test
fn denied(): Result<Void, EnvironmentError> {
    match Environment.require("HOME") {
        Result.Ok(value) => { }
        Result.Error(error) => { return Error(error); }
    }
    return Ok(nothing());
}

fn nothing(): Void { }

@test
fn denial_then_failure(): Void {
    assert.is_error(Environment.require("HOME"));
    assert.equal(1, 2);
}

@test
fn handles_denial(): Void { assert.is_error(Environment.require("HOME")); }
"#;

#[cfg(unix)]
const CRASHING: &str = r#"
import { stdout } from std.io;

@test
fn first(): Void { }

@test
fn index(): Void {
    stdout.println("about to crash");
    mut values: Array<Int32> = [1, 2];
    mut index = 5;
    stdout.println(values[index]);
}

@test(timeout: 500ms)
fn spins(): Void {
    stdout.println("spinning");
    loop { }
}

@test
fn last(): Void { }
"#;

/// The status of each case of a JSON report, in report order.
#[cfg(unix)]
fn statuses(report: &str) -> Vec<(String, String)> {
    let report: serde_json::Value = serde_json::from_str(report).expect("a JSON report");
    report["files"]
        .as_array()
        .expect("files")
        .iter()
        .flat_map(|file| file["cases"].as_array().expect("cases"))
        .map(|case| {
            let text = |key: &str| case[key].as_str().expect("a string").to_string();
            (text("name"), text("status"))
        })
        .collect()
}

#[cfg(unix)]
#[test]
fn zirk_test_reports_passes_failures_crashes_and_timeouts() {
    let directory = fixture(
        "runner",
        &[
            ("a.spec.zrk", PASSING),
            ("b.spec.zrk", FAILING),
            ("nested/c.spec.zrk", CRASHING),
        ],
    );

    let (status, report) = zirk_test(&directory, &["--report", "json", "--jobs", "3"]);
    assert_eq!(status, 1, "{report}");
    let expected = [
        ("adds", "passed"),
        ("returns ok", "passed"),
        ("mismatch", "failed"),
        ("error", "failed"),
        ("denied", "permission_denied"),
        ("denial_then_failure", "failed"),
        ("handles_denial", "passed"),
        ("first", "passed"),
        ("index", "crashed"),
        ("spins", "timed_out"),
        // The program is started again for what had not run.
        ("last", "passed"),
    ]
    .map(|(name, status)| (name.to_string(), status.to_string()));
    assert_eq!(statuses(&report), expected, "{report}");

    let (status, report) = zirk_test(&directory, &[]);
    assert_eq!(status, 1, "{report}");
    for text in [
        "assert.equal failed: expected 5, actual 4",
        "b.spec.zrk:10:5",
        "before failing",
        "on stderr",
        "returned Error: went wrong",
        "denied: environment.read HOME",
        "fatal error: index out of bounds",
        "about to crash",
        "spinning",
        "11 selected of 11: 5 passed, 3 failed, 1 denied, 1 crashed, 1 timed out, 0 file errors",
    ] {
        assert!(report.contains(text), "no `{text}` in\n{report}");
    }
    // Output belongs to the case that printed it; a passing one shows none.
    assert!(!report.contains("printed by adds"), "{report}");

    let (_, report) = zirk_test(&directory, &["--report", "junit", "--file", "b.spec.zrk"]);
    assert!(
        report.contains("tests=\"5\" failures=\"4\" errors=\"0\""),
        "{report}"
    );

    // No build output is left in the project.
    assert!(!directory.join("build").exists());
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(unix)]
#[test]
fn zirk_test_selects_by_file_tag_and_seed() {
    let directory = fixture(
        "selection",
        &[
            ("a.spec.zrk", PASSING),
            ("test/b.e2e.zrk", "@e2e\nfn boundary(): Void { }\n"),
        ],
    );
    let names = |args: &[&str]| {
        let mut args = args.to_vec();
        args.extend(["--report", "json"]);
        let (status, report) = zirk_test(&directory, &args);
        assert_eq!(status, 0, "{report}");
        statuses(&report)
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&[]), ["adds", "returns ok", "boundary"]);
    assert_eq!(names(&["--unit"]), ["adds", "returns ok"]);
    assert_eq!(names(&["--e2e"]), ["boundary"]);
    assert_eq!(names(&["--file", "test/b.e2e.zrk"]), ["boundary"]);
    assert_eq!(names(&["--tag", "result"]), ["returns ok"]);
    // Order of execution may change; the report keeps declaration order.
    assert_eq!(names(&["--seed", "7", "--unit"]), ["adds", "returns ok"]);

    let (status, report) = zirk_test(&directory, &["--tag", "absent"]);
    assert_eq!(status, 0, "{report}");
    assert!(report.contains("no tests selected (3 found)"), "{report}");
    let (status, report) = zirk_test(&directory, &["--jobs", "0"]);
    assert_eq!(status, 2, "{report}");
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(unix)]
#[test]
fn zirk_test_says_what_it_could_not_run() {
    let directory = fixture(
        "invalid",
        &[
            ("broken.spec.zrk", "@test\nfn a(): Void { missing(); }\n"),
            (
                "later.spec.zrk",
                "@suite\nclass S { @test works(): Void { } }\n\
                 @test\nfn needs(value: Int32): Void { }\n\
                 @test\nfn plain(): Void { }\n",
            ),
        ],
    );
    let (status, report) = zirk_test(&directory, &[]);
    assert_eq!(status, 2, "{report}");
    assert!(report.contains("`missing` is not declared"), "{report}");
    assert!(report.contains("`needs` was not run"), "{report}");
    assert!(report.contains("`@suite` is not supported yet"), "{report}");
    assert!(report.contains("passed plain"), "{report}");
    assert!(!report.contains("$test"), "{report}");
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn an_assertion_with_many_checks_does_not_disturb_the_next_one() {
    let checks = "    (): Void => assert.equal(1, 1),\n".repeat(1000);
    let source = format!(
        "import {{ assert, AssertionError }} from std.testing;\n\
         import {{ stdout }} from std.io;\n\
         assert.all([\n{checks}]);\n\
         assert.equal(\"left\", \"left\");\n\
         try {{\n    assert.equal(\"a\", \"b\");\n}} catch AssertionError(e) {{\n\
             stdout.println(e.actual() + \" \" + e.expected());\n}}\n"
    );
    let directory = fixture("many-checks", &[("many.spec.zrk", &source)]);
    assert_eq!(run(&directory.join("many.spec.zrk")), "\"a\" \"b\"\n");
    let _ = std::fs::remove_dir_all(directory);
}
