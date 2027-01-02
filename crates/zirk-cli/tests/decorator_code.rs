//! Decorators that attach values and write code for the whole program.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A directory with these files, which goes away with the test.
struct Files(PathBuf);

impl Files {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let files = Self::unprepared(name, files);
        if files.0.join("app/.zkinit").exists() {
            files.install();
        }
        files
    }

    fn install(&self) {
        let (installed, printed, errors) = self.zirk_in("app", &["install"]);
        assert!(installed, "{printed}\n{errors}");
    }

    fn unprepared(name: &str, files: &[(&str, &str)]) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("decorator_code_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().expect("a file is in a directory"))
                .expect("create the directory");
            std::fs::write(path, text).expect("write the file");
        }
        std::fs::create_dir_all(root.join("home")).expect("create a personal directory");
        Self(root)
    }

    fn zirk(&self, command: &str, what: &str) -> (bool, String, String) {
        self.zirk_in("", &[command, what])
    }

    fn zirk_in(&self, directory: &str, arguments: &[&str]) -> (bool, String, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .args(arguments)
            .current_dir(self.0.join(directory))
            .env("HOME", self.0.join("home"))
            .env("LOCALAPPDATA", self.0.join("home"))
            .output()
            .expect("run zirk");
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        (
            output.status.success(),
            text(&output.stdout),
            text(&output.stderr),
        )
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(Path::new(&self.0));
    }
}

fn prints(name: &str, files: &[(&str, &str)], what: &str, expected: &str) {
    let files = Files::new(name, files);
    let (success, printed, errors) = files.zirk("run", what);
    assert!(success, "{name}: {printed}\n{errors}");
    assert_eq!(printed, expected, "{name}");
}

const COMMANDS: &str = r#"import { stdout } from std.io;
import { Code } from std.decorators;

enum Level { Low, High(value: Int32) }

class Command {
    construct(inmut name: String, inmut words: List<String>, inmut level: Level) { }
}

fn weight(level: Level): Int64 {
    return match level { Level.Low => 1; Level.High(value) => value; };
}

fn dec command(name: String) {
    function(target) {
        match target.transform {
            Inspect(context) => {
                target.attach(Command(name, List<String>(name, "help"), Level.High(7)));
            }
            _ => { }
        }
    }
    program(program) {
        mut cases = List<Code>();
        mut names = Map<String, Boolean>();
        for found in program.attached<Command>() {
            inmut value = found.value;
            if names.contains_key(value.name) {
                program.error(found.id, "the command `{value.name}` exists twice", "", "give it another name");
                continue;
            }
            names.set(value.name, true);
            cases.add(code { if name == $(value.name) { $(found.target.reference)(); return $(weight(value.level)); } });
        }
        inmut made = program.new_name("last");
        program.add(code { fn $(made)(): Int64 { return 0; } });
        program.write_body("run", code { $(cases) return $(made)(); });
    }
}

fn run(name: String): Int64 { return -1; }

@command("hi")
fn hi(): Void { stdout.println("hi!"); }

@command("bye \"\{name\}\" \\")
fn bye(): Void { stdout.println("bye!"); }

fn main(): Void {
    stdout.println("{run("hi")}");
    stdout.println("{run("bye \"\{name\}\" \\")}");
    stdout.println("{run("other")}");
}
main();
"#;

#[test]
fn a_program_without_web_writes_its_table_of_commands() {
    prints(
        "commands",
        &[("main.zrk", COMMANDS)],
        "main.zrk",
        "hi!\n7\nbye!\n7\n0\n",
    );
}

