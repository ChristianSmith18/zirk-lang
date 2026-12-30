//! The host side of `std.process`.
//!
//! A program is resolved to one file and a directory, consent is asked for
//! them and the arguments, and exactly that is started: no shell, an
//! environment built from a short list, and no descriptor beyond the three
//! standard ones. Nothing here waits for a child: the package polls, so waiting
//! stays cancellable.

// Only Unix hosts can start a program; elsewhere every call answers that it is
// not supported, and what prepares the start has no caller.
#![cfg_attr(not(unix), allow(dead_code))]

use std::collections::BTreeMap;
use std::ffi::c_void;

use crate::string::alloc_owned;

const PERMISSION_DENIED: i64 = 1;
const NOT_FOUND: i64 = 2;
const INVALID_ARGUMENT: i64 = 3;
const START_FAILED: i64 = 4;
const TIMEOUT: i64 = 5;
const CAPTURE_LIMIT: i64 = 6;
#[cfg(not(unix))]
const UNSUPPORTED: i64 = 7;
const CLOSED: i64 = 8;

const RUNNING: i64 = -1;
/// Still running, and there may be more output to take at once.
const BUSY: i64 = -2;

#[derive(Default, Clone)]
struct Request {
    program: String,
    arguments: Vec<String>,
    environment: BTreeMap<String, String>,
    clear_environment: bool,
    directory: Option<String>,
    capture_limit: Option<usize>,
    timeout_nanos: Option<u64>,
    null_input: bool,
    invalid: bool,
    /// Who described the program, and so who may start it.
    requester: String,
}

/// What consent is given for: the file and its arguments, the directory it
/// runs in and the variables set for it.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Consent {
    argv: Vec<String>,
    directory: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    environment: Vec<String>,
}

impl Consent {
    fn text(&self) -> String {
        serde_json::to_string(self).expect("strings serialize")
    }
}

/// Whether a name says its value is a secret. Words are matched whole, so
/// that `TOKENIZERS_PARALLELISM` is not a token.
fn looks_secret(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    // The shell's working directories, not passwords.
    if name == "PWD" || name == "OLDPWD" {
        return false;
    }
    name.split(['_', '-', '.']).any(|word| {
        [
            "TOKEN",
            "SECRET",
            "PASSWORD",
            "PASSWD",
            "PASSPHRASE",
            "APIKEY",
        ]
        .iter()
        .any(|secret| word.ends_with(secret))
            || matches!(
                word,
                "TOKENS"
                    | "SECRETS"
                    | "CREDENTIAL"
                    | "CREDENTIALS"
                    | "PRIVATE"
                    | "KEY"
                    | "KEYS"
                    | "PASS"
                    | "PWD"
                    | "AUTH"
                    | "PAT"
                    | "DSN"
                    | "COOKIE"
                    | "SESSION"
            )
    })
}

/// `value` with the user and password part of every URL in it replaced, or
/// `None` when no URL has one. Only what RFC 3986 allows there and no shell
/// reads as anything is replaced; the rest stays as written.
fn without_url_credentials(value: &str) -> Option<String> {
    let scheme_byte = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
    let userinfo_byte = |c: char| {
        c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~' | '%' | '+' | '=' | ':')
    };
    let mut shown = String::new();
    let mut rest = value;
    let mut found = false;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at);
        let after = &after[3..];
        shown.push_str(before);
        shown.push_str("://");
        let start = before.trim_end_matches(scheme_byte).len();
        let scheme = before[start..].starts_with(|c: char| c.is_ascii_alphabetic());
        let end = after.find(|c| !userinfo_byte(c)).unwrap_or(after.len());
        rest = if scheme && end > 0 && after[end..].starts_with('@') {
            shown.push_str("***");
            found = true;
            &after[end..]
        } else {
            after
        };
    }
    shown.push_str(rest);
    found.then_some(shown)
}

