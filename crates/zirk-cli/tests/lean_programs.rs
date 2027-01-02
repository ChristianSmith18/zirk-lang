//! What a program built with `--release` leaves out: the parts of a library
//! and of the runtime that it cannot reach.

use std::path::{Path, PathBuf};
use std::process::Command;

const LIBRARY: &str = r#"import { stdout } from std.io;
fn wrap(name: String): String { return "inner " + name; }

share fn greet(name: String): String { return wrap(name); }

share fn show(name: String): Void { stdout.println(wrap(name)); }

share fn price(units: Int32): Decimal { return units as Decimal; }

share fn report(name: String): String { return "marker-function " + name; }

share class Counter {
    value: Int32;
    public construct(value: Int32) { this.value = value; }
    public show(): String { return "marker-class " + this.value.to_string(); }
}

share class Greeter {
    name: String;
    public construct(name: String) { this.name = name; }
    public hello(): String { return "hello " + this.name; }
    public bye(): String { return "marker-method " + this.name; }
}
"#;

struct Workspace(PathBuf);

impl Workspace {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("zirk-lean-programs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).unwrap();
        Self(root)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn zirk(&self, directory: &str, arguments: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .args(arguments)
            .current_dir(self.0.join(directory))
            .env("HOME", self.0.join("home"))
            .env("LOCALAPPDATA", self.0.join("home"))
            .output()
            .expect("run the compiler");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{arguments:?}: {error}");
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
    }

    fn with_library(name: &str, main: &str) -> Self {
        let it = Self::new(name);
        it.write(
            "tools/.zkinit",
            "project { name: \"acme.tools\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
        );
        it.write("tools/src/package.zrk", LIBRARY);
        it.zirk(
            "tools",
            &["package", "create", ".", "--output", "../tools.zpkg"],
        );
        it.write(
            "app/.zkinit",
            "project { name: \"app\"; version: \"1.0.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.tools: { from: \"path:../tools.zpkg\"; version: \"=1.0.0\"; } }\n",
        );
        it.write("app/src/main.zrk", main);
        it.zirk("app", &["install"]);
        it
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn program(directory: &Path, name: &str) -> PathBuf {
    directory
        .join("build")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn holds(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|window| window == text.as_bytes())
}

fn output_of(program: &Path) -> String {
    let output = Command::new(program).output().expect("run the program");
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

#[test]
fn a_program_takes_from_a_library_only_what_it_calls() {
    let workspace = Workspace::with_library(
        "library",
        r#"import { stdout } from std.io;
import { greet, Greeter } from acme.tools;
stdout.println(greet("Ada"));
stdout.println(Greeter("Ada").hello());
"#,
    );
    workspace.zirk("app", &["build", "--release"]);
    let program = program(&workspace.0.join("app"), "app");
    let bytes = std::fs::read(&program).unwrap();
    assert!(holds(&bytes, "inner "));
    // Only the linker of macOS takes parts out of one object. The others take
    // or leave whole sections, and the library has one for all its functions.
    if cfg!(target_os = "macos") {
        for text in ["marker-function", "marker-class", "marker-method"] {
            assert!(!holds(&bytes, text), "{text}");
        }
    }
    assert_eq!(output_of(&program), "inner Ada\nhello Ada\n");
}

/// The class that answers is not known where the call is, so every class that
/// can answer keeps the method.
#[test]
fn a_method_called_through_a_base_class_stays() {
    let workspace = Workspace::with_library(
        "base",
        r#"import { stdout } from std.io;
import { Greeter } from acme.tools;

class Loud extends Greeter {
    public construct(name: String) { super(name); }
    #override
    public bye(): String { return "BYE"; }
}

abstract class Shape {
    abstract area(): Int32;
}
class Square implements Shape {
    side: Int32;
    public construct(side: Int32) { this.side = side; }
    public area(): Int32 { return this.side * this.side; }
}

fn leave(greeter: Greeter): String { return greeter.bye(); }
fn measure(shape: Shape): Int32 { return shape.area(); }

stdout.println(leave(Greeter("Ada")));
stdout.println(leave(Loud("Ada")));
stdout.println(measure(Square(3)));
"#,
    );
    workspace.zirk("app", &["build", "--release"]);
    let program = program(&workspace.0.join("app"), "app");
    assert_eq!(output_of(&program), "marker-method Ada\nBYE\n9\n");
}

#[test]
fn the_declarations_of_an_installed_library_can_be_listed() {
    let workspace = Workspace::with_library("declarations", "");
    let listed = workspace.zirk("app", &["api", "acme.tools"]);
    for declaration in [
        "share fn greet(name: String): String",
        "share class Greeter",
        "bye(): String",
    ] {
        assert!(listed.contains(declaration), "{declaration}: {listed}");
    }
    assert!(!listed.contains("wrap"), "{listed}");
}

#[test]
fn a_program_without_network_does_not_carry_it() {
    let workspace = Workspace::new("smallest");
    workspace.write(
        "hello.zrk",
        "import { stdout } from std.io;\nstdout.println(\"ok\");\n",
    );
    workspace.zirk("", &["build", "--release", "hello.zrk"]);
    let program = program(&workspace.0, "hello");
    assert_eq!(output_of(&program), "ok\n");
    let bytes = std::fs::read(&program).unwrap();
    // What its executor says when it is used in the wrong place.
    for text in ["there is no reactor running", "the timer is shutdown"] {
        assert!(!holds(&bytes, text), "{text}");
    }
}

/// Lowering gives every module the whole standard library, and a package
/// carries only what its own functions reach.
#[test]
fn a_package_carries_only_what_its_functions_reach() {
    let workspace = Workspace::with_library(
        "package",
        // The IR of `price` does not name the function that converts.
        "import { stdout } from std.io;\nimport { price, show } from acme.tools;\nshow(\"Ada\");\nstdout.println(price(3));\n",
    );
    let bytes = std::fs::read(workspace.0.join("tools.zpkg")).unwrap();
    for (text, expected) in [
        ("$std.io.stdout.println\"", true),
        ("$std.io.stdin.read_line\"", false),
        ("$InvalidDateError$message\"", false),
        ("zirk_rt_datetime_format_locale", false),
    ] {
        assert_eq!(holds(&bytes, text), expected, "{text}");
    }
    workspace.zirk("app", &["build", "--release"]);
    let program = program(&workspace.0.join("app"), "app");
    assert_eq!(output_of(&program), "inner Ada\n3\n");
}

/// The engine of `std.http` has the client, the server, TLS and cookies, and a
/// server needs only one of them.
#[test]
fn a_server_without_a_certificate_does_not_carry_encryption() {
    let workspace = Workspace::new("server");
    workspace.write(
        "main.zrk",
        r#"import { HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer } from std.http;
import { stdout } from std.io;

fn answer(request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse {
    return HTTPResponse.from_json_text(200, "true");
}

fn main(): Void {
    inmut router = HTTPRouter();
    _ = router.route(HTTPMethod.Get, "/", answer);
    match HTTPServer.bind("tcp://127.0.0.1:0") {
        Error(error) => stdout.println(error);
        Ok(listener) => {
            match router.serve_forever(listener) {
                Ok(count) => stdout.println(count);
                Error(error) => stdout.println(error);
            }
        }
    }
}

main();
"#,
    );
    workspace.zirk(".", &["build", "--release", "main.zrk"]);
    let bytes = std::fs::read(program(&workspace.0, "main")).unwrap();
    // Texts of the handshake and of the engine of regular expressions.
    for text in ["server CertificateVerify", "regex parse error"] {
        assert!(!holds(&bytes, text), "{text}");
    }
}
