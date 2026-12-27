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