/// Variables known to change what code a program runs. Their values are always
/// shown.
fn changes_what_runs(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "PATH",
        "HOME",
        "SHELL",
        "IFS",
        "CDPATH",
        "ENV",
        "BASH_ENV",
        "BASHOPTS",
        "SHELLOPTS",
        "PYTHONPATH",
        "PYTHONHOME",
        "PYTHONSTARTUP",
        "PERL5LIB",
        "PERL5OPT",
        "RUBYLIB",
        "RUBYOPT",
        "NODE_PATH",
        "NODE_OPTIONS",
        "CLASSPATH",
        "JAVA_TOOL_OPTIONS",
        "_JAVA_OPTIONS",
        "GCONV_PATH",
        "GLIBC_TUNABLES",
        "LOCPATH",
        "NLSPATH",
        "HOSTALIASES",
        "EDITOR",
        "VISUAL",
        "PAGER",
        "GIT_DIR",
        "GIT_EXEC_PATH",
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_ASKPASS",
        "GIT_EXTERNAL_DIFF",
        "GIT_EDITOR",
        "GIT_SEQUENCE_EDITOR",
        "GIT_PAGER",
        "GIT_PROXY_COMMAND",
        "GIT_TEMPLATE_DIR",
        "SSH_ASKPASS",
        "LESSOPEN",
        "LESSCLOSE",
        "PROMPT_COMMAND",
        "RUSTC",
        "RUSTC_WRAPPER",
        "RUSTFLAGS",
        "CC",
        "CXX",
        "LD",
        "MAKEFLAGS",
        "BROWSER",
        "MANPAGER",
        "ZDOTDIR",
    ];
    NAMES.contains(&name)
        || ["LD_", "DYLD_", "GIT_CONFIG"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// Whether `resource` is how a `process.execute` consent is spelled.
pub(crate) fn is_canonical_resource(resource: &str) -> bool {
    serde_json::from_str::<Consent>(resource).is_ok_and(|consent| {
        let absolute = |path: &String| std::path::Path::new(path).is_absolute();
        consent.argv.first().is_some_and(absolute)
            && absolute(&consent.directory)
            && consent.text() == resource
    })
}

#[cfg(unix)]
mod host {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use super::*;

    /// How long a child that was asked to end has before it is killed.
    const GRACE: Duration = Duration::from_secs(2);
    /// How long output is still read after the child ended, while something
    /// else holds its pipes open and writes nothing.
    const DRAIN: Duration = Duration::from_millis(200);
    /// The same while something keeps writing.
    const LINGER: Duration = Duration::from_secs(2);
    const ENVIRONMENT: &[&str] = &[
        "PATH",
        "HOME",
        "TMPDIR",
        "LANG",
        "LANGUAGE",
        "TZ",
        "TERM",
        "COLORTERM",
        "NO_COLOR",
    ];

    struct Stream {
        pipe: Option<Box<dyn Read + Send>>,
        bytes: Vec<u8>,
    }

    impl Stream {
        fn new<P: Read + AsRawFd + Send + 'static>(pipe: Option<P>) -> Self {
            let pipe = pipe.map(|pipe| {
                // SAFETY: the descriptor belongs to `pipe`, which is alive.
                unsafe {
                    let flags = libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL);
                    libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
                }
                Box::new(pipe) as Box<dyn Read + Send>
            });
            Self {
                pipe,
                bytes: Vec::new(),
            }
        }

        /// Takes what is ready. `Err` when it passes `limit`; `true` when
        /// something arrived.
        fn read(&mut self, limit: usize) -> Result<bool, ()> {
            let mut buffer = [0; 64 * 1024];
            let mut read_any = false;
            while let Some(pipe) = &mut self.pipe {
                match pipe.read(&mut buffer) {
                    Ok(0) => self.pipe = None,
                    Ok(count) if count > limit - self.bytes.len() => return Err(()),
                    Ok(count) => {
                        self.bytes.extend_from_slice(&buffer[..count]);
                        read_any = true;
                        // Let the caller see its deadline and cancellation.
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => self.pipe = None,
                }
            }
            Ok(read_any)
        }
    }

    pub(super) struct Running {
        /// `None` once reaped.
        child: Option<Child>,
        status: Option<ExitStatus>,
        streams: [Stream; 2],
        limit: usize,
        deadline: Option<Instant>,
        /// The first poll that found the child ended.
        seen_ended: Option<Instant>,
        /// Set once the child is asked to end for passing its deadline.
        kill_at: Option<Instant>,
        failure: Option<i64>,
        owner: Option<crate::task::TaskId>,
    }

    impl Running {
        fn signal(&self, signal: i32) {
            // A reaped child's number can belong to another process.
            if let Some(child) = &self.child {
                // SAFETY: the child is ours and not yet reaped.
                unsafe { libc::kill(child.id() as libc::pid_t, signal) };
            }
        }

        fn reap(&mut self) -> bool {
            if let Some(child) = &mut self.child {
                match child.try_wait() {
                    Ok(Some(status)) => self.status = Some(status),
                    Ok(None) => return false,
                    Err(_) => {}
                }
                self.child = None;
            }
            true
        }

        fn kill_and_reap(&mut self) {
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                self.status = child.wait().ok();
            }
        }

        fn poll(&mut self) -> i64 {
            if let Some(failure) = self.failure {
                return failure;
            }
            let ended = self.reap();
            let mut busy = false;
            for stream in &mut self.streams {
                match stream.read(self.limit) {
                    Ok(read) => busy |= read,
                    Err(()) => {
                        self.kill_and_reap();
                        return self.fail(CAPTURE_LIMIT);
                    }
                }
            }
            if ended && self.kill_at.is_some() {
                return self.fail(TIMEOUT);
            }
            // Bytes that are ready are all taken, however late this poll is;
            // the capture limit bounds whatever else keeps writing.
            let drained = self.streams.iter().all(|stream| stream.pipe.is_none());
            // Counted from here, so that a late first poll still collects what
            // was waiting, past the command's timeout too.
            if ended {
                let first = *self.seen_ended.get_or_insert_with(Instant::now);
                let last = self.deadline.map_or(first + LINGER, |deadline| {
                    (first + LINGER).min(deadline.max(first + DRAIN))
                });
                let quiet = !busy && first.elapsed() >= DRAIN;
                if drained || quiet || Instant::now() >= last {
                    return 0;
                }
            }
            let passed = |at: Option<Instant>| at.is_some_and(|at| Instant::now() >= at);
            if !ended {
                if passed(self.kill_at) {
                    if let Some(child) = &mut self.child {
                        let _ = child.kill();
                    }
                } else if self.kill_at.is_none() && passed(self.deadline) {
                    self.signal(libc::SIGTERM);
                    self.kill_at = Some(Instant::now() + GRACE);
                }
            }
            if busy { BUSY } else { RUNNING }
        }

        fn fail(&mut self, code: i64) -> i64 {
            self.failure = Some(code);
            for stream in &mut self.streams {
                stream.pipe = None;
            }
            code
        }
    }

    /// A child nobody waits for any more, asked to end.
    struct Ending {
        child: Child,
        kill_at: Instant,
    }

    #[derive(Default)]
    struct Table {
        requests: BTreeMap<i64, Request>,
        running: BTreeMap<i64, Running>,
        ending: Vec<Ending>,
        /// Whether the thread that reaps `ending` is alive.
        reaping: bool,
    }

    static TABLE: Mutex<Table> = Mutex::new(Table {
        requests: BTreeMap::new(),
        running: BTreeMap::new(),
        ending: Vec::new(),
        reaping: false,
    });

    fn table() -> std::sync::MutexGuard<'static, Table> {
        TABLE.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A handle nobody can guess and that is not given twice. 0, which names
    /// nothing, when the host has no random bytes.
    pub(super) fn new_request(request: Request) -> i64 {
        let mut table = table();
        loop {
            let mut bytes = [0; 8];
            if getrandom::getrandom(&mut bytes).is_err() {
                return 0;
            }
            let handle = i64::from_ne_bytes(bytes) & i64::MAX;
            if handle != 0
                && !table.requests.contains_key(&handle)
                && !table.running.contains_key(&handle)
            {
                table.requests.insert(handle, request);
                return handle;
            }
        }
    }

    pub(super) fn with_request(handle: i64, change: impl FnOnce(&mut Request)) {
        let requester = crate::permissions::active_requester();
        if let Some(request) = table().requests.get_mut(&handle)
            && request.requester == requester
        {
            change(request);
        }
    }

    /// Asks the children to end and leaves them to a thread that reaps them
    /// and kills what passes the grace, so that no task waits for one.
    fn retire(children: impl IntoIterator<Item = Running>) {
        let mut table = table();
        for mut running in children {
            if running.reap() {
                continue;
            }
            running.signal(libc::SIGTERM);
            let kill_at = running.kill_at.unwrap_or_else(|| Instant::now() + GRACE);
            if let Some(child) = running.child.take() {
                table.ending.push(Ending { child, kill_at });
            }
        }
        if table.ending.is_empty() || table.reaping {
            return;
        }
        table.reaping = std::thread::Builder::new()
            .name("zirk-process-reaper".into())
            .spawn(reap_ending)
            .is_ok();
        if !table.reaping {
            // Nothing would reap them later.
            for mut ending in table.ending.drain(..) {
                let _ = ending.child.kill();
                let _ = ending.child.wait();
            }
        }
    }

    fn reap_ending() {
        loop {
            std::thread::sleep(Duration::from_millis(5));
            let mut table = table();
            table.ending.retain_mut(|ending| {
                let running = matches!(ending.child.try_wait(), Ok(None));
                if running && Instant::now() >= ending.kill_at {
                    let _ = ending.child.kill();
                }
                running
            });
            if table.ending.is_empty() {
                table.reaping = false;
                return;
            }
        }
    }

    pub(super) fn with_running<T>(handle: i64, read: impl FnOnce(&mut Running) -> T) -> Option<T> {
        table().running.get_mut(&handle).map(read)
    }

    /// `None` for a file the C library would hand to a shell; otherwise whether
    /// the host loads it itself, with no interpreter that opens it again.
    fn program_kind(file: &std::fs::File) -> Option<bool> {
        const LOADED: &[&[u8]] = &[
            b"\x7fELF",
            &[0xfe, 0xed, 0xfa, 0xce],
            &[0xfe, 0xed, 0xfa, 0xcf],
            &[0xce, 0xfa, 0xed, 0xfe],
            &[0xcf, 0xfa, 0xed, 0xfe],
            &[0xca, 0xfe, 0xba, 0xbe],
            &[0xca, 0xfe, 0xba, 0xbf],
        ];
        let mut start = Vec::with_capacity(4);
        file.take(4).read_to_end(&mut start).ok()?;
        if start.starts_with(b"#!") {
            return Some(false);
        }
        LOADED
            .iter()
            .any(|magic| start.starts_with(magic))
            .then_some(true)
    }

    /// What tells one file from another that took its path.
    fn identity(metadata: std::io::Result<std::fs::Metadata>) -> Option<(u64, u64, i64, i64, u64)> {
        let it = metadata.ok()?;
        Some((it.dev(), it.ino(), it.mtime(), it.mtime_nsec(), it.len()))
    }

    /// The file a program name stands for, as the host would find it.
    fn resolve(program: &str, directory: &Path) -> Option<PathBuf> {
        let executable = |path: &Path| {
            path.metadata()
                .is_ok_and(|it| it.is_file() && it.permissions().mode() & 0o111 != 0)
        };
        let found = if program.contains('/') {
            Some(directory.join(program))
        } else {
            std::env::var_os("PATH").and_then(|path| {
                std::env::split_paths(&path)
                    // A relative entry would depend on where the program is.
                    .filter(|entry| entry.is_absolute())
                    .map(|entry| entry.join(program))
                    .find(|candidate| executable(candidate))
            })
        }?;
        let found = found.canonicalize().ok()?;
        executable(&found).then_some(found)
    }

    /// Marks every descriptor above the standard three to close in the program
    /// that is about to start. Runs between `fork` and `exec`.
    fn close_descriptors_on_exec() {
        #[cfg(target_os = "linux")]
        {
            // SAFETY: a system call that only sets flags; it allocates nothing.
            let done = unsafe {
                libc::syscall(
                    libc::SYS_close_range,
                    3u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                )
            };
            if done == 0 {
                return;
            }
        }
        // SAFETY: both calls are async-signal-safe and take plain numbers.
        unsafe {
            for descriptor in 3..libc::getdtablesize() {
                libc::fcntl(descriptor, libc::F_SETFD, libc::FD_CLOEXEC);
            }
        }
    }

    fn allowed(name: &str) -> bool {
        ENVIRONMENT.contains(&name) || name.starts_with("LC_")
    }

    pub(super) fn start(handle: i64) -> i64 {
        let requester = crate::permissions::active_requester();
        let request = {
            let mut table = table();
            match table.requests.get(&handle) {
                Some(request) if request.requester == requester => table.requests.remove(&handle),
                _ => None,
            }
        };
        let Some(request) = request else {
            return CLOSED;
        };
        let text = std::iter::once(&request.program)
            .chain(&request.arguments)
            .chain(request.environment.values())
            .chain(request.directory.as_ref());
        if request.invalid
            || request.program.is_empty()
            || text.into_iter().any(|text| text.contains('\0'))
            || request.environment.keys().any(|name| {
                // The runtime's own variables carry authority to a Zirk child.
                name.is_empty() || name.contains(['=', '\0']) || name.starts_with("ZIRK_")
            })
        {
            return INVALID_ARGUMENT;
        }

        let chosen = request.directory.as_deref().unwrap_or(".");
        let Ok(directory) = Path::new(chosen).canonicalize() else {
            return NOT_FOUND;
        };
        // Held from before the question, so the child starts in this directory
        // whatever happens to its path meanwhile.
        let Ok(held) = std::fs::File::open(&directory) else {
            return NOT_FOUND;
        };
        if !held.metadata().is_ok_and(|it| it.is_dir()) {
            return NOT_FOUND;
        }
        let Some(program) = resolve(&request.program, &directory) else {
            return NOT_FOUND;
        };
        let (Some(program_text), Some(directory_text)) = (program.to_str(), directory.to_str())
        else {
            return INVALID_ARGUMENT;
        };
        let approved = identity(program.metadata());

        let mut environment = Vec::new();
        if request.clear_environment {
            // No name is empty, so this cannot be taken for an assignment.
            environment.push("=cleared".to_owned());
        }
        for (name, value) in &request.environment {
            let redacted = without_url_credentials(value);
            // What is known to change what runs stays readable, whatever its
            // name says.
            let secret = !changes_what_runs(name)
                && (looks_secret(name) || crate::permissions::declared_secret(name));
            if !secret && redacted.is_none() {
                environment.push(format!("{name}={value}"));
                continue;
            }
            // A name holds no `=`, which sets a hidden value apart.
            let Some(digest) =
                crate::permissions::consent_digest(format!("{name}\0{value}").as_bytes())
            else {
                return PERMISSION_DENIED;
            };
            let shown = match redacted {
                Some(redacted) if !secret => format!("{name}={redacted}"),
                _ => name.clone(),
            };
            environment.push(format!("{shown} (value hidden, hmac-sha256:{digest})"));
        }
        let mut argv = vec![program_text.to_owned()];
        argv.extend(request.arguments.iter().cloned());
        let consent = Consent {
            argv,
            directory: directory_text.to_owned(),
            environment,
        };
        if !crate::permissions::request_resource("process.execute", &consent.text()) {
            return PERMISSION_DENIED;
        }
        // The file the answer was about is the one that starts.
        let Ok(file) = std::fs::File::open(&program) else {
            return START_FAILED;
        };
        if program.canonicalize().ok().as_ref() != Some(&program)
            || identity(file.metadata()) != approved
        {
            return START_FAILED;
        }
        let Some(loaded_by_host) = program_kind(&file) else {
            return START_FAILED;
        };

        // Linux can start the very file that was checked, through its
        // descriptor. A script would be opened again by name, so it cannot.
        let descriptor = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        let mut command = if cfg!(target_os = "linux") && loaded_by_host && descriptor.exists() {
            let mut command = Command::new(descriptor);
            command.arg0(&program);
            command
        } else {
            Command::new(&program)
        };
        command.args(&request.arguments).env_clear();
        if !request.clear_environment {
            command
                .envs(std::env::vars_os().filter(|(name, _)| name.to_str().is_some_and(allowed)));
        }
        command.envs(&request.environment);
        if request.null_input {
            command.stdin(Stdio::null());
        }
        if request.capture_limit.is_some() {
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        let held_descriptor = held.as_raw_fd();
        // SAFETY: the closure only makes async-signal-safe calls, on a
        // descriptor that stays open until the child has started.
        unsafe {
            command.pre_exec(move || {
                if libc::fchdir(held_descriptor) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                close_descriptors_on_exec();
                Ok(())
            });
        }
        // What this program wrote comes before what the child writes.
        crate::terminal::prepare_for_direct_terminal();

        HOOKS.get_or_init(|| {
            // SAFETY: the handler takes no arguments and lives for the process.
            unsafe { libc::atexit(kill_all_at_exit) };
            Hooks {
                task_ended,
                kill_all: kill_all_at_exit,
            }
        });
        let Ok(mut child) = command.spawn() else {
            return START_FAILED;
        };
        let streams = [
            Stream::new(child.stdout.take()),
            Stream::new(child.stderr.take()),
        ];
        let now = Instant::now();
        table().running.insert(
            handle,
            Running {
                child: Some(child),
                status: None,
                streams,
                limit: request.capture_limit.unwrap_or(0),
                deadline: request
                    .timeout_nanos
                    .and_then(|nanos| now.checked_add(Duration::from_nanos(nanos))),
                seen_ended: None,
                kill_at: None,
                failure: None,
                owner: crate::executor::try_current_task(),
            },
        );
        0
    }

    pub(super) fn poll(handle: i64) -> i64 {
        with_running(handle, Running::poll).unwrap_or(CLOSED)
    }

    pub(super) fn exit_code(handle: i64) -> i64 {
        with_running(handle, |it| it.status.and_then(|status| status.code()))
            .flatten()
            .map_or(-1, i64::from)
    }

    pub(super) fn signal_number(handle: i64) -> i64 {
        with_running(handle, |it| it.status.and_then(|status| status.signal()))
            .flatten()
            .map_or(0, i64::from)
    }

    pub(super) fn output(handle: i64, stream: i64) -> Vec<u8> {
        with_running(handle, |it| {
            it.streams[usize::from(stream != 0)].bytes.clone()
        })
        .unwrap_or_default()
    }

    pub(super) fn output_byte(handle: i64, stream: i64, index: i64) -> u8 {
        with_running(handle, |it| {
            usize::try_from(index)
                .ok()
                .and_then(|index| it.streams[usize::from(stream != 0)].bytes.get(index))
                .copied()
        })
        .flatten()
        .unwrap_or(0)
    }

    pub(super) fn output_length(handle: i64, stream: i64) -> i64 {
        with_running(handle, |it| {
            it.streams[usize::from(stream != 0)].bytes.len() as i64
        })
        .unwrap_or(0)
    }

    pub(super) fn send(handle: i64, force: bool) -> i64 {
        with_running(handle, |it| {
            it.reap();
            it.signal(if force { libc::SIGKILL } else { libc::SIGTERM });
            0
        })
        .unwrap_or(CLOSED)
    }

    pub(super) fn release(handle: i64) {
        let running = {
            let mut table = table();
            table.requests.remove(&handle);
            table.running.remove(&handle)
        };
        retire(running);
    }

    pub(super) fn task_ended(task: crate::task::TaskId) {
        let orphans = {
            let mut table = table();
            let handles = table
                .running
                .iter()
                .filter(|(_, it)| it.owner == Some(task))
                .map(|(handle, _)| *handle)
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .filter_map(|handle| table.running.remove(&handle))
                .collect::<Vec<_>>()
        };
        retire(orphans);
    }

    /// The process is ending: no child outlives it, and none gets the rest of
    /// a grace. The lock is only tried, briefly, so a forced exit is not
    /// delayed.
    pub(super) extern "C" fn kill_all_at_exit() {
        for _ in 0..100 {
            if let Ok(mut table) = TABLE.try_lock() {
                for running in table.running.values_mut() {
                    running.kill_and_reap();
                }
                for ending in &mut table.ending {
                    let _ = ending.child.kill();
                    let _ = ending.child.wait();
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        struct Pieces(usize);

        impl Read for Pieces {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                if self.0 == 0 {
                    return Ok(0);
                }
                self.0 -= 1;
                buffer[0] = b'x';
                Ok(1)
            }
        }

        /// A reaped child with one stream still to read.
        fn ended(pipe: impl Read + Send + 'static) -> Running {
            let stream = |pipe| Stream {
                pipe,
                bytes: Vec::new(),
            };
            Running {
                child: None,
                status: None,
                streams: [stream(Some(Box::new(pipe))), stream(None)],
                limit: usize::MAX,
                deadline: None,
                seen_ended: None,
                kill_at: None,
                failure: None,
                owner: None,
            }
        }

        #[test]
        fn a_late_poll_still_takes_everything_ready() {
            let mut running = ended(Pieces(3));
            running.deadline = Instant::now().checked_sub(LINGER);
            while running.poll() != 0 {}
            assert_eq!(running.streams[0].bytes, b"xxx");
        }

        #[test]
        fn a_writer_that_stays_does_not_keep_the_wait_open() {
            let mut running = ended(Pieces(usize::MAX));
            assert_eq!(running.poll(), BUSY);
            running.seen_ended = Instant::now().checked_sub(LINGER);
            assert_eq!(running.poll(), 0);

            let mut running = ended(Pieces(usize::MAX));
            running.deadline = Some(Instant::now());
            assert_eq!(running.poll(), BUSY);
            running.seen_ended = Instant::now().checked_sub(DRAIN);
            assert_eq!(running.poll(), 0);
        }
    }
}

#[cfg(not(unix))]
mod host {
    use super::*;

    pub(super) fn new_request(_: Request) -> i64 {
        0
    }
    pub(super) fn with_request(_: i64, _: impl FnOnce(&mut Request)) {}
    pub(super) fn start(_: i64) -> i64 {
        UNSUPPORTED
    }
    pub(super) fn poll(_: i64) -> i64 {
        CLOSED
    }
    pub(super) fn exit_code(_: i64) -> i64 {
        -1
    }
    pub(super) fn signal_number(_: i64) -> i64 {
        0
    }
    pub(super) fn output(_: i64, _: i64) -> Vec<u8> {
        Vec::new()
    }
    pub(super) fn output_byte(_: i64, _: i64, _: i64) -> u8 {
        0
    }
    pub(super) fn output_length(_: i64, _: i64) -> i64 {
        0
    }
    pub(super) fn send(_: i64, _: bool) -> i64 {
        CLOSED
    }
    pub(super) fn release(_: i64) {}
    pub(super) fn task_ended(_: crate::task::TaskId) {}
    pub(super) extern "C" fn kill_all_at_exit() {}
}

/// What the rest of the runtime calls once a program has started a child. It
/// is reached through here so that a program that starts none does not carry
/// this module.
struct Hooks {
    task_ended: fn(crate::task::TaskId),
    kill_all: extern "C" fn(),
}

static HOOKS: std::sync::OnceLock<Hooks> = std::sync::OnceLock::new();

pub(crate) fn task_ended(task: crate::task::TaskId) {
    if let Some(hooks) = HOOKS.get() {
        (hooks.task_ended)(task);
    }
}

pub(crate) fn kill_all_at_exit() {
    if let Some(hooks) = HOOKS.get() {
        (hooks.kill_all)();
    }
}

/// # Safety
/// `text` is a live Zirk string handle.
unsafe fn text(text: *const c_void) -> Option<String> {
    // SAFETY: the caller's contract.
    unsafe { crate::string::borrow(text).map(|text| text.as_str().to_owned()) }
}

/// Starts the description of a program to run and returns its handle.
///
/// # Safety
/// `program` is a live Zirk string handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_process_command(program: *const c_void) -> i64 {
    // SAFETY: the caller's contract.
    let program = unsafe { text(program) }.unwrap_or_default();
    host::new_request(Request {
        program,
        requester: crate::permissions::active_requester(),
        ..Request::default()
    })
}

/// # Safety
/// `argument` is a live Zirk string handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_process_argument(handle: i64, argument: *const c_void) {
    // SAFETY: the caller's contract.
    let argument = unsafe { text(argument) };
    host::with_request(handle, |request| match argument {
        Some(argument) => request.arguments.push(argument),
        None => request.invalid = true,
    });
}

