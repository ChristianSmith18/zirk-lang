//! Redaction of `SecretString` in every place a compiled program can render a
//! value. Each test puts a secret inside a nested, derived, captured, or thrown
//! value and requires that no byte of the payload is produced.
//!
//! The inventory is `docs/development/SECRET_REDACTION_CHECKLIST.md`.

use std::path::PathBuf;
use std::process::Command;

const PAYLOAD: &str = "c4n4ry-payload";

struct Run {
    stdout: String,
    stderr: String,
}

fn workspace(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("secret_{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("working directory");
    dir
}

/// Compiles and runs `source`, and requires the payload to be absent from
/// everything the run wrote.
fn run(name: &str, source: &str) -> Run {
    let dir = workspace(name);
    std::fs::write(dir.join("main.zrk"), source.replace("PAYLOAD", PAYLOAD)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(["run", "main.zrk"])
        .current_dir(&dir)
        .env("HOME", &dir)
        .output()
        .expect("run the fixture");
    let run = Run {
        stdout: String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        stderr: String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n"),
    };
    assert!(output.status.success(), "{}{}", run.stdout, run.stderr);
    assert!(!run.stdout.contains(PAYLOAD), "{}", run.stdout);
    assert!(!run.stderr.contains(PAYLOAD), "{}", run.stderr);
    run
}

#[test]
fn text_rendering_of_direct_derived_and_captured_secrets() {
    let run = run(
        "text",
        r#"import { SecretString } from std.environment;
import { stdout, stderr } from std.io;

class Derived extends SecretString { construct(text: String) { super(text); } }

fn main(): Void {
    inmut secret: SecretString = SecretString("PAYLOAD");
    inmut derived: SecretString = secret.with_prefix("Bearer ");
    stdout.println(secret);
    stderr.println(derived);
    stdout.println(secret.to_string());
    stdout.println("interpolated {derived}");
    stdout.println(Derived("PAYLOAD"));
    inmut maybe: SecretString? = secret;
    stdout.println(maybe);
    inmut captured = (): String => "captured {derived}";
    stdout.println(captured());
}
main();
"#,
    );
    assert_eq!(
        run.stdout,
        "<redacted>\n<redacted>\ninterpolated <redacted>\n<redacted>\n<redacted>\ncaptured <redacted>\n"
    );
    assert_eq!(run.stderr, "<redacted>\n");
}

#[test]
fn default_rendering_of_aggregates_and_collections() {
    let run = run(
        "aggregates",
        r#"import { SecretString } from std.environment;
import { Deque, Queue } from std.collections;
import { stdout } from std.io;

class Holder { inmut token: SecretString; construct(token: SecretString) { this.token = token; } }
class Box<T> { inmut item: T; construct(item: T) { this.item = item; } }
enum Wrapped { One(value: SecretString), Two }

fn main(): Void {
    inmut secret: SecretString = SecretString("PAYLOAD").with_prefix("Bearer ");
    stdout.println(Holder(secret));
    stdout.println(Box<SecretString>(secret));
    stdout.println((secret, 2));
    stdout.println(Wrapped.One(secret));
    mut list: List<Holder> = List();
    list.add(Holder(secret));
    stdout.println(list);
    mut array: Array<SecretString?> = Array(2);
    array[0] = secret;
    stdout.println(array);
    mut map: Map<String, SecretString> = Map();
    map.set("k", secret);
    stdout.println(map);
    mut deque: Deque<SecretString> = Deque();
    deque.push_back(secret);
    stdout.println(deque);
    mut queue: Queue<SecretString> = Queue();
    queue.enqueue(secret);
    stdout.println(queue);
}
main();
"#,
    );
    assert_eq!(
        run.stdout.matches("<redacted>").count(),
        9,
        "{}",
        run.stdout
    );
}

#[test]
fn dynamic_property_access_offers_no_payload() {
    let run = run(
        "property",
        r#"import { SecretString } from std.environment;
import { JSON } from std.json;
import { stdout } from std.io;

class Holder { inmut token: SecretString; construct(token: SecretString) { this.token = token; } }

fn main(): Void {
    inmut secret: SecretString = SecretString("PAYLOAD").with_prefix("Bearer ");
    inmut open: Object = secret;
    try {
        inmut read: String = open.__secret_payload as String;
        stdout.println(read);
    } catch RuntimeError(_) {
        stdout.println("absent");
    }
    inmut holder: Object = Holder(secret);
    try {
        inmut nested: Object = holder.token as Object;
        inmut read: String = nested.__secret_payload as String;
        stdout.println(read);
    } catch RuntimeError(_) {
        stdout.println("absent");
    }
    try {
        inmut document: Dynamic = JSON.parse(JSON.stringify(holder));
        stdout.println(JSON.stringify(JSON.pointer(document, "/token")));
        stdout.println(JSON.stringify(JSON.pointer(open, "/__secret_payload")));
    } catch JsonPointerNotFoundError(_) {
        stdout.println("absent");
    } catch RuntimeError(_) {
        stdout.println("absent");
    }
    mut spread: Object = { ... open };
    try {
        stdout.println(JSON.stringify(spread));
    } catch JsonConversionError(error) {
        stdout.println(error.message());
    }
}
main();
"#,
    );
    assert_eq!(run.stdout, "absent\nabsent\n\"<redacted>\"\nabsent\n{}\n");
}

#[test]
fn json_serialization_writes_the_marker() {
    let run = run(
        "json",
        r#"import { SecretString } from std.environment;
import { JSON, JSONLimits, JSONStreamWriter, JSONStreamChunk } from std.json;
import { stdout } from std.io;

class Derived extends SecretString { construct(text: String) { super(text); } }
class Holder { inmut token: SecretString; construct(token: SecretString) { this.token = token; } }

fn main(): Void {
    inmut secret: SecretString = SecretString("PAYLOAD").with_prefix("Bearer ");
    inmut direct: Object = secret;
    inmut derived: Object = Derived("PAYLOAD");
    inmut dynamic: Dynamic = secret;
    inmut holder: Object = Holder(secret);
    inmut wrapper: Object = { token: secret, nested: holder };
    try {
        stdout.println(JSON.stringify(direct));
        stdout.println(JSON.stringify(derived));
        stdout.println(JSON.stringify(dynamic));
        stdout.println(JSON.stringify(holder));
        stdout.println(JSON.stringify(wrapper));
        stdout.println(JSON.stringify_pretty(holder));
        stdout.println(JSON.canonicalize(holder));
        stdout.println(JSON.stringify_with_limits(holder, JSONLimits.defaults()));
    } catch JsonConversionError(error) {
        stdout.println(error.message());
    }
    match JSONStreamWriter.create(holder, 1024, JSONLimits.defaults()) {
        Ok(writer) => {
            match writer.next_chunk() {
                JSONStreamChunk.Data(text) => { stdout.println(text); }
                _ => { stdout.println("no chunk"); }
            }
        }
        Error(_) => { stdout.println("no writer"); }
    }
}
main();
"#,
    );
    assert!(
        run.stdout.contains(r#"{"token":"<redacted>"}"#),
        "{}",
        run.stdout
    );
    assert_eq!(
        run.stdout.matches("<redacted>").count(),
        10,
        "{}",
        run.stdout
    );
}

#[test]
fn thrown_values_and_stack_traces_stay_redacted() {
    let run = run(
        "thrown",
        r#"import { SecretString } from std.environment;
import { stdout } from std.io;

class Failure implements Throwable {
    private inmut token: SecretString;
    construct(token: SecretString) { this.token = token; }
    message(): String { return "failed with {this.token}"; }
    code(): String { return "{this.token}"; }
    cause(): Error? { return null; }
    stack_trace(): StackTrace { return StackTrace(); }
}

fn explode(secret: SecretString): Void throws Failure { throw Failure(secret); }

fn fail_in_background(): Void throws InvalidArgumentError {
    inmut secret: SecretString = SecretString("PAYLOAD");
    throw InvalidArgumentError("detached {secret}");
}

fn main(): Void {
    try {
        explode(SecretString("PAYLOAD").with_prefix("Bearer "));
    } catch Failure(error) {
        stdout.println(error.message());
        stdout.println(error.code());
        stdout.println(error.stack_trace());
    }
    App.on_background_error = (error: Throwable): Void => {
        stdout.println(error.message());
    };
    Concurrent.detach(fail_in_background);
    Timer.sleep(50ms);
}
main();
"#,
    );
    assert!(
        run.stdout
            .starts_with("failed with <redacted>\n<redacted>\n"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.ends_with("detached <redacted>\n"),
        "{}",
        run.stdout
    );
}

#[test]
fn http_values_holding_a_secret_stay_redacted() {
    let run = run(
        "http",
        r#"import { SecretString } from std.environment;
import { HTTP, HTTPHeaders, HTTPMethod, HTTPProxy, URL } from std.http;
import { stdout } from std.io;

fn main(): Void {
    inmut secret: SecretString = SecretString("user:PAYLOAD");
    match URL.parse("https://proxy.example:8443") {
        Ok(url) => {
            match HTTPProxy.create_authenticated(url, secret) {
                Ok(proxy) => { stdout.println(proxy); }
                Error(_) => { stdout.println("rejected"); }
            }
        }
        Error(_) => { stdout.println("bad url"); }
    }
    match URL.parse("http://cleartext.example/") {
        Ok(url) => {
            mut body: Array<Byte> = [];
            match HTTP.request_with_secret_header(
                HTTPMethod.Get, url, body, HTTPHeaders.create(), "authorization", secret
            ) {
                Ok(_) => { stdout.println("sent"); }
                Error(error) => { stdout.println(error); }
            }
        }
        Error(_) => { stdout.println("bad url"); }
    }
}
main();
"#,
    );
    // The text of a class leaves its private fields out; `run` checks that the
    // secret appears nowhere.
    assert!(run.stdout.starts_with("HTTPProxy("), "{}", run.stdout);
    assert!(!run.stdout.contains("sent"), "{}", run.stdout);
}

#[test]
fn a_program_declaring_its_own_secret_string_keeps_the_library_one_concealed() {
    let run = run(
        "shadow",
        r#"import { HTTPProxy, URL } from std.http;
import { JSON } from std.json;
import { stdout } from std.io;

class SecretString { inmut value: String; construct(value: String) { this.value = value; } }

fn main(): Void {
    inmut own: Object = SecretString("visible");
    try {
        stdout.println(JSON.stringify(own));
    } catch JsonConversionError(error) {
        stdout.println(error.message());
    }
}
main();
"#,
    );
    assert_eq!(run.stdout, "{\"value\":\"visible\"}\n");
}

#[test]
fn generated_codecs_and_compile_errors_do_not_quote_a_secret_value() {
    let dir = workspace("codec");
    let source = r#"import { SecretString } from std.environment;
import { JSONCodec } from std.json;

class Credentials implements JSONCodec<Credentials> {
    token: SecretString;
    construct(token: SecretString) { this.token = token; }
}
fn main(): Void { }
main();
"#;
    std::fs::write(dir.join("main.zrk"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check the fixture");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot generate JSON codec"));
}

#[test]
fn failure_reports_carry_fixed_text() {
    let dir = workspace("failure");
    let source = r#"import { SecretString } from std.environment;

fn fail_in_background(): Void throws InvalidArgumentError {
    throw InvalidArgumentError("detached {SecretString("PAYLOAD")}");
}

fn main(): Void {
    inmut secret: SecretString = SecretString("PAYLOAD");
    Concurrent.detach(fail_in_background);
    Timer.sleep(50ms);
    mut zero: Int32 = 0;
    inmut broken: Int32 = 1 % zero;
}
main();
"#;
    std::fs::write(dir.join("main.zrk"), source.replace("PAYLOAD", PAYLOAD)).unwrap();
    for structured in ["0", "1"] {
        let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .args(["run", "main.zrk"])
            .current_dir(&dir)
            .env("HOME", &dir)
            .env("ZIRK_RUNTIME_DIAGNOSTIC_JSON", structured)
            .output()
            .expect("run the fixture");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{stderr}");
        assert!(stderr.contains("background job"), "{stderr}");
        assert!(stderr.contains("escaped `main` uncaught"), "{stderr}");
        assert!(!stderr.contains(PAYLOAD), "{stderr}");
        assert!(!String::from_utf8_lossy(&output.stdout).contains(PAYLOAD));
    }
}

/// A diagnostic quotes the line it reports, never a value held elsewhere.
#[test]
fn compiler_diagnostics_do_not_show_the_value_a_secret_was_built_from() {
    let dir = workspace("diagnostic");
    let source = r#"import { SecretString } from std.environment;
fn main(): Void {
    inmut raw: String = "PAYLOAD";
    inmut secret: SecretString = SecretString(raw);

    inmut wrong: Int32 = secret;
}
main();
"#;
    std::fs::write(dir.join("main.zrk"), source.replace("PAYLOAD", PAYLOAD)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(["check", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("check the fixture");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("SecretString"), "{stderr}");
    assert!(!stderr.contains(PAYLOAD), "{stderr}");
}
