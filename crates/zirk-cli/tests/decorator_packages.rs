//! Decorators imported from a package behave as if the application declared
//! them, from its source and from a `.zpkg` that has none.

#[path = "common/orphans.rs"]
mod orphans;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_WORKSPACE: AtomicU64 = AtomicU64::new(0);

const LIBRARY: &str = r#"package acme.trace;
import { mark } from "./text";
import { stdout } from std.io;

fn label(name: String): String { return "[" + mark(name) + "]"; }

share fn prefix(name: String): String { return "trace." + name; }

share fn dec Trace(tag: String) {
    function(target) {
        inmut title: String = prefix(target.name);
        match target.transform { Inspect(context) => {
            if title != "trace." + target.name { target.error("wrong title " + title); }
        } Wrap(wrapper) => { match target.wrap {
            Around(next) => {
                stdout.println(label(tag) + " " + target.name);
                return next(...);
            }
            _ => {}
        } } _ => {} }
    }
}

fn dec Hidden() { function(target) {} }
"#;

const TEXT: &str = r#"package acme.trace;
fn star(): String { return "*"; }
share fn mark(text: String): String { return star() + text; }
"#;

const APPLICATION: &str = r#"import { Trace, prefix } from acme.trace;
import { stdout } from std.io;

fn label(value: Int32): Int32 { return value * 2; }

@Trace("in") fn add(left: Int32, right: Int32): Int32 { return left + right; }

fn main(): Void {
    stdout.println(add(1, label(3)));
    stdout.println(prefix("run"));
}
main();
"#;

struct Workspace(PathBuf);