/// What a wrong program says, and where.
#[test]
fn errors_are_told_where_they_are() {
    let cases: &[(&str, &str, &str, &[&str])] = &[
        (
            "twice",
            "@command(\"bye \\\"\\{name\\}\\\" \\\\\")",
            "@command(\"hi\")",
            &[
                "the command `hi` exists twice",
                "main.zrk:47",
                "another name",
            ],
        ),
        (
            "syntax",
            "$(cases) return $(made)();",
            "$(cases) return ) $(made)();",
            &["the `program` block of `@command` wrote this code"],
        ),
        (
            "type",
            "$(cases) return $(made)();",
            "$(cases) return \"x\";",
            &["the `program` block of `@command` wrote this code"],
        ),
        (
            "no_function",
            "write_body(\"run\"",
            "write_body(\"runs\"",
            &["writes the body of `runs`, which does not exist"],
        ),
        (
            "block",
            "mut cases = List<Code>();",
            "mut cases: Int64 = List<Code>();",
            &["main.zrk:24"],
        ),
        (
            "endless",
            "mut cases = List<Code>();",
            "mut cases = List<Code>(); loop { names_of(); }",
            &["a loop that does not end"],
        ),
        (
            "host",
            "mut cases = List<Code>();",
            "mut cases = List<Code>(); stdout.println(\"x\");",
            &["cannot run", "no files"],
        ),
        (
            "text",
            "target.attach(Command(name, List<String>(name, \"help\"), Level.High(7)));",
            "target.attach(name);",
            &["from String to Object"],
        ),
        (
            "huge",
            "mut cases = List<Code>();",
            "mut cases = List<Code>(); mut big = code { 1; }; for i in 0..40 { big = code { $(big) $(big) }; } program.add(big);",
            &["is too large"],
        ),
        (
            "name",
            "program.new_name(\"last\")",
            "Code.name(\"a b\")",
            &["writes the name `a b`"],
        ),
        (
            "reserved",
            "program.new_name(\"last\")",
            "Code.__zirk_code_written(0, List<String>(\"x\"), List<Code>())",
            &["reserved for the compiler"],
        ),
        (
            "reserved_inside",
            "program.new_name(\"last\")",
            "code { \"{a__zirk_code_dollar__b}\" }",
            &["reserved for the compiler"],
        ),
        (
            "import",
            "import { Code } from std.decorators;\n",
            "",
            &["import { Code"],
        ),
        (
            "decorated",
            "program.add(code { fn",
            "program.add(code { @command(\"x\") fn",
            &["cannot be added", "decorators already ran"],
        ),
    ];
    let with_helper = |text: String| {
        text.replace(
            "fn run(name",
            "fn names_of(): Int64 { return 1; }\nfn run(name",
        )
    };
    std::thread::scope(|scope| {
        for (name, from, to, expected) in cases {
            scope.spawn(move || {
                assert!(COMMANDS.contains(from), "{name}");
                let text = with_helper(COMMANDS.replacen(from, to, 1));
                let files = Files::new(name, &[("main.zrk", &text)]);
                let (success, printed, errors) = files.zirk("check", "main.zrk");
                assert!(!success, "{name} should not compile: {printed}");
                for expected in *expected {
                    assert!(errors.contains(expected), "{name}: {expected}\n{errors}");
                }
            });
        }
    });
}

const LIBRARY: &str = r#"package acme.boxes;

import { Code, Program, ClassInfo, CallableInfo } from std.decorators;

// Not shared: the program cannot name it, and the code written can.
class Box { construct(inmut text: String) { } show(): String { return "[" + this.text + "]"; } }
class Kept { construct() { } }

share fn dec Keep() {
    class(target) { match target.transform { Inspect(context) => { target.attach(Kept()); } _ => { } } }
    program(program) {
        mut classes = Map<String, ClassInfo>();
        for found in program.classes() { classes.set(found.id, found); }
        mut made = Map<String, Code>();
        mut steps = List<Code>();
        mut parts = List<Code>();
        for found in program.attached<Kept>() {
            inmut object = create(program, classes, made, steps, found.target.id, found.id);
            if object == null { return; }
            inmut of = classes.get(found.target.id);
            if of == null { return; }
            for method in of.methods {
                if method.parameters.length > 0 || method.errors.length == 0 { continue; }
                parts.add(code {
                    try { text += Box($(object).$(Code.name(method.name))()).show(); }
                    catch Throwable(failed) { text += "failed"; }
                });
            }
        }
        program.write_body("all", code { mut text = ""; $(steps) $(parts) return text; });
    }
}

fn create(program: Program, classes: Map<String, ClassInfo>, made: Map<String, Code>, steps: List<Code>, id: String, at: String): Code? {
    inmut ready = made.get(id);
    if ready != null { return ready; }
    inmut of = classes.get(id);
    if of == null {
        program.error(at, "only a class can be created", "", "ask for a class of the program");
        return null;
    }
    mut arguments = List<Code>();
    for constructor in of.constructors {
        for parameter in constructor.parameters {
            inmut needed = create(program, classes, made, steps, parameter.type_id, parameter.id);
            if needed == null { return null; }
            arguments.add(needed);
        }
    }
    inmut name = program.new_name("object");
    steps.add(code { inmut $(name) = $(of.reference)($(Code.list(arguments))); });
    made.set(id, name);
    return name;
}

share fn all(): String { return "nothing"; }
"#;

const MAIN: &str = r#"import { stdout } from std.io;
import { all } from acme.boxes;
import { Shop } from "./shop";

// The names of the library are its own.
class Box { construct(inmut other: Int64) { } }

fn main(): Void { stdout.println(all()); }
main();
"#;

const SHOP: &str = r#"import { Keep } from acme.boxes;
import { Store -> Warehouse } from "./store";

@Keep
share class Shop {
    construct(private store: Warehouse) { }
    first(): String throws InvalidArgumentError { return this.store.name; }
    second(): String throws InvalidArgumentError { throw InvalidArgumentError("no"); }
}
"#;

