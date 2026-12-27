//! `std.testing`, the testing decorators and `zirk test`.

use std::path::{Path, PathBuf};
use std::process::Command;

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
    assert!(
        report.contains("expected (<redacted>, 1), actual (<redacted>, 1)"),
        "{report}"
    );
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
fn same<T>(a: T, b: T): Void { assert.equal(a, b); }
assert.equal([1, 2], [1, 2]);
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
        "`T` cannot be asserted equal",
        "`Array<Int32>` cannot be asserted equal",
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
