//! `std.process` run by compiled programs, with the approvals an interactive
//! run would have saved.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use zirk_runtime_core::permission_grant::{PermissionScopes, SignedPermissionGrant};

const HEADER: &str = r#"import { stdout } from std.io;
import { Process, ProcessError, ProcessResult, ChildProcess } from std.process;

fn name_of(error: ProcessError): String {
    return match error {
        ProcessError.PermissionDenied => "denied";
        ProcessError.NotFound => "not found";
        ProcessError.InvalidArgument => "invalid argument";
        ProcessError.TimedOut => "timed out";
        ProcessError.OutputLimit => "output limit";
        _ => "other error";
    };
}

fn report(label: String, result: Result<ProcessResult, ProcessError>): Void {
    match result {
        Ok(ended) => {
            inmut code: Int64? = ended.exit_code;
            if code != null {
                stdout.println(label + ": exit {code} {ended.success}");
            } else {
                stdout.println(label + ": signalled");
            }
            stdout.print(ended.stdout_text_lossy());
        }
        Error(error) => stdout.println(label + ": " + name_of(error));
    };
}
"#;

struct Fixture {
    project: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new(name: &str, body: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("std_process_{name}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("project/src")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::write(
            root.join("project/.zkinit"),
            format!(
                "project {{ name: \"{name}.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }}\nrequires {{ process.execute; }}\n"
            ),
        )
        .unwrap();
        std::fs::write(root.join("project/src/main.zrk"), format!("{HEADER}{body}")).unwrap();
        Self {
            project: std::fs::canonicalize(root.join("project")).unwrap(),
            home: root.join("home"),
        }
    }

    fn approve(&self, resources: &[String]) {
        let mut scopes = PermissionScopes::default();
        scopes.of_mut("local").process_execute = resources.iter().cloned().collect();
        self.save(scopes);
    }