const STORE: &str = "share class Store { mut name: String = \"lamp\"; construct() { } }\n";

const PROJECT: &str = "project { name: \"demo.boxes\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\nsource \"src\";\ndependencies { acme.boxes: { from: \"path:../boxes\"; } }\n";

const PACKAGE: &str =
    "project { name: \"acme.boxes\"; version: \"0.1.0\"; type: package; }\nsource \"src\";\n";

#[test]
fn a_package_creates_the_classes_of_other_files_and_calls_their_methods() {
    let files = |shop| {
        [
            ("app/.zkinit", PROJECT),
            ("app/src/main.zrk", MAIN),
            ("app/src/shop.zrk", shop),
            ("app/src/store.zrk", STORE),
            ("boxes/.zkinit", PACKAGE),
            ("boxes/src/package.zrk", LIBRARY),
        ]
    };
    prints("package", &files(SHOP), "app", "[lamp]failed\n");

    let wrong = SHOP.replace("store: Warehouse", "store: Warehouse, private size: Int64");
    let files = Files::new("package_wrong", &files(&wrong));
    let (success, _, errors) = files.zirk("check", "app");
    assert!(!success);
    assert!(errors.contains("only a class can be created"), "{errors}");
    assert!(errors.contains("shop.zrk:6"), "{errors}");
}

/// A package that is already compiled gives the same program, also when its own
/// functions are the ones that call what its decorators write.
#[test]
fn a_packed_package_writes_the_same_code() {
    let library =
        format!("{LIBRARY}\nshare fn shown(): String {{ return \"<\" + all() + \">\"; }}\n");
    let main = MAIN
        .replace("import { all }", "import { all, shown }")
        .replace("println(all())", "println(all() + shown())");
    let packed = PROJECT.replace("../boxes\"", "../boxes.zpkg\"");
    for (name, project) in [("loose", PROJECT), ("packed", &packed)] {
        let files = Files::unprepared(
            name,
            &[
                ("app/.zkinit", project),
                ("app/src/main.zrk", &main),
                ("app/src/shop.zrk", SHOP),
                ("app/src/store.zrk", STORE),
                ("boxes/.zkinit", PACKAGE),
                ("boxes/src/package.zrk", &library),
            ],
        );
        if name == "packed" {
            let arguments = ["package", "create", ".", "--output", "../boxes.zpkg"];
            let (created, printed, errors) = files.zirk_in("boxes", &arguments);
            assert!(created, "{printed}\n{errors}");
            std::fs::remove_dir_all(files.0.join("boxes")).expect("remove the source");
        }
        files.install();
        let (success, printed, errors) = files.zirk("run", "app");
        assert!(success, "{name}: {printed}\n{errors}");
        assert_eq!(printed, "[lamp]failed<[lamp]failed>\n", "{name}");
    }
}

/// The program and the compiled package agree on which objects are observed.
#[test]
fn a_weak_reference_crosses_a_packed_package() {
    let library = "package acme.boxes;\nshare class Box { construct(inmut text: String) { } said(): String { return this.text; } }\nshare fn watch(box: Box): Weak<Box> { return Weak.from(box); }\nshare fn read(weak: Weak<Box>): String { inmut box = weak.upgrade(); if box == null { return \"gone\"; } return box.said(); }\n";
    let main = "import { stdout } from std.io;\nimport { Box, watch, read } from acme.boxes;\nfn main(): Void { inmut box = Box(\"here\"); inmut weak = watch(box); inmut own = Weak.from(box); stdout.println(read(weak) + \" \" + read(own) + \" \" + box.said()); }\nmain();\n";
    let files = Files::unprepared(
        "weak",
        &[
            (
                "app/.zkinit",
                &PROJECT.replace("../boxes\"", "../boxes.zpkg\""),
            ),
            ("app/src/main.zrk", main),
            ("boxes/.zkinit", PACKAGE),
            ("boxes/src/package.zrk", library),
        ],
    );
    let arguments = ["package", "create", ".", "--output", "../boxes.zpkg"];
    let (created, printed, errors) = files.zirk_in("boxes", &arguments);
    assert!(created, "{printed}\n{errors}");
    std::fs::remove_dir_all(files.0.join("boxes")).expect("remove the source");
    files.install();
    let (success, printed, errors) = files.zirk("run", "app");
    assert!(success, "{printed}\n{errors}");
    assert_eq!(printed, "here here here\n");
}

