//! Black-box coverage for `zirk info` and `zirk api`.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const LIB: &str = r#"/// Doubles a number.
share fn double(n: Int32): Int32 {
    return n * 2;
}

/// A point.
share class Point {
    /// Horizontal.
    mut x: Int32;
    private mut hidden: Int32;

    construct(x: Int32) {
        this.x = x;
        this.hidden = 0;
    }

    /// Moves it.
    shifted(by: Int32) {
        return Point(this.x + by);
    }

    private secret(): Int32 { return this.hidden; }
}

share enum Shade { Light, Dark(level: Int32) }

fn hidden_helper(): Int32 { return 1; }
"#;

const MAIN: &str = r#"import { double, Point } from "./lib";
import { Path } from std.path::path;

fn main(): Void {
    inmut año: Int32 = 2; // double
    inmut s = "é😀"; inmut total = double(año);
    inmut p = Point(total);
    inmut q = p.shifted(total);
    inmut route = Path("a").join("b");
	inmut tabbed = q.x;
    mut u: Int32 | String = 1;
    if u is Int32 {
        inmut narrowed = u;
    }
}
main();
"#;

fn workspace(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("workspace");
    let dir = std::fs::canonicalize(dir).expect("canonical workspace");
    // The command shows paths without the verbatim prefix of Windows.
    let dir = match dir.to_str().and_then(|dir| dir.strip_prefix(r"\\?\")) {
        Some(plain) => PathBuf::from(plain),
        None => dir,
    };
    std::fs::write(dir.join("lib.zrk"), LIB).unwrap();
    std::fs::write(dir.join("main.zrk"), MAIN).unwrap();
    dir
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zirk"))
        .current_dir(dir)
        // Where a definition in the bundled library is written to be opened.
        .env(
            "XDG_CACHE_HOME",
            PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("query-cache"),
        )
        .args(args)
        .output()
        .expect("zirk runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("utf-8 output")
}

/// Runs a command that must succeed and reads its single JSON object.
fn answer(dir: &Path, args: &[&str]) -> Value {
    let output = run(dir, args);
    assert!(output.status.success(), "{}", text(&output.stderr));
    serde_json::from_slice(&output.stdout).expect("one JSON object")
}

fn info(dir: &Path, position: &str) -> Value {
    answer(dir, &["info", position, "--json"])
}

fn location(dir: &Path, file: &str, line: u32, column: u32) -> Value {
    json!({ "file": dir.join(file).to_str().unwrap(), "line": line, "column": column })
}

#[test]
fn info_describes_an_imported_function_after_accents_and_emoji() {
    let dir = workspace("query-imported");
    let value = info(&dir, "main.zrk:6:35");
    assert_eq!(value["version"], 1);
    assert_eq!(value["position"], location(&dir, "main.zrk", 6, 35));
    assert_eq!(
        value["symbol"],
        json!({
            "name": "double",
            "kind": "function",
            "type": "fn(n: Int32): Int32",
            "typeAtPosition": null,
            "signature": "fn double(n: Int32): Int32",
            "documentation": "Doubles a number.",
            "standardLibrary": false,
            "definition": location(&dir, "lib.zrk", 2, 10),
        })
    );
    assert_eq!(value["diagnostics"], json!([]));
    assert!(value.get("references").is_none());
    // The last character of the name, and the extension left out.
    assert_eq!(info(&dir, "main:6:40")["symbol"]["name"], "double");
    assert_eq!(info(&dir, "main.zrk:6:41")["symbol"], Value::Null);
}

#[test]
fn info_describes_locals_members_and_standard_library_symbols() {
    let dir = workspace("query-symbols");
    let summary = |position: &str| {
        let symbol = info(&dir, position)["symbol"].clone();
        json!([
            symbol["kind"],
            symbol["signature"],
            symbol["definition"]["line"],
            symbol["definition"]["column"],
            symbol["standardLibrary"],
        ])
    };
    assert_eq!(
        summary("main.zrk:6:42"),
        json!(["variable", "año: Int32", 5, 11, false])
    );
    assert_eq!(
        summary("main.zrk:8:17"),
        json!(["method", "shifted(by: Int32): Point", 18, 5, false])
    );
    // A tab is one column, as in a diagnostic.
    assert_eq!(
        summary("main.zrk:10:19"),
        json!(["field", "x: Int32", 9, 9, false])
    );
    // Only the start of the signature: the package may add optional parameters.
    let join = summary("main.zrk:9:29");
    assert_eq!(join[0], "method");
    let signature = join[1].as_str().unwrap();
    assert!(signature.starts_with("join(segment: String"), "{signature}");
    assert_eq!(join[4], true);
    let path = summary("main.zrk:2:10");
    assert_eq!(path[0], "class");
    assert_eq!(path[1], "share class Path");
    assert_eq!(path[4], true);
    let definition = info(&dir, "main.zrk:9:29")["symbol"]["definition"]["file"].clone();
    let definition = definition.as_str().unwrap();
    assert!(
        definition
            .replace('\\', "/")
            .ends_with("stdlib/std/path/path.zrk")
    );
    // A file an editor can open, not only a name.
    assert!(std::path::Path::new(definition).is_file(), "{definition}");

    let narrowed = info(&dir, "main.zrk:13:26")["symbol"].clone();
    assert_eq!(narrowed["type"], "Int32 | String");
    assert_eq!(narrowed["typeAtPosition"], "Int32");
}

#[test]
fn info_invents_nothing_where_there_is_no_symbol() {
    let dir = workspace("query-nothing");
    // White space, a comment, the end of a line, and positions past the file.
    for position in [
        "main.zrk:5:1",
        "main.zrk:5:30",
        "main.zrk:4:19",
        "main.zrk:5:36",
        "main.zrk:3:1",
        "main.zrk:400:1",
        "main.zrk:1:400",
    ] {
        let value = info(&dir, position);
        assert_eq!(value["symbol"], Value::Null, "{position}");
        assert_eq!(value["unindexedName"], Value::Null, "{position}");
    }
    let output = run(&dir, &["info", "main.zrk:5:1"]);
    assert!(output.status.success());
    assert_eq!(
        text(&output.stdout),
        format!("no name at {}:5:1\n", dir.join("main.zrk").display())
    );
}

#[test]
fn info_says_when_a_name_is_not_indexed() {
    let dir = workspace("query-unindexed");
    let source = "inmut xs: List<Int32> = [1];\n\
                  inmut b = xs.length;\n\
                  inmut c = Int32.parse(\"3\");\n\
                  inmut d = \"é {xs.length}\";\n\
                  inmut e = true;\n";
    std::fs::write(dir.join("names.zrk"), source).unwrap();
    for (position, name) in [
        ("names.zrk:2:14", "length"),
        ("names.zrk:3:17", "parse"),
        ("names.zrk:4:18", "length"),
    ] {
        let value = info(&dir, position);
        assert_eq!(value["version"], 1);
        assert_eq!(value["symbol"], Value::Null, "{position}");
        assert_eq!(value["unindexedName"], name, "{position}");
    }
    let output = run(&dir, &["info", "names.zrk:3:17", "--references"]);
    assert_eq!(
        text(&output.stdout),
        format!(
            "`parse` at {}:3:17 is a name the compiler does not index here, \
             so there is no symbol information\n",
            dir.join("names.zrk").display()
        )
    );
    // A keyword, a literal of each kind, and punctuation are not names.
    for position in [
        "names.zrk:1:1",
        "names.zrk:3:23",
        "names.zrk:4:12",
        "names.zrk:5:11",
        "names.zrk:2:13",
    ] {
        let value = info(&dir, position);
        assert_eq!(value["unindexedName"], Value::Null, "{position}");
    }
    // An indexed name has a symbol and nothing else.
    let value = info(&dir, "names.zrk:1:7");
    assert_eq!(value["symbol"]["name"], "xs");
    assert_eq!(value["unindexedName"], Value::Null);
}

#[test]
fn api_marks_types_built_into_the_compiler() {
    let outside = std::env::temp_dir();
    let value = answer(&outside, &["api", "std.collections", "List", "--json"]);
    assert_eq!(value["declarations"][0]["compilerProvided"], true);
    assert_eq!(value["declarations"][0]["members"], json!([]));
    let output = run(&outside, &["api", "std.collections", "List"]);
    assert!(
        text(&output.stdout).starts_with(
            "share type List<T> = List<T>  (built into the compiler; members not listed)"
        ),
        "{}",
        text(&output.stdout)
    );
    // An alias to another declared type is an ordinary alias.
    let value = answer(&outside, &["api", "std.environment", "Env", "--json"]);
    assert_eq!(value["declarations"][0]["compilerProvided"], false);
}

#[test]
fn info_reads_crlf_sources_and_paths_with_colons() {
    let dir = workspace("query-crlf");
    let source = MAIN.replace('\n', "\r\n");
    // On Windows a drive already puts a colon in the path.
    let file = if cfg!(windows) {
        dir.join("ab.zrk").to_str().unwrap().to_owned()
    } else {
        "a:b.zrk".to_owned()
    };
    std::fs::write(dir.join(&file), source).unwrap();
    let value = info(&dir, &format!("{file}:6:35"));
    assert_eq!(value["symbol"]["name"], "double");
    assert_eq!(value["position"]["line"], 6);
    assert_eq!(info(&dir, &format!("{file}:6:48"))["symbol"], Value::Null);
}

#[test]
fn info_lists_references() {
    let dir = workspace("query-references");
    let value = answer(&dir, &["info", "main.zrk:5:11", "--references", "--json"]);
    let mut expected = location(&dir, "main.zrk", 6, 42);
    expected["role"] = json!("read");
    assert_eq!(value["references"], json!([expected]));
}

#[test]
fn info_resolves_declarations_at_file_level_and_in_functions() {
    let dir = workspace("query-file-level");
    let source = "import { Point } from \"./lib\";\n\
                  mut total: Int32 = 1;\n\
                  total = total + 1;\n\
                  inmut p = Point(total);\n\
                  fn f(): Int32 { inmut inner = 2; return inner; }\n";
    std::fs::write(dir.join("top.zrk"), source).unwrap();
    for (position, name, references) in [
        (
            "top.zrk:2:5",
            "total",
            json!([[3, 1, "write"], [3, 9, "read"], [4, 17, "read"]]),
        ),
        ("top.zrk:4:7", "p", json!([])),
        ("top.zrk:5:23", "inner", json!([[5, 41, "read"]])),
    ] {
        let value = answer(&dir, &["info", position, "--references", "--json"]);
        assert_eq!(value["symbol"]["name"], name, "{position}");
        assert_eq!(value["symbol"]["kind"], "variable", "{position}");
        assert_eq!(places(&value), references, "{position}");
    }
}

#[test]
fn info_lists_the_constructions_of_a_class() {
    let dir = workspace("query-constructions");
    let value = answer(&dir, &["info", "lib.zrk:7:13", "--references", "--json"]);
    assert_eq!(value["symbol"]["name"], "Point");
    let files: Vec<_> = value["references"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            Path::new(item["file"].as_str().unwrap())
                .file_name()
                .unwrap()
        })
        .collect();
    assert_eq!(files, ["lib.zrk"]);
    assert_eq!(places(&value), json!([[19, 16, "call"]]));

    // From a file that builds one, the class is asked for by its import.
    let value = answer(&dir, &["info", "main.zrk:1:18", "--references", "--json"]);
    assert_eq!(value["symbol"]["name"], "Point");
    assert_eq!(
        places(&value),
        json!([[1, 18, "import"], [7, 15, "call"], [19, 16, "call"]])
    );
}

/// The line, column and role of each reference.
fn places(value: &Value) -> Value {
    let references = value["references"].as_array().unwrap();
    references
        .iter()
        .map(|item| json!([item["line"], item["column"], item["role"]]))
        .collect()
}

#[test]
fn info_answers_in_a_file_with_an_unrelated_error() {
    let dir = workspace("query-error");
    std::fs::write(
        dir.join("main.zrk"),
        "import { double } from \"./lib\";\nfn main(): Void {\n    inmut é: String = double(1);\n}\n",
    )
    .unwrap();
    let value = info(&dir, "main.zrk:3:23");
    assert_eq!(value["symbol"]["name"], "double");
    let diagnostic = &value["diagnostics"][0];
    assert_eq!(diagnostic["severity"], "error");
    // The column the diagnostic reports finds the symbol.
    assert_eq!(diagnostic["location"], location(&dir, "main.zrk", 3, 23));
}

#[test]
fn info_refuses_what_it_cannot_query() {
    let dir = workspace("query-failures");
    std::fs::write(dir.join("broken.zrk"), "fn main(: Void {\n").unwrap();
    for (position, expected) in [
        ("main.zrk:abc", "malformed position: `main.zrk:abc`"),
        ("main.zrk:0:1", "malformed position: `main.zrk:0:1`"),
        ("main.zrk:1", "malformed position: `main.zrk:1`"),
        ("absent.zrk:1:1", "could not read `absent.zrk`"),
        ("broken.zrk:1:4", "error["),
    ] {
        let output = run(&dir, &["info", position]);
        assert_eq!(output.status.code(), Some(1), "{position}");
        assert_eq!(text(&output.stdout), "", "{position}");
        let error = text(&output.stderr);
        assert!(error.contains(expected), "{position}: {error}");
    }
    let output = run(&dir, &["info", "main.zrk:abc"]);
    assert!(text(&output.stderr).contains("zirk info FILE:LINE:COLUMN"));
}

fn outline(declarations: &Value, depth: usize, lines: &mut Vec<String>) {
    for item in declarations.as_array().expect("declarations") {
        lines.push(format!(
            "{}{} {}:{}",
            "  ".repeat(depth),
            item["signature"].as_str().unwrap(),
            item["location"]["line"],
            item["location"]["column"],
        ));
        outline(&item["members"], depth + 1, lines);
    }
}

fn api_outline(dir: &Path, args: &[&str]) -> Vec<String> {
    let mut all = vec!["api"];
    all.extend(args);
    all.push("--json");
    let value = answer(dir, &all);
    assert_eq!(value["version"], 1);
    let mut lines = Vec::new();
    outline(&value["declarations"], 0, &mut lines);
    lines
}

#[test]
fn api_lists_only_public_declarations_in_a_stable_order() {
    let dir = workspace("query-api");
    assert_eq!(
        api_outline(&dir, &["lib.zrk"]),
        [
            "share class Point 7:13",
            "  mut x: Int32 9:9",
            "  construct(x: Int32) 12:5",
            "  shifted(by: Int32): Point 18:5",
            "share enum Shade 25:12",
            "  Light 25:20",
            "  Dark(level: Int32) 25:27",
            "share fn double(n: Int32): Int32 2:10",
        ]
    );
    let value = answer(&dir, &["api", "lib.zrk", "double", "--json"]);
    assert_eq!(
        value["declarations"],
        json!([{
            "name": "double",
            "kind": "function",
            "module": null,
            "signature": "share fn double(n: Int32): Int32",
            "documentation": "Doubles a number.",
            "location": location(&dir, "lib.zrk", 2, 10),
            "compilerProvided": false,
            "members": [],
        }])
    );
}

#[test]
fn api_lists_a_project_and_a_standard_library_package() {
    let dir = workspace("query-api-project");
    std::fs::write(
        dir.join(".zkinit"),
        "project {\n    name: \"q\";\n    version: \"0.1.0\";\n    type: application;\n    entry: \"main.zrk\";\n}\n",
    )
    .unwrap();
    let project = api_outline(&dir, &["."]);
    assert_eq!(project.len(), 8, "{project:?}");
    assert_eq!(project[0], "share class Point 7:13");

    // Outside any project: the workspace of this test is under `target`.
    let outside = std::env::temp_dir();
    let value = answer(&outside, &["api", "std.path", "Path", "--json"]);
    let declarations = value["declarations"].as_array().unwrap();
    assert_eq!(declarations.len(), 1);
    assert_eq!(declarations[0]["name"], "Path");
    assert_eq!(declarations[0]["module"], "std.path::path");
    let members: Vec<_> = declarations[0]["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| member["signature"].as_str().unwrap())
        .collect();
    for expected in [
        "construct(value: String)",
        "static of(value: String): Path",
        "as_string(): String",
        "absolute(): Result<Path, PathError>",
    ] {
        assert!(members.contains(&expected), "{expected} in {members:?}");
    }
    // What only an import of its own module loads is part of the package too.
    for (package, name) in [("std.environment", "EnvFile"), ("std.json", "JSONStream")] {
        let value = answer(&outside, &["api", package, name, "--json"]);
        assert_eq!(value["declarations"][0]["name"], name, "{value}");
    }
    for package in [
        "io",
        "environment",
        "http",
        "json",
        "net",
        "path",
        "fs",
        "collections",
        "terminal",
        "testing",
        "time",
    ] {
        let value = answer(&outside, &["api", &format!("std.{package}"), "--json"]);
        assert!(
            !value["declarations"].as_array().unwrap().is_empty(),
            "{package}"
        );
        assert_eq!(value["diagnostics"], json!([]), "{package}");
    }
}

#[test]
fn api_does_not_list_what_it_cannot_parse() {
    let dir = workspace("query-api-broken");
    std::fs::write(
        dir.join("broken.zrk"),
        "share fn ok(): Void {}\nshare fn broken(: Void {\n",
    )
    .unwrap();
    let output = run(&dir, &["api", "broken.zrk"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stdout), "");
    assert!(text(&output.stderr).contains("error[E0301]"));
}

#[test]
fn api_names_the_target_it_cannot_find() {
    let dir = workspace("query-api-unknown");
    for (args, expected) in [
        (&["api", "std.nothing"][..], "unknown target: `std.nothing`"),
        (
            &["api", "lib.zrk", "hidden_helper"],
            "no public declaration named `hidden_helper`",
        ),
        (&["api"], "`zirk api` needs a target"),
        (
            &["api", "lib.zrk", "--references"],
            "unknown option: `--references`",
        ),
    ] {
        let output = run(&dir, args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let error = text(&output.stderr);
        assert!(error.contains(expected), "{args:?}: {error}");
    }
}

/// ESC, the 8-bit CSI, and a right-to-left override.
#[cfg(not(windows))]
const HOSTILE: [char; 3] = ['\u{1b}', '\u{9b}', '\u{202e}'];
#[cfg(not(windows))]
const HOSTILE_SHOWN: &str = r"\u{1b}\u{9b}\u{202e}";
// Windows refuses a control below U+0020 in a file name.
#[cfg(windows)]
const HOSTILE: [char; 2] = ['\u{9b}', '\u{202e}'];
#[cfg(windows)]
const HOSTILE_SHOWN: &str = r"\u{9b}\u{202e}";

/// The output carries none of the hostile characters as bytes.
fn harmless(bytes: &[u8]) -> String {
    let shown = text(bytes);
    assert!(!shown.contains(HOSTILE), "{shown:?}");
    shown
}

#[test]
fn source_text_cannot_drive_the_terminal() {
    let dir = workspace("query-hostile");
    let raw: String = HOSTILE.iter().collect();
    let file = format!("h{raw}.zrk");
    // The lexer rejects a bidirectional control in a source, so only the file
    // name can carry one.
    let written: String = HOSTILE.iter().filter(|c| **c != '\u{202e}').collect();
    let written_shown = HOSTILE_SHOWN.replace("\\u{202e}", "");
    assert_ne!(written_shown, HOSTILE_SHOWN);
    let source = format!(
        "/// Doc {written} end.\nshare fn greet(name: String = \"{written}\"): Void {{}}\n\
         fn main(): Void {{\n    greet();\n}}\n"
    );
    std::fs::write(dir.join(&file), source).unwrap();
    let position = format!("{file}:4:5");

    for args in [["info", position.as_str()], ["api", file.as_str()]] {
        let output = run(&dir, &args);
        assert!(output.status.success(), "{}", text(&output.stderr));
        let shown = harmless(&output.stdout);
        assert!(
            shown.contains(&format!("/// Doc {written_shown} end.\n")),
            "{shown}"
        );
        // The file name, in the location.
        assert!(
            shown.contains(&format!("h{HOSTILE_SHOWN}.zrk:2:10")),
            "{shown}"
        );

        let output = run(&dir, &[args[0], args[1], "--json"]);
        harmless(&output.stdout);
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        let declaration = if args[0] == "info" {
            &value["symbol"]
        } else {
            assert_eq!(value["target"], file);
            &value["declarations"][0]
        };
        assert_eq!(declaration["documentation"], format!("Doc {written} end."));
        let location = if args[0] == "info" {
            &declaration["definition"]
        } else {
            assert_eq!(
                declaration["signature"],
                format!("share fn greet(name: String = \"{written}\"): Void")
            );
            &declaration["location"]
        };
        assert!(location["file"].as_str().unwrap().ends_with(&file));
    }
}

#[test]
fn a_failed_query_cannot_drive_the_terminal() {
    let dir = workspace("query-hostile-failure");
    let raw: String = HOSTILE.iter().collect();
    let file = format!("h{raw}.zrk");
    std::fs::write(dir.join(&file), format!("fn broken(: Void {{ // {raw}\n")).unwrap();

    let output = run(&dir, &["api", &file]);
    assert_eq!(output.status.code(), Some(1));
    let shown = harmless(&output.stderr);
    assert!(
        shown.contains(&format!("h{HOSTILE_SHOWN}.zrk:1:11")),
        "{shown}"
    );
    assert!(shown.contains(HOSTILE_SHOWN), "{shown}");

    let output = run(&dir, &["api", &file, "--json"]);
    harmless(&output.stderr);
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert!(
        value[0]["location"]["file"]
            .as_str()
            .unwrap()
            .ends_with(&file)
    );

    let output = run(&dir, &["info", &format!("absent{raw}.zrk:1:1")]);
    assert!(harmless(&output.stderr).contains(HOSTILE_SHOWN));
}

/// The files and command outputs marked in the CLI reference are real.
#[test]
fn the_documented_examples_match_real_output() {
    let manual = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/handbook/11-reference/08-cli-commands.md");
    let manual = std::fs::read_to_string(manual).expect("CLI reference");
    let dir = workspace("query-manual");
    let mut commands = 0;
    for block in manual.split("<!-- example: ").skip(1) {
        let (label, rest) = block.split_once(" -->\n").expect("marker");
        let (_, rest) = rest.split_once('\n').expect("opening fence");
        let (body, _) = rest.split_once("```").expect("closing fence");
        let Some(command) = label.strip_prefix("zirk ") else {
            std::fs::write(dir.join(label), body).unwrap();
            continue;
        };
        let output = run(&dir, &command.split(' ').collect::<Vec<_>>());
        assert!(output.status.success(), "{label}");
        let shown = text(&output.stdout);
        let project = dir.to_str().unwrap().to_owned();
        // JSON doubles each separator of a Windows path.
        #[cfg(windows)]
        let (shown, project) = (
            shown.replace("\\\\", "/").replace('\\', "/"),
            project.replace('\\', "/"),
        );
        let shown = shown.replace(&project, "/project");
        assert_eq!(shown, body, "{label}");
        commands += 1;
    }
    assert_eq!(commands, 4);
}
