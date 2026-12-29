//! `std.reflect` type identity: both engines answer the same, and `type()`
//! never answers a type a value does not have.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpus/valid")
        .join(name)
}

fn workspace(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("working directory");
    dir
}

fn zirk(directory: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(args)
        .current_dir(directory)
        .env("HOME", directory)
        .env("LOCALAPPDATA", directory.join("AppData/Local"))
        .output()
        .expect("run zirk")
}

fn interpreter() -> PathBuf {
    if let Some(path) = std::env::var_os("ZIRK_REPRO") {
        return PathBuf::from(path);
    }
    let test = std::env::current_exe().expect("test executable path");
    let runner = test
        .parent()
        .and_then(Path::parent)
        .expect("Cargo test executable is under <profile>/deps")
        .join("examples")
        .join(format!("interp_repro{}", std::env::consts::EXE_SUFFIX));
    assert!(
        runner.is_file(),
        "build it with `cargo build -p zirk-browser --example interp_repro`"
    );
    runner
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn assert_both_engines(case: &str) {
    let dir = workspace(&format!("std_reflect_{case}"));
    let source = dir.join(format!("{case}.zrk"));
    std::fs::copy(corpus(&format!("{case}.zrk")), &source).expect("copy fixture");
    let expected = std::fs::read_to_string(corpus(&format!("{case}.out"))).expect("output");

    let native = zirk(&dir, &["run", source.to_str().expect("UTF-8 path")]);
    assert!(native.status.success(), "{}", text(&native.stderr));
    assert_eq!(text(&native.stdout), text(expected.as_bytes()));

    let interpreted = Command::new(interpreter())
        .arg(&source)
        .output()
        .expect("run interpreter harness");
    assert!(
        interpreted.status.success(),
        "{}",
        text(&interpreted.stderr)
    );
    let payload: String = text(&interpreted.stdout)
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with("[completion: ") && !line.starts_with("[diag "))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(payload, text(expected.as_bytes()));
}

#[test]
fn type_identity_is_the_same_in_both_engines() {
    assert_both_engines("type_identity");
}

#[test]
fn type_identity_of_a_value_seen_through_a_wider_type() {
    assert_both_engines("type_identity_runtime");
}

#[test]
fn a_value_that_may_hold_several_types_is_rejected() {
    let cases = [
        ("nullable", "fn f(value: Int32?): Void { value.type(); }\n"),
        (
            "union",
            "fn f(value: Int32 | String): Void { value.type(); }\n",
        ),
        ("dynamic", "fn f(value: Dynamic): Void { value.type(); }\n"),
        (
            "stringifiable",
            "import { Stringifiable } from std.io;\nfn f(value: Stringifiable): Void { value.type(); }\n",
        ),
    ];
    for (name, program) in cases {
        let dir = workspace(&format!("std_reflect_rejects_{name}"));
        std::fs::write(dir.join("main.zrk"), program).expect("write fixture");
        let output = zirk(&dir, &["check", "main.zrk"]);
        assert!(!output.status.success(), "{name} was accepted");
        assert!(
            text(&output.stderr).contains("needs a narrowed value"),
            "{name}: {}",
            text(&output.stderr)
        );
    }
}