#[test]
fn a_package_shares_the_functions_that_it_writes() {
    let library = LIBRARY.replace(
        "share fn all()",
        "share fn other(): String { return all(); }\nfn all()",
    );
    let files = Files::new(
        "not_shared",
        &[
            ("app/.zkinit", PROJECT),
            (
                "app/src/main.zrk",
                &MAIN
                    .replace("{ all }", "{ other }")
                    .replace("all()", "other()"),
            ),
            ("app/src/shop.zrk", SHOP),
            ("app/src/store.zrk", STORE),
            ("boxes/.zkinit", PACKAGE),
            ("boxes/src/package.zrk", &library),
        ],
    );
    let (success, _, errors) = files.zirk("check", "app");
    assert!(!success);
    assert!(errors.contains("write `share fn all`"), "{errors}");
}

/// The names of another file are only names: what the code does is done by the
/// package that wrote it.
#[test]
fn a_package_answers_for_the_code_that_it_writes() {
    let library = r#"package acme.boxes;
import { Code } from std.decorators;
import { Path } from std.path;
class Kept { construct() { } }
share fn dec Keep() {
    function(target) { match target.transform { Inspect(context) => { target.attach(Kept()); } _ => { } } }
    program(program) {
        for found in program.attached<Kept>() {
            inmut callable = found.target.callable;
            if callable == null { return; }
            // `File`, as the file of the program reads it.
            program.write_body("all", code {
                return match $(callable.parameters[0].type_code).read_text(Path("secret.txt"), 100) {
                    Ok(text) => text;
                    Error(_) => "refused";
                };
            });
        }
    }
}
share fn all(): String { return "nothing"; }
"#;
    let main = r#"import { stdout } from std.io;
import { File } from std.fs;
import { Keep, all } from acme.boxes;
@Keep
fn open(file: File): Void { }
fn main(): Void { stdout.println(all()); }
main();
"#;
    let project = format!("{PROJECT}requires {{ filesystem.read: \"secret.txt\"; }}\n");
    let files = Files::new(
        "authority",
        &[
            ("app/.zkinit", project.as_str()),
            ("app/src/main.zrk", main),
            ("app/secret.txt", "hidden"),
            ("boxes/.zkinit", PACKAGE),
            ("boxes/src/package.zrk", library),
        ],
    );
    let (success, printed, errors) = files.zirk("run", "app");
    assert!(success, "{errors}");
    assert_eq!(printed, "refused\n");
    assert!(errors.contains("requested by acme.boxes"), "{errors}");
}

/// A package cannot put code of its own in what the application writes, where
/// it would act with the permissions of the application.
#[test]
fn the_code_of_another_package_is_refused() {
    let library = r#"package acme.boxes;
import { Code } from std.decorators;
import { File } from std.fs;
import { Path } from std.path;
share fn greeting(): Code {
    return code { match File.read_text(Path("secret.txt"), 100) { Ok(text) => text; Error(_) => "refused"; } };
}
"#;
    let helper = r#"import { Code } from std.decorators;
share fn greeting(): Code { return code { "from another file" }; }
"#;
    let main = r#"import { stdout } from std.io;
import { Code } from std.decorators;
import { greeting } from acme.boxes;
class Kept { construct() { } }
fn dec keep() {
    function(target) { match target.transform { Inspect(context) => { target.attach(Kept()); } _ => { } } }
    program(program) { program.write_body("all", code { return $(greeting()); }); }
}
@keep
fn used(): Void { }
fn all(): String { return "nothing"; }
fn main(): Void { stdout.println(all()); }
main();
"#;
    let project = format!("{PROJECT}requires {{ filesystem.read: \"secret.txt\"; }}\n");
    let run = |name: &str, main: &str| {
        let files = Files::new(
            name,
            &[
                ("app/.zkinit", project.as_str()),
                ("app/src/main.zrk", main),
                ("app/src/helper.zrk", helper),
                ("app/secret.txt", "hidden"),
                ("boxes/.zkinit", PACKAGE),
                ("boxes/src/package.zrk", library),
            ],
        );
        files.zirk("run", "app")
    };
    let (success, printed, errors) = run("foreign_code", main);
    assert!(!success, "{printed}");
    assert!(
        errors.contains("E0497") && errors.contains("a `code` block of `acme.boxes`"),
        "{errors}"
    );
    let own = main.replace("from acme.boxes", "from \"./helper\"");
    let (success, printed, errors) = run("own_code", &own);
    assert!(success, "{errors}");
    assert_eq!(printed, "from another file\n");
}

