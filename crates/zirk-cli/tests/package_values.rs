//! A value keeps its type when it goes from a package to the program that uses
//! it, and the other way around.

use std::path::{Path, PathBuf};
use std::process::Command;

const LIBRARY: &str = r#"import { stdout } from std.io;
import { JSON, JsonConversionError } from std.json;

class Item { public secret: Int64; construct(secret: Int64) { this.secret = secret; } }
share class Shared { public names: List<String>; construct(names: List<String>) { this.names = names; } }
share class Broken implements RuntimeError {
    construct() { }
    message(): String { return "broken on purpose"; }
    code(): String { return "BROKEN"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}

share fn own_item(): Dynamic { return Item(77); }
share fn shared(): Dynamic { return Shared(["a", "b"]); }
share fn numbers(): Dynamic { inmut list: List<Int64> = [1, 2, 3]; return list; }
share fn fail(): Void throws Broken { throw Broken(); }
share fn is_own_item(value: Dynamic): Boolean { return value is Item; }
share fn count(value: Dynamic): Int64 {
    try { inmut list: List<String> = value as List<String>; return list.length as Int64; }
    catch RuntimeError(_) { return -1; }
}
share fn text(): String {
    inmut lists: List<List<Int64>> = [[1, 2], [3]];
    try { return JSON.stringify(lists); } catch JsonConversionError(error) { return error.message(); }
}
"#;

const PROGRAM: &str = r#"import { stdout } from std.io;
import { Broken, count, fail, is_own_item, numbers, own_item, shared, Shared, text } from acme.values;

class Item { public text: String; construct(text: String) { this.text = text; } }
class Other { public size: Float64; construct(size: Float64) { this.size = size; } }

fn texts(value: Dynamic): Boolean {
    try { inmut list: List<String> = value as List<String>; return list.length >= 0; }
    catch RuntimeError(_) { return false; }
}
fn total(value: Dynamic): Int64 {
    try {
        inmut list: List<Int64> = value as List<Int64>;
        mut sum: Int64 = 0;
        for (number in list) { sum = sum + number; }
        return sum;
    } catch RuntimeError(_) { return -1; }
}
fn names(value: Dynamic): Int64 {
    try { inmut it: Shared = value as Shared; return it.names.length as Int64; }
    catch RuntimeError(_) { return -1; }
}

inmut mine: Dynamic = Item("own");
inmut other = Other(1.5);
inmut words: List<String> = ["one", "two"];
inmut bools: List<Boolean> = [true];
stdout.println(other.size, bools.length);
stdout.println("their item is mine:", own_item() is Item, own_item() is Other);
stdout.println("my item is theirs:", is_own_item(mine), is_own_item(own_item()));
stdout.println("shared:", shared() is Shared, names(shared()), names(mine));
stdout.println("numbers:", total(numbers()), texts(numbers()));
stdout.println("words:", count(words), count(bools));
stdout.println(text());
try { fail(); } catch Broken(error) { stdout.println("caught", error.message()); }
"#;

const EXPECTED: &str = "1.5 1
their item is mine: false false
my item is theirs: false true
shared: true 2 -1
numbers: 6 false
words: 2 -1
[[1,2],[3]]
caught broken on purpose
";

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("zirk-package-values-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).unwrap();
        Self(root)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn run(&self, directory: &str, program: &Path, arguments: &[&str]) -> String {
        let output = Command::new(program)
            .args(arguments)
            .current_dir(self.0.join(directory))
            .env("HOME", self.0.join("home"))
            .env("LOCALAPPDATA", self.0.join("home"))
            .output()
            .expect("the program starts");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{arguments:?}: {error}");
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_value_keeps_its_type_between_a_package_and_a_program() {
    let zirk = Path::new(env!("CARGO_BIN_EXE_zirk"));
    let it = Workspace::new();
    it.write(
        "values/.zkinit",
        "project { name: \"acme.values\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
    );
    it.write("values/src/package.zrk", LIBRARY);
    it.run(
        "values",
        zirk,
        &["package", "create", ".", "--output", "../values.zpkg"],
    );
    it.write(
        "app/.zkinit",
        "project { name: \"app\"; version: \"1.0.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.values: { from: \"path:../values.zpkg\"; version: \"=1.0.0\"; } }\n",
    );
    it.write("app/src/main.zrk", PROGRAM);
    it.run("app", zirk, &["install"]);
    for arguments in [&["build"][..], &["build", "--release"][..]] {
        it.run("app", zirk, arguments);
        let program = (it.0.join("app/build/app")).with_extension(std::env::consts::EXE_EXTENSION);
        assert_eq!(it.run("app", &program, &[]), EXPECTED, "{arguments:?}");
    }
}
