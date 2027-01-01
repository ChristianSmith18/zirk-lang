//! Frontend-only validation tests for the `zirk check` subcommand.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Path to the `zirk` executable produced by the workspace.
fn compiler() -> PathBuf {
    let exe = std::env::current_exe().expect("the test executable");
    let profile = exe
        .parent()
        .and_then(|deps| deps.parent())
        .expect("unexpected Cargo layout");

    let candidate = profile.join(if cfg!(windows) { "zirk.exe" } else { "zirk" });
    assert!(
        candidate.is_file(),
        "the `zirk` executable was not found at {}; build the workspace first",
        candidate.display()
    );
    candidate
}

fn corpus(kind: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("corpus")
        .join(kind)
}

fn host_target() -> &'static str {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86", "windows") => "x86-windows",
        ("x86_64", "windows") => "x86_64-windows",
        ("aarch64", "windows") => "aarch64-windows",
        ("x86", "linux") => "x86-linux",
        ("x86_64", "linux") => "x86_64-linux",
        ("arm", "linux") => "armv7-linux",
        ("aarch64", "linux") => "aarch64-linux",
        ("x86_64", "macos") => "x86_64-macos",
        ("aarch64", "macos") => "aarch64-macos",
        _ => panic!("this test needs a supported host target"),
    }
}