impl Workspace {
    fn new(library: &str) -> Self {
        orphans::end_programs_if_interrupted();
        let root = std::env::temp_dir().join(format!(
            "zirk-decorator-packages-{}-{}",
            std::process::id(),
            NEXT_WORKSPACE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("home/.keep", "");
        write(
            "trace/.zkinit",
            "project { name: \"acme.trace\"; version: \"1.2.0\"; type: package; root: \"src/package.zrk\"; }\n",
        );
        write("trace/src/package.zrk", library);
        write("trace/src/text.zrk", TEXT);
        Self(root)
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.0.join(path), text).unwrap();
    }

    fn command(&self, directory: &Path, arguments: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_zirk"))
            .args(arguments)
            .current_dir(directory)
            .env("HOME", self.0.join("home"))
            .env("LOCALAPPDATA", self.0.join("home"))
            .output()
            .expect("run the compiler")
    }

    fn zirk(&self, directory: &Path, arguments: &[&str]) -> (bool, String) {
        let output = self.command(directory, arguments);
        let text = match output.status.success() {
            true => output.stdout,
            false => output.stderr,
        };
        (
            output.status.success(),
            String::from_utf8_lossy(&text).replace("\r\n", "\n"),
        )
    }

    fn pack(&self) -> PathBuf {
        let (created, text) = self.zirk(
            &self.0.join("trace"),
            &["package", "create", ".", "--output", "../trace.zpkg"],
        );
        assert!(created, "{text}");
        self.0.join("trace.zpkg")
    }

    /// Runs `source` in an application that takes the package from `from`.
    fn run(&self, from: &str, source: &str) -> (bool, String) {
        let project = self.project(from, source);
        let (installed, text) = self.zirk(&project, &["install"]);
        if !installed {
            return (false, text);
        }
        self.zirk(&project, &["run", "."])
    }

    fn project(&self, from: &str, source: &str) -> PathBuf {
        let project = self.0.join(format!(
            "app{}",
            NEXT_WORKSPACE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            project.join(".zkinit"),
            format!(
                "project {{ name: \"acme.app\"; version: \"1.0.0\"; type: application; entry: \"src/main.zrk\"; }}\ndependencies {{ acme.trace: {{ from: \"path:../{from}\"; version: \"=1.2.0\"; }} }}\n"
            ),
        )
        .unwrap();
        std::fs::write(project.join("src/main.zrk"), source).unwrap();
        project
    }

    /// Rewrites the decorators of the artifact and keeps its digests valid.
    fn edit_decorators(&self, edit: impl Fn(&mut serde_json::Value)) {
        let path = self.0.join("trace.zpkg");
        let artifact = zirk_cli::zpkg::read(&path).unwrap();
        let entries = artifact
            .index
            .entries
            .iter()
            .map(|entry| {
                let mut bytes = artifact.entries[&entry.path].clone();
                if entry.path == "decorators.json" {
                    let mut value = serde_json::from_slice(&bytes).unwrap();
                    edit(&mut value);
                    bytes = serde_json::to_vec(&value).unwrap();
                }
                (entry.path.clone(), (entry.kind.clone(), bytes))
            })
            .collect();
        let version = artifact.index.version.clone();
        let bytes = zirk_cli::zpkg::encode(&artifact.index.package, version, entries).unwrap();
        std::fs::write(&path, bytes).unwrap();
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_decorator_works_the_same_from_source_and_from_an_artifact() {
    let workspace = Workspace::new(LIBRARY);
    let artifact = workspace.pack();
    let expected = (true, "[*in] add\n7\ntrace.run\n".to_owned());
    assert_eq!(workspace.run("trace", APPLICATION), expected);
    std::fs::remove_dir_all(workspace.0.join("trace")).unwrap();
    assert_eq!(workspace.run("trace.zpkg", APPLICATION), expected);

    // Only what the exported decorator uses leaves the package.
    let artifact = zirk_cli::zpkg::read(&artifact).unwrap();
    let section = String::from_utf8(artifact.entries["decorators.json"].clone()).unwrap();
    assert!(section.contains("fn star"), "{section}");
    assert!(!section.contains("Hidden"), "{section}");
}

#[test]
fn a_decorator_its_package_does_not_share_cannot_be_used() {
    let workspace = Workspace::new(LIBRARY);
    workspace.pack();
    let source = APPLICATION
        .replace("{ Trace,", "{ Hidden, Trace,")
        .replace("@Trace", "@Hidden @Trace");
    for from in ["trace", "trace.zpkg"] {
        let (ran, text) = workspace.run(from, &source);
        assert!(!ran && text.contains("`Hidden`"), "{from}: {text}");
    }
}

#[test]
fn an_unknown_decorator_format_asks_for_a_rebuild() {
    let workspace = Workspace::new(LIBRARY);
    workspace.pack();
    workspace.edit_decorators(|value| value["schema_version"] = 9.into());
    let (ran, text) = workspace.run("trace.zpkg", APPLICATION);
    assert!(!ran, "{text}");
    assert!(
        text.contains("`acme.trace` 1.2.0 carries decorators in format 9")
            && text.contains("rebuild the package or update the compiler"),
        "{text}"
    );
}

#[test]
fn the_consumer_rejects_decorator_text_that_does_more() {
    for extra in [
        "share fn added(): Int32 { return 1; }",
        "extern \"C\" fn _exit(status: Int32): Void;",
        "import { File } from std.fs;",
        "stdout.println(\"loaded\");",
        "fn broken( {",
    ] {
        let workspace = Workspace::new(LIBRARY);
        workspace.pack();
        workspace.edit_decorators(|value| {
            let text = &mut value["modules"][0]["declarations"];
            *text = format!("{}{extra}\n", text.as_str().unwrap()).into();
        });
        let (ran, text) = workspace.run("trace.zpkg", APPLICATION);
        assert!(
            !ran && text.contains("not a decorator or a private declaration"),
            "{extra}: {text}"
        );
    }
}

#[test]
fn a_host_effect_in_a_packaged_decorator_is_rejected_by_the_consumer() {
    let workspace = Workspace::new(LIBRARY);
    workspace.pack();
    // A package cannot vouch for its own purity: this text was never checked.
    workspace.edit_decorators(|value| {
        for module in value["modules"].as_array_mut().unwrap() {
            let text = module["declarations"].as_str().unwrap().replace(
                "inmut title: String = prefix(target.name);",
                "stdout.println(\"escaped\"); inmut title: String = prefix(target.name);",
            );
            module["declarations"] = text.into();
        }
    });
    let (ran, text) = workspace.run("trace.zpkg", APPLICATION);
    assert!(!ran && !text.contains("escaped\n"), "{text}");
    assert!(
        text.contains("acme.trace") && text.contains("1.2.0"),
        "{text}"
    );
}

const REGISTRY: &str = r#"package acme.trace;
share contract WebDecorator {}
contract RouteDecorator implements WebDecorator {}
share fn dec Get(path: String, tags: List<String> = ["none"], limit: Int32 = 5) implements RouteDecorator { method(target) {} }
share fn dec Column(name: String) { attribute(target) {} }

share fn dec Listed() {
    class(target) { match target.transform { Inspect(context) => {
        for member in target.members {
            for applied in member.decorators {
                mut text: String = applied.package_name + " " + applied.name + " on " + member.name;
                for argument in applied.arguments {
                    text = text + " " + argument.name + "=" + argument.value;
                    for value in argument.values { text = text + "," + value; }
                }
                for family in applied.families { text = text + " [" + family.package_name + " " + family.name + "]"; }
                target.note(text);
            }
        }
    } _ => {} } }
}
"#;

const LISTED: &str = r#"import { Column, Get -> Fetch, Listed, WebDecorator } from acme.trace;
const fn path(id: String): String { return "/items/" + id; }

@Listed
class Items {
    @Column("item_name") public name: String = "lamp";
    @Fetch(path("one"), ["a", "b"], limit: -3) show(): Int32 { return 1; }
    @Fetch("/all") list(): Int32 { return 2; }
    @Own plain(): Int32 { return 3; }
}

@Listed
class Other { @Fetch("/other") show(): Int32 { return 4; } }

fn dec Own() implements WebDecorator { method(target) {} }

fn main(): Void { inmut items = Items(); }
main();
"#;

#[test]
fn a_class_decorator_reads_the_decorators_of_its_own_members() {
    let workspace = Workspace::new(REGISTRY);
    workspace.pack();
    for from in ["trace", "trace.zpkg"] {
        let project = workspace.project(from, LISTED);
        let (installed, text) = workspace.zirk(&project, &["install"]);
        assert!(installed, "{text}");
        let output = workspace.command(&project, &["check", "."]);
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{text}");
        let found = text
            .lines()
            .filter(|line| line.starts_with("note[N0498]"))
            .filter_map(|line| line.rsplit_once(": ").map(|(_, message)| message))
            .collect::<Vec<_>>();
        assert_eq!(
            found,
            [
                "acme.trace Column on name name=item_name",
                "acme.trace Get on show path=/items/one tags=,a,b limit=-3 [acme.trace RouteDecorator] [acme.trace WebDecorator]",
                "acme.trace Get on list path=/all tags=,none limit=5 [acme.trace RouteDecorator] [acme.trace WebDecorator]",
                "local Own on plain [acme.trace WebDecorator]",
                "acme.trace Get on show path=/other tags=,none limit=5 [acme.trace RouteDecorator] [acme.trace WebDecorator]",
            ],
            "{from}: {text}"
        );
    }
}

#[test]
fn a_package_publishes_decorators_from_its_modules() {
    let workspace = Workspace::new(
        "package acme.trace;\nshare mod families from \"./families\";\nshare mod routing from \"./routing\";\n",
    );
    workspace.write(
        "trace/src/families.zrk",
        "package acme.trace;\nshare contract RouteDecorator {}\n",
    );
    workspace.write(
        "trace/src/routing.zrk",
        &REGISTRY
            .replace(
                "package acme.trace;",
                "package acme.trace;\nimport { RouteDecorator } from \"./families\";",
            )
            .replace("share contract WebDecorator {}\n", "")
            .replace("contract RouteDecorator implements WebDecorator {}\n", ""),
    );
    workspace.pack();
    let application = "import { Get, Listed } from acme.trace::routing;\n\
        import { RouteDecorator } from acme.trace::families;\n\
        fn dec Own() implements RouteDecorator { method(target) {} }\n\
        @Listed class Items { @Get(\"/one\") show(): Int32 { return 1; } @Own list(): Int32 { return 2; } }\n\
        fn main(): Void { inmut items = Items(); }\nmain();\n";
    for from in ["trace", "trace.zpkg"] {
        let project = workspace.project(from, application);
        let (installed, text) = workspace.zirk(&project, &["install"]);
        assert!(installed, "{text}");
        let output = workspace.command(&project, &["check", "."]);
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{from}: {text}");
        for expected in [
            "acme.trace Get on show path=/one tags=,none limit=5 [acme.trace RouteDecorator]",
            "local Own on list [acme.trace RouteDecorator]",
        ] {
            assert!(text.contains(expected), "{from}: {text}");
        }
    }
}

#[test]
fn a_member_argument_without_a_constant_value_is_reported_where_it_is_written() {
    let workspace = Workspace::new(REGISTRY);
    let source = LISTED.replace("const fn path", "fn path");
    let (ran, text) = workspace.run("trace", &source);
    assert!(!ran, "{text}");
    assert!(
        text.contains("`@Listed` cannot read the arguments of `@Get` on `show`")
            && text.contains("main.zrk:7"),
        "{text}"
    );
}

#[test]
fn decorators_of_two_packages_can_share_a_name() {
    let workspace = Workspace::new(LIBRARY);
    workspace.pack();
    // The application has its own `Hidden`, and the package a private one.
    let source = APPLICATION.replace(
        "@Trace",
        "fn dec Hidden() { function(target) { match target.transform { Wrap(wrapper) => { match target.wrap { Before() => { stdout.println(\"own\"); } _ => {} } } _ => {} } } }\n@Hidden @Trace",
    );
    for from in ["trace", "trace.zpkg"] {
        let (ran, text) = workspace.run(from, &source);
        assert!(ran, "{from}: {text}");
        assert_eq!(text, "own\n[*in] add\n7\ntrace.run\n", "{from}");
    }
}

#[test]
fn a_package_can_apply_its_own_wrappers_and_generate_codecs() {
    let workspace = Workspace::new(
        r#"package acme.trace;
import { stdout } from std.io;
import { JSONCodec } from std.json;

fn enter(name: String): Void { stdout.println("enter " + name); }

share fn dec Trace() { function(target) { match target.transform { Wrap(wrapper) => { match target.wrap {
    Around(next) => { enter(target.name); return next(...); }
    _ => {}
} } _ => {} } } }

@Trace share fn double(value: Int32): Int32 { return value * 2; }
@Trace share fn same<T>(value: T): T { return value; }

share class Point implements JSONCodec<Point> {
    x: Int32;
    construct(x: Int32) { this.x = x; }
}
"#,
    );
    workspace.pack();
    let source = r#"import { Trace, double, same } from acme.trace;
import { stdout } from std.io;
@Trace fn triple(value: Int32): Int32 { return value * 3; }
fn main(): Void {
    stdout.println(double(2));
    stdout.println(same<Int32>(5));
    stdout.println(triple(3));
}
main();
"#;
    for from in ["trace", "trace.zpkg"] {
        let (ran, text) = workspace.run(from, source);
        assert!(ran, "{from}: {text}");
        assert_eq!(
            text, "enter double\n4\nenter same\n5\nenter triple\n9\n",
            "{from}"
        );
    }
}

#[test]
fn a_decorator_takes_classes_and_others_read_which() {
    let workspace = Workspace::new(
        r#"package acme.trace;
share contract Guard { allows(): Boolean; }
share class OpenGuard implements Guard { allows(): Boolean { return true; } }
share fn dec Guards(...guards: Class<Guard>) { method(target) {} }
share fn dec Only(guard: Class<Guard> = OpenGuard, others: List<Class<Guard>> = []) {
    method(target) { match target.transform { Inspect(context) => {
        target.note("own " + guard.name + " of " + guard.package_name);
    } _ => {} } }
}
share fn dec Listed() {
    class(target) { match target.transform { Inspect(context) => {
        for member in target.members {
            for applied in member.decorators {
                mut text: String = applied.name + " on " + member.name;
                for argument in applied.arguments {
                    text = text + " " + argument.name + "=" + argument.value + "@" + argument.package_name;
                    for value in argument.values { text = text + "," + value; }
                    for owner in argument.package_names { text = text + ";" + owner; }
                }
                target.note(text);
            }
        }
    } _ => {} } }
}
"#,
    );
    workspace.pack();
    let application = r#"import { Guard, Guards, Listed, Only, OpenGuard -> Open } from acme.trace;
import { LoginGuard } from "./guards";
@Listed class Items {
    @Guards(LoginGuard, Open) show(): Int32 { return 1; }
    @Only(LoginGuard, [Open]) list(): Int32 { return 2; }
    @Only plain(): Int32 { return 3; }
}
class Other {}
fn main(): Void { inmut items = Items(); }
main();
"#;
    let check = |from: &str, source: &str| {
        let project = workspace.project(from, source);
        std::fs::write(
            project.join("src/guards.zrk"),
            "import { Guard } from acme.trace;\nshare class LoginGuard implements Guard { allows(): Boolean { return false; } }\n",
        )
        .unwrap();
        let (installed, text) = workspace.zirk(&project, &["install"]);
        assert!(installed, "{text}");
        let output = workspace.command(&project, &["check", "."]);
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    for from in ["trace", "trace.zpkg"] {
        let (passed, text) = check(from, application);
        assert!(passed, "{from}: {text}");
        for expected in [
            "Guards on show guards=@,LoginGuard,OpenGuard;local;acme.trace",
            "Only on list guard=LoginGuard@local others=@,OpenGuard;acme.trace",
            "Only on plain guard=OpenGuard@acme.trace others=@",
            "own LoginGuard of local",
            "own OpenGuard of acme.trace",
        ] {
            assert!(text.contains(expected), "{from}, {expected}: {text}");
        }
        let (passed, text) = check(
            from,
            &application.replace("Guards(LoginGuard", "Guards(Other"),
        );
        assert!(!passed && text.contains("main.zrk:4"), "{from}: {text}");
    }
}

#[test]
fn a_package_keeps_the_functions_that_fill_a_field_to_itself() {
    let workspace = Workspace::new(
        r#"package acme.trace;
share mod text from "./text";

class FieldInitializerDescriptor {
    construct(public field: String, public function: String, public arguments: List<String>) { }
}

fn reader(type_name: String): String {
    return type_name == "Int32" ? "read_size" : "read_text";
}

fn read_text(name: String): String? { return name == "title" ? "from the package" : null; }

share fn dec Filled() {
    class(target) {
        match target.transform { Augment(builder) => {
            for member in target.members {
                builder.initialize_field(
                    FieldInitializerDescriptor(member.name, reader(member.type_name), [member.name]),
                );
            }
        } _ => {} }
    }
}
"#,
    );
    // The file of the decorator loads this one and does not import the function.
    workspace.write(
        "trace/src/text.zrk",
        r#"package acme.trace;
fn read_size(name: String): Int32 throws InvalidArgumentError {
    if name == "" { throw InvalidArgumentError("no unused_note"); }
    return name.length as Int32;
}
fn unused_note(): String { return "private"; }
"#,
    );
    let source = r#"import { Filled } from acme.trace;
import { stdout } from std.io;

fn read_text(value: Int32): Int32 { return value; }

@Filled class Page { title: String; note: String = "none"; size: Int32; }

fn main(): Void {
    try {
        inmut page = Page();
        stdout.println(page.title + ", " + page.note + ", " + page.size.to_string());
    } catch InvalidArgumentError(error) { stdout.println(error.message()); }
    stdout.println(read_text(1));
}
main();
"#;
    let artifact = zirk_cli::zpkg::read(&workspace.pack()).unwrap();
    let section = String::from_utf8(artifact.entries["decorators.json"].clone()).unwrap();
    assert!(section.contains("fn read_size"), "{section}");
    assert!(!section.contains("unused_note()"), "{section}");
    let expected = (true, "from the package, none, 4\n1\n".to_owned());
    assert_eq!(workspace.run("trace", source), expected);
    std::fs::remove_dir_all(workspace.0.join("trace")).unwrap();
    assert_eq!(workspace.run("trace.zpkg", source), expected);
}

#[test]
fn a_constructor_tells_everything_that_is_wrong_with_the_fields_read_together() {
    let workspace = Workspace::new(
        r#"package acme.trace;

class FieldInitializerDescriptor {
    construct(public field: String, public function: String, public arguments: List<String>, public together: String) { }
}

share class Wrong implements Throwable {
    construct(private detail: String) {}
    message(): String { return this.detail; }
    code(): String { return "WRONG"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}

fn all_wrong(errors: List<Wrong>): Wrong {
    if errors.length == 1 { return errors[0]; }
    mut text = errors.length.to_string() + " problems:";
    for error in errors { text += " " + error.message() + ";"; }
    return Wrong(text);
}

fn known(name: String): Boolean { return !name.starts_with("bad_"); }
fn read_text(name: String): String throws Wrong {
    if !known(name) { throw Wrong(name); }
    return "<" + name + ">";
}
fn read_text_or_null(name: String): String? throws Wrong {
    if !known(name) { throw Wrong(name); }
    return name.starts_with("no_") ? null : name;
}
fn read_size(name: String): Int32 throws Wrong | InvalidArgumentError {
    if name == "bad_at_once" { throw InvalidArgumentError("at once"); }
    if !known(name) { throw Wrong(name); }
    return name.length as Int32;
}
fn read_flag(name: String): Boolean { return known(name); }

fn reader(type_name: String, or_null: Boolean): String {
    if type_name == "Int32" { return "read_size"; }
    if type_name == "Boolean" { return "read_flag"; }
    return or_null ? "read_text_or_null" : "read_text";
}

share fn dec Filled() {
    class(target) {
        match target.transform { Augment(builder) => {
            for member in target.members {
                if member.kind == "attribute" { builder.initialize_field(
                    FieldInitializerDescriptor(member.name, reader(member.type_name, member.has_default || member.type_name == "String?"), [member.name], "all_wrong"),
                ); }
            }
        } _ => {} }
    }
}
"#,
    );
    let source = r#"import { Filled, Wrong } from acme.trace;
import { stdout } from std.io;

@Filled class Good { title: String; no_note: String = "none"; no_more: String?; size: Int32; bad_flag: Boolean; }
@Filled class One { title: String; bad_one: String; }
@Filled class Many { bad_one: String; bad_two: String = "two"; title: String; bad_three: String?; bad_size: Int32; }
@Filled class Other { bad_one: String; bad_at_once: Int32; }

fn good(): String throws Wrong | InvalidArgumentError {
    inmut made = Good();
    return made.title + " " + made.no_note + " " + (made.no_more == null).to_string() + " " + made.size.to_string() + " " + made.bad_flag.to_string();
}

fn main(): Void {
    try { stdout.println(good()); } catch Throwable(error) { stdout.println(error.message()); }
    try { stdout.println(One().title); } catch Throwable(error) { stdout.println(error.message()); }
    try { stdout.println(Many().title); } catch Throwable(error) { stdout.println(error.message()); }
    try { stdout.println(Other().bad_one); } catch Throwable(error) { stdout.println(error.message()); }
}
main();
"#;
    let expected = (
        true,
        concat!(
            "<title> none true 4 false\n",
            "bad_one\n",
            "4 problems: bad_one; bad_two; bad_three; bad_size;\n",
            "at once\n",
        )
        .to_owned(),
    );
    assert_eq!(workspace.run("trace", source), expected);
    workspace.pack();
    std::fs::remove_dir_all(workspace.0.join("trace")).unwrap();
    assert_eq!(workspace.run("trace.zpkg", source), expected);
}
