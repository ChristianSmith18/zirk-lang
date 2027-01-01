//! Measures `zirk watch` from saving a file to the new answer of a server.
//!
//! Ignored by default, because it needs a server project:
//!
//! ```text
//! ZIRK_WATCH_PROJECT=../zirkles/examples/items \
//! ZIRK_WATCH_COMPILER=target/release/zirk \
//! ZIRK_WATCH_PORT=<the port in src/main.zrk> \
//! ZIRK_WATCH_FILE=src/items/items.errors.zrk \
//! ZIRK_WATCH_REPLACE='"item "' \
//! ZIRK_WATCH_GET=/items/1 \
//! cargo test -p zirk-cli --test watch_server_bench -- --ignored --nocapture
//! ```
//!
//! Each round puts another text in the place of `ZIRK_WATCH_REPLACE` and asks
//! for `ZIRK_WATCH_GET` until the answer contains it. The permission to listen
//! is written, as a test does, in a user directory that exists only for this.
//!
//! It must never talk to a server of the user. `ZIRK_WATCH_PORT`, as it is
//! written in `src/main.zrk`, becomes a free port; nothing is asked before the
//! process that listens there is the one this started; and an answer without
//! the mark of this measurement ends it.

#![cfg(all(feature = "backend", unix))]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use zirk_runtime_core::permission_grant::{
    PermissionScopes, ResourceScopes, SignedPermissionGrant,
};

const PATIENCE: Duration = Duration::from_secs(60);

fn setting(name: &str, otherwise: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| otherwise.to_owned())
}

/// Ends the server and puts the project back as it was, also after a failure.
struct Session {
    child: Option<Child>,
    originals: Vec<(PathBuf, String)>,
    home: PathBuf,
}

impl Session {
    /// Writes `file` with `new` where it has `old`, which must appear once.
    fn replace(&mut self, file: &Path, old: &str, new: &str) {
        let original = match self.originals.iter().find(|(path, _)| path == file) {
            Some((_, original)) => original.clone(),
            None => {
                let original = std::fs::read_to_string(file).expect("the file to change");
                self.originals.push((file.to_owned(), original.clone()));
                original
            }
        };
        assert_eq!(original.matches(old).count(), 1, "`{old}` must appear once");
        std::fs::write(file, original.replace(old, new)).expect("save the change");
    }