/// # Safety
/// `name` and `value` are live Zirk string handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_process_variable(
    handle: i64,
    name: *const c_void,
    value: *const c_void,
) {
    // SAFETY: the caller's contract.
    let pair = unsafe { text(name).zip(text(value)) };
    host::with_request(handle, |request| match pair {
        Some((name, value)) => drop(request.environment.insert(name, value)),
        None => request.invalid = true,
    });
}

/// # Safety
/// `directory` is a live Zirk string handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_process_directory(handle: i64, directory: *const c_void) {
    // SAFETY: the caller's contract.
    let directory = unsafe { text(directory) };
    host::with_request(handle, |request| {
        request.invalid |= directory.is_none();
        request.directory = directory;
    });
}

/// The settings that are numbers or flags. A negative `capture_limit` or
/// `timeout_nanos` means none.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_process_options(
    handle: i64,
    capture_limit: i64,
    timeout_nanos: i64,
    clear_environment: bool,
    null_input: bool,
) {
    host::with_request(handle, |request| {
        request.capture_limit = usize::try_from(capture_limit).ok();
        request.timeout_nanos = u64::try_from(timeout_nanos).ok();
        request.clear_environment = clear_environment;
        request.null_input = null_input;
    });
}

/// Asks for consent and starts the program: 0, or an error code.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_process_start(handle: i64) -> i64 {
    host::start(handle)
}