/// The program has no name for a class a precompiled package keeps to itself,
/// so it stops instead of answering another type.
#[test]
fn a_class_from_a_precompiled_package_is_never_misnamed() {
    let root = workspace("std_reflect_precompiled");
    let package = root.join("pre");
    let app = root.join("app");
    std::fs::create_dir_all(package.join("src")).unwrap();
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        package.join(".zkinit"),
        "project { name: \"acme.pre\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
    )
    .unwrap();
    std::fs::write(
        package.join("src/package.zrk"),
        "package acme.pre;\nclass Hidden { }\nshare fn hidden(): Object { return Hidden(); }\n",
    )
    .unwrap();
    std::fs::write(
        app.join(".zkinit"),
        "project { name: \"reflect.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.pre: { from: \"path:../pre.zpkg\"; version: \"^1.0\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.zrk"),
        "import { hidden } from acme.pre;\nimport { stdout } from std.io;\nstdout.println(hidden().type().name);\n",
    )
    .unwrap();
    let ran = |dir: &Path, args: &[&str]| {
        let output = zirk(dir, args);
        assert!(output.status.success(), "{}", text(&output.stderr));
    };
    ran(&package, &["install"]);
    ran(&root, &["package", "create", "pre", "--output", "pre.zpkg"]);
    ran(&app, &["install"]);
    let output = zirk(&app, &["run", "."]);
    assert!(!output.status.success(), "{}", text(&output.stdout));
    assert_eq!(text(&output.stdout), "");
    assert!(
        text(&output.stderr).contains("no identity for the class"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_qualified_name_carries_the_package_and_the_module() {
    let root = workspace("std_reflect_project");
    std::fs::create_dir_all(root.join("src/domain")).unwrap();
    std::fs::write(
        root.join(".zkinit"),
        "project { name: \"shop.api\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\n",
    )
    .unwrap();
    std::fs::write(root.join("src/domain/user.zrk"), "share class User { }\n").unwrap();
    std::fs::write(
        root.join("src/main.zrk"),
        "import { User } from \"./domain/user\";\nimport { stdout } from std.io;\nstdout.println(User().type().qualified_name);\n",
    )
    .unwrap();
    let output = zirk(&root, &["run", "."]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "shop.api::domain.user::User\n");
}

/// A `Stringifiable` view of a number holds no type to answer with.
#[test]
fn a_boxed_scalar_is_never_misnamed() {
    let dir = workspace("std_reflect_boxed_scalar");
    std::fs::write(
        dir.join("main.zrk"),
        "import { stdout, Stringifiable } from std.io;\nimport { Type } from std.reflect;\nfn f(value: Stringifiable): Void {\n    inmut held: Object = value;\n    stdout.println(held.type().name);\n}\nfn main(): Void {\n    f(1);\n}\nmain();\n",
    )
    .unwrap();
    let native = zirk(&dir, &["run", "main.zrk"]);
    assert!(!native.status.success());
    assert_eq!(text(&native.stdout), "");
    assert!(
        text(&native.stderr).contains("no identity for the class"),
        "{}",
        text(&native.stderr)
    );
    let interpreted = Command::new(interpreter())
        .arg(dir.join("main.zrk"))
        .output()
        .expect("run interpreter harness");
    assert!(
        text(&interpreted.stdout).contains("no identity for the class"),
        "{}",
        text(&interpreted.stdout)
    );
}

fn assert_program(name: &str, program: &str, expected: &str) {
    let dir = workspace(&format!("std_reflect_{name}"));
    std::fs::write(dir.join("main.zrk"), program).expect("write fixture");
    let native = zirk(&dir, &["run", "main.zrk"]);
    assert!(native.status.success(), "{}", text(&native.stderr));
    assert_eq!(text(&native.stdout), expected);
    let interpreted = Command::new(interpreter())
        .arg(dir.join("main.zrk"))
        .output()
        .expect("run interpreter harness");
    let payload: String = text(&interpreted.stdout)
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with("[completion: ") && !line.starts_with("[diag "))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(payload, expected, "{}", text(&interpreted.stderr));
}

#[test]
fn two_local_classes_of_one_name_are_two_types() {
    assert_program(
        "local_classes",
        "import { stdout } from std.io;
fn first(): Object {
    class Local { }
    return Local();
}
fn second(): Object {
    class Local { }
    return Local();
}
fn main(): Void {
    stdout.println(first().type().name);
    stdout.println(second().type().name);
    stdout.println(first().type() == first().type());
    stdout.println(first().type() == second().type());
    stdout.println(first().type().is(second().type()));
}
main();
",
        "Local\nLocal\ntrue\nfalse\nfalse\n",
    );
}

/// The standard library's names give way to the program's.
#[test]
fn a_program_may_declare_its_own_type_and_type_kind() {
    assert_program(
        "own_type",
        "import { stdout } from std.io;
class Type { }
enum TypeKind { Own }
fn main(): Void {
    stdout.println(Int32.type().name);
    stdout.println(Type().type().name);
    stdout.println(TypeKind.type().name);
    stdout.println(Type().type() == Int32.type());
}
main();
",
        "Int32\nType\nTypeKind\nfalse\n",
    );
}

/// An enum of the program and one of a dependency may share their name.
#[test]
fn enums_of_one_name_in_two_packages_are_two_types() {
    let root = workspace("std_reflect_two_enums");
    std::fs::create_dir_all(root.join("dep/src")).unwrap();
    std::fs::create_dir_all(root.join("app/src")).unwrap();
    std::fs::write(
        root.join("dep/.zkinit"),
        "project { name: \"acme.dep\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("dep/src/package.zrk"),
        "package acme.dep;
import { Type } from std.reflect;
enum Status { On }
share fn status(): Type { return Status.type(); }
",
    )
    .unwrap();
    std::fs::write(
        root.join("app/.zkinit"),
        "project { name: \"two.enums\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.dep: { from: \"path:../dep\"; version: \"^1.0\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("app/src/main.zrk"),
        "import { status } from acme.dep;
import { stdout } from std.io;
enum Status { On }
stdout.println(Status.type().qualified_name);
stdout.println(status().qualified_name);
stdout.println(status().name);
stdout.println(status() == Status.type());
",
    )
    .unwrap();
    for directory in [root.join("dep"), root.join("app")] {
        let output = zirk(&directory, &["install"]);
        assert!(output.status.success(), "{}", text(&output.stderr));
    }
    let output = zirk(&root.join("app"), &["run", "."]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "two.enums::main::Status\nacme.dep::package::Status\nStatus\nfalse\n"
    );
}
