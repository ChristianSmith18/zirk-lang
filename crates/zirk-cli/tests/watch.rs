//! `zirk watch` runs the last version that built, and nothing it left behind.

#![cfg(all(feature = "backend", unix))]

#[path = "support/server.rs"]
#[cfg(target_os = "macos")]
mod server;

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(120);

struct Session {
    directory: PathBuf,
    child: Child,
    lines: Receiver<String>,
}

impl Session {
    fn start(name: &str, program: &str) -> Self {
        Self::start_with(name, program, None)
    }

    fn start_with(name: &str, program: &str, manifest: Option<&str>) -> Self {
        Self::start_prepared(name, program, manifest, |_| {})
    }

    fn start_prepared(
        name: &str,
        program: &str,
        manifest: Option<&str>,
        prepare: impl FnOnce(&Path),
    ) -> Self {
        let directory =
            std::env::temp_dir().join(format!("zirk-watch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create");
        std::fs::write(directory.join("program.zrk"), program).expect("write");
        if let Some(manifest) = manifest {
            std::fs::write(directory.join(".zkinit"), manifest).expect("write");
        }
        prepare(&directory);
        let mut child = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .args(["watch", "program.zrk"])
            .current_dir(&directory)
            .env("HOME", &directory)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start zirk watch");
        let (send, lines) = channel();
        let streams: [Box<dyn Read + Send>; 2] = [
            Box::new(child.stdout.take().expect("stdout")),
            Box::new(child.stderr.take().expect("stderr")),
        ];
        for stream in streams {
            let send = send.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    let _ = send.send(line);
                }
            });
        }
        Self {
            directory,
            child,
            lines,
        }
    }

    fn write(&self, program: &str) {
        std::fs::write(self.directory.join("program.zrk"), program).expect("write");
    }

    /// The lines up to the first one that contains `text`.
    fn wait_for(&self, text: &str) -> Vec<String> {
        let start = Instant::now();
        let mut seen = Vec::new();
        while let Ok(line) = self
            .lines
            .recv_timeout(PATIENCE.saturating_sub(start.elapsed()))
        {
            let found = line.contains(text);
            seen.push(line);
            if found {
                return seen;
            }
        }
        panic!("`{text}` did not appear in {seen:#?}");
    }

    fn interrupt(&mut self) -> Option<i32> {
        // SAFETY: the child is not waited for yet, so its number is its own.
        unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGINT) };
        let start = Instant::now();
        while start.elapsed() < PATIENCE {
            if let Some(status) = self.child.try_wait().expect("wait") {
                return status.code();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("zirk watch did not end");
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn says(text: &str) -> String {
    format!("import {{ println }} from std.io::stdout;\nprintln(\"{text}\");\n")
}

#[test]
fn it_tells_how_to_use_it() {
    for option in ["--help", "-h"] {
        let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .args(["watch", option])
            .output()
            .expect("run");
        assert!(output.status.success());
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(text.contains("zirk watch [file]"), "{text}");
    }
}

#[test]
fn a_change_runs_the_new_program() {
    let mut session = Session::start("change", &says("first"));
    session.wait_for("first");
    session.wait_for("the program ended");
    session.write(&says("second"));
    session.wait_for("second");
    assert_eq!(session.interrupt(), Some(130));
}

#[test]
fn a_mistake_is_reported_until_it_is_corrected() {
    let mut session = Session::start("mistake", &says("first"));
    session.wait_for("the program ended");
    session.write("println(;\n");
    session.wait_for("the build failed");
    session.write(&says("corrected"));
    session.wait_for("corrected");
    session.interrupt();
}

#[test]
fn saving_the_same_text_builds_nothing() {
    let mut session = Session::start("same", &says("first"));
    session.wait_for("the program ended");
    session.write(&says("first"));
    std::thread::sleep(Duration::from_millis(300));
    session.write(&says("second"));
    let seen = session.wait_for("second");
    assert!(!seen.iter().any(|line| line == "first"), "{seen:#?}");
    session.interrupt();
}

#[test]
fn a_comment_leaves_the_program_running() {
    let program = says("first");
    let mut session = Session::start("comment", &program);
    session.wait_for("the program ended");
    // A script without a project is identified by its whole text.
    session.write(&format!("{program}// a comment\n"));
    session.wait_for("the program ended");
    session.interrupt();

    let manifest = "project { name: \"comment\"; version: \"0.1.0\"; type: application; \
                    entry: \"program.zrk\"; }\n";
    let mut session = Session::start_with("comment-project", &program, Some(manifest));
    session.wait_for("the program ended");
    session.write(&format!("{program}// a comment\n"));
    let seen = session.wait_for("nothing to build");
    assert!(!seen.iter().any(|line| line == "first"), "{seen:#?}");
    session.write(&format!("// a comment\n{}", says("second")));
    session.wait_for("second");
    session.interrupt();
}

/// Files of the program and of a package next to it, one that did not exist,
/// and the project itself.
#[test]
fn every_file_of_the_program_is_watched() {
    let manifest = |package: &str| {
        format!(
            "project {{ name: \"uses\"; version: \"0.1.0\"; type: application; \
             entry: \"program.zrk\"; }}\n\
             dependencies {{ words: {{ from: \"path:{package}\"; }} }}\n"
        )
    };
    let install = |directory: &Path| {
        let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .arg("install")
            .current_dir(directory)
            .env("HOME", directory)
            .output()
            .expect("run zirk install");
        assert!(output.status.success(), "{output:?}");
    };
    let word = |text: &str| format!("share fn word(): String {{ return \"{text}\"; }}\n");
    let program = "import { println } from std.io::stdout;\nimport { word } from words;\n";
    let mut session = Session::start_prepared(
        "uses",
        &format!("{program}println(word());\n"),
        Some(&manifest("one")),
        |directory| {
            for (package, text) in [("one", "first"), ("two", "another package")] {
                let package = directory.join(package);
                std::fs::create_dir_all(package.join("src")).expect("create");
                let project = "project { name: \"words\"; version: \"0.1.0\"; type: package; \
                               root: \"src/package.zrk\"; }\n";
                std::fs::write(package.join(".zkinit"), project).expect("write");
                std::fs::write(package.join("src/package.zrk"), word(text)).expect("write");
            }
            install(directory);
        },
    );
    let write = |file: &str, text: &str| {
        let file = std::env::temp_dir()
            .join(format!("zirk-watch-uses-{}", std::process::id()))
            .join(file);
        std::fs::write(file, text).expect("write");
    };
    session.wait_for("first");

    // The lock has the digest of a package, as for `zirk run`.
    write("one/src/package.zrk", &word("second"));
    install(&session.directory);
    session.wait_for("second");

    // Several files at once, and one of them is new.
    write("extra.zrk", &word("new file").replace("word", "extra"));
    write("one/src/package.zrk", &word("third"));
    session.write(&format!(
        "{program}import {{ extra }} from \"./extra\";\nprintln(word() + \" and \" + extra());\n"
    ));
    install(&session.directory);
    session.wait_for("third and new file");

    write("extra.zrk", &word("changed").replace("word", "extra"));
    session.wait_for("third and changed");

    write(".zkinit", &manifest("two"));
    install(&session.directory);
    session.wait_for("another package and changed");
    session.interrupt();
}

/// The last text wins wherever the build before it was.
#[test]
fn a_change_during_a_build_is_not_lost() {
    let mut session = Session::start("during", &says("first"));
    session.wait_for("the program ended");
    for wait in [5, 20, 40, 60, 90, 130, 180, 250] {
        session.write(&says(&format!("early {wait}")));
        std::thread::sleep(Duration::from_millis(wait));
        session.write(&says(&format!("late {wait}")));
        session.wait_for(&format!("late {wait}"));
        session.wait_for("the program ended");
        let after = session.lines.recv_timeout(Duration::from_millis(300));
        assert!(after.is_err(), "{after:?}");
    }
    session.interrupt();
}

#[test]
fn no_program_is_left_behind() {
    let waits = |text: &str| {
        format!(
            "import {{ Timer }} from std.time;\n{}Timer.sleep(600000ms);\n",
            says(text)
        )
    };
    let mut session = Session::start("left", &waits("first"));
    let child = |session: &Session| {
        let output = Command::new("pgrep")
            .args(["-P", &session.child.id().to_string()])
            .output()
            .expect("run pgrep");
        let text = String::from_utf8(output.stdout).expect("numbers");
        text.trim().parse::<libc::pid_t>().expect("one program")
    };
    // SAFETY: signal 0 only asks whether the process exists.
    let lives = |process| unsafe { libc::kill(process, 0) } == 0;
    session.wait_for("first");
    let first = child(&session);
    session.write(&waits("second"));
    session.wait_for("second");
    let second = child(&session);
    assert_ne!(first, second);
    assert!(!lives(first) && lives(second));
    assert_eq!(session.interrupt(), Some(130));
    assert!(!lives(second));
}

/// Errors cross the runtime, recursion reaches the limit of the stack, and
/// tasks and objects behave as in an executable.
#[test]
fn a_loaded_program_does_what_an_executable_does() {
    for name in [
        "recursion_levels",
        "task_stack_large_frames",
        "collections_callback_throws_parallel",
    ] {
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/corpus/valid")
            .join(name)
            .with_extension("zrk");
        let program = std::fs::read_to_string(source).expect("read");
        let mut session = Session::start(name, &program);
        let mut loaded = session.wait_for("the program ended");
        loaded.retain(|line| !line.starts_with("zirk watch:"));
        session.interrupt();
        let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .args(["run", "program.zrk"])
            .current_dir(&session.directory)
            .env("HOME", &session.directory)
            .output()
            .expect("run zirk");
        let expected = String::from_utf8_lossy(&output.stdout);
        assert!(!loaded.is_empty());
        assert_eq!(loaded, expected.lines().collect::<Vec<_>>(), "{name}");
    }
}

#[test]
fn an_operation_without_permission_is_refused() {
    let program = "import { File } from std.fs::fs;
import { Path } from std.path::path;
import { println } from std.io::stdout;

match File.read_text(Path.of(\"program.zrk\"), 4096) {
    Error(error) => println(\"refused\");
    Ok(text) => println(text);
}
";
    let mut session = Session::start("refused", program);
    let seen = session.wait_for("refused");
    assert!(
        !seen.iter().any(|line| line.contains("import")),
        "{seen:#?}"
    );
    session.interrupt();
}

/// Bodies that change one after the other, with a mistake between them, leave
/// what a build from the start would.
#[test]
fn a_body_changes_again_and_again() {
    let program = |body: &str, last: &str| {
        format!(
            "import {{ println }} from std.io::stdout;\n\
             class Counter {{\n    private mut count: Int32 = 0;\n\
             \x20   next(): Int32 {{ {body} return this.count; }}\n}}\n\
             fn last(): String {{ {last} }}\n\
             fn main(): Void {{\n    inmut counter: Counter = Counter();\n\
             \x20   println(\"{{counter.next()}} {{counter.next()}} {{last()}}\");\n}}\n\
             main();\n"
        )
    };
    let mut session = Session::start("bodies", &program("this.count += 1;", "return \"a\";"));
    session.wait_for("1 2 a");
    session.write(&program("\n\n\nthis.count += 2;\n", "return \"a\";"));
    session.wait_for("2 4 a");
    session.write(&program("\n\n\nthis.count += 2;\n", "\nreturn 1;"));
    let seen = session.wait_for("the build failed");
    assert!(
        seen.iter().any(|line| line.contains("program.zrk:11:")),
        "{seen:#?}"
    );
    session.write(&program("this.count += 3;", "return \"é\";"));
    session.wait_for("3 6 é");
    session.interrupt();
}

/// A warning is told after every change, where it is then, and does not make
/// the rest of the program be built again.
#[test]
fn a_program_with_a_warning_changes_too() {
    let program = |body: &str| {
        format!(
            "import {{ println }} from std.io::stdout;\n\
             contract Named {{ name(): String; }}\n\
             fn text(): String {{ {body} }}\n\
             class Thing implements Named {{\n    #override name(): String {{ return text(); }}\n}}\n\
             println(Thing().name());\n"
        )
    };
    let mut session = Session::start("warning", &program("return \"first\";"));
    let seen = session.wait_for("first");
    assert!(
        seen.iter().any(|line| line.contains("program.zrk:5:")),
        "{seen:#?}"
    );
    session.write(&program("\n\nreturn \"second\";"));
    let seen = session.wait_for("second");
    assert!(
        seen.iter().any(|line| line.contains("program.zrk:7:")),
        "{seen:#?}"
    );
    session.interrupt();
}

/// Where programs are loaded, a server changes without starting again.
#[cfg(target_os = "macos")]
mod servers {
    use super::*;

    /// A server with something in memory: how many times it answered.
    struct Server {
        session: Session,
        address: std::net::SocketAddr,
    }

    const GREETING: &str = "return \"hello \" + count.to_string() + \".\";";
    const LABEL: &str = "return \"label\";";

    impl Server {
        fn program(address: std::net::SocketAddr, greeting: &str, label: &str) -> String {
            format!(
                r#"import {{ HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouter, HTTPRouteParameters, HTTPServer }} from std.http;
import {{ println }} from std.io::stdout;

contract Counter {{ next(): Int64; }}

class Visits implements Counter {{
    private mut count: Int64;
    construct() {{ this.count = 0; }}
    next(): Int64 {{ this.count += 1; return this.count; }}
}}

class Refused implements RuntimeError {{
    private inmut text: String;
    construct(text: String) {{ this.text = text; }}
    message(): String {{ return this.text; }}
    code(): String {{ return "REFUSED"; }}
    stack_trace(): StackTrace {{ return StackTrace(); }}
    cause(): Error? {{ return null; }}
}}

fn greeting(count: Int64): String {{ {greeting} }}

fn label(): String {{ {label} }}

fn answer(visits: Counter): HTTPResponse {{
    return HTTPResponse.from_text(200, greeting(visits.next()) + label());
}}

fn main(): Void {{
    inmut visits: Counter = Visits();
    inmut router = HTTPRouter();
    _ = router.route(HTTPMethod.Get, "/", (request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse => answer(visits));
    println("starting with", label());
    try {{ throw Refused("nothing"); }} catch Refused(error) {{ println(error.message()); }}
    match HTTPServer.bind("tcp://{address}") {{
        Error(error) => println("no server:", error);
        Ok(listener) => {{
            println("listening");
            _ = router.serve_forever(listener);
        }}
    }}
}}

main();
"#
            )
        }

        fn start(name: &str) -> Self {
            let program = |address| Self::program(address, GREETING, LABEL);
            Self::start_with(name, program, |_| {})
        }

        /// A server that says `listening` right before it does.
        fn start_with(
            name: &str,
            program: impl Fn(std::net::SocketAddr) -> String,
            prepare: impl FnOnce(&Path),
        ) -> Self {
            let address = std::net::TcpListener::bind("127.0.0.1:0")
                .and_then(|free| free.local_addr())
                .expect("a free port");
            let manifest = "project {
    name: \"server\";
    version: \"1.0.0\";
    type: application;
    entry: \"program.zrk\";
}
requires { network.listen; }
";
            let session =
                Session::start_prepared(name, &program(address), Some(manifest), |home| {
                    prepare(home);
                    server::allow_listening(&home.join("program.zrk"), home, address, "local");
                });
            let server = Self { session, address };
            server.session.wait_for("listening");
            server
        }

        fn write(&self, greeting: &str, label: &str) {
            self.session
                .write(&Self::program(self.address, greeting, label));
        }

        /// The number in the answer, which has to have `text` around it.
        fn count(&self, before: &str, after: &str) -> u64 {
            let answer = server::ask(self.address, REQUEST).expect("an answer");
            let found = answer
                .split_once(before)
                .and_then(|(_, rest)| rest.split_once(after))
                .and_then(|(count, _)| count.parse().ok());
            found.unwrap_or_else(|| panic!("no `{before}` and `{after}` in {answer}"))
        }
    }

    const REQUEST: &str = "GET / HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n";
    const APPLIED: &str = "applied without restarting";

    #[test]
    fn a_server_changes_and_keeps_what_it_has() {
        let mut server = Server::start("replace");
        assert_eq!(server.count("hello ", ".label"), 1);

        server.write("return \"bye \" + count.to_string() + \"!\";", LABEL);
        server.session.wait_for(APPLIED);
        assert_eq!(server.count("bye ", "!label"), 2);

        // The code that the first objects have.
        server.write(GREETING, LABEL);
        server.session.wait_for(APPLIED);
        assert_eq!(server.count("hello ", ".label"), 3);

        // New literals, calls to the library, and an exception.
        let throws = "try { throw Refused(\"thrown\"); } \
                  catch Refused(error) { return error.message() + \" \" + count.to_string() + \"?\"; }";
        server.write(throws, LABEL);
        server.session.wait_for("program.zrk changed");
        assert!(server.count("thrown ", "?label") >= 1);
        server.session.interrupt();
    }

    /// A program has only what it uses of the library, and can use more later.
    #[test]
    fn a_server_can_use_more_of_the_library() {
        let mut server = Server::start("library");
        assert_eq!(server.count("hello ", ".label"), 1);
        let stringify = "try { return JSON.stringify([count]); } \
                         catch Throwable(error) { return error.message(); }";
        let program = Server::program(server.address, stringify, LABEL);
        server
            .session
            .write(&format!("import {{ JSON }} from std.json;\n{program}"));
        server.session.wait_for("listening");
        assert_eq!(server.count("[", "]label"), 1);
        server.session.interrupt();
    }

    /// What ran before the server answered would not run again.
    #[test]
    fn a_server_starts_again_when_its_start_changes() {
        let mut server = Server::start("restart");
        assert_eq!(server.count("hello ", ".label"), 1);
        assert_eq!(server.count("hello ", ".label"), 2);

        server.write(GREETING, "return \"other\";");
        let seen = server.session.wait_for("listening");
        assert!(
            seen.iter().any(|line| line.contains("restarting: `label`")),
            "{seen:#?}"
        );
        assert!(
            seen.iter().any(|line| line.contains("starting with other")),
            "{seen:#?}"
        );
        assert_eq!(server.count("hello ", ".other"), 1);
        server.session.interrupt();
    }

    /// An object made before the change does not have the new field.
    #[test]
    fn a_server_starts_again_when_a_class_has_another_field() {
        let mut server = Server::start("field");
        assert_eq!(server.count("hello ", ".label"), 1);
        assert_eq!(server.count("hello ", ".label"), 2);
        let program = Server::program(server.address, GREETING, LABEL)
            .replace(
                "private mut count: Int64;",
                "private mut step: Int64; private mut count: Int64;",
            )
            .replace("this.count = 0;", "this.step = 10; this.count = 0;")
            .replace("this.count += 1;", "this.count += this.step;");
        server.session.write(&program);
        let seen = server.session.wait_for("listening");
        assert!(
            seen.iter().any(|line| line.contains("restarting: a type")),
            "{seen:#?}"
        );
        assert_eq!(server.count("hello ", ".label"), 10);
        server.session.interrupt();
    }

    #[test]
    fn a_mistake_leaves_the_server_as_it_was() {
        let mut server = Server::start("mistake");
        assert_eq!(server.count("hello ", ".label"), 1);
        server.write("return 1;", LABEL);
        server
            .session
            .wait_for("the previous version keeps running");
        assert_eq!(server.count("hello ", ".label"), 2);
        server.write("return \"bye \" + count.to_string() + \"!\";", LABEL);
        server.session.wait_for(APPLIED);
        assert_eq!(server.count("bye ", "!label"), 3);
        server.session.interrupt();
    }

    /// Requests that arrive while the code changes run one version or the
    /// next, and none is lost.
    #[test]
    fn a_server_changes_while_it_answers() {
        let mut server = Server::start("load");
        let address = server.address;
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let asking = [(); 4].map(|()| {
                scope.spawn(|| {
                    let mut answers = 0;
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        let answer = server::try_to_ask(address, REQUEST).expect("an answer");
                        assert!(answer.ends_with(".label"), "{answer}");
                        answers += 1;
                        // Each request is a connection. With some 25,000 of
                        // them each second, macOS lets a few time out, also
                        // with a server that is not of Zirk.
                        std::thread::sleep(Duration::from_millis(4));
                    }
                    answers
                })
            });
            for round in 0..12 {
                let greeting = format!("return \"round {round} \" + count.to_string() + \".\";");
                server.write(&greeting, LABEL);
                server.session.wait_for(APPLIED);
                server.count(&format!("round {round} "), ".label");
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let answers: u64 = asking
                .map(|asking| asking.join().expect("asked"))
                .iter()
                .sum();
            assert_eq!(server.count("round 11 ", ".label"), answers + 12 + 1);
        });
        server.session.interrupt();
    }

    /// A guard is an object that the router runs before the route.
    #[test]
    fn a_guard_changes_without_starting_again() {
        let mut server = Server::start("guard");
        let guarded = |valid: &str| {
            Server::program(server.address, GREETING, LABEL)
                .replace("HTTPMethod,", "HTTPMethod, HTTPNext,")
                .replace(
                    "class Visits",
                    &format!(
                        "contract Guard {{ allows(request: HTTPRequest): Boolean; }}
class Tokens {{ valid(asked: String): Boolean {{ return {valid}; }} }}
class Keeper implements Guard {{
    private inmut tokens: Tokens;
    construct(tokens: Tokens) {{ this.tokens = tokens; }}
    allows(request: HTTPRequest): Boolean {{ return this.tokens.valid(request.method()); }}
}}
fn kept(guard: Guard, request: HTTPRequest, next: HTTPNext): HTTPResponse {{
    return if guard.allows(request) {{ next.proceed(request) }} else {{ HTTPResponse.from_text(403, \"closed\") }};
}}
class Visits"
                    ),
                )
                .replace(
                    "    _ = router.route(",
                    "    inmut guard: Guard = Keeper(Tokens());
    _ = router.add_middleware((request: HTTPRequest, next: HTTPNext): HTTPResponse => kept(guard, request, next));
    _ = router.route(",
                )
        };
        server.session.write(&guarded("true"));
        server.session.wait_for("listening");
        assert_eq!(server.count("hello ", ".label"), 1);

        server.session.write(&guarded("false"));
        server.session.wait_for(APPLIED);
        let answer = server::ask(server.address, REQUEST).expect("an answer");
        assert!(answer.ends_with("closed"), "{answer}");

        server.session.write(&guarded("true"));
        server.session.wait_for(APPLIED);
        assert_eq!(server.count("hello ", ".label"), 2);

        // A program that makes requests may run the guard before it answers.
        let asks_itself = |valid: &str| {
            guarded(valid).replace(
                "    println(\"starting with\"",
                "    _ = HTTPRequest.create(HTTPMethod.Get, \"/\");
    println(\"starting with\"",
            )
        };
        server.session.write(&asks_itself("true"));
        server.session.wait_for("listening");
        server.session.write(&asks_itself("false"));
        let seen = server.session.wait_for("listening");
        assert!(
            seen.iter()
                .any(|line| line.contains("restarting: `Tokens.valid`")),
            "{seen:#?}"
        );
        server.session.interrupt();
    }

    /// A rule of a parameter is written in the function, so it is built from
    /// the start. What comes after it in the file moves, closures included.
    #[test]
    fn a_function_with_a_rule_changes_without_starting_again() {
        const CALLS: &str =
            "try { return limited(3); } catch ValidationError(error) { return \"refused\"; }";
        let mut server = Server::start("rule");
        let limited = |text: &str| {
            Server::program(server.address, GREETING, CALLS).replace(
                "fn label()",
                &format!(
                    "fn limited(@Max(10) value: Int32): String {{ return {text}; }}\n\nfn label()"
                ),
            ).replace(
                "import { println }",
                "import { ValidationError } from std.data;\nimport { Max } from std.data::validate;\nimport { println }",
            )
            // Nothing asks for it before the first request.
            .replace("println(\"starting with\", label());", "")
        };
        server.session.write(&limited("\"short\""));
        server.session.wait_for("listening");
        assert_eq!(server.count("hello ", ".short"), 1);
        server
            .session
            .write(&limited("\"a longer one \" + value.to_string()"));
        server.session.wait_for(APPLIED);
        assert_eq!(server.count("hello ", ".a longer one 3"), 2);
        server.session.interrupt();
    }

    /// The rules of a route run in a method of their own when something wraps
    /// the route, and the class has it in its table.
    #[test]
    fn a_route_with_a_rule_changes_without_starting_again() {
        let program = |address: std::net::SocketAddr, text: &str| {
            r#"import { App, Controlled, Controller, Get, Injectable, Module, Path, Wrap } from "./framework";
import { HTTPNext, HTTPRequest, HTTPResponse, HTTPRouteStep } from std.http;
import { Min } from std.data::validate;
import { println } from std.io::stdout;

@Injectable() share class Marker implements HTTPRouteStep {
    construct() {}
    run(request: HTTPRequest, next: HTTPNext): HTTPResponse { return next.proceed(request); }
}
@Controller("/a") share class Numbers implements Controlled {
    construct() {}
    @Wrap(Marker) @Get("/first/:id") first(@Path("id") @Min(2) id: Int32): String { return TEXT; }
    @Wrap(Marker) @Get("/second/:id") second(@Path("id") @Min(5) id: Int32): String { return "second " + id.to_string(); }
}
@Module([Numbers], [], [Marker], []) share class AppModule implements Controlled { construct() {} }

fn main(): Void {
    try {
        inmut app: App = App.create(AppModule);
        println("listening");
        app.listen("ADDRESS", 1000);
    } catch Throwable(_) { println("not started"); }
}
main();
"#
            .replace("TEXT", text)
            .replace("ADDRESS", &address.to_string())
        };
        let mut server = Server::start_with(
            "route",
            |address| program(address, "\"one \" + id.to_string()"),
            |directory| {
                let framework = include_str!("support/framework.zrk");
                std::fs::write(directory.join("framework.zrk"), framework).expect("write");
            },
        );
        let asked = |server: &Server, path: &str| {
            let request = format!(
                "POST /a/{path} HTTP/1.1\r\nhost: localhost\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            );
            let start = Instant::now();
            loop {
                if let Some(answer) = server::ask(server.address, &request) {
                    return answer.rsplit("\r\n").next().expect("a body").to_owned();
                }
                assert!(start.elapsed() < PATIENCE, "no answer");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        assert_eq!(asked(&server, "first/3"), "one 3");
        for (text, answer) in [
            ("\"a longer one \" + id.to_string()", "a longer one 3"),
            ("id.to_string()", "3"),
        ] {
            server.session.write(&program(server.address, text));
            server.session.wait_for(APPLIED);
            assert_eq!(asked(&server, "first/3"), answer);
            assert_eq!(asked(&server, "first/1"), "Invalid route parameter");
            assert_eq!(asked(&server, "second/5"), "second 5");
            assert_eq!(asked(&server, "second/3"), "Invalid route parameter");
        }
        server.session.interrupt();
    }

    /// The server keeps its closures, and each one has the values it took when
    /// it was made, in the order of its text.
    #[test]
    fn a_closure_that_takes_other_values_starts_again() {
        let mut server = Server::start("captures");
        let answers = |body: &str| {
            Server::program(server.address, GREETING, LABEL)
                .replace("=> answer(visits));", &format!("=> {body});"))
                .replace(
                    "    inmut router",
                    "    inmut first = \"one\";\n    inmut second = \"two\";\n    inmut router",
                )
        };
        let text = |text: &str| answers(&format!("HTTPResponse.from_text(200, {text})"));
        let asked = |server: &Server| {
            let answer = server::ask(server.address, REQUEST).expect("an answer");
            answer.rsplit("\r\n").next().expect("a body").to_owned()
        };
        server.session.write(&text("first + second"));
        server.session.wait_for("listening");
        assert_eq!(asked(&server), "onetwo");

        // Another text with the same values.
        server.session.write(&text("first + \"-\" + second"));
        server.session.wait_for(APPLIED);
        assert_eq!(asked(&server), "one-two");

        server.session.write(&text("second + \"-\" + first"));
        server.session.wait_for("listening");
        assert_eq!(asked(&server), "two-one");
        server.session.interrupt();
    }

    #[test]
    fn a_connection_stays_open_through_a_change() {
        use std::io::{BufRead, Read, Write};
        let mut server = Server::start("connection");
        let connection = std::net::TcpStream::connect(server.address).expect("connect");
        connection
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("a limit");
        let mut connection = std::io::BufReader::new(connection);
        let mut ask = || {
            (connection.get_mut())
                .write_all(b"GET / HTTP/1.1\r\nhost: localhost\r\n\r\n")
                .expect("ask");
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(connection.read_line(&mut line).expect("a header"), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(size) = line.to_lowercase().strip_prefix("content-length:") {
                    length = size.trim().parse().expect("a length");
                }
            }
            let mut body = vec![0; length];
            connection.read_exact(&mut body).expect("the answer");
            String::from_utf8(body).expect("a text")
        };
        assert_eq!(ask(), "hello 1.label");
        server.write("return \"bye \" + count.to_string() + \".\";", LABEL);
        server.session.wait_for(APPLIED);
        assert_eq!(ask(), "bye 2.label");
        server.session.interrupt();
    }

    /// What is approved while the server runs is not a reason to start it
    /// again, and what is taken from it is.
    #[test]
    fn a_server_starts_again_when_it_may_do_less() {
        let mut server = Server::start("permissions");
        let directory = server.session.directory.clone();
        let allow = |requesters: &str| {
            server::allow_listening(
                &directory.join("program.zrk"),
                &directory,
                server.address,
                requesters,
            );
        };
        allow("local,another");
        server.write("return \"more \" + count.to_string() + \".\";", LABEL);
        server.session.wait_for(APPLIED);
        assert_eq!(server.count("more ", ".label"), 1);

        allow("local");
        server.write(GREETING, LABEL);
        let seen = server.session.wait_for("listening");
        assert!(
            seen.iter()
                .any(|line| line.contains("restarting: its permissions changed")),
            "{seen:#?}"
        );
        assert_eq!(server.count("hello ", ".label"), 1);
        server.session.interrupt();
    }

    #[test]
    fn a_server_starts_again_when_its_settings_change() {
        let mut server = Server::start("settings");
        let settings = server.session.directory.join(".env");
        for text in ["PORT=1", "PORT=2"] {
            assert_eq!(server.count("hello ", ".label"), 1);
            std::fs::write(&settings, text).expect("write");
            let seen = server.session.wait_for("listening");
            assert!(
                seen.iter()
                    .any(|line| line.contains("restarting: `.env` changed")),
                "{seen:#?}"
            );
        }
        server.session.interrupt();
    }
}