    /// Whether the program that `zirk watch` started is the one that listens.
    fn listens(&self, port: u16) -> bool {
        let first = |program: &str, arguments: &[&str]| {
            let output = Command::new(program).args(arguments).output().ok()?;
            let text = String::from_utf8(output.stdout).ok()?;
            let mut numbers = text.split_whitespace().map(str::parse::<u32>);
            let number = numbers.next()?.ok()?;
            numbers.next().is_none().then_some(number)
        };
        let listener = first(
            "lsof",
            &["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-t"],
        );
        let parent = listener
            .and_then(|listener| first("ps", &["-o", "ppid=", "-p", &listener.to_string()]));
        parent.is_some() && parent == self.child.as_ref().map(Child::id)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for (file, original) in &self.originals {
            let _ = std::fs::write(file, original);
        }
        if let Some(child) = &mut self.child {
            // SAFETY: the child is not waited for yet, so its number is its own.
            unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
#[ignore = "needs a server project; see the module documentation"]
fn save_to_answer() {
    let required = |name| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    let project = PathBuf::from(required("ZIRK_WATCH_PROJECT"))
        .canonicalize()
        .expect("the project");
    let compiler = PathBuf::from(setting("ZIRK_WATCH_COMPILER", env!("CARGO_BIN_EXE_zirk")))
        .canonicalize()
        .expect("the compiler");
    let request = format!(
        "GET {} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n",
        required("ZIRK_WATCH_GET")
    );
    let text = required("ZIRK_WATCH_REPLACE");
    let rounds: usize = setting("ZIRK_WATCH_ROUNDS", "20").parse().expect("rounds");
    let file = project.join(required("ZIRK_WATCH_FILE"));
    let address = TcpListener::bind("127.0.0.1:0")
        .and_then(|free| free.local_addr())
        .expect("a free port");
    let measurement = format!("zk{}", std::process::id());
    let mark = |round: usize| format!("{measurement}r{round}q");
    let marked = |round: usize| format!("{}{}{}", &text[..1], mark(round), &text[1..]);

    let home = std::env::temp_dir().join(format!("zirk-watch-bench-{}", std::process::id()));
    let mut session = Session {
        child: None,
        originals: Vec::new(),
        home,
    };
    allow_listening(&project, &session.home, address);
    session.replace(
        &project.join("src/main.zrk"),
        &required("ZIRK_WATCH_PORT"),
        &address.port().to_string(),
    );
    session.replace(&file, &text, &marked(0));
    let child = Command::new(&compiler)
        .arg("watch")
        .current_dir(&project)
        .env("HOME", &session.home)
        .stdin(Stdio::null())
        .spawn()
        .expect("start zirk watch");
    session.child = Some(child);

    let mut times = Vec::new();
    for round in 0..=rounds {
        let saved = Instant::now();
        if round > 0 {
            session.replace(&file, &text, &marked(round));
        } else {
            until(|| session.listens(address.port()));
        }
        until(|| {
            ask(address, &request).is_some_and(|answer| {
                assert!(answer.contains(&measurement), "another server: {answer}");
                answer.contains(&mark(round))
            })
        });
        if round > 0 {
            times.push(saved.elapsed());
        }
        assert!(session.listens(address.port()), "another server listens");
        // The program is left alone for a moment, as a person would.
        std::thread::sleep(Duration::from_millis(300));
    }
    times.sort_unstable();
    println!(
        "BENCH name=watch_save_to_answer rounds={rounds} min_ms={} median_ms={} p95_ms={} max_ms={}",
        times[0].as_millis(),
        times[rounds / 2].as_millis(),
        times[(rounds * 95).div_ceil(100) - 1].as_millis(),
        times[rounds - 1].as_millis()
    );
}

fn until(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "the server did not answer");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn ask(address: SocketAddr, request: &str) -> Option<String> {
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(100)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    stream.write_all(request.as_bytes()).ok()?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).ok()?;
    // A server that is ending may close the connection without an answer.
    (!answer.is_empty()).then_some(answer)
}

fn allow_listening(project: &Path, home: &Path, address: SocketAddr) {
    use std::os::unix::fs::PermissionsExt;

    let runtime = zirk_cli::approvals::runtime_environment_for_path(project)
        .expect("the project")
        .expect("a project with a manifest");
    let security = home.join(".local/share/zirk/security");
    let approvals = security.join("approvals");
    std::fs::create_dir_all(&approvals).expect("create");
    let key = [0x5a; 32];
    let key_file = security.join("permissions.key");
    std::fs::write(&key_file, key).expect("write");
    std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).expect("protect");
    let listen = ResourceScopes {
        network_listen: [address.to_string()].into(),
        ..Default::default()
    };
    // The framework may be the one that listens.
    let requesters = setting("ZIRK_WATCH_REQUESTERS", "local");
    let scopes = PermissionScopes {
        requesters: requesters
            .split(',')
            .map(|requester| (requester.to_owned(), listen.clone()))
            .collect(),
        ..Default::default()
    };
    let project = &runtime["ZIRK_RUNTIME_PROJECT_ID"];
    let grant = SignedPermissionGrant::sign(
        project.clone(),
        runtime["ZIRK_RUNTIME_MANIFEST_DIGEST"].clone(),
        scopes,
        &key,
    )
    .expect("sign");
    std::fs::write(
        approvals.join(format!("{project}.json")),
        grant.encode().expect("encode"),
    )
    .expect("write");
}
