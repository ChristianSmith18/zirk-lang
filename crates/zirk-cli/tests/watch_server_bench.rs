//! Measures `zirk watch` from saving a file to the new answer of a server.
//!
//! Ignored by default, because it needs a server project:
//!
//! ```text
//! ZIRK_WATCH_PROJECT=../zirkles/examples/items \
//! ZIRK_WATCH_COMPILER=target/release/zirk \
//! ZIRK_WATCH_FILE=src/items/items.controller.zrk \
//! ZIRK_WATCH_REPLACE='"location"' \
//! cargo test -p zirk-cli --test watch_server_bench -- --ignored --nocapture
//! ```
//!
//! Each round replaces the text with another one of the same shape, and asks
//! `ZIRK_WATCH_REQUEST` until the answer contains it. The permission to listen
//! is written, as a test does, in a user directory that exists only for this.

#![cfg(all(feature = "backend", unix))]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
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
    child: Child,
    file: PathBuf,
    original: String,
    home: PathBuf,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.file, &self.original);
        // SAFETY: the child is not waited for yet, so its number is its own.
        unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
#[ignore = "needs a server project; see the module documentation"]
fn save_to_answer() {
    let project = PathBuf::from(std::env::var("ZIRK_WATCH_PROJECT").expect("ZIRK_WATCH_PROJECT"))
        .canonicalize()
        .expect("the project");
    let compiler = PathBuf::from(setting("ZIRK_WATCH_COMPILER", env!("CARGO_BIN_EXE_zirk")))
        .canonicalize()
        .expect("the compiler");
    let address: SocketAddr = setting("ZIRK_WATCH_ADDRESS", "127.0.0.1:8080")
        .parse()
        .expect("an address");
    let request = setting(
        "ZIRK_WATCH_REQUEST",
        "GET / HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n",
    )
    .replace("\\r\\n", "\r\n");
    let text = std::env::var("ZIRK_WATCH_REPLACE").expect("ZIRK_WATCH_REPLACE");
    let rounds: usize = setting("ZIRK_WATCH_ROUNDS", "20").parse().expect("rounds");
    let file = project.join(setting("ZIRK_WATCH_FILE", "src/main.zrk"));
    let original = std::fs::read_to_string(&file).expect("the file to change");
    assert_eq!(
        original.matches(&text).count(),
        1,
        "`{text}` must appear once"
    );
    assert!(
        TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err(),
        "something already answers at {address}"
    );

    let home = std::env::temp_dir().join(format!("zirk-watch-bench-{}", std::process::id()));
    allow_listening(&project, &home, address);
    let child = Command::new(&compiler)
        .arg("watch")
        .current_dir(&project)
        .env("HOME", &home)
        .stdin(Stdio::null())
        .spawn()
        .expect("start zirk watch");
    let _session = Session {
        child,
        file: file.clone(),
        original: original.clone(),
        home,
    };
    until(|| ask(address, &request).is_some());

    let mut times = Vec::new();
    for round in 0..rounds {
        // The program is left alone for a moment, as a person would.
        std::thread::sleep(Duration::from_millis(300));
        let new = format!("{}zk{round}q{}", &text[..1], &text[1..]);
        let change = original.replace(&text, &new);
        let mark = format!("zk{round}q");
        let saved = Instant::now();
        std::fs::write(&file, change).expect("save the change");
        until(|| ask(address, &request).is_some_and(|answer| answer.contains(&mark)));
        times.push(saved.elapsed());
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
    Some(answer)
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