/// -1 or -2 while it runs, 0 once it has ended and its output is read, or an
/// error code.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_process_poll(handle: i64) -> i64 {
    host::poll(handle)
}

/// The exit status, or -1 when a signal ended the child.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_process_exit_code(handle: i64) -> i64 {
    host::exit_code(handle)
}

/// The signal that ended the child, or 0.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_process_signal(handle: i64) -> i64 {
    host::signal_number(handle)
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_process_output_length(handle: i64, stream: i64) -> i64 {
    host::output_length(handle, stream)
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_process_output_byte(handle: i64, stream: i64, index: i64) -> u8 {
    host::output_byte(handle, stream, index)
}

/// Whether the captured bytes are UTF-8 text.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_process_output_is_text(handle: i64, stream: i64) -> bool {
    std::str::from_utf8(&host::output(handle, stream)).is_ok()
}

/// The captured bytes as text, with what is not text replaced.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_process_output_text(handle: i64, stream: i64) -> *mut c_void {
    alloc_owned(&String::from_utf8_lossy(&host::output(handle, stream)))
}

/// Asks the child to end, or kills it.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_process_send(handle: i64, force: bool) -> i64 {
    host::send(handle, force)
}

/// Ends and reaps the child if it still runs, and forgets the handle.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_process_release(handle: i64) {
    host::release(handle);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_secret_names_hide_their_value() {
        for name in [
            "TOKEN",
            "GITHUB_TOKEN",
            "PGPASSWORD",
            "client_secret",
            "OPENAI_API_KEY",
            "AWS_ACCESS_KEY_ID",
            "SSH_PRIVATE_KEY",
            "SSH_KEY",
            "GPG_KEYS",
            "DB_PASS",
            "DB_PWD",
            "NPM_AUTH",
            "GH_PAT",
            "SENTRY_DSN",
            "APP_COOKIE",
            "SESSION_ID",
        ] {
            assert!(looks_secret(name), "{name}");
        }
        for name in [
            "TOKENIZERS_PARALLELISM",
            "PWD",
            "OLDPWD",
            "AUTHOR",
            "PATTERN",
            "PASSIVE",
            "MODE",
            "KEYBOARD",
            "SECRETARY",
        ] {
            assert!(!looks_secret(name), "{name}");
        }
    }

    #[test]
    fn the_user_and_password_of_a_url_are_replaced() {
        for (value, shown) in [
            ("postgres://ana:pw@db/x", "postgres://***@db/x"),
            ("https://key@host?q=a@b", "https://***@host?q=a@b"),
            (
                "-r http://a:p%40@one --to=git+ssh://b:q@two",
                "-r http://***@one --to=git+ssh://***@two",
            ),
        ] {
            assert_eq!(without_url_credentials(value).as_deref(), Some(shown));
        }
        for value in [
            "https://host/a@b",
            "ana@example.com",
            "a://",
            "://u:p@host",
            "1://u:p@host",
            "a://@host",
            "a://$(touch x)@host",
            "a://`x`@host",
            "a://x;y@host",
            "a://x y@host",
            "plain",
        ] {
            assert_eq!(without_url_credentials(value), None, "{value}");
        }
    }

    // The paths are absolute only on Unix, the one system that starts programs.
    #[cfg(unix)]
    #[test]
    fn a_resource_has_one_spelling() {
        let consent = Consent {
            argv: vec!["/bin/echo".into(), "a b".into()],
            directory: "/tmp".into(),
            environment: Vec::new(),
        };
        let text = consent.text();
        assert_eq!(text, r#"{"argv":["/bin/echo","a b"],"directory":"/tmp"}"#);
        assert!(is_canonical_resource(&text));
        for other in [
            r#"{ "argv":["/bin/echo"],"directory":"/tmp"}"#,
            r#"{"argv":["echo"],"directory":"/tmp"}"#,
            r#"{"argv":["/bin/echo"],"directory":"tmp"}"#,
            r#"{"argv":["/bin/echo"]}"#,
            r#"["/bin/echo"]"#,
            "/bin/echo",
        ] {
            assert!(!is_canonical_resource(other), "{other}");
        }
    }
}
