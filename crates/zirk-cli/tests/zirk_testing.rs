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
fn a_failed_equality_shows_what_the_values_hold() {
    let report = run(&sample("assertions_content.zrk"));
    for expected in [
        "expected { label: two, x: 2 }, actual { label: <Null>, x: 1 }",
        "expected Path(name: p, steps: 2), actual Dot(at: { label: <Null>, x: 1 })",
        "actual Empty",
        "actual { key: <redacted>, user: ana }",
        "actual { a: { b: { c: ... } } }",
        "[1, 2, 3, 4, 5, 6, 7, 8, ...]; first difference at position 9: expected 99, actual 10",
        "; expected length 2, actual length 11",
        "first difference at position 1: expected { label: <Null>, x: 1 }",
        "done",
    ] {
        assert!(report.contains(expected), "no `{expected}` in\n{report}");
    }
    assert!(!report.contains("hunter2"), "{report}");
}

#[test]
fn describing_an_enum_does_not_import_it() {
    let shapes = "share enum Shape { Empty, Dot(x: Int32) }\n\
                  share fn dot(): Shape { return Shape.Dot(1); }\n";
    let uses = "import { assert, AssertionError } from std.testing;\n\
                import { stdout } from std.io;\n\
                import { dot } from \"./shapes\";\n\
                try { assert.is_null(dot()); }\n\
                catch AssertionError(e) { stdout.println(e.actual()); }\n";
    let directory = fixture(
        "enum-import",
        &[
            ("shapes.zrk", shapes),
            ("main.zrk", uses),
            ("later.zrk", &format!("{uses}inmut other = Shape.Empty;\n")),
        ],
    );

    let report = run(&directory.join("main.zrk"));
    assert!(report.contains("Dot(x: 1)"), "{report}");

    let (accepted, errors) = check(&directory, "later.zrk");
    assert!(!accepted, "`Shape` was never imported:\n{errors}");
    assert!(errors.contains("Shape"), "{errors}");
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn a_snapshot_of_a_value_without_text_is_a_compile_error() {
    let directory = fixture(
        "snapshot-record",
        &[(
            "a.spec.zrk",
            "import { expect } from std.testing;\n\
             type P = { x: Int32 };\n\
             enum E { D(at: P) }\n\
             @test\n\
             fn s(): Void { inmut p: P = { x: 1 }; expect(E.D(p)).to_match_snapshot(); }\n",
        )],
    );
    let (accepted, errors) = check(&directory, "a.spec.zrk");
    assert!(!accepted);
    assert!(
        errors.contains("has no text to store in a snapshot"),
        "{errors}"
    );
    let _ = std::fs::remove_dir_all(directory);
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
assert.snapshot("x");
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
        "`assert` has no assertion `snapshot`",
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
    mut end = 5;
    stdout.println(values[0:end].length);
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
        "fatal error: slice bounds out of range",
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
            ("later.spec.zrk", "@test\nfn plain(): Void { }\n"),
        ],
    );
    let (status, report) = zirk_test(&directory, &[]);
    assert_eq!(status, 2, "{report}");
    assert!(report.contains("`missing` is not declared"), "{report}");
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