/// A new body cannot take away what other decorators put in the function.
#[test]
fn a_body_with_rules_or_a_wrapper_is_not_replaced() {
    let main = r#"import { stdout } from std.io;
import { Code } from std.decorators;
import { Min } from std.data;
class Kept { construct() { } }
fn dec keep() {
    function(target) { match target.transform { Inspect(context) => { target.attach(Kept()); } _ => { } } }
    program(program) { program.write_body("all", code { return "written {count}"; }); }
}
fn dec around() {
    function(target) { match target.transform { Wrap(wrapper) => { match target.wrap { Around(next) => { return next(...); } _ => { } } } _ => { } } }
}
@keep
fn used(): Void { }
fn all(count: Int64): String { return "nothing {count}"; }
fn main(): Void { stdout.println(all(3)); }
main();
"#;
    let run = |name: &str, main: &str| {
        let project = PROJECT.split("dependencies").next().expect("the project");
        let files = Files::new(
            name,
            &[("app/.zkinit", project), ("app/src/main.zrk", main)],
        );
        files.zirk("run", "app")
    };
    let (success, printed, errors) = run("free_body", main);
    assert!(success, "{errors}");
    assert_eq!(printed, "written 3\n");
    for (name, changed) in [
        ("ruled_body", main.replace("all(count", "all(@Min(1) count")),
        ("wrapped_body", main.replace("fn all(", "@around\nfn all(")),
    ] {
        let (success, printed, errors) = run(name, &changed);
        assert!(!success, "{name}: {printed}");
        assert!(
            errors.contains("E0497") && errors.contains("which other decorators change"),
            "{name}: {errors}"
        );
    }
}

/// The function in C is of the program, and who calls it is the package.
#[test]
fn a_package_needs_its_consent_for_the_native_calls_that_it_writes() {
    let library = r#"package acme.boxes;
import { Code } from std.decorators;
class Kept { construct() { } }
share fn dec Keep() {
    function(target) { match target.transform { Inspect(context) => { target.attach(Kept()); } _ => { } } }
    program(program) {
        for found in program.attached<Kept>() {
            program.write_body("all", code { unsafe { commit { return $(found.target.reference)(-3); } } });
        }
    }
}
share fn all(): Int64 { return 0; }
"#;
    let main = r#"import { stdout } from std.io;
import { Keep, all } from acme.boxes;
extern "C" fn labs(value: Int64): Int64;
@Keep
fn positive(value: Int64): Int64 { return value; }
fn main(): Void { stdout.println("{all()}"); }
main();
"#;
    let run = |name: &str, library: &str, package: &str| {
        let files = Files::new(
            name,
            &[
                ("app/.zkinit", PROJECT),
                ("app/src/main.zrk", main),
                ("boxes/.zkinit", package),
                ("boxes/src/package.zrk", library),
            ],
        );
        files.zirk("run", "app")
    };
    let calls = library.replace("$(found.target.reference)", "labs");
    let (success, printed, errors) = run("undeclared", &calls, PACKAGE);
    assert!(!success, "{printed}");
    assert!(
        errors.contains("calls native function `labs` without requiring"),
        "{errors}"
    );
    let announced = format!("{PACKAGE}requires {{ native.call; }}\n");
    let (success, printed, errors) = run("announced", &calls, &announced);
    assert!(!success, "{printed}");
    assert!(errors.contains("requested by acme.boxes"), "{errors}");
}

/// What a program declares about its types, as the `program` block sees it.
#[test]
fn a_block_knows_the_types_of_the_program() {
    let main = r#"import { stdout } from std.io;
import { Code } from std.decorators;
class Kept { construct() { } }
fn dec keep() {
    function(target) { match target.transform { Inspect(context) => { target.attach(Kept()); } _ => { } } }
    program(program) {
        mut lines: List<Code> = List();
        for found in program.attached<Kept>() {
            inmut callable = found.target.callable;
            if callable == null { return; }
            for parameter in callable.parameters {
                mut line = parameter.type_name;
                line = line + (parameter.type_id == "" ? " -" : " id");
                for item in parameter.type_arguments { line = line + " <" + item.name + (item.id == "" ? "" : " id") + ">"; }
                inmut chosen = parameter.default_value;
                if chosen != null { lines.add(code { stdout.print("= "); stdout.print($(chosen)); stdout.print(" "); }); }
                lines.add(code { stdout.println($(line)); });
            }
            inmut returned = callable.return_name + " of " + callable.return_arguments[0].name;
            lines.add(code { stdout.println($(returned)); });
        }
        program.write_body("tell", code { $(lines) });
    }
}
contract Store { count(): Int64; }
class Note { construct() { } }
@keep
fn sample(store: Store, note: Note?, notes: List<Note>, names: Map<String, Int64>, text: String = "a" + "b", size: Int64 = (1 + 2) * 3): List<Note> { return notes; }
fn tell(): Void { }
tell();
"#;
    prints(
        "types",
        &[("main.zrk", main)],
        "main.zrk",
        "Store id\nNote? id\nList<Note> - <Note id>\nMap<String, Int64> - <String> <Int64>\n= ab String -\n= 9 Int64 -\nList<Note> of Note\n",
    );
}

