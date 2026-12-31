//! `zirk watch` runs the last version that built, and nothing it left behind.

#![cfg(all(feature = "backend", unix))]

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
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
        let directory =
            std::env::temp_dir().join(format!("zirk-watch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create");
        std::fs::write(directory.join("program.zrk"), program).expect("write");
        if let Some(manifest) = manifest {
            std::fs::write(directory.join(".zkinit"), manifest).expect("write");
        }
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

/// Errors cross the runtime, recursion reaches the limit of the stack, and
/// tasks and objects behave as in an executable.
#[test]
fn a_loaded_program_does_what_an_executable_does() {
    for name in ["recursion_levels", "task_stack_large_frames"] {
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