/// The cases of a JSON report with the text of their failure.
#[cfg(unix)]
fn failures(report: &str) -> Vec<(String, String)> {
    let report: serde_json::Value = serde_json::from_str(report).expect("a JSON report");
    report["files"]
        .as_array()
        .expect("files")
        .iter()
        .flat_map(|file| file["cases"].as_array().expect("cases"))
        .map(|case| {
            (
                case["name"].as_str().expect("a name").to_string(),
                case["failure"]["message"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
            )
        })
        .collect()
}

#[cfg(unix)]
#[test]
fn fixtures_hooks_and_cases_run_in_their_order() {
    let source = std::fs::read_to_string(sample("lifecycle.zrk")).expect("read sample");
    let directory = fixture("lifecycle", &[("life.spec.zrk", &source)]);
    let (status, report) = zirk_test(&directory, &["--report", "json"]);
    assert_eq!(status, 1, "{report}");
    let expected = [
        ("releases_in_reverse", "failed"),
        ("Stack > works", "failed"),
        ("Stack > again", "passed"),
        ("adds (2, 2, 4)", "passed"),
        ("adds (3, 4, 7)", "passed"),
        ("adds (1, 1, 3)", "failed"),
        ("repeated (\"a\")", "passed"),
        ("repeated (\"a\") #2", "passed"),
    ]
    .map(|(name, status)| (name.to_string(), status.to_string()));
    assert_eq!(statuses(&report), expected, "{report}");

    let parsed: serde_json::Value = serde_json::from_str(&report).expect("a JSON report");
    let output = |case: usize| {
        parsed["files"][0]["cases"][case]["stdout"]
            .as_str()
            .expect("output")
            .to_string()
    };
    assert_eq!(
        output(0),
        "open first\nuses first\nopen second\nbody second\nclose second\nclose first\n"
    );
    // One suite object, set up once and prepared before each case.
    assert_eq!(output(1), "before_each A+\nworks\nafter_each\n");
    assert_eq!(output(2), "before_each A++\nagain\nafter_each\n");

    let (_, report) = zirk_test(&directory, &["--tag", "math", "--report", "json"]);
    assert_eq!(statuses(&report).len(), 3, "{report}");
    // A seed keeps the cases of a suite together: it is set up once.
    for seed in ["1", "2", "3", "4"] {
        let (_, report) = zirk_test(&directory, &["--seed", seed, "--report", "json"]);
        assert_eq!(statuses(&report), expected, "seed {seed}: {report}");
    }
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(unix)]
#[test]
fn a_failing_or_crashing_hook_ends_what_depends_on_it_once() {
    let source = r#"
import { assert } from std.testing;

@suite
class Broken {
    @before_all start() { assert.is_true(false); }
    @test one() { }
    @test two() { }
}

@suite
class Crashing {
    @before_all start() {
        mut values: Array<Int32> = [1];
        mut end = 3;
        inmut part = values[0:end];
    }
    @test one() { }
    @test two() { }
}

@suite
class Spinning {
    @before_each prepare(): Result<Void, String> { return Error("not prepared"); }
    @test one() { }
    @after_each cleanup(): Result<Void, String> { return Error("not cleaned"); }
    @after_all stop() { assert.is_true(false); }
}

@suite
class Dies {
    @test one() { }
    @test two() {
        mut values: Array<Int32> = [1];
        mut end = 3;
        inmut part = values[0:end];
    }
    @test three() { }
    @before_all start() { }
}

@test
fn after(): Void { }
"#;
    let directory = fixture("hooks", &[("h.spec.zrk", source)]);
    let (status, report) = zirk_test(&directory, &["--report", "json"]);
    assert_eq!(status, 1, "{report}");
    let expected = [
        ("Broken > one", "failed"),
        ("Broken > two", "failed"),
        ("Crashing > one", "crashed"),
        ("Crashing > two", "crashed"),
        ("Spinning > one", "failed"),
        ("Dies > one", "passed"),
        ("Dies > two", "crashed"),
        ("Dies > three", "passed"),
        ("after", "passed"),
    ]
    .map(|(name, status)| (name.to_string(), status.to_string()));
    assert_eq!(statuses(&report), expected, "{report}");
    let failures = failures(&report);
    assert!(
        failures[1]
            .1
            .starts_with("`@before_all` of suite `Broken` failed: uncaught"),
        "{report}"
    );
    assert!(failures[2].1.contains("status 70"), "{report}");
    assert_eq!(
        failures[4].1,
        "returned Error: not prepared\ncleanup failed: returned Error: not cleaned"
    );
    assert!(
        report.contains("`@after_all` of suite `Spinning` failed"),
        "{report}"
    );
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(unix)]
#[test]
fn snapshots_change_only_with_the_flag() {
    let source = |second: &str| {
        format!(
            "import {{ expect }} from std.testing;\n\
             @test\nfn renders(): Void {{\n    expect(\"one\\ntwo\").to_match_snapshot();\n    expect({second}).to_match_snapshot();\n}}\n\
             @test(name: \"a/b\")\nfn named(): Void {{ expect(1).to_match_snapshot(); }}\n"
        )
    };
    let directory = fixture("snapshots", &[("s.spec.zrk", &source("42"))]);
    let folder = directory.join("snapshots/s.spec.zrk");

    let (status, report) = zirk_test(&directory, &[]);
    assert_eq!(status, 1, "{report}");
    assert!(report.contains("does not exist"), "{report}");
    assert!(!directory.join("snapshots").exists());

    let (status, report) = zirk_test(&directory, &["--update-snapshots"]);
    assert_eq!(status, 1, "{report}");
    assert!(report.contains("cannot name a snapshot"), "{report}");
    assert!(
        report.contains("snapshot written: snapshots/s.spec.zrk/renders.snap"),
        "{report}"
    );
    assert_eq!(
        std::fs::read(folder.join("renders.snap")).expect("written"),
        b"one\ntwo"
    );
    assert_eq!(
        std::fs::read(folder.join("renders.2.snap")).expect("written"),
        b"42"
    );

    std::fs::write(directory.join("s.spec.zrk"), source("43")).expect("write");
    let (status, report) = zirk_test(&directory, &[]);
    assert_eq!(status, 1, "{report}");
    assert!(report.contains("expected: 42"), "{report}");
    assert!(report.contains("actual: 43"), "{report}");
    assert!(report.contains("s.spec.zrk:5:5"), "{report}");
    assert_eq!(
        std::fs::read(folder.join("renders.2.snap")).expect("kept"),
        b"42"
    );

    let _ = zirk_test(&directory, &["--update-snapshots"]);
    assert_eq!(
        std::fs::read(folder.join("renders.2.snap")).expect("updated"),
        b"43"
    );
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(unix)]
#[test]
fn declarations_the_runner_cannot_follow_are_compile_errors() {
    let source = r#"
import { assert } from std.testing;

@fixture
fn one(): Int32 { return 1; }
@fixture
fn other(): Int32 { return 2; }
@fixture
fn loops(value: String): String { return value; }

@test
fn missing(value: Float64): Void { }
@test
fn ambiguous(value: Int32): Void { }
@test
fn cyclic(value: String): Void { }
@test(cases: [(1, 2)])
fn arity(a: Int32, b: Int32, c: Int32): Void { }
@test
fn hidden_result() { return Error("lost"); }

@suite
class Twice {
    construct(value: Int32) { }
    @before_each first() { }
    @before_each second() { }
    @after_all hook(value: Int32) { }
}
"#;
    let directory = fixture("declarations", &[("d.spec.zrk", source)]);
    let (passed, diagnostics) = check(&directory, "d.spec.zrk");
    assert!(!passed, "{diagnostics}");
    for text in [
        "no `@fixture` in this file produces `Float64`",
        "several fixtures produce `Int32`",
        "needs itself",
        "each case is a tuple of 3 values",
        "`hidden_result` cannot be a test",
        "`Twice` cannot be a suite",
        "`@before_each` is declared twice",
        "`hook` cannot be a hook",
    ] {
        assert!(diagnostics.contains(text), "no `{text}` in\n{diagnostics}");
    }
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(unix)]
#[test]
fn zirk_bench_measures_work_the_optimizer_keeps() {
    let source = r#"
import { Bench } from std.testing;

fn scramble(rounds: Int32): Int64 {
    mut state: Int64 = 1;
    mut round = 0;
    while round < rounds {
        state = (state ^ (state << 13)) ^ (state >> 7);
        round = round + 1;
    }
    return state;
}

@bench
fn few(bench: Bench): Void {
    inmut rounds = 10;
    bench.measure((): Int64 => scramble(rounds));
}

@bench
fn many(bench: Bench): Void {
    inmut rounds = 100000;
    bench.measure((): Int64 => scramble(rounds));
}

@bench
fn constant(bench: Bench): Void {
    bench.measure((): Int64 => scramble(100000));
}
"#;
    let directory = fixture("bench", &[("work.bench.zrk", source)]);
    let bench = |args: &[&str]| {
        orphans::end_programs_if_interrupted();
        let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .arg("bench")
            .args(args)
            .current_dir(&directory)
            .output()
            .expect("run zirk");
        (
            output.status.code().expect("an exit status"),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let (status, json, errors) = bench(&["--report", "json", "--samples", "7"]);
    assert_eq!(status, 0, "{json}{errors}");
    let report: serde_json::Value = serde_json::from_str(&json).expect("a JSON report");
    assert_eq!(report["environment"]["profile"], "release");
    let median = |case: usize| {
        let benchmark = &report["benchmarks"][case];
        assert_eq!(benchmark["samples"], 7, "{json}");
        benchmark["median_ns"].as_f64().expect("a median")
    };
    assert!(median(1) > median(0) * 100.0, "{json}");
    assert!(median(2) > median(0) * 100.0, "{json}");

    std::fs::write(directory.join("base.json"), &json).expect("write");
    let (status, output, errors) = bench(&["--baseline", "base.json", "--samples", "5"]);
    assert_eq!(status, 0, "{output}{errors}");
    assert!(output.contains("few: "), "{output}");

    let other = json.replace("\"profile\": \"release\"", "\"profile\": \"other\"");
    std::fs::write(directory.join("other.json"), other).expect("write");
    let (status, _, errors) = bench(&["--baseline", "other.json"]);
    assert_eq!(status, 2, "{errors}");
    assert!(errors.contains("different build or machine"), "{errors}");
    assert!(!directory.join("build").exists());
    let _ = std::fs::remove_dir_all(directory);
}