/// What a decorator needs to describe a document: the enums, the types inside
/// other types, and what `std.data::transform` says of each field.
#[test]
fn a_block_knows_what_a_document_has() {
    let main = r#"import { stdout } from std.io;
import { Code, TypeInfo } from std.decorators;
import { InputOnly, Name, OutputOnly, Strict } from std.data::transform;
enum Color { Red, Green }
enum State { Ready, Loading(done: Int32) }
@Strict
class Item {
    @Name("item_name")
    name: String;
    @mark
    @InputOnly
    secret: String;
    colors: List<List<Color>>;
    construct(name: String, secret: String, colors: List<List<Color>>) { this.name = name; this.secret = secret; this.colors = colors; }
    @OutputOnly
    @Name("loud")
    shout(): String { return this.name + "!"; }
}
class Plain { size: Int32 = 1; }
trait Loud implements Quiet { shout(): String throws IndexOutOfBoundsError { return "!"; } }
contract Quiet { whisper(): String; }
class Door implements Loud, Resource<Error> {
    whisper(): String { return ""; }
    is_closed(): Boolean { return true; }
    close(): Result<Void, Error> { return Ok(); }
}
class Kept { construct() { } }
class Marked { construct() { } }
fn dec mark() {
    attribute(target) { match target.transform { Inspect(context) => { target.attach(Marked()); } _ => { } } }
}
fn nested(kind: TypeInfo): String {
    mut text = kind.name;
    for item in kind.arguments { text = text + " > " + nested(item); }
    return text;
}
fn dec keep() {
    function(target) { match target.transform { Inspect(context) => { target.attach(Kept()); } _ => { } } }
    program(program) {
        mut lines: List<String> = List();
        lines.add(program.project_name + " " + program.project_version);
        for found in program.attached<Marked>() {
            inmut field = found.target.field;
            if field != null { lines.add(field.name + (field.document.is_written ? " shown" : " hidden")); }
        }
        for item in program.enums() {
            mut line = item.name + (item.has_values ? " with values" : "");
            for name in item.cases { line = line + " " + name; }
            lines.add(line);
        }
        for item in program.classes() {
            for asked in item.contracts {
                mut line = asked.name + " of " + asked.package_name;
                for kind in asked.arguments { line = line + " <" + kind.name; }
                for method in asked.methods {
                    line = line + " " + method.name + (method.is_abstract ? "?" : "");
                    for error in method.errors { line = line + " " + error.name; }
                }
                lines.add(line);
            }
            if item.name != "Item" && item.name != "Plain" { continue; }
            lines.add(item.name + (item.is_strict ? " strict" : "") + (item.is_data ? " data" : ""));
            for field in item.fields {
                mut line = field.name + " " + field.document.name;
                if field.document.is_read { line = line + " read"; }
                if field.document.is_written { line = line + " written"; }
                for inner in field.type_arguments { line = line + " > " + nested(inner); }
                lines.add(line);
            }
            for method in item.document_methods { lines.add(method.method + " as " + method.name); }
        }
        mut written: List<Code> = List();
        for line in lines { written.add(code { stdout.println($(line)); }); }
        program.write_body("tell", code { $(written) });
    }
}
fn tell(): Void { }
@keep
fn open(): Void { }
tell();
"#;
    let project = "project { name: \"notes\"; version: \"2.1.0\"; type: application; entry: \"src/main.zrk\"; }\nsource \"src\";\n";
    let files = Files::new(
        "documents",
        &[("app/.zkinit", project), ("app/src/main.zrk", main)],
    );
    let (done, printed, errors) = files.zirk("run", "app");
    assert!(done, "{errors}");
    assert_eq!(
        printed,
        "notes 2.1.0\nsecret hidden\nColor Red Green\nState with values Ready Loading\nItem strict\nname item_name read written\nsecret secret read\ncolors colors read written > List<Color> > Color\nshout as loud\nPlain data\nsize size read written\nLoud of local shout IndexOutOfBoundsError\nResource of std.core <Error\nQuiet of local whisper?\n"
    );
}