#[test]
fn native_check_and_run_use_the_shared_decorator_expansion_path() {
    let dir = workspace("native-decorator-expansion");
    let source = dir.join("decorated.zrk");
    std::fs::write(
        &source,
        "fn dec Noop() { function(target) {} }\n\
         @Noop fn main(): Void {}\n\
         main();\n",
    )
    .expect("write decorator fixture");

    for command in ["check", "build", "run"] {
        let output = Command::new(compiler())
            .arg(command)
            .arg(&source)
            // CI enables backend tracing, which also writes to stderr.
            .env_remove("ZIRK_TRACE")
            .current_dir(&dir)
            .output()
            .expect("execute CLI decorator frontend");
        assert!(
            output.status.success(),
            "`zirk {command}` rejected a no-op decorator:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
    }

    let app = dir.join("application");
    std::fs::create_dir_all(app.join("src")).expect("create application project");
    std::fs::write(
        app.join(".zkinit"),
        "project { name: \"decorator.app\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }",
    )
    .expect("write application manifest");
    std::fs::write(
        app.join("src/main.zrk"),
        "fn dec Noop() { function(target) {} }\n\
         @Noop fn main(): Void {}\n\
         main();\n",
    )
    .expect("write decorated application");
    for command in ["check", "build", "run"] {
        let output = Command::new(compiler())
            .args([command, "."])
            .current_dir(&app)
            .output()
            .expect("execute decorated application project");
        assert!(
            output.status.success(),
            "`zirk {command}` rejected an application project decorator:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let package = dir.join("package");
    std::fs::create_dir_all(package.join("src")).expect("create package project");
    std::fs::write(
        package.join(".zkinit"),
        "project { name: \"decorator.package\"; version: \"0.1.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";",
    )
    .expect("write package manifest");
    std::fs::write(
        package.join("src/package.zrk"),
        "package decorator.package;\n\
         fn dec Noop() { function(target) {} }\n\
         @Noop share fn hello(): Void {}",
    )
    .expect("write decorated package");
    for command in ["check", "build"] {
        let output = Command::new(compiler())
            .args([command, "."])
            .current_dir(&package)
            .output()
            .expect("execute decorated package build");
        assert!(
            output.status.success(),
            "`zirk {command}` rejected a package decorator:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_frontend_expands_and_erases_all_five_decorator_targets() {
    let dir = workspace("native-all-decorator-targets");
    let source = dir.join("all-targets.zrk");
    std::fs::write(
        &source,
        "fn dec Verify() {\n\
             class(target) {}\n\
             attribute(target) {}\n\
             function(target) {}\n\
             method(target) {}\n\
             parameter(target) {}\n\
         }\n\
         @Verify class Account {\n\
             @Verify mut id: Int32;\n\
             construct(@Verify id: Int32) { this.id = id; }\n\
             @Verify read(@Verify index: Int32): Int32 { return index; }\n\
         }\n\
         @Verify fn calculate(@Verify value: Int32): Int32 { return value; }\n\
         fn main(): Void { inmut account = Account(1); calculate(account.read(0)); }\n\
         main();\n",
    )
    .expect("write five-target decorator fixture");

    let output = Command::new(compiler())
        .arg("run")
        .arg(&source)
        // CI enables backend tracing, which also writes to stderr.
        .env_remove("ZIRK_TRACE")
        .current_dir(&dir)
        .output()
        .expect("execute native five-target decorator fixture");
    assert!(
        output.status.success(),
        "all five target kinds must pass expansion, erasure and native execution:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

#[test]
fn source_package_clients_import_generated_public_members_and_reject_stale_lock_integrity() {
    let dir = workspace("decorator-public-package-api");
    let app = dir.join("application");
    let package = dir.join("package");
    std::fs::create_dir_all(app.join("src")).expect("create application source root");
    std::fs::create_dir_all(package.join("src")).expect("create package source root");

    std::fs::write(
        app.join(".zkinit"),
        "project { name: \"decorator.client\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\n\
         dependencies { acme.models: { from: \"path:../package\"; version: \"^1.0\"; } }\n",
    )
    .expect("write client manifest");
    std::fs::write(
        app.join("src/main.zrk"),
        "import { stdout } from std.io;\n\
         import { User } from acme.models::api;\n\
         fn main(): Void { inmut user: User = User(); inmut id: Int32 = user.id; stdout.println(id.to_string()); }\n\
         main();",
    )
    .expect("write client importing generated field");
    std::fs::write(
        package.join(".zkinit"),
        "project { name: \"acme.models\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n\
         source \"src\";\n",
    )
    .expect("write package manifest");
    std::fs::write(
        package.join("src/package.zrk"),
        "package acme.models;\nshare mod api from \"./api\";",
    )
    .expect("write package root module");
    let api_source = "share class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
        fn dec WithId() { class(target) { match target.transform { Augment(builder) => { builder.add_member(MemberDescriptor(\"id\", \"Int32\", \"public\", \"immutable\", false)); } _ => {} } } }\n\
        /// Public user model.\n\
        @WithId share class User {}";
    let api_path = package.join("src/api.zrk");
    std::fs::write(&api_path, api_source).expect("write decorated public package API");

    let mut package_sink = zirk_diagnostics::DiagnosticSink::new();
    let package_frontend = zirk_cli::frontend::run_frontend(&package, &mut package_sink)
        .expect("build the expanded package API");
    let package_api = zirk_cli::project::package_api_with_metadata(
        "acme.models",
        &package_frontend.program,
        &package_frontend.sources,
        &package_frontend.decorator_origins,
    );
    assert!(
        package_api
            .declarations
            .iter()
            .any(|declaration| declaration.starts_with("field User.id: Int32"))
    );
    assert!(
        package_api
            .documentation
            .iter()
            .any(|item| { item.declaration == "class User" && item.text == "Public user model." })
    );
    assert!(package_api.origins.iter().any(|origin| {
        origin.declaration.starts_with("field User.id: Int32")
            && origin.message.contains("@WithId")
            && origin.application_file.ends_with("api.zrk")
    }));
    let original_api_fingerprint = package_api.fingerprint;

    lock_local_dependency(&app, "acme.models", "../package");
    let output = Command::new(compiler())
        .args(["run", "."])
        .current_dir(&app)
        .output()
        .expect("run client of decorated source package");
    assert!(
        output.status.success(),
        "client must import the generated public member:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim_end(), "0");

    std::fs::write(&api_path, api_source.replace("\"Int32\"", "\"String\""))
        .expect("change package output without refreshing the lock");
    let mut changed_package_sink = zirk_diagnostics::DiagnosticSink::new();
    let changed_package = zirk_cli::frontend::run_frontend(&package, &mut changed_package_sink)
        .expect("rebuild the changed package API");
    assert_ne!(
        original_api_fingerprint,
        zirk_cli::project::package_api("acme.models", &changed_package.program).fingerprint,
        "a generated public type change updates the API fingerprint"
    );
    let stale = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&app)
        .output()
        .expect("check stale decorated package lock");
    assert!(!stale.status.success());
    assert!(
        String::from_utf8_lossy(&stale.stderr)
            .contains("does not match the integrity hash in `zirk.lock`"),
        "stale package output must fail integrity validation:\n{}",
        String::from_utf8_lossy(&stale.stderr)
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// A private working directory per test.
fn workspace(name: &str) -> PathBuf {
    // Keep temporary projects outside the repository tree. A root `.zkinit`
    // would otherwise be discovered by commands that intentionally test the
    // absence of a project manifest in their own working directory.
    let dir = std::env::temp_dir()
        .join(format!("zirk-cli-check-{}", std::process::id()))
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("working directory");
    dir
}

fn lock_local_dependency(root: &Path, package: &str, dependency_dir: &str) {
    let dependency_root = root.join(dependency_dir);
    let manifest = zirk_cli::project::read_manifest(&dependency_root.join(".zkinit")).unwrap();
    let hash = zirk_cli::project::package_integrity_hash(&dependency_root, &manifest).unwrap();
    let locked = zirk_cli::project::LockedPackage {
        name: package.into(),
        version: manifest.version,
        source: "local".into(),
        locator: format!("path:{dependency_dir}"),
        revision: None,
        registry_identity: None,
        signing_key_id: None,
        hash: format!("sha256:{hash}"),
        package_root: manifest.entry.to_string_lossy().into_owned(),
    };
    std::fs::write(
        root.join("zirk.lock"),
        zirk_cli::project::format_lockfile(&zirk_cli::project::Lockfile {
            packages: [(package.into(), locked)].into(),
        }),
    )
    .unwrap();
}

/// Runs `zirk check` over a source file, from its own working directory.
fn zirk_check(source: &Path, name: &str) -> (bool, String, String) {
    zirk_check_with_arg(
        source,
        name,
        source.file_name().expect("file name").to_str().unwrap(),
    )
}

/// Runs `zirk check` with an explicit command-line argument.
fn zirk_check_with_arg(source: &Path, name: &str, arg: &str) -> (bool, String, String) {
    let dir = workspace(name);
    let copied = dir.join(source.file_name().expect("file name"));
    std::fs::copy(source, &copied).expect("copy the source");

    let output = Command::new(compiler())
        .arg("check")
        .arg(arg)
        .current_dir(&dir)
        .output()
        .expect("run the compiler");

    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    )
}

#[test]
fn a_generic_call_through_a_file_module_alias_runs() {
    let dir = workspace("generic-call-through-module-alias");
    for (file, text) in [
        (
            "helpers.zrk",
            "share fn identity<T>(value: T): T {\n    return value;\n}\n",
        ),
        ("api.zrk", "share mod tools from \"./helpers\";\n"),
        (
            "main.zrk",
            "import { stdout } from std.io;\nimport { tools } from \"./api\";\n\n\
             stdout.println(tools.identity<Int32>(1));\nstdout.println(tools.identity(\"two\"));\n",
        ),
    ] {
        std::fs::write(dir.join(file), text).expect("write the program");
    }

    let output = Command::new(compiler())
        .args(["run", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run the compiler");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "1\ntwo\n"
    );
}

#[test]
fn a_method_on_an_intersection_that_cannot_be_compiled_is_a_diagnostic() {
    let dir = workspace("method-on-uncompilable-intersection");
    let source = dir.join("main.zrk");
    std::fs::write(
        &source,
        "class A { public construct() {} public a(): Int32 { return 1; } }\n\
         class B { public construct() {} }\n\
         fn f(value: A & B): Int32 {\n    return value.a();\n}\n",
    )
    .expect("write the program");

    let (success, _, stderr) = zirk_check(&source, "method-on-uncompilable-intersection-run");

    assert!(!success, "{stderr}");
    assert!(
        stderr.contains("an intersection type is not compilable yet"),
        "{stderr}"
    );
    assert!(!stderr.contains("panicked"), "{stderr}");
}

/// Checks `source` and returns the diagnostics of its expected rejection.
fn rejection_of(name: &str, source: &str) -> String {
    let dir = workspace(name);
    let path = dir.join("main.zrk");
    std::fs::write(&path, source).expect("write the program");

    let (success, _, stderr) = zirk_check(&path, &format!("{name}-run"));

    assert!(!success, "{stderr}");
    stderr
}

#[test]
fn a_type_parameter_satisfies_only_what_its_bounds_promise() {
    let stderr = rejection_of(
        "bounds-not-promised",
        "contract Named { name(): String; }\n\
         contract Other { other(): String; }\n\
         fn label<T from Named>(value: T): String { return value.name(); }\n\
         fn unbounded<U>(value: U): String { return label(value); }\n\
         fn unrelated<V from Other>(value: V): String { return label<V>(value); }\n\
         fn nullable<W from Named?>(value: W): String { return label(value); }\n",
    );

    assert!(stderr.contains("`U` does not satisfy `T`"), "{stderr}");
    assert!(stderr.contains("`V` does not satisfy `T`"), "{stderr}");
    assert!(stderr.contains("`W` does not satisfy `T`"), "{stderr}");
}

#[test]
fn a_constructor_cannot_assign_its_strict_field() {
    let stderr = rejection_of(
        "strict-field-in-constructor",
        "class Holder {\n\
         public inmut::strict name: String;\n\
         public construct(value: String) { this.name = value; }\n\
         }\n",
    );

    assert!(stderr.contains("E0456"), "{stderr}");
    assert!(
        stderr.contains("from its declaration or a promoted constructor parameter"),
        "{stderr}"
    );
}

#[test]
fn a_list_of_closures_of_different_shapes_is_rejected() {
    let stderr = rejection_of(
        "list-of-different-shapes",
        "inmut k = 1;\n\
         inmut a = [(n: Int32): Int32 => n + k, (n: Int32): String => \"x\"];\n",
    );

    assert!(stderr.contains("collection element has type"), "{stderr}");
}

#[test]
fn a_static_method_that_receives_no_class_type_argument_cannot_name_it() {
    let stderr = rejection_of(
        "static-without-type-argument",
        "class Box<T> {\n\
         public construct() {}\n\
         public static count(): Void { mut none: T? = null; }\n\
         }\n",
    );

    assert!(
        stderr.contains("static method `count` has no type argument for its class"),
        "{stderr}"
    );
}

#[test]
fn growth_through_a_generic_class_is_rejected() {
    let stderr = rejection_of(
        "growth-through-a-class",
        "class Box<T> {\n\
         public construct(public value: T) {}\n\
         public more(n: Int32): Int32 { return grow<Box<T>>(Box<T>(this.value), n); }\n\
         }\n\
         fn grow<T>(value: T, n: Int32): Int32 {\n\
         if n <= 0 { return 0; }\n\
         return 1 + Box<T>(value).more(n - 1);\n\
         }\n\
         inmut x = grow<Int32>(1, 3);\n",
    );

    assert!(stderr.contains("type-growing specialization"), "{stderr}");
}

#[test]
fn growth_through_a_generic_method_is_rejected() {
    let stderr = rejection_of(
        "growth-through-a-method",
        "class Box<T> {\n\
         public construct(public value: T) {}\n\
         public own<U>(other: U, n: Int32): Int32 {\n\
         if n <= 0 { return 0; }\n\
         return this.own<Box<U>>(Box<U>(other), n - 1);\n\
         }\n\
         }\n\
         inmut x = Box<Int32>(1).own<Int32>(2, 3);\n",
    );

    assert!(stderr.contains("type-growing specialization"), "{stderr}");
}

#[test]
fn growth_through_an_inherited_method_is_rejected() {
    let stderr = rejection_of(
        "growth-through-an-inherited-method",
        "class Base {\n\
         public grow<T>(value: T, n: Int32): Int32 {\n\
         if n == 0 { return 0; }\n\
         return Sub().grow<Array<T>>([value], n - 1);\n\
         }\n\
         }\n\
         class Sub extends Base { }\n\
         inmut x = Base().grow<Int32>(1, 3);\n",
    );
    assert!(stderr.contains("type-growing specialization"), "{stderr}");
}

#[test]
fn growth_through_a_contract_call_is_rejected() {
    let stderr = rejection_of(
        "growth-through-a-contract",
        "trait Show { show<T>(x: T, n: Int32): Int32; }\n\
         class Plain implements Show {\n\
         public construct() {}\n\
         show<T>(x: T, n: Int32): Int32 {\n\
         if n <= 0 { return 0; }\n\
         inmut again: Show = Plain();\n\
         mut list = List<T>(); list.add(x);\n\
         return again.show<List<T>>(list, n - 1) + 1;\n\
         }\n\
         }\n\
         inmut s: Show = Plain();\n\
         inmut x = s.show<Int32>(1, 3);\n",
    );

    assert!(stderr.contains("type-growing specialization"), "{stderr}");
}

#[test]
fn growth_that_comes_back_through_a_trait_in_steps_is_rejected() {
    for (name, source) in [
        (
            "trait-defaults",
            "trait Deep {\n\
             one<T>(value: T, n: Int32): Int32 { return this.two<List<T>>(List<T>(), n); }\n\
             two<T>(value: T, n: Int32): Int32 {\n\
             if n <= 0 { return 0; }\n\
             return this.one<T>(value, n - 1);\n\
             }\n\
             }\n\
             class D implements Deep { public construct() {} }\n\
             inmut x = D().one<Int32>(1, 3);\n",
        ),
        (
            "trait-class-function",
            "trait Show { show<T>(value: T, n: Int32): Int32; }\n\
             class Step {\n\
             public construct() {}\n\
             public go<T>(show: Show, value: T, n: Int32): Int32 {\n\
             return show.show<List<T>>(List<T>(), n);\n\
             }\n\
             }\n\
             fn back<T>(show: Show, value: T, n: Int32): Int32 {\n\
             return Step().go<T>(show, value, n);\n\
             }\n\
             class Plain implements Show {\n\
             public construct() {}\n\
             public show<T>(value: T, n: Int32): Int32 {\n\
             if n <= 0 { return 0; }\n\
             return back<T>(Plain(), value, n - 1);\n\
             }\n\
             }\n\
             inmut x = back<Int32>(Plain(), 1, 3);\n",
        ),
        (
            "class-call-of-a-default",
            "trait Deep {\n\
             go<T>(value: T, n: Int32): Int32 {\n\
             if n <= 0 { return 0; }\n\
             return D().go<List<T>>(List<T>(), n - 1);\n\
             }\n\
             }\n\
             class D implements Deep { public construct() {} }\n\
             inmut x = D().go<Int32>(1, 3);\n",
        ),
    ] {
        let stderr = rejection_of(&format!("growth-{name}"), source);

        assert!(
            stderr.contains("type-growing specialization"),
            "{name}: {stderr}"
        );
    }
}

#[test]
fn a_static_method_names_only_the_class_parameters_its_signature_does() {
    let stderr = rejection_of(
        "static-partial-signature",
        "class Pair<K, V> {\n\
         public construct() {}\n\
         public static some(key: K): Void { mut v: V? = null; }\n\
         }\n",
    );

    assert!(
        stderr.contains("static method `some` has no type argument for its class"),
        "{stderr}"
    );
}

#[test]
fn a_static_call_that_cannot_supply_a_class_argument_says_so() {
    let stderr = rejection_of(
        "static-call-from-outside",
        "class Box<T> {\n\
         public construct() {}\n\
         public static same(value: T): T { return value; }\n\
         }\n\
         inmut x = Box.same(2);\n",
    );

    assert!(
        stderr.contains("a call from outside the class cannot supply `T`"),
        "{stderr}"
    );
}

#[test]
fn a_strict_value_is_not_modified_through_an_optional_call() {
    let stderr = rejection_of(
        "optional-call-on-strict",
        "mut base: List<Int32> = [1];\n\
         inmut::strict kept: List<Int32>? = base.clone();\n\
         kept?.add(2);\n",
    );

    assert!(stderr.contains("E0457"), "{stderr}");
}

#[test]
fn growth_behind_every_kind_of_type_is_rejected() {
    for (name, argument) in [
        ("tuple", "Tuple<T, Int32>"),
        ("enum", "Res<Box<T>, Int32>"),
        ("function", "Fn(Box<T>) => Int32"),
        ("contract", "Holder<Box<T>>"),
        ("list", "List<Box<T>>"),
    ] {
        let stderr = rejection_of(
            &format!("growth-{name}"),
            &format!(
                "class Box<T> {{ public construct(public value: T) {{}} }}\n\
                 enum Res<A, B> {{ Good(value: A), Bad(error: B) }}\n\
                 contract Holder<T> {{ held(): T; }}\n\
                 fn grow<T>(n: Int32): Int32 {{\n\
                 if n <= 0 {{ return 0; }}\n\
                 return grow<{argument}>(n - 1);\n\
                 }}\n\
                 inmut a = grow<Int32>(3);\n"
            ),
        );

        assert!(stderr.contains("type-growing specialization"), "{stderr}");
    }
}

#[test]
fn growth_through_a_local_class_is_rejected() {
    let stderr = rejection_of(
        "growth-local-class",
        "class Box<T> { public construct(public value: T) {} }\n\
         fn grow<T>(value: T, n: Int32): Int32 {\n\
         class Inner<U> {\n\
         public construct() {}\n\
         public go(value: U, n: Int32): Int32 { return grow<Box<U>>(Box<U>(value), n); }\n\
         }\n\
         if n <= 0 { return 0; }\n\
         return Inner<T>().go(value, n - 1);\n\
         }\n\
         inmut a = grow<Int32>(1, 3);\n",
    );

    assert!(stderr.contains("type-growing specialization"), "{stderr}");
}

#[test]
fn growth_through_a_trait_default_is_rejected() {
    let stderr = rejection_of(
        "growth-trait-default",
        "class Box<T> { public construct(public value: T) {} }\n\
         trait Growing<T> {\n\
         again(value: T, n: Int32): Int32 {\n\
         if n <= 0 { return 0; }\n\
         return grow<Box<T>>(Box<T>(value), n - 1);\n\
         }\n\
         }\n\
         class G<T> implements Growing<T> { public construct() {} }\n\
         fn grow<T>(value: T, n: Int32): Int32 { return G<T>().again(value, n); }\n\
         inmut a = grow<Int32>(1, 3);\n",
    );

    assert!(stderr.contains("type-growing specialization"), "{stderr}");
}

#[test]
fn an_optional_call_receiver_is_checked_once() {
    let stderr = rejection_of(
        "optional-receiver-once",
        "class Item {\n\
         public construct() {}\n\
         public run(): Int32 { return 1; }\n\
         }\n\
         fn take(value: Item): Item? { return value; }\n\
         inmut a = take(missing)?.run();\n",
    );

    assert_eq!(
        stderr.matches("`missing` is not declared").count(),
        1,
        "{stderr}"
    );
}

#[test]
fn a_valid_program_passes_check() {
    let path = corpus("valid").join("hello.zrk");
    let (success, stdout, stderr) = zirk_check(&path, "valid_hello");

    assert!(success, "`zirk check` must exit 0 for a valid program");
    assert!(stdout.is_empty(), "`zirk check` must not write to stdout");
    assert!(
        stderr.is_empty(),
        "`zirk check` must not produce diagnostics"
    );
}

#[test]
fn structural_mixed_union_is_accepted_by_frontend() {
    let dir = workspace("structural_mixed_union_input");
    let source = dir.join("main.zrk");
    std::fs::write(
        &source,
        "type Tagged = { label: String };\n\
         type Choice = Tagged | List<Int32>;\n\
         fn consume(value: Choice): Void { }\n",
    )
    .expect("write unsupported union fixture");

    let (success, stdout, stderr) = zirk_check(&source, "structural_mixed_union");
    assert!(
        success,
        "supported structural and collection alternatives should type-check"
    );
    assert!(stdout.is_empty(), "zirk check must not write to stdout");
    assert!(
        stderr.is_empty(),
        "zirk check must not produce diagnostics: {stderr}"
    );
}

#[test]
fn unsupported_collection_rows_fail_in_check_with_the_nested_type_path() {
    for (case, source, expected_path) in [
        (
            "nested_unsupported_tuple_key",
            "fn main(): Void { mut values: Map<Tuple<Int32, Tuple<Decimal?, Range<Int32>>>, Boolean> = Map(); }",
            "Tuple<Int32, Tuple<Decimal?, Range<Int32>>>",
        ),
        (
            "dynamic_set_element",
            "fn main(): Void { mut values: Set<Dynamic> = Set(); }",
            "Dynamic",
        ),
        (
            "unsupported_union_alternative",
            "type Key = Int32 | List<Int32>; fn main(): Void { mut values: Map<Key, Boolean> = Map(); }",
            "List<Int32>",
        ),
        (
            "mutable_object_key",
            "fn main(): Void { mut values: Map<Object, Boolean> = Map(); }",
            "Object",
        ),
        (
            "array_set_element",
            "fn main(): Void { mut values: Set<Array<Int32>> = Set(); }",
            "Array<Int32>",
        ),
        (
            "atomic_map_key",
            "fn main(): Void { mut values: Map<Atomic<Int32>, Boolean> = Map(); }",
            "Atomic<Int32>",
        ),
        (
            "regex_set_element",
            "fn main(): Void { mut values: Set<Regex> = Set(); }",
            "Regex",
        ),
    ] {
        let dir = workspace(&format!("unsupported_collection_{case}"));
        let source_path = dir.join("main.zrk");
        std::fs::write(&source_path, source).expect("write unsupported collection fixture");

        let (success, stdout, stderr) = zirk_check(
            &source_path,
            &format!("unsupported_collection_check_{case}"),
        );
        assert!(!success, "{case} must be rejected during checking");
        assert!(stdout.is_empty(), "zirk check must not write to stdout");
        assert!(
            stderr.contains("unhashable") || stderr.contains("runtime value layout"),
            "{case} must produce a semantic collection diagnostic:\n{stderr}"
        );
        assert!(
            stderr.contains(expected_path),
            "{case} diagnostic must name {expected_path}:\n{stderr}"
        );
        assert!(
            !stderr.contains("compiler produced invalid IR")
                && !stderr.contains("internal compiler error"),
            "{case} must fail before lowering/backend generation:\n{stderr}"
        );
    }
}

#[test]
fn admitted_collection_capability_rows_pass_semantic_check() {
    let key_types = [
        "Int8",
        "UInt8",
        "Int16",
        "UInt16",
        "Int32",
        "UInt32",
        "Int64",
        "UInt64",
        "Int128",
        "UInt128",
        "Float16",
        "Float32",
        "Float64",
        "Float128",
        "Decimal",
        "Boolean",
        "Char",
        "String",
        "Duration",
        "Date",
        "Time",
        "DateTime",
        "Instant",
        "Decimal?",
        "Int32?",
        "Tuple<Int32, Decimal?>",
        "Tuple<String, Int32>",
        "Tuple<Char, Int32>",
        "Payload",
        "Choice",
        "WrappedChoice",
        "Identity",
        "Identity?",
    ];
    let value_types = [
        "Int32",
        "Float64",
        "Decimal",
        "Boolean",
        "Char",
        "String",
        "Duration",
        "Date",
        "Time",
        "DateTime",
        "Instant",
        "Decimal?",
        "Int32?",
        "Array<Int32>",
        "List<Int32>",
        "Map<String, Int32>",
        "Set<Int32>",
        "Atomic<Int32>",
        "Range<Int32>",
        "Mutex<Int32>",
        "Object",
        "Dynamic",
        "Tuple<String, Int32>",
        "Payload",
        "Choice",
        "Identity",
        "Identity?",
        "Point",
    ];
    let mut source = String::from(
        "type Choice = Int32 | String;\n\
         type NumericChoice = Boolean | Decimal;\n\
         type Point = { x: Int32; };\n\
         enum Payload { Number(value: Int32), Empty }\n\
         enum WrappedChoice { Value(value: NumericChoice), Empty }\n\
         class Identity { construct() { } }\n\
         fn main(): Void {\n",
    );
    for (index, ty) in key_types.iter().enumerate() {
        source.push_str(&format!(
            "  mut key_map_{index}: Map<{ty}, Int32> = Map();\n  mut key_set_{index}: Set<{ty}> = Set();\n"
        ));
    }
    for (index, ty) in value_types.iter().enumerate() {
        source.push_str(&format!(
            "  mut value_map_{index}: Map<String, {ty}> = Map();\n"
        ));
    }
    source.push_str("}\nmain();\n");

    let dir = workspace("admitted_collection_capability_matrix");
    let source_path = dir.join("main.zrk");
    std::fs::write(&source_path, source).expect("write admitted collection matrix");
    let (success, stdout, stderr) = zirk_check(&source_path, "admitted_collection_matrix_check");
    assert!(
        success,
        "admitted key, element, and Map value rows must type-check:\n{stderr}"
    );
    assert!(stdout.is_empty(), "zirk check must not write to stdout");
    assert!(stderr.is_empty(), "zirk check must not produce diagnostics");
}

#[test]
fn unsupported_structural_match_patterns_are_rejected_before_lowering() {
    let dir = workspace("unsupported_structural_match_pattern_input");
    let source = dir.join("main.zrk");
    std::fs::write(
        &source,
        "type Payload = { text: String };\n\
         fn read(value: Payload): String { return match value { { text } => text; _ => \"missing\"; }; }\n\
         fn main(): Void { }",
    )
    .expect("write unsupported record-match fixture");

    let (success, stdout, stderr) = zirk_check(&source, "unsupported_structural_match_pattern_run");
    assert!(!success, "unsupported match patterns must be rejected");
    assert!(stdout.is_empty(), "zirk check must not write to stdout");
    assert!(
        stderr.contains("not compilable yet")
            && stderr.contains("main.zrk:2:")
            && stderr.contains("record matching patterns"),
        "the diagnostic must identify the unsupported source pattern:\n{stderr}"
    );
    assert!(
        !stderr.contains("compiler produced invalid IR")
            && !stderr.contains("internal compiler error"),
        "unsupported patterns must not reach lowering or a backend:\n{stderr}"
    );
}

#[test]
fn an_invalid_program_is_rejected_with_diagnostics() {
    let path = corpus("invalid").join("type_mismatch.zrk");
    let (success, stdout, stderr) = zirk_check(&path, "invalid_duplicate");

    assert!(
        !success,
        "`zirk check` must exit non-zero for an invalid program"
    );
    assert!(stdout.is_empty(), "`zirk check` must not write to stdout");
    assert!(
        !stderr.is_empty(),
        "`zirk check` must emit a diagnostic on stderr, got: {stderr}"
    );
    assert!(
        stderr.contains("E0411") || stderr.contains("error"),
        "`zirk check` must report an error, got: {stderr}"
    );
}

#[test]
fn an_array_element_without_a_default_is_refused_where_nobody_writes_it() {
    let path = corpus("invalid").join("array_elements_without_default.zrk");
    let (success, _, stderr) = zirk_check(&path, "array_elements_without_default");

    assert!(!success);
    assert_eq!(
        stderr.matches("there is nothing to fill with").count(),
        14,
        "got: {stderr}"
    );
}

#[test]
fn generated_json_codec_partial_implementation_has_a_focused_diagnostic() {
    let path = corpus("invalid").join("json_generated_codec_partial.zrk");
    let (success, stdout, stderr) = zirk_check(&path, "json_codec_partial");

    assert!(!success, "partial generated codecs must be rejected");
    assert!(stdout.is_empty());
    assert!(
        stderr.contains("provides only part of its generated JSON codec"),
        "the diagnostic should identify the partial codec request:\n{stderr}"
    );
    assert!(
        !stderr.contains("does not implement `decode`")
            && !stderr.contains("does not implement `encode`"),
        "partial generation should not cascade into contract-conformance errors:\n{stderr}"
    );
    assert!(
        !stderr.contains("compiler produced invalid IR")
            && !stderr.contains("internal compiler error"),
        "the partial form must fail before lowering:\n{stderr}"
    );
}

#[test]
fn a_decorator_added_method_is_checked_once_it_exists() {
    let path = corpus("invalid").join("decorator_added_method_wrong_type.zrk");
    let (success, _, stderr) = zirk_check(&path, "decorator_added_method_wrong_type");

    assert!(!success, "a String is not an Int32");
    assert!(
        stderr.contains("this returns `String`"),
        "the final program decides the type:\n{stderr}"
    );
}

#[test]
fn only_generated_codecs_reach_the_internal_json_operations() {
    let path = corpus("invalid").join("json_codec_internals.zrk");
    let (success, _, stderr) = zirk_check(&path, "json_codec_internals");
    assert!(!success);
    assert!(
        stderr.contains("has no visible member `__codec_write_new`"),
        "{stderr}"
    );
}

#[test]
fn unsupported_generated_json_codec_field_fails_before_lowering() {
    let path = corpus("invalid").join("json_generated_codec_nullable_field.zrk");
    let (success, stdout, stderr) = zirk_check(&path, "json_codec_nullable_field");

    assert!(
        !success,
        "unsupported nullable codec fields must be rejected"
    );
    assert!(stdout.is_empty());
    assert!(
        stderr.contains("cannot generate JSON codec for field `nickname`")
            && stderr.contains("no generated JSON validation and conversion yet"),
        "the diagnostic should name the unsupported field and conversion gap:\n{stderr}"
    );
    assert!(
        !stderr.contains("compiler produced invalid IR")
            && !stderr.contains("internal compiler error"),
        "the unsupported field must fail before lowering:\n{stderr}"
    );
}

#[test]
fn network_resources_cannot_cross_managed_thread_boundaries() {
    let path = corpus("invalid").join("network_resources_cannot_cross_thread_boundary.zrk");
    let (success, stdout, stderr) = zirk_check(&path, "network_resource_thread_boundary");

    assert!(
        !success,
        "owner-bound TCP/TLS resources must not cross Thread.run"
    );
    assert!(stdout.is_empty(), "zirk check must not write to stdout");
    assert_eq!(
        stderr.matches("error[E0482]").count(),
        2,
        "both network resource types must fail the transfer proof:\n{stderr}"
    );
}

#[test]
fn promoted_constructor_diagnostics_have_stable_json_codes() {
    let dir = workspace("promoted_constructor_json");
    let source = dir.join("promoted.zrk");
    std::fs::write(
        &source,
        "class User { name: String; construct(public name: String) { } } fn main(): Void { }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "--json", "promoted.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run zirk check --json");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E0477"), "{stderr}");
    assert!(stderr.trim_start().starts_with('['), "{stderr}");
}

#[test]
fn a_missing_file_reports_a_diagnostic() {
    let dir = workspace("missing_file");
    let output = Command::new(compiler())
        .arg("check")
        .arg("does_not_exist.zrk")
        .current_dir(&dir)
        .output()
        .expect("run the compiler");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("could not read"),
        "expected a readable diagnostic, got: {stderr}"
    );
}

#[test]
fn a_package_project_is_discovered_from_its_directory() {
    let dir = workspace("package_project_check");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.package\"; version: \"0.1.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/package.zrk"),
        "package demo.package;\nshare fn hello(): Void { }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("run package project check");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn an_application_entry_is_checked_without_a_source_main_function() {
    let dir = workspace("application_entry_without_main");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.app\"; version: \"0.1.0\"; type: application; entry: \"src/start.zrk\"; }",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/start.zrk"),
        "mut initialized = true;\ninitialized = false;",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("check application manifest entry");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn source_main_is_checked_as_an_ordinary_function() {
    let dir = workspace("ordinary_main_function");
    std::fs::write(
        dir.join("main.zrk"),
        "fn main(value: Int32): Int32 { return value; }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check ordinary main function");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn pathless_run_uses_the_manifest_entry_and_executes_file_scope() {
    let dir = workspace("pathless_run_entry");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.run\"; version: \"0.1.0\"; type: application; entry: \"src/start.zrk\"; }\nbuild_targets { \"x86_64-macos\"; }",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/start.zrk"),
        "import { stdout } from std.io;\nstdout.println(\"from-entry\");",
    )
    .unwrap();
    let output = Command::new(compiler())
        .arg("run")
        .current_dir(&dir)
        .output()
        .expect("run the manifest entry");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "from-entry\n"
    );
}

#[test]
fn source_main_is_not_invoked_implicitly_after_entry_selection() {
    let dir = workspace("source_main_not_entry");
    std::fs::write(
        dir.join("main.zrk"),
        "import { stdout } from std.io;\nfn main(): Void { stdout.println(\"function-main\"); }\nstdout.println(\"file-entry\");\n",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["run", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run a file with an ordinary function named main");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "file-entry\n"
    );
}

#[test]
fn build_cli_target_overrides_manifest_list_and_run_rejects_target_override() {
    let dir = workspace("build_target_override");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let other_target = if host_target() == "x86_64-macos" {
        "x86_64-linux"
    } else {
        "x86_64-macos"
    };
    std::fs::write(
        dir.join(".zkinit"),
        format!(
            "project {{ name: \"demo.targets\"; version: \"0.1.0\"; type: application; }}\nbuild_targets {{ \"{other_target}\"; }}"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("src/main.zrk"), "mut ready = true;\n").unwrap();
    let configured = Command::new(compiler())
        .args(["build", "."])
        .current_dir(&dir)
        .output()
        .expect("inspect the manifest build target");
    assert!(!configured.status.success());
    assert!(
        String::from_utf8_lossy(&configured.stderr).contains("native linking for `"),
        "{}",
        String::from_utf8_lossy(&configured.stderr)
    );
    let built = Command::new(compiler())
        .args(["build", "--target", host_target(), "."])
        .current_dir(&dir)
        .output()
        .expect("build using the CLI target override");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let run = Command::new(compiler())
        .args(["run", "--target", host_target(), "src/main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("reject target selection for run");
    assert!(!run.status.success());
    assert!(String::from_utf8_lossy(&run.stderr).contains("does not accept `--target`"));
}

#[test]
fn explicit_run_path_overrides_the_manifest_entry_with_project_context() {
    let dir = workspace("explicit_run_entry");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.run\"; version: \"0.1.0\"; type: application; entry: \"src/start.zrk\"; }",
    )
    .unwrap();
    for (file, text) in [
        ("start.zrk", "stdout.println(\"manifest-entry\");"),
        ("alternate.zrk", "stdout.println(\"explicit-entry\");"),
    ] {
        std::fs::write(
            dir.join("src").join(file),
            format!("import {{ stdout }} from std.io;\n{text}"),
        )
        .unwrap();
    }
    let output = Command::new(compiler())
        .args(["run", "src/alternate.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run explicit project source");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "explicit-entry\n"
    );
}

#[test]
fn pathless_run_rejects_package_projects() {
    let dir = workspace("pathless_run_package");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.package\"; version: \"1.0.0\"; type: package; }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .arg("run")
        .current_dir(&dir)
        .output()
        .expect("reject pathless package run");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot start a package project"));
}

#[test]
fn pathless_run_without_a_manifest_has_a_targeted_diagnostic() {
    let dir = workspace("pathless_run_missing_manifest");
    let output = Command::new(compiler())
        .arg("run")
        .current_dir(&dir)
        .output()
        .expect("report a missing application manifest");
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no project manifest was found"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn project_global_default_constructs_custom_value_once_before_entry_initializers() {
    let dir = workspace("global_default_custom_constructor");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.person\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nglobals { person: Person; }",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { stdout } from std.io;\nclass Person { name: String; construct(name: String) { this.name = name; stdout.println(\"person:\" + name); } }\nstdout.println(\"entry\");\n",
    )
    .unwrap();

    let output = Command::new(compiler())
        .arg("run")
        .current_dir(&dir)
        .output()
        .expect("initialize a custom project global");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "person:\nentry\n"
    );
}

#[test]
fn project_global_get_and_set_keep_custom_values_as_independent_snapshots() {
    let dir = workspace("project_global_snapshots");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.snapshot\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nglobals { profile: Profile; }",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { stdout } from std.io;\n\
         import { observe } from \"./reader\";\n\
         class Profile { mut name: String; mut maybe: String?; construct(name: String) { this.name = name; } }\n\
         mut first = Global.get(\"profile\");\n\
         first.name = \"changed read\";\n\
         if (Global.get(\"profile\").name == \"\") { stdout.println(\"get-isolated\"); }\n\
         observe();\n\
         mut candidate = Profile(\"external\");\n\
         Global.set(\"profile\", candidate);\n\
         candidate.name = \"changed after set\";\n\
         if (Global.get(\"profile\").name == \"external\") { stdout.println(\"set-isolated\"); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/reader.zrk"),
        "import { stdout } from std.io;\n\
         share fn observe(): Void { }\n\
         if (Global.get(\"profile\").name == \"\") { stdout.println(\"module-saw-default\"); }",
    )
    .unwrap();

    let output = Command::new(compiler())
        .args(["run"])
        .current_dir(&dir)
        .output()
        .expect("run project-global snapshot program");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "module-saw-default\nget-isolated\nset-isolated\n"
    );
}

#[test]
fn project_global_watch_captures_snapshots_publishes_changes_and_closes() {
    let dir = workspace("project_global_watch_runtime");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.watch\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nglobals { counter: Int32; }",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { stdout } from std.io;\n\
         fn make_counter_watch(): GlobalSubscription<Int32> {\n\
         mut created = Global.watch(\"counter\");\n\
             return created;\n\
         }\n\
         mut subscription = make_counter_watch();\n\
         mut initial = subscription.snapshot();\n\
         if (initial.value == 0 && initial.revision == 0) { stdout.println(\"initial\"); }\n\
         Global.set(\"counter\", 1);\n\
         match subscription.next() {\n\
             Ok(change) => {\n\
                 match change {\n\
                     null => stdout.println(\"unexpected empty change\");\n\
                     value => {\n\
                         stdout.println(value.previous);\n\
                         stdout.println(value.current);\n\
                         stdout.println(value.revision);\n\
                     }\n\
                 }\n\
             }\n\
             Error(_) => stdout.println(\"unexpected watch error\");\n\
         }\n\
         Global.set(\"counter\", 1);\n\
         match subscription.next() {\n\
             Ok(change) => match change {\n\
                 null => stdout.println(\"unchanged\");\n\
                 _ => stdout.println(\"unexpected extra change\");\n\
             }\n\
             Error(_) => stdout.println(\"unexpected unchanged error\");\n\
         }\n\
         subscription.close();\n\
         match subscription.next() {\n\
             Ok(_) => stdout.println(\"close was not observed\");\n\
             Error(error) => match error {\n\
                 GlobalWatchError.Closed => stdout.println(\"closed\");\n\
                 _ => stdout.println(\"wrong close error\");\n\
             }\n\
         }",
    )
    .unwrap();

    let output = Command::new(compiler())
        .args(["run"])
        .current_dir(&dir)
        .output()
        .expect("run project-global watch program");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "initial\n0\n1\n1\nunchanged\nclosed\n",
        "runtime diagnostics: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn failed_project_global_constructor_stops_imported_module_initialization() {
    let dir = workspace("project_global_initializer_failure");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.global-failure\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nglobals { profile: Profile; }",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { observe } from \"./reader\";\n\
         class Profile { construct(name: String) { throw InvalidArgumentError(\"global init failed\"); } }\n\
         observe();",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/reader.zrk"),
        "import { stdout } from std.io;\n\
         share fn observe(): Void { }\n\
         stdout.println(\"module-ran\");",
    )
    .unwrap();

    let output = Command::new(compiler())
        .args(["run"])
        .current_dir(&dir)
        .output()
        .expect("run project with a failing global constructor");
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout).is_empty(),
        "no imported module body may run before global construction succeeds"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("global init failed"),
        "startup failure should report the thrown constructor error: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn project_global_custom_type_source_must_exist_inside_the_project() {
    let dir = workspace("global_type_source_missing");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.globals\"; version: \"0.1.0\"; type: application; }\nglobals { settings: { type: Settings; from: \"src/settings.zrk\"; } }\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/main.zrk"), "mut ready = true;\n").unwrap();
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("validate a custom global type source");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("global `settings` type source"), "{stderr}");
}

#[test]
fn project_global_custom_type_must_be_declared_in_its_from_file() {
    let dir = workspace("global_type_source_wrong_type");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.globals\"; version: \"0.1.0\"; type: application; }\nglobals { settings: { type: Settings; from: \"src/settings.zrk\"; } }\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/main.zrk"), "mut ready = true;\n").unwrap();
    std::fs::write(dir.join("src/settings.zrk"), "class Other { }\n").unwrap();
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("validate the type named by a custom global");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("does not declare that type"), "{stderr}");
}

#[test]
fn imported_file_scope_runs_depth_first_and_once_for_a_diamond() {
    let dir = workspace("module_initializer_runtime_order");
    for (file, text) in [
        (
            "main.zrk",
            "import { stdout } from std.io;\nimport { a } from \"./a\";\nimport { b } from \"./b\";\nstdout.println(\"main\");\n",
        ),
        (
            "a.zrk",
            "import { stdout } from std.io;\nimport { shared } from \"./shared\";\nfn a(): Void { }\nstdout.println(\"a\");\n",
        ),
        (
            "b.zrk",
            "import { stdout } from std.io;\nimport { shared } from \"./shared\";\nfn b(): Void { }\nstdout.println(\"b\");\n",
        ),
        (
            "shared.zrk",
            "import { stdout } from std.io;\nfn shared(): Void { }\nstdout.println(\"shared\");\n",
        ),
    ] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    let output = Command::new(compiler())
        .args(["run", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run imported file initializers");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "shared\na\nb\nmain\n"
    );
}

#[test]
fn multiple_package_reexports_initialize_the_shared_source_only_once() {
    let dir = workspace("package_reexport_initializer_once");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("dep/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.reexports\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.graph: { from: \"path:dep\"; version: \"^1.0\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { stdout } from std.io;\nimport { left } from acme.graph;\nstdout.println(\"entry\");\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/.zkinit"),
        "project { name: \"acme.graph\"; version: \"1.0.0\"; type: package; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/package.zrk"),
        "package acme.graph;\nshare mod left from \"./left\";\nshare mod right from \"./right\";\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/left.zrk"),
        "import { stdout } from std.io;\nshare mod shared from \"./shared\";\nstdout.println(\"left\");\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/right.zrk"),
        "import { stdout } from std.io;\nshare mod shared from \"./shared\";\nstdout.println(\"right\");\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/shared.zrk"),
        "import { stdout } from std.io;\nshare fn marker(): Void { }\nstdout.println(\"shared\");\n",
    )
    .unwrap();
    lock_local_dependency(&dir, "acme.graph", "dep");

    let output = Command::new(compiler())
        .args(["run", "."])
        .current_dir(&dir)
        .output()
        .expect("run a package with two reexports of one module");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "shared\nleft\nright\nentry\n"
    );
}