    fn save(&self, scopes: PermissionScopes) {
        let runtime = zirk_cli::approvals::runtime_environment_for_path(&self.project)
            .unwrap()
            .unwrap();
        let security = self.home.join(".local/share/zirk/security");
        let approvals = security.join("approvals");
        std::fs::create_dir_all(&approvals).unwrap();
        let key = [0x5a; 32];
        let id = &runtime["ZIRK_RUNTIME_PROJECT_ID"];
        let signed = SignedPermissionGrant::sign(
            id.clone(),
            runtime["ZIRK_RUNTIME_MANIFEST_DIGEST"].clone(),
            scopes,
            &key,
        )
        .unwrap();
        let record = approvals.join(format!("{id}.json"));
        std::fs::write(security.join("permissions.key"), key).unwrap();
        std::fs::write(&record, signed.encode().unwrap()).unwrap();
        for path in [security.join("permissions.key"), record] {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    fn run_from(&self, mut command: Command) -> (String, String, Output) {
        let output = command
            .current_dir(&self.project)
            .env("HOME", &self.home)
            .env("PARENT_ONLY", "not for children")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        (text(&output.stdout), text(&output.stderr), output)
    }

    fn run(&self) -> (String, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zirk"));
        command.args(["run", "."]);
        let (stdout, stderr, output) = self.run_from(command);
        assert!(output.status.success(), "{stdout}{stderr}");
        (stdout, stderr)
    }
}

fn real(program: &str) -> String {
    std::fs::canonicalize(program)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

/// The resource consent is given for when a program runs in `directory`.
fn resource(directory: &Path, program: &str, arguments: &[&str], environment: &[String]) -> String {
    let mut argv = vec![real(program)];
    argv.extend(arguments.iter().map(|it| (*it).to_owned()));
    let directory = directory.to_str().unwrap();
    if environment.is_empty() {
        serde_json::json!({"argv": argv, "directory": directory}).to_string()
    } else {
        serde_json::json!({"argv": argv, "directory": directory, "environment": environment})
            .to_string()
    }
}

impl Fixture {
    /// A program started with its defaults, in the project.
    fn plain(&self, program: &str, arguments: &[&str]) -> String {
        resource(&self.project, program, arguments, &[])
    }
}

/// How a secret variable is named under the key `approve` saves.
fn hidden(name: &str, value: &str) -> String {
    let message = format!("{name}\0{value}");
    let digest =
        zirk_runtime_core::permission_grant::keyed_digest(&[0x5a; 32], message.as_bytes()).unwrap();
    format!("{name} (value hidden, hmac-sha256:{digest})")
}

fn assert_gone(pid_file: &Path) {
    let pid = std::fs::read_to_string(pid_file).expect("the child started");
    let alive = Command::new("kill")
        .args(["-0", pid.trim()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(!alive, "process {pid} is still there");
}

#[test]
fn results_arguments_environment_and_descriptors() {
    let leak = "if [ -e /dev/fd/9 ]; then echo leaked; else echo closed; fi";
    let body = format!(
        r#"
report("status", Process.run("/bin/sh", ["-c", "exit 3"]));
stdout.println("before child");
report("inherited", Process.run("echo", ["from child"]));
report("literal", Process.command("echo").arg("; rm -rf x").arg("$HOME *").capture().run());
report("signal", Process.command("/bin/sh").args(["-c", "kill -TERM $$"]).run());
report("environment", Process.command("/usr/bin/env").capture().run());
report("set", Process.command("/usr/bin/env").clear_environment().env("A", "1").capture().run());
report("directory", Process.command("/bin/pwd").current_directory("/").capture().run());
report("descriptors", Process.command("/bin/sh").args(["-c", "{leak}"]).capture().run());
report("missing", Process.run("zirk-no-such-program", []));
report("reserved", Process.command("echo").env("ZIRK_RUNTIME_SECURITY_DIR", "/tmp").run());
"#
    );
    let fixture = Fixture::new("basics", &body);
    fixture.approve(&[
        fixture.plain("/bin/sh", &["-c", "exit 3"]),
        fixture.plain("/bin/echo", &["from child"]),
        fixture.plain("/bin/echo", &["; rm -rf x", "$HOME *"]),
        fixture.plain("/bin/sh", &["-c", "kill -TERM $$"]),
        fixture.plain("/usr/bin/env", &[]),
        resource(
            &fixture.project,
            "/usr/bin/env",
            &[],
            &["=cleared".to_owned(), "A=1".to_owned()],
        ),
        resource(Path::new("/"), "/bin/pwd", &[], &[]),
        fixture.plain("/bin/sh", &["-c", leak]),
    ]);
    // Descriptor 9 reaches the program without the close-on-exec flag.
    let mut command = Command::new("/bin/sh");
    command.args([
        "-c",
        "exec 9</dev/null; exec \"$0\" run .",
        env!("CARGO_BIN_EXE_zirk"),
    ]);
    let (stdout, stderr, output) = fixture.run_from(command);
    assert!(output.status.success(), "{stdout}{stderr}");
    for expected in [
        "status: exit 3 false\n",
        "before child\nfrom child\ninherited: exit 0 true\n",
        "literal: exit 0 true\n; rm -rf x $HOME *\n",
        "signal: signalled\n",
        "set: exit 0 true\nA=1\n",
        "directory: exit 0 true\n/\n",
        "descriptors: exit 0 true\nclosed\n",
        "missing: not found\n",
        "reserved: invalid argument\n",
    ] {
        assert!(
            stdout.contains(expected),
            "{expected}\n---\n{stdout}{stderr}"
        );
    }
    let environment = stdout
        .split("environment: exit 0 true\n")
        .nth(1)
        .and_then(|rest| rest.split("set: ").next())
        .unwrap();
    assert!(environment.contains("PATH="), "{environment}");
    assert!(!environment.contains("PARENT_ONLY"), "{environment}");
    assert!(!environment.contains("ZIRK_"), "{environment}");
}

#[test]
fn without_consent_nothing_is_started() {
    let body = r#"
report("other arguments", Process.run("/usr/bin/touch", ["other"]));
report("none", Process.run("/bin/sh", ["-c", "echo > started"]));
report("changed directory", Process.command("/usr/bin/touch").arg("approved").current_directory("/tmp").run());
report("added variable", Process.command("/usr/bin/touch").arg("approved").env("A", "1").run());
report("approved", Process.run("/usr/bin/touch", ["approved"]));
"#;
    let fixture = Fixture::new("denial", body);
    fixture.approve(&[fixture.plain("/usr/bin/touch", &["approved"])]);
    let (stdout, stderr) = fixture.run();
    assert_eq!(
        stdout,
        "other arguments: denied\nnone: denied\nchanged directory: denied\nadded variable: denied\napproved: exit 0 true\n",
        "{stderr}"
    );
    assert!(stderr.contains("process.execute"), "{stderr}");
    assert!(!fixture.project.join("other").exists());
    assert!(!fixture.project.join("started").exists());
    assert!(fixture.project.join("approved").exists());
}

#[test]
fn a_child_does_not_outlive_its_limits_or_its_owner() {
    let cancelled = "echo $$ > cancelled.pid; exec sleep 30";
    let dropped = "echo $$ > dropped.pid; exec sleep 30";
    let limited = "echo $$ > limited.pid; exec yes";
    let slow = "echo $$ > slow.pid; exec sleep 30";
    // `exec` keeps the signal ignored, so only killing ends it.
    let stubborn = "trap '' TERM; echo $$ > stubborn.pid; exec sleep 30";
    let body = format!(
        r#"
fn waits(): Void {{
    report("cancelled", Process.command("/bin/sh").args(["-c", "{cancelled}"]).run());
}}

fn drops(): Void {{
    match Process.command("/bin/sh").args(["-c", "{dropped}"]).spawn() {{
        Ok(child) => Timer.sleep(300ms);
        Error(error) => stdout.println(name_of(error));
    }};
}}

fn cancel_soon(job: Job<Void>): Boolean {{
    Timer.sleep(500ms);
    job.cancel();
    return true;
}}

report("limit", Process.command("/bin/sh").args(["-c", "{limited}"]).capture_limit(1000).run());
report("slow", Process.command("/bin/sh").args(["-c", "{slow}"]).timeout(500ms).run());
report("stubborn", Process.command("/bin/sh").args(["-c", "{stubborn}"]).timeout(500ms).run());
concurrent {{
    inmut job = spawn waits();
    inmut stopped: Boolean = cancel_soon(job);
    _ = job;
}}
concurrent {{
    spawn drops();
}}
stdout.println("end");
"#
    );
    let fixture = Fixture::new("limits", &body);
    fixture.approve(
        &[cancelled, dropped, limited, slow, stubborn]
            .map(|script| fixture.plain("/bin/sh", &["-c", script])),
    );
    let started = std::time::Instant::now();
    let (stdout, stderr) = fixture.run();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(25),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        stdout, "limit: output limit\nslow: timed out\nstubborn: timed out\nend\n",
        "{stderr}"
    );
    for name in ["limited", "slow", "stubborn", "cancelled", "dropped"] {
        assert_gone(&fixture.project.join(format!("{name}.pid")));
    }
}

#[test]
fn values_are_shown_unless_the_name_says_secret_and_another_value_asks_again() {
    let body = r#"
report("secret", Process.command("/usr/bin/true").env("TOKEN", "first-secret").run());
report("other secret", Process.command("/usr/bin/true").env("TOKEN", "second-secret").run());
report("plain", Process.command("/usr/bin/true").env("MODE", "fast").run());
report("other plain", Process.command("/usr/bin/true").env("MODE", "slow\nResource: none").run());
"#;
    let fixture = Fixture::new("values", body);
    let approved = |variable: String| resource(&fixture.project, "/usr/bin/true", &[], &[variable]);
    fixture.approve(&[
        approved(hidden("TOKEN", "first-secret")),
        approved("MODE=fast".to_owned()),
    ]);
    let (stdout, stderr) = fixture.run();
    assert_eq!(
        stdout,
        "secret: exit 0 true\nother secret: denied\nplain: exit 0 true\nother plain: denied\n",
        "{stderr}"
    );
    assert!(
        stderr.contains("TOKEN (value hidden, hmac-sha256:"),
        "{stderr}"
    );
    assert!(!stderr.contains("second-secret"), "{stderr}");
    assert!(stderr.contains("MODE=slow"), "{stderr}");
    assert!(!stderr.contains("\nResource: none"), "{stderr}");
}

#[test]
fn consent_covers_one_directory_and_only_programs_the_host_runs() {
    let body = r#"
report("there", Process.command("./tool").current_directory("one").run());
report("elsewhere", Process.command("./tool").current_directory("two").run());
report("no interpreter", Process.command("./plain").run());
"#;
    let fixture = Fixture::new("directories", body);
    let script = |path: &str, text: &str| {
        use std::os::unix::fs::PermissionsExt;
        let path = fixture.project.join(path);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    std::fs::create_dir(fixture.project.join("one")).unwrap();
    std::fs::create_dir(fixture.project.join("two")).unwrap();
    script("one/tool", "#!/bin/sh\necho ran in one\n");
    script("plain", "echo through a shell\n");
    std::os::unix::fs::symlink("../one/tool", fixture.project.join("two/tool")).unwrap();
    let tool = fixture.project.join("one/tool");
    let plain = fixture.project.join("plain");
    fixture.approve(&[
        resource(
            &fixture.project.join("one"),
            tool.to_str().unwrap(),
            &[],
            &[],
        ),
        fixture.plain(plain.to_str().unwrap(), &[]),
    ]);
    let (stdout, stderr) = fixture.run();
    assert_eq!(
        stdout, "ran in one\nthere: exit 0 true\nelsewhere: denied\nno interpreter: other error\n",
        "{stderr}"
    );
}

/// An application with a path dependency `acme.helper`, locked.
fn with_dependency(name: &str, package: &str, body: &str) -> Fixture {
    let fixture = Fixture::new(name, body);
    let vendor = fixture.project.join("vendor/helper");
    std::fs::create_dir_all(vendor.join("src")).unwrap();
    std::fs::write(
        fixture.project.join(".zkinit"),
        format!(
            "project {{ name: \"{name}.fixture\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }}\ndependencies {{ acme.helper: {{ from: \"path:vendor/helper\"; version: \"^1.0\"; }} }}\nrequires {{ process.execute; }}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        vendor.join(".zkinit"),
        "project { name: \"acme.helper\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\nrequires { process.execute; }\n",
    )
    .unwrap();
    std::fs::write(vendor.join("src/package.zrk"), package).unwrap();
    let installed = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg("install")
        .current_dir(&fixture.project)
        .env("HOME", &fixture.home)
        .output()
        .unwrap();
    assert!(
        installed.status.success(),
        "{}",
        String::from_utf8_lossy(&installed.stderr)
    );
    fixture
}

#[test]
fn a_dependency_uses_a_child_it_is_handed() {
    let package = "package acme.helper;
import { ChildProcess } from std.process;
share fn finish(child: ChildProcess): Boolean {
    match child.wait() {
        Ok(ended) => { return ended.success; }
        Error(_) => { return false; }
    };
    return false;
}
";
    let body = r#"
import { finish } from acme.helper;
match Process.spawn("/usr/bin/true", []) with child {
    Ok(child) => stdout.println(finish(child));
    Error(error) => stdout.println(name_of(error));
};
"#;
    let fixture = with_dependency("handed", package, body);
    fixture.approve(&[fixture.plain("/usr/bin/true", &[])]);
    let (stdout, stderr) = fixture.run();
    assert_eq!(stdout, "true\n", "{stderr}");
}

#[test]
fn only_the_package_builds_its_objects() {
    let package = "package acme.helper;
import { ChildProcess } from std.process;
share fn guess(): Void {
    inmut child = ChildProcess(5);
}
";
    let fixture = with_dependency(
        "forged",
        package,
        "import { guess } from acme.helper;\nguess();\n",
    );
    let refused = |fixture: &Fixture, message: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zirk"));
        command.args(["run", "."]);
        let (stdout, stderr, output) = fixture.run_from(command);
        assert!(!output.status.success(), "{stdout}{stderr}");
        assert!(stderr.contains(message), "{stderr}");
    };
    refused(&fixture, "cannot be constructed here");
    for (name, body) in [
        (
            "empty",
            "class Mine extends ChildProcess { }\ninmut forged = Mine();\n",
        ),
        (
            "two_down",
            "class Middle extends ProcessResult { }\nclass Mine extends Middle { }\n",
        ),
        ("declared", "class Mine extends ChildProcess { }\n"),
    ] {
        let fixture = Fixture::new(&format!("extended_{name}"), body);
        refused(&fixture, "cannot be extended here");
    }
    for (name, body) in [
        ("result", "inmut forged = ProcessResult(5);\n"),
        ("child", "inmut forged = ChildProcess(5);\n"),
        (
            "derived",
            "class Mine extends ChildProcess { construct() { super(5); } }\n",
        ),
        (
            "file",
            "import { File } from std.fs;\ninmut forged = File(5);\n",
        ),
    ] {
        let fixture = Fixture::new(&format!("forged_{name}"), body);
        refused(&fixture, "cannot be constructed here");
    }
}

#[test]
fn a_secret_is_not_written_out_whatever_it_is_called() {
    let body = r#"
report("url", Process.command("/usr/bin/true").env("UPSTREAM", "postgres://ana:hunter2@db.example/x").run());
report("loader", Process.command("/usr/bin/true").env("GIT_SSH_COMMAND", "ssh https://ana:hunter3@git.example/x").run());
report("another's", Process.command("/usr/bin/true").env("DATABASE_SETTING", "hunter4").run());
"#;
    let fixture = Fixture::new("secrets", body);
    let mut scopes = PermissionScopes::default();
    scopes.of_mut("acme.other").environment_secrets = ["DATABASE_SETTING".to_owned()].into();
    fixture.save(scopes);
    let (stdout, stderr) = fixture.run();
    assert_eq!(
        stdout, "url: denied\nloader: denied\nanother's: denied\n",
        "{stderr}"
    );
    for shown in [
        "UPSTREAM=postgres://***@db.example/x (value hidden, hmac-sha256:",
        "GIT_SSH_COMMAND=ssh https://***@git.example/x (value hidden, hmac-sha256:",
        "DATABASE_SETTING (value hidden, hmac-sha256:",
    ] {
        assert!(stderr.contains(shown), "{shown}: {stderr}");
    }
    assert!(!stderr.contains("hunter"), "{stderr}");
}

#[test]
fn a_child_that_ignores_the_request_to_end_blocks_no_task() {
    let timed = "trap '' TERM; echo $$ > timed.pid; exec sleep 30";
    let closed = "trap '' TERM; echo $$ > closed.pid; exec sleep 30";
    let gone = "kill -0 $(cat closed.pid) 2>/dev/null";
    // A task that waits for the child would take the 2 s that it has to end. Less
    // than that is only a busy computer.
    let body = format!(
        r#"
import {{ Clock }} from std.time;

fn times_out(): Void {{
    report("timed", Process.command("/bin/sh").args(["-c", "{timed}"]).timeout(300ms).run());
}}

fn closes(): Void {{
    match Process.command("/bin/sh").args(["-c", "{closed}"]).spawn() {{
        Ok(child) => {{
            Timer.sleep(500ms);
            _ = child.close();
            stdout.println("closed");
        }}
        Error(error) => stdout.println(name_of(error));
    }};
}}

fn ticks(): Void {{
    mut previous = Clock.monotonic.now();
    mut late = false;
    for i in 0 .. 800 {{
        Timer.sleep(5ms);
        inmut current = Clock.monotonic.now();
        late = late || (current - previous) >= 1800ms;
        previous = current;
    }}
    stdout.println("late {{late}}");
}}

concurrent {{
    spawn ticks();
    spawn times_out();
    spawn closes();
}}
report("closed child left", Process.command("/bin/sh").args(["-c", "{gone}"]).run());
"#
    );
    let fixture = Fixture::new("responsive", &body);
    fixture.approve(&[timed, closed, gone].map(|script| fixture.plain("/bin/sh", &["-c", script])));
    let (stdout, stderr) = fixture.run();
    assert_eq!(
        stdout, "closed\ntimed: timed out\nlate false\nclosed child left: exit 1 false\n",
        "{stderr}"
    );
    assert_gone(&fixture.project.join("timed.pid"));
}

#[test]
fn output_is_whole_when_it_is_read_late() {
    let writes = "head -c 60000 /dev/zero; head -c 60000 /dev/zero >&2";
    let body = format!(
        r#"
match Process.command("/bin/sh").args(["-c", "{writes}"]).capture().spawn() {{
    Ok(child) => {{
        Timer.sleep(400ms);
        match child.wait() {{
            Ok(ended) => stdout.println("{{ended.stdout.length}} {{ended.stderr.length}}");
            Error(error) => stdout.println(name_of(error));
        }};
    }}
    Error(error) => stdout.println(name_of(error));
}};
"#
    );
    let fixture = Fixture::new("late", &body);
    fixture.approve(&[fixture.plain("/bin/sh", &["-c", writes])]);
    let (stdout, stderr) = fixture.run();
    assert_eq!(stdout, "60000 60000\n", "{stderr}");
}

#[test]
fn waiting_for_a_child_process_is_not_a_deadlock() {
    let fixture = Fixture::new(
        "waiting",
        r#"
fn work(done: Channel<Int32>): Void {
    report("sleep", Process.run("/bin/sleep", ["0.3"]));
    done.send(1);
}

fn wait(done: Channel<Int32>): Void {
    done.receive();
    stdout.println("done");
}

mut done: Channel<Int32> = Channel(1);
concurrent {
    spawn wait(done);
    spawn work(done);
}
"#,
    );
    fixture.approve(&[resource(&fixture.project, "/bin/sleep", &["0.3"], &[])]);
    let (stdout, _) = fixture.run();
    assert_eq!(stdout, "sleep: exit 0 true\ndone\n");
}