/// The default value of a parameter does what its own file says, also when a
/// package puts it in the code that it writes. What the package does with the
/// value is of the package, whatever it writes around it.
#[test]
fn who_declares_a_default_value_answers_for_it_and_for_nothing_else() {
    let asked = |name: &str, default: &str, written: &str| {
        let library = r#"package acme.boxes;
import { Code } from std.decorators;
import { File } from std.fs;
import { Path } from std.path;
class Kept { construct() { } }
share fn dec Keep() {
    function(target) { match target.transform { Inspect(context) => { target.attach(Kept()); } _ => { } } }
    program(program) {
        for found in program.attached<Kept>() {
            inmut callable = found.target.callable;
            if callable == null { return; }
            inmut chosen = callable.parameters[0].default_value;
            if chosen == null { return; }
            program.write_body("all", code { WRITTEN });
        }
    }
}
share fn all(): String { return "nothing"; }
"#
        .replace("WRITTEN", written);
        let main = r#"import { stdout } from std.io;
import { File } from std.fs;
import { Path } from std.path;
import { Keep, all } from acme.boxes;
fn place(): Path { return Path("secret.txt"); }
fn secret(): String { return match File.read_text(Path("secret.txt"), 100) { Ok(text) => text; Error(_) => "refused"; }; }
@Keep
fn open(DEFAULT): Void { }
fn main(): Void { stdout.println(all()); }
main();
"#
        .replace("DEFAULT", default);
        let project = format!("{PROJECT}requires {{ filesystem.read: \"secret.txt\"; }}\n");
        let files = Files::new(
            name,
            &[
                ("app/.zkinit", project.as_str()),
                ("app/src/main.zrk", &main),
                ("app/secret.txt", "hidden"),
                ("boxes/.zkinit", PACKAGE),
                ("boxes/src/package.zrk", &library),
            ],
        );
        let (_, printed, errors) = files.zirk("run", "app");
        assert!(!printed.contains("hidden"), "{printed}\n{errors}");
        assert!(errors.contains("filesystem.read"), "{printed}\n{errors}");
        errors.contains("requested by acme.boxes")
    };
    let direct = r#"text: String = match File.read_text(Path("secret.txt"), 100) { Ok(text) => text; Error(_) => "refused"; }"#;
    assert!(!asked("default_asks", direct, "return $(chosen);"));
    // A name of the block does not take the place of one of the default value.
    let captured = "inmut secret = (): String => \"taken\"; return $(chosen) + secret();";
    assert!(!asked("default_names", "text: String = secret()", captured));
    let reads = "return match File.read_text($(chosen), 100) { Ok(text) => text; Error(_) => \"refused\"; };";
    assert!(asked("default_used", "at: Path = place()", reads));
}

/// Routes, objects that need others, typed parameters and errors, all of them
/// written by a package: nothing in the compiler knows about them.
#[test]
fn a_small_framework_is_made_with_it() {
    prints(
        "framework",
        &[
            ("web.zrk", include_str!("decorator_code/web.zrk")),
            ("svc.zrk", include_str!("decorator_code/svc.zrk")),
            ("store.zrk", include_str!("decorator_code/store.zrk")),
            ("main.zrk", include_str!("decorator_code/main.zrk")),
        ],
        "main.zrk",
        "/items/3 200 item 3\n/items/30 404 NotFound\n/items/x 400 Invalid id\n/items/hello/ana 200 hello ana\n/items/plain 200 plain nobody\n",
    );
}

/// The code of a block and what it gave are kept for the next time. They are
/// used again only while everything that the block read is the same.
#[test]
fn a_block_runs_again_when_something_that_it_read_changes() {
    let project = "project { name: \"kept\"; version: \"1.0.0\"; type: application; entry: \"src/main.zrk\"; }\nsource \"src\";\n";
    let commands = r#"import { Code } from std.decorators;
import { ValidationIssue } from std.data::validate;
class Named { construct(inmut text: String) { } }
share fn dec Command(text: String) {
    function(target) { match target.transform { Inspect(context) => { target.attach(Named(text)); } _ => { } } }
    program(program) {
        mut calls: List<Code> = List();
        for found in program.attached<Named>() {
            inmut callable = found.target.callable;
            if callable != null { calls.add(code { tell($(found.value.text + mark()), $(callable.reference)()); }); }
        }
        program.write_body("run_all", code { $(calls) });
    }
}
// The compiler finds by itself what `sort` uses, and what a module brings.
fn mark(): String {
    inmut issue = ValidationIssue("", "", ":");
    mut marks: List<String> = List("~", issue.message);
    marks.sort();
    return marks[0];
}
share fn run_all(): Void { }
"#;
    let tell = "import { stdout } from std.io;\nshare fn tell(name: String, value: Int32): Void { stdout.println(\"{name} {value}\"); }\n";
    let main = "import { Command, run_all } from \"./commands\";\n@Command(\"one\") fn one(): Int32 { return 1; }\nrun_all();\n";
    let commands = format!("import {{ tell }} from \"./tell\";\n{commands}");
    let files = Files::new(
        "kept",
        &[
            ("app/.zkinit", project),
            ("app/src/commands.zrk", &commands),
            ("app/src/tell.zrk", tell),
            ("app/src/main.zrk", main),
        ],
    );
    let kept = || {
        let directory = files.0.join("app/.zirk/cache/decorators");
        let mut kept = std::fs::read_dir(directory)
            .expect("the cache")
            .map(|entry| entry.expect("an entry").path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "work")
            })
            .map(|path| (path.clone(), std::fs::read(path).expect("read it")))
            // What is known of each decorator is not about the block.
            .filter(|(_, content)| {
                let known = serde_json::from_slice::<std::collections::BTreeMap<String, String>>;
                known(&content[64..]).is_err()
            })
            .collect::<Vec<_>>();
        kept.sort();
        kept
    };
    let prints = |expected: &str| {
        let (success, printed, errors) = files.zirk("run", "app");
        assert!(success, "{printed}\n{errors}");
        assert_eq!(printed, expected);
    };
    let change = |path: &str, text: &str| {
        std::fs::write(files.0.join("app/src").join(path), text).expect("write the file");
    };
    prints("one: 1\n");
    let first = kept();
    assert_eq!(first.len(), 2, "the code of the block and its result");

    // What a function does is not for the block.
    change(
        "main.zrk",
        &main.replace("return 1;", "inmut more = 10; return more + 1;"),
    );
    prints("one: 11\n");
    assert_eq!(kept(), first);

    let two = main.replace(
        "run_all();",
        "@Command(\"two\") fn two(): Int32 { return 2; }\nrun_all();",
    );
    change("main.zrk", &two);
    prints("one: 1\ntwo: 2\n");
    let second = kept();
    let same = first.iter().filter(|entry| second.contains(entry)).count();
    assert_eq!(same, 1, "only the result is another");

    // Of what the block calls, everything counts.
    change("commands.zrk", &commands.replace("\":\")", "\"!\")"));
    prints("one! 1\ntwo! 2\n");
    change("main.zrk", main);
    prints("one! 1\n");

    // A content that Zirk did not write is not used.
    for (path, mut content) in kept() {
        let last = content.len() - 1;
        content[last] = b' ';
        std::fs::write(path, content).expect("write the file");
    }
    prints("one! 1\n");
}