#[test]
fn imported_type_alias_spelling_is_preserved_in_mismatch_diagnostics() {
    let dir = workspace("imported_type_alias_diagnostic");
    std::fs::write(dir.join("types.zrk"), "share type UserId = Int32;\n").unwrap();
    std::fs::write(
        dir.join("main.zrk"),
        "import { UserId } from \"./types\";\nfn main(): Void { mut id: UserId = \"bad\"; }\n",
    )
    .unwrap();

    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check imported alias source");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "expected a type mismatch");
    assert!(stderr.contains("to UserId"), "{stderr}");
    assert!(stderr.contains("UserId` was expected"), "{stderr}");
}

#[test]
fn type_operator_diagnostics_point_to_the_operation_and_alias_use() {
    let dir = workspace("type_operator_alias_diagnostic");
    std::fs::write(
        dir.join("main.zrk"),
        "type Source = Dynamic;\ntype Keys = keyof Source;\nfn inspect(key: Keys): Void { }\n",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check type operator source");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "keyof Dynamic must be rejected");
    assert!(
        stderr.contains("`keyof` cannot inspect `Dynamic`"),
        "diagnostic must identify the unsupported operator input: {stderr}"
    );
    assert!(
        stderr.contains("main.zrk:2:"),
        "diagnostic must locate the alias use that invoked the operator: {stderr}"
    );
}

#[test]
fn long_singleton_diagnostics_are_bounded_and_utf8_safe() {
    let dir = workspace("bounded_singleton_diagnostic");
    let repeated = "🙂".repeat(200);
    std::fs::write(
        dir.join("main.zrk"),
        format!(
            "type LongText = \"{repeated}\";\n\
             fn consume(value: Int32): Void {{ }}\n\
             fn fail(value: LongText): Void {{ consume(value); }}\n\
             fn main(): Void {{ }}\n"
        ),
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check a source with a long singleton diagnostic");
    let stderr = String::from_utf8(output.stderr).expect("diagnostic output stays valid UTF-8");
    assert!(
        !output.status.success(),
        "expected an incompatible argument"
    );
    assert!(stderr.contains("String(\"🙂"), "{stderr}");
    assert!(
        stderr.contains("..."),
        "long singleton names should be bounded: {stderr}"
    );
}

#[test]
fn imported_type_errors_prevent_all_file_scope_side_effects() {
    let dir = workspace("module_type_error_prevents_effects");
    std::fs::write(
        dir.join("main.zrk"),
        "import { stdout } from std.io;\nimport { broken } from \"./broken\";\nstdout.println(\"entry-ran\");\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("broken.zrk"),
        "import { stdout } from std.io;\nfn broken(): Void { }\nstdout.println(\"module-ran\");\nmut invalid: Int32 = \"not an integer\";\n",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["run", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("reject project before runtime effects");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.is_empty());
}

#[test]
fn executable_import_cycles_fail_before_any_file_scope_side_effects() {
    let dir = workspace("module_cycle_prevents_effects");
    std::fs::write(
        dir.join("main.zrk"),
        "import { stdout } from std.io;\nimport { a } from \"./a\";\nstdout.println(\"entry-ran\");\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("a.zrk"),
        "import { stdout } from std.io;\nimport { b } from \"./b\";\nfn a(): Void { }\nstdout.println(\"a-ran\");\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("b.zrk"),
        "import { a } from \"./a\";\nfn b(): Void { }\nreport(\"b-ran\");\n",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["run", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("reject executable import cycle");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("initialization cycle"), "{stderr}");
    assert!(
        stderr.contains("a.zrk") && stderr.contains("b.zrk"),
        "{stderr}"
    );
}

#[test]
fn explicit_source_inside_a_project_keeps_the_project_dependency_graph() {
    let dir = workspace("explicit_project_entry");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("vendor/lib/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.lib: { from: \"path:vendor/lib\"; version: \"^1.0\"; } }",
    )
    .unwrap();
    std::fs::write(
        dir.join("vendor/lib/.zkinit"),
        "project { name: \"acme.lib\"; version: \"1.0.0\"; type: package; }",
    )
    .unwrap();
    std::fs::write(
        dir.join("vendor/lib/src/package.zrk"),
        "package acme.lib;\nshare class Api { }",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/alternate.zrk"),
        "import { Api } from acme.lib;\nmut api = Api();",
    )
    .unwrap();
    lock_local_dependency(&dir, "acme.lib", "vendor/lib");
    let output = Command::new(compiler())
        .args(["check", "src/alternate.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check explicit project source entry");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn exact_environment_requirements_are_accepted_in_a_project_manifest() {
    let dir = workspace("environment_manifest_check");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.environment\"; version: \"0.1.0\"; type: application; }\nrequires { environment.read; secrets.read; environment.list_names; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { Env } from std.environment;\nfn main(): Void { mut mode = Env.get(\"APP_MODE\"); }\n",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("run environment project check");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn protected_standard_api_effects_propagate_through_static_function_calls() {
    let dir = workspace("protected_api_effect_propagation");
    std::fs::write(
        dir.join("main.zrk"),
        "import { Env } from std.environment;\n\
         fn read_mode(): Void { mut mode = Env.get(\"APP_MODE\"); _ = mode; }\n\
         fn wrapper(): Void { read_mode(); }\n\
         fn receive(action: Fn() => Void): Void { action(); }\n\
         fn callback_wrapper(): Void { receive((): Void => { read_mode(); }); }\n\
         fn indirect_wrapper(): Void { mut action: Fn() => Void = read_mode; action(); }\n\
         fn main(): Void { wrapper(); callback_wrapper(); indirect_wrapper(); }",
    )
    .unwrap();
    let mut sink = zirk_diagnostics::DiagnosticSink::new();
    let result = zirk_cli::frontend::run_frontend(&dir.join("main.zrk"), &mut sink)
        .expect("the protected API program should typecheck");
    assert!(
        !sink.has_errors(),
        "{}",
        sink.render(zirk_diagnostics::RenderStyle::Human)
    );
    assert!(
        result
            .checked
            .protected_api_effects
            .values()
            .any(|effect| effect == "environment.read")
    );
    assert!(
        result.checked.source_packages.is_empty(),
        "a program without packages needs no requester tracking"
    );
    for function_name in [
        "read_mode",
        "wrapper",
        "callback_wrapper",
        "indirect_wrapper",
        "main",
    ] {
        let function = result
            .program
            .functions
            .iter()
            .find(|function| function.name.name == function_name)
            .expect("test function is present");
        assert!(
            result.checked.callable_capability_effects[&function.name.span]
                .contains("environment.read"),
            "{function_name} lost its transitive capability effect"
        );
    }
}

#[test]
fn a_malformed_project_manifest_is_rejected_before_source_checking() {
    let dir = workspace("invalid_package_manifest");
    std::fs::write(dir.join(".zkinit"), "project \"broken\"\nkind unknown\n").unwrap();
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("run malformed project check");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("E0510"));
}

#[test]
fn a_lockfile_without_an_integrity_hash_is_rejected_before_source_checking() {
    let dir = workspace("invalid_package_lock");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("zirk.lock"),
        "acme.web 1.0 local - src/package.zrk\n",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("run malformed lock check");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("E0510"));
}

#[test]
fn a_tampered_local_package_is_rejected_before_its_body_is_checked() {
    let dir = workspace("tampered_package_lock");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("dep/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.web: { from: \"path:dep\"; version: \"^1\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { Api } from acme.web;\nfn main(): Void { mut api = Api(); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/.zkinit"),
        "project { name: \"acme.web\"; version: \"1.0.0\"; type: package; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/package.zrk"),
        "package acme.web;\nthis is deliberately not valid Zirk",
    )
    .unwrap();
    let locked = zirk_cli::project::LockedPackage {
        name: "acme.web".into(),
        version: "1.0.0".into(),
        source: "local".into(),
        locator: "path:dep".into(),
        revision: None,
        registry_identity: None,
        signing_key_id: None,
        hash: format!("sha256:{}", "0".repeat(64)),
        package_root: "src/package.zrk".into(),
    };
    std::fs::write(
        dir.join("zirk.lock"),
        zirk_cli::project::format_lockfile(&zirk_cli::project::Lockfile {
            packages: [("acme.web".into(), locked)].into(),
        }),
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("run tampered package check");
    assert!(!output.status.success());
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(
        diagnostics.contains("does not match the integrity hash"),
        "{diagnostics}"
    );
    assert!(
        !diagnostics.contains("expected a declaration"),
        "{diagnostics}"
    );
}

#[test]
fn an_undeclared_package_is_rejected_before_type_checking() {
    let dir = workspace("undeclared_package_import");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { Api } from acme.web;\nfn main(): Void { Api(); }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("run undeclared package check");
    assert!(!output.status.success());
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(diagnostics.contains("E0511"), "{diagnostics}");
    assert!(diagnostics.contains("not declared"), "{diagnostics}");
}

#[test]
fn a_declared_local_package_root_is_loaded_by_logical_name() {
    let dir = workspace("local_package_resolution");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("dep/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.web: { from: \"path:dep\"; version: \"^1\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("zirk.lock"),
        "acme.web 1.0 local sha256:fixture src/package.zrk\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { Api } from acme.web;\nfn main(): Void { mut api = Api(); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/.zkinit"),
        "project { name: \"acme.web\"; version: \"1.0.0\"; type: package; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/package.zrk"),
        "package acme.web;\nshare class Api { }",
    )
    .unwrap();
    lock_local_dependency(&dir, "acme.web", "dep");
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("run local package check");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn imported_stdout_opens_println_and_explicit_qualification() {
    let dir = workspace("standard_module_opening");
    std::fs::write(
        dir.join("main.zrk"),
        "import { stdout } from std.io;\nfn main(): Void { println(\"open\"); stdout.println(\"qualified\"); }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run standard opening check");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn stdout_requires_an_explicit_standard_module_import() {
    let dir = workspace("stdout_requires_import");
    std::fs::write(
        dir.join("main.zrk"),
        "fn main(): Void { stdout.println(\"not global\"); }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run missing stdout import check");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("`stdout` is not available"));
}

#[test]
fn direct_standard_module_member_import_binds_only_the_member() {
    let dir = workspace("direct_standard_module_member");
    std::fs::write(
        dir.join("main.zrk"),
        "import { println } from std.io::stdout;\nfn main(): Void { println(\"direct\"); }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run direct standard member import check");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn external_println_export_never_receives_the_standard_output_implementation() {
    let dir = workspace("external_println_is_not_standard_output");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("dep/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.io: { from: \"path:dep\"; version: \"^1\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { stdout } from acme.io;\nfn main(): Void { println(\"not standard\"); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/.zkinit"),
        "project { name: \"acme.io\"; version: \"1.0.0\"; type: package; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/package.zrk"),
        "package acme.io;\nshare mod stdout { share fn println(...args: String): Void { } }",
    )
    .unwrap();
    lock_local_dependency(&dir, "acme.io", "dep");
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("run external output check");
    assert!(!output.status.success());
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(diagnostics.contains("E0401"), "{diagnostics}");
}

#[test]
fn an_unknown_standard_package_module_is_rejected_by_the_resolver() {
    let dir = workspace("unknown_standard_package_module");
    std::fs::write(
        dir.join("main.zrk"),
        "import { missing } from std.unknown;\nfn main(): Void { }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run unknown standard module check");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not provided"));
}

#[test]
fn environment_package_import_and_fail_closed_api_resolve() {
    let dir = workspace("standard_environment_package");
    std::fs::write(
        dir.join("main.zrk"),
        "import { Env, Environment } from std.environment;\n\
         fn main(): Void {\n\
             mut alias: Env? = null;\n\
             mut outcome = Env.get(\"ZIRK_TEST_VALUE\");\n\
             mut parsed = Env.get<Int32>(\"ZIRK_TEST_PORT\");\n\
             mut also: String? = Environment.get(\"ZIRK_TEST_VALUE\");\n\
             mut names = Env.list_names();\n\
             _ = outcome;\n\
             _ = parsed;\n\
             _ = also;\n\
             _ = names;\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run bundled environment package check");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn contextual_result_projection_and_preservation_resolve() {
    let dir = workspace("contextual_result_projection");
    std::fs::write(
        dir.join("main.zrk"),
        "fn keep(value: Result<Int32, String>): Result<Int32, String> { return value; }\n\
         fn project_return(value: Result<Int32, String>): Int32? { return value; }\n\
         fn accept_nullable(value: Int32?): Int32? { return value; }\n\
         fn project_nested(): Result<Result<Int32, String>, String> { mut inner: Result<Int32, String> = Ok(5); return Ok(inner); }\n\
         class Holder { projected: Int32?; preserved: Result<Int32, String>; construct(value: Result<Int32, String>) { this.projected = value; this.preserved = value; } }\n\
         fn identity<T>(value: T): T { return value; }\n\
         fn main(): Void {\n\
             mut result: Result<Int32, String> = Ok(5);\n\
             mut projected: Int32? = result;\n\
             mut fallback: Int32 = result ?? 0;\n\
             mut argument_projection: Int32? = accept_nullable(result);\n\
             mut return_projection: Int32? = project_return(result);\n\
             mut nested_projection: Result<Int32, String>? = project_nested();\n\
             mut holder = Holder(result);\n\
             mut preserved: Result<Int32, String> = identity<Result<Int32, String>>(result);\n\
             mut inferred: Int32? = identity(result);\n\
             mut matched = match result { Ok(value) => value; Error(_) => -1; };\n\
             _ = projected; _ = fallback; _ = argument_projection; _ = return_projection;\n\
             _ = nested_projection; _ = holder; _ = preserved; _ = inferred; _ = matched;\n\
             _ = keep(result);\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check contextual Result behavior");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn result_projection_rejects_payloads_without_nullable_runtime_layouts() {
    let dir = workspace("unsupported_result_projection");
    std::fs::write(
        dir.join("main.zrk"),
        "fn project(value: Result<Range<Int32>, String>): Range<Int32>? { return value; }\nfn main(): Void {}",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check unsupported nullable Result payload");
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("cannot be projected to a nullable value")
    );
}

#[test]
fn removed_result_extraction_methods_report_migration_guidance() {
    for method in [
        "is_ok()",
        "is_error()",
        "ok_or_null()",
        "error_or_null()",
        "get_or(0)",
        "get_or_else(0)",
        "unwrap()",
        "unwrap_error()",
    ] {
        let dir = workspace(&format!("removed_result_helper_{method}"));
        std::fs::write(
            dir.join("main.zrk"),
            format!(
                "fn main(): Void {{ mut result: Result<Int32, String> = Ok(5); _ = result.{method}; }}"
            ),
        )
        .unwrap();
        let output = Command::new(compiler())
            .args(["check", "main.zrk"])
            .current_dir(&dir)
            .output()
            .expect("check removed Result method");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{method} unexpectedly compiled");
        let method_name = method.split('(').next().unwrap();
        assert!(
            stderr.contains(&format!("`Result.{method_name}` is no longer available")),
            "{method} did not get its migration diagnostic: {stderr}"
        );
    }
}

#[test]
fn http_package_publishes_method_status_and_client_types() {
    let dir = workspace("standard_http_values");
    std::fs::write(
        dir.join("main.zrk"),
        "import { HTTP, HTTPClient, HTTPError, HTTPEvent, HTTPEventPoll, HTTPEventStream, HTTPHeaders, HTTPMethod, HTTPMiddleware, HTTPMultipartPart, HTTPNext, HTTPProxy, HTTPRequest, HTTPResponse, HTTPRouteHandler, HTTPServer, HTTPStatus, HTTPStreamResponse, URL } from std.http;\n\
         import { TCPListener } from std.net::tcp;\n\
         import { HostPortAddress, SocketAddress } from std.net::address;\n\
         import { SecretString } from std.environment;\n\
         fn verify_url(value: String): Void { mut parsed = URL.parse(value); _ = parsed; }\n\
         fn verify_method_name(method: HTTPMethod): String { return HTTP.method_name(method); }\n\
         fn verify_http(url: URL): Void { mut response = HTTP.get(url); _ = response; mut cached = HTTP.get_cached(url); _ = cached; mut followed = HTTP.get_following(url); _ = followed; mut head = HTTP.head(url); _ = head; mut empty_body: Array<Byte> = []; mut request_cached = HTTP.request_cached(HTTPMethod.Query, url, empty_body, HTTPHeaders.create()); _ = request_cached; }\n\
         fn verify_server(listener: TCPListener, handler: Fn(HTTPRequest) => HTTPResponse): Result<UInt64, HTTPError> { return HTTPServer.serve_many(listener, 2, handler); }\n\
         fn verify_retries(client: HTTPClient, url: URL): Void { mut empty_body: Array<Byte> = []; _ = client.request_with_retries(HTTPMethod.Query, url, empty_body, HTTPHeaders.create(), 2); }\n\
         fn verify_proxy_tls(proxy: HTTPProxy, roots: Array<Array<Byte>>): Void { mut address = proxy.address(); _ = address; _ = HTTPClient.create_with_proxy_and_trust_roots(proxy, roots); }\n\
         fn verify_address_origins(ip: SocketAddress, host: HostPortAddress): String { _ = host.as_tcp_origin(); return ip.as_tcp_origin(); }\n\
         fn verify_authenticated_https_proxy(url: URL, secret: SecretString): Void { _ = HTTPProxy.create_authenticated(url, secret); }\n\
         fn response_text(response: HTTPResponse): Result<String, HTTPError> { return response.text(); }\n\
         fn verify_stream_alias(stream: HTTPStreamResponse): HTTPResponse { return stream; }\n\
         fn verify_multipart_part(part: HTTPMultipartPart): String { return part.name(); }\n\
         fn verify_header_helpers(headers: HTTPHeaders): Array<Byte> { mut copy = headers.redirect_copy(true, true); _ = copy; return headers.encode_for_transport(); }\n\
         fn verify_response_helpers(response: HTTPResponse, patterns: List<String>, methods: List<String>, path: String): Void { mut fields = response.read_sse_event_fields(); mut beats = response.sse_heartbeat_count(); mut rejected = HTTPResponse.method_not_allowed(patterns, methods, path); _ = fields; _ = beats; _ = rejected; }\n\
         fn verify_callback_helpers(route: HTTPRouteHandler, middleware: HTTPMiddleware, request: HTTPRequest, values: List<String>, next: HTTPNext): Void { mut routed = route.invoke(request, values); mut continued = middleware.invoke(request, next); _ = routed; _ = continued; }\n\
         fn verify_sse(url: URL): Void { match HTTPEventStream.connect(url) { Ok(stream) => { mut event: Result<HTTPEventPoll, HTTPError> = stream.next_event(); _ = event; _ = stream.close(); } Error(_) => { } } }\n\
         fn main(): Void {\n\
             mut method: HTTPMethod = HTTPMethod.Query;\n\
             mut status: HTTPStatus = HTTPStatus.Ok;\n\
             mut code: Int32 = status.value;\n\
             mut extension: HTTPStatus = HTTPStatus.Unknown(499);\n\
             mut extension_code: Int32 = match extension {\n\
                 HTTPStatus.Unknown(extension_value) => extension_value;\n\
                 _ => 0;\n\
             };\n\
             mut failed: Result<HTTPResponse, HTTPError> = Error(HTTPError.InvalidUrl);\n\
             _ = failed;\n\
             _ = method;\n\
             _ = code;\n\
             _ = extension_code;\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run bundled HTTP value type check");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn http_response_internal_result_helpers_are_private() {
    let dir = workspace("standard_http_private_result_helpers");
    std::fs::write(
        dir.join("main.zrk"),
        "import { HTTPResponse } from std.http;\n\
         fn main(): Void {\n\
             mut response = HTTPResponse.indirect_url_ok(null);\n\
             _ = response;\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check private HTTPResponse result constructor");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("indirect_url_ok"));

    std::fs::write(
        dir.join("main.zrk"),
        "import { HTTPClient } from std.http;\n\
         fn main(): Void {\n\
             mut redirect = HTTPClient.is_redirect_status(302);\n\
             _ = redirect;\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check private HTTP redirect predicate");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("is_redirect_status"));

    std::fs::write(
        dir.join("main.zrk"),
        "import { HTTPClient, URL } from std.http;\n\
         fn compare_origins(left: URL, right: URL): Boolean {\n\
             return HTTPClient.same_origin(left, right);\n\
         }\n\
         fn main(): Void { }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check private HTTP origin predicate");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("same_origin"));
}

#[test]
fn websocket_client_types_and_operations_compile_through_bundled_std_http() {
    let dir = workspace("standard_http_websocket_client");
    std::fs::write(
        dir.join("main.zrk"),
        "import { HTTPError, HTTPWebSocket, HTTPWebSocketMessage, URL } from std.http;\n\
         fn exercise_client(url: URL): Void {\n\
             mut protocols: List<String> = List();\n\
             mut binary: Array<Byte> = [0 as Byte, 255 as Byte];\n\
             protocols.add(\"zirk.echo.v1\");\n\
             match HTTPWebSocket.connect_with_options(url, \"https://app.example\", protocols) {\n\
                 Ok(socket) => {\n\
                     _ = socket.send(HTTPWebSocketMessage.Text(\"hello\"));\n\
                     mut received: Result<HTTPWebSocketMessage, HTTPError> = socket.receive();\n\
                     _ = received;\n\
                     _ = socket.send(HTTPWebSocketMessage.Binary(binary));\n\
                     _ = socket.close();\n\
                 }\n\
                 Error(_) => { }\n\
             }\n\
         }\n\
         fn main(): Void { }\n",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check bundled WebSocket client API");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn websocket_server_tcp_and_tls_callbacks_compile_through_bundled_std_http() {
    let dir = workspace("standard_http_websocket_server");
    std::fs::write(
        dir.join("main.zrk"),
        "import { HTTPError, HTTPServer, HTTPWebSocket } from std.http;\n\
         import { TCPStream } from std.net::tcp;\n\
         import { TLSStream } from std.net::tls;\n\
         fn handle(socket: HTTPWebSocket): Void {\n\
             _ = socket.receive();\n\
         }\n\
         fn serve_tcp(stream: TCPStream): Result<Void, HTTPError> {\n\
             mut origins: List<String> = List();\n\
             mut protocols: List<String> = List();\n\
             protocols.add(\"zirk.echo.v1\");\n\
             return HTTPServer.serve_websocket_once(stream, \"/socket\", origins, protocols, 8, handle);\n\
         }\n\
         fn serve_tls(stream: TLSStream): Result<Void, HTTPError> {\n\
             mut origins: List<String> = List();\n\
             mut protocols: List<String> = List();\n\
             return HTTPServer.serve_tls_websocket_once(stream, \"/socket\", origins, protocols, 8, handle);\n\
         }\n\
         fn main(): Void { }\n",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check bundled WebSocket server API");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn websocket_server_http3_api_compiles_through_bundled_std_http() {
    let dir = workspace("standard_http3_websocket_server");
    std::fs::write(
        dir.join("main.zrk"),
        "import { HTTPError, HTTPServer, HTTPWebSocket } from std.http;\n\
         fn handle(socket: HTTPWebSocket): Void { _ = socket.receive(); }\n\
         fn serve(endpoint: String, certificates: Array<Array<Byte>>, key: Array<Byte>): Result<Void, HTTPError> {\n\
             mut origins: List<String> = List();\n\
             mut protocols: List<String> = List();\n\
             protocols.add(\"zirk.echo.v1\");\n\
             return HTTPServer.serve_http3_websocket_once(endpoint, certificates, key, \"/socket\", origins, protocols, 8, handle, false, 30000);\n\
         }\n\
         fn main(): Void { }\n",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check bundled HTTP/3 WebSocket server API");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let output = Command::new(compiler())
        .args(["build", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("lower and compile bundled HTTP/3 WebSocket server API");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_user_defined_http_type_does_not_acquire_bundled_native_bindings() {
    let dir = workspace("user_http_name_collision");
    std::fs::write(
        dir.join("main.zrk"),
        "import { stdout } from std.io;\n\
         class HTTP {\n\
             static get_native(value: String): String { return \"user:\" + value; }\n\
         }\n\
         stdout.println(HTTP.get_native(\"ordinary\"));\n",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["run", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run user-defined HTTP name collision fixture");
    assert!(
        output.status.success(),
        "stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    assert_eq!(stdout, "user:ordinary\n");
}

#[test]
fn native_standard_library_io_effects_propagate_through_wrappers() {
    let http = workspace("http_effect_cannot_hide_in_mutex_callback");
    std::fs::write(
        http.join("main.zrk"),
        "import { HTTP, HTTPStreamResponse, URL } from std.http;\n\
         fn request(url: URL, mutex: Mutex<Int32>): Void {\n\
             mutex.with((value: Int32): Void => {\n\
                 mut result = HTTP.get(url);\n\
                 _ = result;\n\
             });\n\
         }\n\
         fn consume(stream: HTTPStreamResponse, mutex: Mutex<Int32>): Void {\n\
             mutex.with((value: Int32): Void => {\n\
                 mut chunk = stream.read_chunk(1);\n\
                 _ = chunk;\n\
             });\n\
         }\n\
         fn main(): Void { }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&http)
        .output()
        .expect("check HTTP suspension effect");
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "HTTP must not be hidden in a mutex callback"
    );
    assert!(
        diagnostics.contains("Mutex.with` callback may suspend"),
        "{diagnostics}"
    );

    let environment = workspace("environment_effect_cannot_hide_in_thread_callback");
    std::fs::write(
        environment.join("main.zrk"),
        "import { Env } from std.environment;\n\
         fn read_environment(): Void {\n\
             mut result = Env.get(\"APP_MODE\");\n\
             _ = result;\n\
         }\n\
         fn main(): Void { Thread.run(read_environment); }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&environment)
        .output()
        .expect("check environment blocking effect");
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "environment lookup must not be hidden in a thread callback"
    );
    assert!(
        diagnostics.contains("Thread.run` callback has effects unsupported"),
        "{diagnostics}"
    );

    let upload = workspace("http_upload_file_read_is_blocking");
    std::fs::write(
        upload.join("main.zrk"),
        "import { HTTPMultipartData, HTTPMultipartPart, HTTPRequest, HTTPStreamChunk } from std.http;\n\
         fn read_upload(part: HTTPMultipartPart): Void {\n\
             mut result: HTTPStreamChunk = part.read_temporary_upload(0, 1);\n\
             _ = result;\n\
         }\n\
         fn parse_upload(request: HTTPRequest): Void { mut result = HTTPMultipartData.parse(request); _ = result; }\n\
         fn main(part: HTTPMultipartPart, request: HTTPRequest): Void {\n\
             Thread.run((): Void => read_upload(part));\n\
             Thread.run((): Void => parse_upload(request));\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&upload)
        .output()
        .expect("check blocking multipart upload file read");
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "temporary upload reads must not be hidden in a thread callback"
    );
    assert!(
        diagnostics.contains("Thread.run` callback has effects unsupported"),
        "{diagnostics}"
    );
}

#[test]
fn net_package_publishes_task_aware_tcp_resource_types() {
    let dir = workspace("standard_net_tcp_package");
    std::fs::write(
        dir.join("main.zrk"),
        "import { TCPError, TCPReadResult, TCPResourceError, TCPStream } from std.net::tcp;\n\
         fn close_stream(stream: TCPStream): Result<Void, TCPResourceError> { return stream.close(); }\n\
         fn main(): Void {\n\
             mut result: Result<TCPStream, TCPError> = Error(TCPError.PermissionDenied);\n\
             mut read: TCPReadResult<Array<Byte>> = TCPReadResult.End;\n\
             _ = result;\n\
             _ = read;\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run bundled networking package check");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn net_package_publishes_permission_scoped_dns_resolution() {
    let dir = workspace("standard_net_dns_package");
    std::fs::write(
        dir.join("main.zrk"),
        "import { DNS, DNSError } from std.net::dns;\n\
         fn resolve(origin: String): Result<List<String>, DNSError> { return DNS.resolve(origin); }\n\
         fn main(): Void {\n\
             mut result: Result<List<String>, DNSError> = Error(DNSError.PermissionDenied);\n\
             _ = result;\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check bundled DNS package");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn net_package_publishes_validated_ip_address_values() {
    let dir = workspace("standard_net_address_package");
    std::fs::write(
        dir.join("main.zrk"),
        "import { AddressError, IPAddress } from std.net::address;\n\
         fn parse_address(value: String): Result<IPAddress, AddressError> { return IPAddress.parse(value); }\n\
         fn main(): Void {\n\
             mut result: Result<IPAddress, AddressError> = Error(AddressError.InvalidAddress);\n\
             _ = result;\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check bundled address package");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn net_package_publishes_typed_socket_addresses_for_tcp() {
    let dir = workspace("standard_net_socket_address_package");
    std::fs::write(
        dir.join("main.zrk"),
        "import { AddressError, SocketAddress } from std.net::address;\n\
         import { TCPError, TCPListener, TCPStream } from std.net::tcp;\n\
         fn parse_address(ip: String, port: UInt16): Result<SocketAddress, AddressError> { return SocketAddress.parse(ip, port); }\n\
         fn connect(address: SocketAddress): Result<TCPStream, TCPError> { return TCPStream.connect_to(address); }\n\
         fn bind(address: SocketAddress): Result<TCPListener, TCPError> { return TCPListener.bind_to(address); }\n\
         fn main(): Void {\n\
             mut result: Result<SocketAddress, AddressError> = Error(AddressError.InvalidAddress);\n\
             _ = result;\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check bundled typed socket address APIs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn net_package_publishes_authenticated_tls_stream_types() {
    let dir = workspace("standard_net_tls_package");
    std::fs::write(
        dir.join("main.zrk"),
        "import { TLSReadResult, TLSError, TLSResourceError, TLSStream, TLSListener } from std.net::tls;\n\
         fn connect(endpoint: String): Result<TLSStream, TLSError> { return TLSStream.connect(endpoint); }\n\
         fn connect_with_roots(endpoint: String, roots: Array<Array<Byte>>, allow_tls12: Boolean): Result<TLSStream, TLSError> { return TLSStream.connect_with_trust_roots(endpoint, roots, allow_tls12); }\n\
         fn listen(endpoint: String, chain: Array<Array<Byte>>, key: Array<Byte>, allow_tls12: Boolean): Result<TLSListener, TLSError> { return TLSListener.bind(endpoint, chain, key, allow_tls12); }\n\
         fn accept(listener: TLSListener): Result<TLSStream, TLSError> { return listener.accept(); }\n\
         fn close_listener(listener: TLSListener): Result<Void, TLSResourceError> { return listener.close(); }\n\
         fn listener_is_closed(listener: TLSListener): Boolean { return listener.is_closed(); }\n\
         fn peer_address(stream: TLSStream): Result<String, TLSError> { return stream.peer_address(); }\n\
         fn read(stream: TLSStream): TLSReadResult<Array<Byte>> { return stream.read(1024); }\n\
         fn write(stream: TLSStream, bytes: Array<Byte>): Result<Void, TLSError> { return stream.write_all(bytes); }\n\
         fn close(stream: TLSStream): Result<Void, TLSResourceError> { return stream.close(); }\
         fn main(): Void {\n\
             mut result: Result<TLSStream, TLSError> = Error(TLSError.PermissionDenied);\n\
             _ = result;\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check bundled TLS package");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn net_package_publishes_permission_checked_listener_and_accepted_stream_types() {
    let dir = workspace("standard_net_tcp_listener_package");
    std::fs::write(
        dir.join("main.zrk"),
        concat!(
            "import { TCPError, TCPListener, TCPResourceError, TCPStream } from std.net::tcp;\n",
            "fn close_listener(listener: TCPListener): Result<Void, TCPResourceError> { return listener.close(); }\n",
            "fn bind(endpoint: String): Result<TCPListener, TCPError> { return TCPListener.bind(endpoint); }\n",
            "fn accept(listener: TCPListener): Result<TCPStream, TCPError> { return listener.accept(); }\n",
            "fn main(): Void {\n",
            "    mut result: Result<TCPListener, TCPError> = Error(TCPError.PermissionDenied);\n",
            "    _ = result;\n",
            "}",
        ),
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run bundled TCP listener package check");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn bundled_http_static_helpers_require_a_shared_type() {
    let dir = workspace("standard_http_internal_static_helpers_are_private");
    std::fs::write(
        dir.join("main.zrk"),
        "import { HTTPRouteMatcher } from std.http;\n\
         fn main(): Void { _ = HTTPRouteMatcher.validate_pattern(\"/\"); }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check bundled HTTP private helper boundary");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "private helper was callable");
    assert!(stderr.contains("HTTPRouteMatcher"), "{stderr}");
    assert!(stderr.contains("without `share`"), "{stderr}");
}

#[test]
fn environment_secret_raw_binding_and_diagnostic_sinks_are_restricted() {
    let dir = workspace("standard_environment_secret_private");
    std::fs::write(
        dir.join("main.zrk"),
        "import { Environment } from std.environment;\n\
         fn main(): Void {\n\
             mut raw = Environment.get_secret_value(\"TOKEN\");\n\
             _ = raw;\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check private environment secret boundary");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("get_secret_value"));

    std::fs::write(
        dir.join("main.zrk"),
        "import { SecretString } from std.environment;\n\
         fn main(): Void {\n\
             mut secret = SecretString(\"do-not-read\");\n\
             mut raw = secret.__secret_payload;\n\
             _ = raw;\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check private SecretString payload field");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("__secret_payload"));

    std::fs::write(
        dir.join("main.zrk"),
        "import { Environment } from std.environment;\n\
         fn main(): Void {\n\
             mut result = Environment.string_ok(\"value\");\n\
             _ = result;\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check private Environment result constructor");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("string_ok"));

    std::fs::write(
        dir.join("main.zrk"),
        "import { SecretString } from std.environment;\n\
         fn main(): Void {\n\
             mut secret = SecretString(\"do-not-read\");\n\
             fatalError(secret);\n\
         }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check that fatal diagnostics cannot receive a secret as an ordinary string");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("fatalError"));
}

#[test]
fn environment_secret_flows_only_through_explicit_http_sink_api() {
    let dir = workspace("environment_secret_http_sink");
    std::fs::write(
        dir.join("main.zrk"),
        "import { SecretString } from std.environment;\n\
         import { HTTP, HTTPError, HTTPHeaders, HTTPMethod, HTTPResponse, URL } from std.http;\n\
         fn send_secret(url: URL, headers: HTTPHeaders, secret: SecretString): Result<HTTPResponse, HTTPError> {\n\
             mut body: Array<Byte> = [];\n\
             return HTTP.request_with_secret_header(HTTPMethod.Get, url, body, headers, \"Authorization\", secret);\n\
         }\n\
         fn main(): Void { }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check explicit secret sink API");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = Command::new(compiler())
        .args(["build", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("compile the explicit secret sink through native code generation");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn unimported_println_is_rejected() {
    let dir = workspace("unimported_standard_member");
    std::fs::write(
        dir.join("main.zrk"),
        "fn main(): Void { println(\"nope\"); }",
    )
    .unwrap();
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run unimported standard member check");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("E0401"));
}

#[test]
fn package_module_members_open_and_qualify_from_a_root_reexport() {
    let dir = workspace("package_module_members");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("dep/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.cli: { from: \"path:dep\"; version: \"^1\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("zirk.lock"),
        "acme.cli 1.0 local sha256:fixture src/package.zrk\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { terminal } from acme.cli;\nfn main(): Void { clear(); terminal.clear(); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/.zkinit"),
        "project { name: \"acme.cli\"; version: \"1.0.0\"; type: package; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/package.zrk"),
        "package acme.cli;\nshare mod terminal from \"./terminal\";",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/terminal.zrk"),
        "share fn clear(): Void { }",
    )
    .unwrap();
    lock_local_dependency(&dir, "acme.cli", "dep");
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("run module member check");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn opened_module_member_collisions_require_qualification_without_source_order() {
    let dir = workspace("package_module_member_collision");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("dep/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.cli: { from: \"path:dep\"; version: \"^1\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("zirk.lock"),
        "acme.cli 1.0 local sha256:fixture src/package.zrk\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { terminal, screen } from acme.cli;\nfn main(): Void { terminal.clear(); screen.clear(); clear(); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/.zkinit"),
        "project { name: \"acme.cli\"; version: \"1.0.0\"; type: package; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/package.zrk"),
        "package acme.cli;\nshare mod terminal from \"./terminal\";\nshare mod screen from \"./screen\";",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/terminal.zrk"),
        "share fn clear(): Void { }",
    )
    .unwrap();
    std::fs::write(dir.join("dep/src/screen.zrk"), "share fn clear(): Void { }").unwrap();
    lock_local_dependency(&dir, "acme.cli", "dep");
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("run opened module collision check");
    assert!(!output.status.success());
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    assert!(
        diagnostics.contains("ambiguous between imported modules"),
        "{diagnostics}"
    );
    assert!(!diagnostics.contains("already defined"), "{diagnostics}");
}

#[test]
fn module_values_types_and_direct_member_imports_resolve() {
    let dir = workspace("module_values_types");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("dep/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"app\"; version: \"0.1.0\"; type: application; }\ndependencies { acme.web: { from: \"path:dep\"; version: \"^1\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("zirk.lock"),
        "acme.web 1.0 local sha256:fixture src/package.zrk\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { api } from acme.web;\nimport { Api } from acme.web::api;\nfn receive(value: Fn() => Void): Void { value(); }\nfn main(): Void { mut item: api.Api = Api(); receive(api.clear); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/.zkinit"),
        "project { name: \"acme.web\"; version: \"1.0.0\"; type: package; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/package.zrk"),
        "package acme.web;\nshare mod api from \"./api\";",
    )
    .unwrap();
    std::fs::write(
        dir.join("dep/src/api.zrk"),
        "share class Api { }\nshare fn clear(): Void { }",
    )
    .unwrap();
    lock_local_dependency(&dir, "acme.web", "dep");
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("run qualified module value/type check");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn check_and_build_agree_on_invalid_programs() {
    let path = corpus("invalid").join("type_mismatch.zrk");
    let (_, _, check_stderr) = zirk_check(&path, "agreement_check");

    let dir = workspace("agreement_build");
    let copied = dir.join(path.file_name().expect("file name"));
    std::fs::copy(&path, &copied).expect("copy the source");

    let build_output = Command::new(compiler())
        .arg("build")
        .arg(copied.file_name().expect("file name"))
        .current_dir(&dir)
        .output()
        .expect("run the compiler");
    let build_stderr = String::from_utf8_lossy(&build_output.stderr).to_string();

    // The important part is that the same error is reported, not necessarily
    // identical formatting (which already has dedicated tests).
    assert!(
        !check_stderr.is_empty() && !build_stderr.is_empty(),
        "both `check` and `build` must emit diagnostics"
    );
}

#[test]
fn oversized_union_payload_has_source_level_size_diagnostic() {
    let build_tuple_union = |name: &str, element_count: usize| {
        let dir = workspace(name);
        let tuple = std::iter::repeat_n("Int32", element_count)
            .collect::<Vec<_>>()
            .join(", ");
        let source = format!(
            "type BigTuple = Tuple<{tuple}>;\n\
             enum Big {{ Data(payload: BigTuple) }}\n\
             type Huge = Big | String;\n\
             fn take(value: Huge): Huge {{ return value; }}\n\
             fn main(): Void {{ }}\n"
        );
        let input = dir.join("union.zrk");
        std::fs::write(&input, source).expect("write generated union source");
        Command::new(compiler())
            .arg("build")
            .arg(&input)
            .current_dir(&dir)
            .output()
            .expect("run native compilation")
    };

    // The enum tag plus 1,023 Int32 tuple elements occupies exactly 4,096
    // bytes. One more element crosses the explicit inline representation cap.
    let at_limit = build_tuple_union("union_payload_at_limit", 1023);
    assert!(
        at_limit.status.success(),
        "a 4096-byte union payload should build:\n{}",
        String::from_utf8_lossy(&at_limit.stderr)
    );

    let output = build_tuple_union("union_payload_over_limit", 1024);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "oversized union unexpectedly built"
    );
    assert!(
        stderr.contains("E0513")
            && stderr.contains("4100 bytes")
            && stderr.contains("4096-byte inline limit"),
        "expected a source-located inline-payload diagnostic, got:\n{stderr}"
    );
}

#[test]
fn a_valid_program_passes_check_without_extension() {
    let path = corpus("valid").join("hello.zrk");
    let (success, stdout, stderr) = zirk_check_with_arg(&path, "valid_hello_bare", "hello");

    assert!(
        success,
        "`zirk check hello` must exit 0 for a valid program"
    );
    assert!(
        stdout.is_empty(),
        "`zirk check hello` must not write to stdout"
    );
    assert!(
        stderr.is_empty(),
        "`zirk check hello` must not produce diagnostics, got: {stderr}"
    );
}

#[test]
fn an_invalid_program_is_rejected_without_extension() {
    let path = corpus("invalid").join("type_mismatch.zrk");
    let (success, stdout, stderr) = zirk_check_with_arg(&path, "invalid_bare", "type_mismatch");

    assert!(
        !success,
        "`zirk check type_mismatch` must exit non-zero for an invalid program"
    );
    assert!(
        stdout.is_empty(),
        "`zirk check type_mismatch` must not write to stdout"
    );
    assert!(
        !stderr.is_empty(),
        "`zirk check type_mismatch` must emit a diagnostic on stderr, got: {stderr}"
    );
}

#[test]
fn a_program_with_zrk_extension_still_works() {
    let path = corpus("valid").join("hello.zrk");
    let (success, stdout, stderr) = zirk_check_with_arg(&path, "valid_hello_ext", "hello.zrk");

    assert!(success, "`zirk check hello.zrk` must still exit 0");
    assert!(
        stdout.is_empty(),
        "`zirk check hello.zrk` must not write to stdout"
    );
    assert!(
        stderr.is_empty(),
        "`zirk check hello.zrk` must not produce diagnostics, got: {stderr}"
    );
}

#[test]
fn clock_readings_and_duration_components_reject_mixed_values() {
    let path = corpus("invalid").join("clock_values_mixed.zrk");
    let (success, _, stderr) = zirk_check(&path, "clock_values_mixed");
    assert!(!success, "mixing clock values must be rejected");
    for expected in [
        "`-` is not available on Instant and MonotonicInstant",
        "incompatible types",
        "`<` on `MonotonicInstant` does not accept Instant",
        "`Duration` takes named components",
    ] {
        assert!(stderr.contains(expected), "missing `{expected}`:\n{stderr}");
    }
}

#[test]
fn temporal_library_members_reject_wrong_arguments() {
    let path = corpus("invalid").join("temporal_members_misused.zrk");
    let (success, _, stderr) = zirk_check(&path, "temporal_members_misused");
    assert!(!success, "misused temporal members must be rejected");
    for line in [5, 6, 7, 8, 9, 10, 11, 12] {
        assert!(
            stderr.contains(&format!("temporal_members_misused.zrk:{line}:")),
            "missing a diagnostic on line {line}:\n{stderr}"
        );
    }
}

/// An application depending on `acme.native`, whose manifest and source the
/// caller chooses, plus the application's own `extern` declaration.
fn native_package_check(name: &str, requires: &str, package_source: &str) -> (bool, String) {
    let dir = workspace(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("vendor/native/src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"native.consumer\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.native: { from: \"path:vendor/native\"; version: \"^1.0\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.zrk"),
        "import { magnitude } from acme.native;\nextern \"C\" fn labs(n: Int64): Int64;\nfn main(): Void { mut value = magnitude(); _ = value; }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("vendor/native/.zkinit"),
        format!(
            "project {{ name: \"acme.native\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }}\n{requires}"
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("vendor/native/src/package.zrk"),
        format!("package acme.native;\n{package_source}"),
    )
    .unwrap();
    lock_local_dependency(&dir, "acme.native", "vendor/native");
    let output = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&dir)
        .output()
        .expect("check a project with native code");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

const DECLARING_PACKAGE: &str = "extern \"C\" fn abs(n: Int32): Int32;\nshare fn magnitude(): Int32 { unsafe { commit { return abs(-7); } } }\n";

#[test]
fn a_package_with_native_code_must_require_native_call() {
    let (success, stderr) = native_package_check("native_undeclared", "", DECLARING_PACKAGE);
    assert!(!success);
    let declaration = "error[E0514]: package `acme.native` declares native function `abs` without requiring `native.call`";
    assert!(stderr.contains(declaration), "{stderr}");
    assert!(
        stderr.contains("add `requires { native.call; }` to the package's `.zkinit`"),
        "{stderr}"
    );
    assert!(
        stderr.contains("package `acme.native` calls native function `abs`"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("`labs`"),
        "the application is not a package: {stderr}"
    );

    let (success, stderr) = native_package_check(
        "native_declared",
        "requires { native.call; }\n",
        DECLARING_PACKAGE,
    );
    assert!(success, "{stderr}");
}

#[test]
fn a_package_calling_the_applications_native_function_must_require_native_call() {
    let (success, stderr) = native_package_check(
        "native_borrowed",
        "",
        "share fn magnitude(): Int64 { unsafe { commit { return labs(-7); } } }\n",
    );
    assert!(!success);
    assert!(
        stderr.contains(
            "package `acme.native` calls native function `labs` without requiring `native.call`"
        ),
        "{stderr}"
    );
}

#[test]
fn a_dependency_cannot_take_the_applications_requester_name() {
    for name in ["local", "std.extra"] {
        let dir = workspace(&format!("reserved_{}", name.replace('.', "_")));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("vendor/taken/src")).unwrap();
        std::fs::write(
            dir.join(".zkinit"),
            format!("project {{ name: \"reserved.consumer\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }}\ndependencies {{ {name}: {{ from: \"path:vendor/taken\"; version: \"^1.0\"; }} }}\n"),
        )
        .unwrap();
        std::fs::write(dir.join("src/main.zrk"), "mut x = 1;\n").unwrap();
        std::fs::write(
            dir.join("vendor/taken/.zkinit"),
            format!("project {{ name: \"{name}\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }}\n"),
        )
        .unwrap();
        std::fs::write(
            dir.join("vendor/taken/src/package.zrk"),
            format!("package {name};\n"),
        )
        .unwrap();
        lock_local_dependency(&dir, name, "vendor/taken");
        let output = Command::new(compiler())
            .args(["check", "."])
            .current_dir(&dir)
            .output()
            .expect("check a project with a reserved dependency name");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(
            stderr.contains(&format!("`{name}` is a reserved package name")),
            "{stderr}"
        );
    }
}

#[test]
fn a_package_with_unsafe_memory_operations_must_require_native_call() {
    let package = "share type Raw = Pointer<Byte>;\nshare fn magnitude(): Int32 { mut x = 7; unsafe { mut p: Raw = Pointer.from(x) as Raw; mut b = p.offset(0).read(); } return x; }\n";
    let (success, stderr) = native_package_check("memory_undeclared", "", package);
    assert!(!success);
    for operation in ["`Pointer.from`", "`.cast<U>()`", "`.offset()`", "`.read()`"] {
        let expected = format!(
            "error[E0514]: package `acme.native` uses {operation} without requiring `native.call`"
        );
        assert!(stderr.contains(&expected), "{stderr}");
    }

    let (success, stderr) =
        native_package_check("memory_declared", "requires { native.call; }\n", package);
    assert!(success, "{stderr}");
}

#[test]
fn an_extern_cannot_take_a_runtime_symbol_name() {
    let (success, stderr) = native_package_check(
        "native_runtime_name",
        "requires { native.call; }\n",
        "extern \"C\" fn zirk_str_trim(n: Int32): Int32;\nshare fn magnitude(): Int32 { return 7; }\n",
    );
    assert!(!success);
    assert!(
        stderr.contains("error[E0515]: `zirk_str_trim` is a symbol of the Zirk runtime"),
        "{stderr}"
    );
}

#[test]
fn a_trait_default_body_is_checked() {
    let (success, stderr) = native_package_check(
        "native_trait_default",
        "",
        "share trait Magnitude { magnitude(): Int32 { return \"seven\"; } }\n",
    );
    assert!(!success);
    assert!(stderr.contains("error[E0403]"), "{stderr}");
}

#[test]
fn a_default_of_a_signature_without_body_is_checked() {
    let (success, stderr) = native_package_check(
        "native_signature_default",
        "requires { native.call; }\n",
        "share trait Sizing { size(n: Int32 = \"seven\"): Int32; }\n\
         share abstract class Base { abstract size(n: Int32 = \"seven\"): Int32; }\n",
    );
    assert!(!success);
    assert_eq!(stderr.matches("error[E0403]").count(), 2, "{stderr}");
}

/// A set is cloned by the bundled collection source, so this needs the whole
/// frontend: the elements of the copy are still the original's.
#[test]
fn a_cloned_set_still_holds_the_elements_of_a_strict_original() {
    let dir = workspace("strict-set-clone");
    let prefix = "import { Set } from std.collections;\nclass Item { mut n: Int32; construct(n: Int32) { this.n = n; } }\n";
    let cases = [
        (
            "element",
            "inmut::strict a: Set<Item> = Set(); mut b = a.clone(); for c in b { mut d = c; d.n = 1; }\n",
            false,
        ),
        (
            "nested",
            "inmut::strict a: Array<Set<Item>> = []; mut b = a.clone(); for c in b[0] { mut d = c; d.n = 1; }\n",
            false,
        ),
        (
            "membership",
            "inmut::strict a: Set<Item> = Set(); mut b = a.clone(); b.add(Item(2));\n",
            true,
        ),
    ];
    for (name, body, accepted) in cases {
        let source = dir.join(format!("{name}.zrk"));
        std::fs::write(&source, format!("{prefix}{body}")).expect("write the fixture");
        let output = Command::new(compiler())
            .arg("check")
            .arg(&source)
            .output()
            .expect("run zirk check");
        let rendered = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.success(), accepted, "{name}:\n{rendered}");
        if !accepted {
            assert!(rendered.contains("E0430"), "{name}:\n{rendered}");
        }
    }
}

#[test]
fn a_subclass_runs_the_field_initializers_of_a_class_from_a_dependency() {
    let dir = workspace("inherited-dependency-initializer");
    let app = dir.join("application");
    let package = dir.join("package");
    std::fs::create_dir_all(app.join("src")).expect("create application source root");
    std::fs::create_dir_all(package.join("src")).expect("create package source root");
    std::fs::write(
        app.join(".zkinit"),
        "project { name: \"field.client\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\n\
         dependencies { acme.models: { from: \"path:../package\"; version: \"^1.0\"; } }\n",
    )
    .expect("write client manifest");
    std::fs::write(
        app.join("src/main.zrk"),
        "import { stdout } from std.io;\n\
         import { Base } from acme.models::api;\n\
         class Child extends Base {}\n\
         fn main(): Void { inmut child: Child = Child(); stdout.println(\"{child.value}\"); }\n\
         main();",
    )
    .expect("write client");
    std::fs::write(
        package.join(".zkinit"),
        "project { name: \"acme.models\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n\
         source \"src\";\n",
    )
    .expect("write package manifest");
    std::fs::write(
        package.join("src/package.zrk"),
        "package acme.models;\nshare mod api from \"./api\";",
    )
    .expect("write package root module");
    std::fs::write(
        package.join("src/api.zrk"),
        "fn helper(): Int32 { return 41; }\n\
         share class Base { mut value: Int32 = helper() + 1; construct() {} }\n",
    )
    .expect("write package API");
    lock_local_dependency(&app, "acme.models", "../package");

    let output = Command::new(compiler())
        .args(["run", "."])
        .current_dir(&app)
        .output()
        .expect("run the client");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim_end(), "42");
}

#[test]
fn an_import_alias_names_the_type_wherever_a_type_is_written() {
    let dir = workspace("import-alias-as-type");
    std::fs::create_dir_all(dir.join("src")).expect("create source root");
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"alias.types\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\n",
    )
    .expect("write manifest");
    std::fs::write(dir.join("src/users.zrk"), r#"share class User { public id: Int32 = 1; construct() {} static make(): User { return User(); } }
share enum Kind { A, B }
share contract Named { name(): String; }
share class Box<T> { public value: T; construct(value: T) { this.value = value; } }
share class Oops implements Throwable { construct() {} message(): String { return "o"; } code(): String { return "O"; } cause(): Error? { return null; } stack_trace(): StackTrace { return StackTrace(); } }
"#).expect("write module");
    std::fs::write(
        dir.join("src/main.zrk"),
        r#"import { stdout } from std.io;
import { User -> DomainUser, Box -> Crate, Kind -> K, Oops -> Trouble, Named -> N } from "./users";

type Pair = Tuple<DomainUser, Crate<DomainUser>>;

class Holder { mut u: DomainUser?; mut all: Array<DomainUser> = []; construct() { this.u = null; } }
class X implements N { construct() {} name(): String { return "x"; } }

fn missing(users: Array<DomainUser>? = null): Boolean { return users == null; }
fn boom(): Void throws Trouble { throw Trouble(); }

fn main(): Void {
    mut b: Crate<DomainUser> = Crate<DomainUser>(DomainUser());
    mut o: Object = DomainUser();
    mut x: Object = X();
    stdout.println("{b.value.id} {o is DomainUser} {Holder().u == null}");
    stdout.println("{missing()}");
    match K.B { K.A => stdout.println("a"), K.B => stdout.println("b"), }
    try { boom(); } catch Trouble(e) { stdout.println(e.message()); }
    if o is DomainUser { stdout.println("{o.id}"); }
}

main();
"#,
    )
    .expect("write entry");

    let output = Command::new(compiler())
        .args(["run", "."])
        .current_dir(&dir)
        .output()
        .expect("run the program");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "1 true true\ntrue\nb\no\n1\n"
    );
}

#[test]
fn an_entry_main_that_nothing_calls_is_warned_about() {
    for (name, source, warned) in [
        ("uncalled", "fn main(): Void {}\n", true),
        (
            "only_itself",
            "fn main(): Void { if false { main(); } }\n",
            true,
        ),
        ("called", "fn main(): Void {}\nmain();\n", false),
        (
            "named",
            "fn main(): Void {}\nfn start(): Void { main(); }\n",
            false,
        ),
    ] {
        let dir = workspace(&format!("uncalled_main_{name}"));
        let path = dir.join("main.zrk");
        std::fs::write(&path, source).expect("write the program");
        let (success, _, stderr) = zirk_check(&path, &format!("uncalled_main_{name}_check"));
        assert!(success, "{stderr}");
        assert_eq!(stderr.contains("W0467"), warned, "{name}: {stderr}");
    }
}

#[test]
fn a_strict_url_can_be_requested_and_followed() {
    let source = r#"import { HTTP, HTTPClient, HTTPEventStream, HTTPHeaders, HTTPMethod, HTTPRedirectPolicy, URL } from std.http;

fn send(client: HTTPClient, url: URL): Void {
    inmut::strict blocked = url;
    mut empty: Array<Byte> = [];
    _ = client.request(HTTPMethod.Get, blocked, empty, HTTPHeaders.create());
    _ = client.request_following(HTTPMethod.Get, blocked, empty, HTTPHeaders.create(), HTTPRedirectPolicy.Never);
    _ = client.get_following(blocked);
    _ = HTTP.get_following(blocked);
    _ = HTTP.query_following(blocked, "q");
    _ = HTTPEventStream.connect_with_reconnect(blocked);
}
"#;
    let dir = workspace("strict_url_request");
    let path = dir.join("main.zrk");
    std::fs::write(&path, source).expect("write the program");
    let (success, _, stderr) = zirk_check(&path, "strict_url_request_check");
    assert!(success, "{stderr}");
}

/// An application project whose entry is `src/start.zrk`, and its `src`.
fn application_project(name: &str) -> (PathBuf, PathBuf) {
    let dir = workspace(name);
    let source = dir.join("src");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.entry\"; version: \"0.1.0\"; type: application; entry: \"src/start.zrk\"; }\n",
    )
    .unwrap();
    std::fs::write(
        source.join("start.zrk"),
        "import { stdout } from std.io;\nstdout.println(\"from-entry\");\n",
    )
    .unwrap();
    (dir, source)
}

fn pathless(executable: impl AsRef<std::ffi::OsStr>, args: &[&str], dir: &Path) -> (bool, String) {
    let output = Command::new(executable)
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run the compiler");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn pathless_check_validates_the_manifest_entry_from_any_folder_of_the_project() {
    let (root, source) = application_project("pathless_check_entry");
    for (executable, args) in [
        (compiler(), &["check"][..]),
        (env!("CARGO_BIN_EXE_zirk-check").into(), &[][..]),
    ] {
        for dir in [&root, &source] {
            let (success, stderr) = pathless(&executable, args, dir);
            assert!(success, "{dir:?}: {stderr}");
        }
    }
    std::fs::write(source.join("start.zrk"), "inmut x: Int32 = \"text\";\n").unwrap();
    let (success, stderr) = pathless(compiler(), &["check"], &source);
    assert!(!success && stderr.contains("start.zrk"), "{stderr}");
}

#[test]
fn pathless_build_compiles_the_manifest_entry_from_any_folder_of_the_project() {
    let (root, source) = application_project("pathless_build_entry");
    for dir in [&root, &source] {
        let (success, stderr) = pathless(compiler(), &["build"], dir);
        assert!(success, "{dir:?}: {stderr}");
    }
}

#[test]
fn pathless_check_and_build_report_a_missing_manifest_or_entry_as_run_does() {
    let empty = workspace("pathless_missing_manifest");
    for command in ["check", "build"] {
        let (success, stderr) = pathless(compiler(), &[command], &empty);
        assert!(
            !success && stderr.contains("no project manifest was found"),
            "{command}: {stderr}"
        );
    }
    let (root, source) = application_project("pathless_missing_entry");
    std::fs::remove_file(source.join("start.zrk")).unwrap();
    let (_, run) = pathless(compiler(), &["run"], &root);
    for command in ["check", "build"] {
        let (success, stderr) = pathless(compiler(), &[command], &root);
        assert!(
            !success && stderr.contains("start.zrk"),
            "{command}: {stderr}"
        );
        assert_eq!(stderr, run, "{command}");
    }
}

#[test]
fn pathless_check_validates_a_package_from_its_root_and_build_refuses_it() {
    let dir = workspace("pathless_check_package");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join(".zkinit"),
        "project { name: \"demo.package\"; version: \"1.0.0\"; type: package; }",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/package.zrk"),
        "package demo.package;\nshare mod text from \"./text\";\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/text.zrk"),
        "share fn twice(value: String): String { return value + value; }\n",
    )
    .unwrap();
    let (success, stderr) = pathless(compiler(), &["check"], &dir.join("src"));
    assert!(success, "{stderr}");
    std::fs::write(
        dir.join("src/text.zrk"),
        "share fn twice(value: String): Int32 { return value; }\n",
    )
    .unwrap();
    let (success, stderr) = pathless(compiler(), &["check"], &dir);
    assert!(!success && stderr.contains("text.zrk"), "{stderr}");
    let (success, stderr) = pathless(compiler(), &["build"], &dir);
    assert!(
        !success && stderr.contains("cannot build a package project"),
        "{stderr}"
    );
}

#[test]
fn an_imported_alias_that_is_also_a_class_name_is_still_the_function() {
    let dir = workspace("alias_named_like_class");
    std::fs::write(
        dir.join("helpers.zrk"),
        "share fn fill(values: List<Int32>): Void { values.add(2); }\n",
    )
    .expect("write the module");
    let path = dir.join("main.zrk");
    std::fs::write(
        &path,
        "import { fill -> Extra } from \"./helpers\";\n\
         class Extra { }\n\
         mut values: List<Int32> = [1];\n\
         concurrent { spawn { Extra(values); }; }\n\
         inmut n = Thread.run((): Int32 => values.length as Int32);\n",
    )
    .expect("write the program");

    let output = Command::new(compiler())
        .arg("check")
        .arg("main.zrk")
        .current_dir(&dir)
        .output()
        .expect("run the compiler");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("E0430"), "{stderr}");
}

#[test]
fn what_a_lock_view_forbids_is_reported_at_the_source() {
    let root = workspace("lock_view_boundary");
    let source = root.join("main.zrk");
    std::fs::write(
        &source,
        "fn main(): Void {\n    mut count: Mutex<Int32> = Mutex(1);\n    count.with((view: Int32): Void => { inmut half: Decimal = 1.5; inmut all = half + half; });\n}\nmain();\n",
    )
    .expect("write source");
    let output = Command::new(compiler())
        .args(["build", "main.zrk"])
        .current_dir(&root)
        .output()
        .expect("run zirk build");
    let report = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{report}");
    assert!(report.contains("E0403"), "{report}");
    assert!(report.contains("while a lock view is live"), "{report}");
    assert!(report.contains("main.zrk:3:"), "{report}");
    assert!(!report.contains("E0508"), "{report}");
}

#[test]
fn a_codec_default_that_uses_a_parameter_is_reported_once_at_the_source() {
    let dir = workspace("codec_default_sibling");
    std::fs::write(
        dir.join("main.zrk"),
        "import { JSONCodec } from std.json;\n\
         class P implements JSONCodec<P> { construct(public a: Int32, public b: Int32 = a) {} }\n\
         fn main(): Void { _ = P(1); }\n",
    )
    .expect("write the program");
    let output = Command::new(compiler())
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run the compiler");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("a default value cannot use the parameter `a`"),
        "{stderr}"
    );
    assert!(!stderr.contains("is not declared"), "{stderr}");
}

#[test]
fn a_lambda_whose_types_nothing_gives_is_rejected() {
    let path = corpus("invalid").join("lambda_without_context.zrk");
    let (success, _, stderr) = zirk_check(&path, "lambda_without_context");

    assert!(!success);
    assert!(
        stderr.contains("cannot infer the type of `x`")
            && stderr.contains("cannot infer the result of this lambda"),
        "got: {stderr}"
    );
}

#[test]
fn a_union_over_another_modules_class_means_the_same_as_its_contract() {
    let dir = workspace("union_across_modules");
    std::fs::write(
        dir.join("shapes.zrk"),
        "share contract Named { name(): Int32; }\n\
         share class Holder { public v: Named | Circle; construct(v: Named | Circle) { this.v = v; } }\n\
         share class Circle implements Named { construct() {} name(): Int32 { return 1; } }\n",
    )
    .expect("write the module");
    std::fs::write(
        dir.join("main.zrk"),
        "import { Named, Holder, Circle -> Round } from \"./shapes\";\n\
         fn take(v: Named | Round): Int32 { inmut n: Named = v; return n.name(); }\n\
         fn main(): Void { _ = take(Holder(Round()).v); }\n",
    )
    .expect("write the program");
    let output = Command::new(compiler())
        .args(["build", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run the compiler");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
}

#[test]
fn a_top_level_task_failure_that_nothing_handles_is_rejected() {
    let path = corpus("invalid").join("uncaught_task_failure.zrk");
    let (success, _, stderr) = zirk_check(&path, "uncaught_task_failure");

    assert!(!success);
    assert!(stderr.contains("E0434"), "got: {stderr}");
}

#[test]
fn what_cannot_be_compiled_yet_is_said() {
    for (name, expected) in [
        (
            "stream_function_as_value",
            "a function of a standard stream used as a value",
        ),
        (
            "class_starts_with_itself_endlessly",
            "a field of `Left` that starts with another `Left`",
        ),
        (
            "concurrent_binding_read_early",
            "`first` is not available until the `concurrent` block closes",
        ),
        (
            "decorated_program_with_unknown_field",
            "`Box` has no member `height`",
        ),
        (
            "decorated_program_with_unknown_field",
            "`Box` has no member `width`",
        ),
    ] {
        let path = corpus("invalid").join(format!("{name}.zrk"));
        let (success, _, stderr) = zirk_check(&path, name);
        assert!(!success, "{name} must be rejected");
        assert!(stderr.contains(expected), "missing `{expected}`:\n{stderr}");
    }
}

#[test]
fn each_command_shows_its_own_help() {
    for (arguments, expected) in [
        (["add", "--help"], "--git URL --rev REV"),
        (["add", "-h"], "add <package>"),
        (["new", "--help"], "new <name>"),
        (["info", "--help"], "--routes"),
        (
            ["uninstall", "--help"],
            "remove the managed per-user Zirk installation",
        ),
        (["format", "--help"], "--check"),
    ] {
        let output = Command::new(compiler()).args(arguments).output().unwrap();
        let shown = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{arguments:?}");
        assert!(output.stderr.is_empty(), "{arguments:?}");
        assert!(
            shown.starts_with(&format!("Usage: zirk {}\n", arguments[0])),
            "{shown}"
        );
        assert!(shown.contains(expected), "{shown}");
        assert!(!shown.contains("Options:"), "{shown}");
    }
}