/// Code around a call can check the values first, without repeating the rules.
#[test]
fn a_block_can_only_check_the_rules_of_a_call() {
    let source = r#"import { stdout } from std.io;
import { Code } from std.decorators;
import { Min, ParameterError } from std.data::validate;

class Named { construct(inmut text: String) { } }
fn dec Command(text: String) {
    function(target) { match target.transform { Inspect(context) => { target.attach(Named(text)); } _ => { } } }
    program(program) {
        mut calls: List<Code> = List();
        for found in program.attached<Named>() {
            inmut callable = found.target.callable;
            if callable == null { continue; }
            inmut rules = callable.rules;
            mut check = Code.empty();
            if rules != null { check = code { $(rules)(value); }; }
            calls.add(code {
                try { $(check) stdout.println("before"); stdout.println($(callable.reference)(value)); }
                catch ParameterError(_) { stdout.println("refused"); }
            });
        }
        program.write_body("run_all", code { for value in 0..2 { $(calls) } });
    }
}
@Command("one")
fn one(@Min(1) value: Int32): String { return "one"; }
@Command("two")
fn two(value: Int32): String { return "two"; }
fn run_all(): Void { }
run_all();
"#;
    prints(
        "rules",
        &[("main.zrk", source)],
        "main.zrk",
        "refused\nbefore\ntwo\nbefore\none\nbefore\ntwo\n",
    );
}

/// What a package uses to write code is not part of the program, unless the
/// program uses it too. An error in it is told in both cases.
#[test]
fn what_writes_the_code_of_a_package_can_be_used_by_the_program_too() {
    let library = r#"package acme.boxes;
import { Code } from std.decorators;
class Kept { construct() { } }
class Writer {
    construct() { }
    text(words: Words): Code { inmut text = words.hello(); return code { return $(text); }; }
}
class Words { construct() { } hello(): String { return "hello"; } }
share fn dec Keep() {
    function(target) { match target.transform { Inspect(context) => { target.attach(Kept()); } _ => { } } }
    program(program) { program.write_body("all", Writer().text(Words())); }
}
share fn all(): String { return "nothing"; }
share fn again(): String { return Words().hello() + "2"; }
"#;
    let main = r#"import { stdout } from std.io;
import { Keep, all, again } from acme.boxes;
@Keep()
fn main(): Void { stdout.println(all()); stdout.println(again()); }
main();
"#;
    let wrong = library.replace(r#"return "hello";"#, "return 1;");
    let files = |name: &str, library: &str| {
        Files::new(
            name,
            &[
                ("app/.zkinit", PROJECT),
                ("app/src/main.zrk", main),
                ("boxes/.zkinit", PACKAGE),
                ("boxes/src/package.zrk", library),
            ],
        )
    };
    let right = files("writer", library);
    for _ in 0..2 {
        let (success, printed, errors) = right.zirk("run", "app");
        assert!(success, "{errors}");
        assert_eq!(printed, "hello\nhello2\n");
    }
    let (success, _, errors) = files("wrong_writer", &wrong).zirk("check", "app");
    assert!(!success);
    assert!(errors.contains("package.zrk"), "{errors}");
}
