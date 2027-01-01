//! `zirk watch`: builds a program on every change and runs the last one that
//! built.
//!
//! The files are looked at many times each second instead of asking the system
//! to report changes: a build reads few files, looking at them costs a
//! fraction of a millisecond, and it works the same however an editor saves.

use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use zirk_diagnostics::{Color, DiagnosticSink, SourceFile};
use zirk_runtime_core::display::escape_display;
use zirk_runtime_core::permission_grant::SignedPermissionGrant;

use crate::project::{self, Capability, ProjectManifest};
use crate::replace::{self, Channel, Running};
use crate::reuse::Input;
use crate::{approvals, driver, frontend, loaded};

const LOOK_EVERY: Duration = Duration::from_millis(15);
/// An editor may write a file in several steps.
const SETTLED_AFTER: Duration = Duration::from_millis(5);
/// How long a program has to finish its work before it is ended.
const TIME_TO_END: Duration = Duration::from_secs(5);
/// Files of a directory that are looked at after a build that failed.
const MOST_FILES: usize = 20_000;

pub struct Options {
    pub json: bool,
    /// Starts the program again on every change, also when it could receive
    /// the change while it runs.
    pub restart: bool,
    pub color: Color,
}

/// Watches the program at `path` until the user interrupts it.
pub fn run(path: &Path, output_dir: &Path, options: Options) -> i32 {
    let Options {
        json,
        restart,
        color,
    } = options;
    let Some(interruptions) = Interruptions::listen() else {
        eprintln!("ERROR: could not listen to the signals of this process");
        return 1;
    };
    let library = if loaded::supported() {
        match loaded::runtime_library() {
            Ok(library) => Some(library),
            Err(diagnostic) => {
                eprint!("{}", diagnostic.render_colored(color));
                return 1;
            }
        }
    } else {
        None
    };
    let terminal = Terminal::now();
    let mut program = Program::default();
    let mut files = Files::new(path);
    let mut changed: Option<PathBuf> = None;
    let new_session = || driver::Session::new(path, output_dir, library.is_some());
    let mut session = new_session();
    loop {
        let start = Instant::now();
        files.look_before_building();
        // A mistake of the compiler must not end the session.
        let compilation =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| session.build()));
        let Ok(compilation) = compilation else {
            session = new_session();
            say("the compiler failed; waiting for a change");
            match files.wait(&mut program, &interruptions, &terminal) {
                Some(file) => changed = Some(file),
                None => return end(program, &interruptions, &terminal),
            }
            continue;
        };
        if !compilation.sink.is_empty() {
            eprint!("{}", frontend::render(&compilation.sink, json, color));
        }
        let built = compilation.executable.is_some() || !compilation.objects.is_empty();
        if built {
            files.built_from(&compilation.inputs);
        }
        if interruptions.count() > 0 {
            return end(program, &interruptions, &terminal);
        }
        // What was just built may be old already: then only the next one runs.
        if built && !files.look().is_empty() {
            continue;
        }
        if built {
            let launch = Launch::now(path, json);
            let settings = settings_of(&files.root);
            let replaced = (!restart)
                .then(|| program.replace(&launch, &compilation, &settings))
                .flatten();
            match replaced {
                Some(Ok(())) => {
                    let took = start.elapsed().as_secs_f64();
                    let file = changed.as_deref().map_or_else(String::new, shown);
                    say(&format!(
                        "{file} changed, applied without restarting in {took:.2} s"
                    ));
                    match files.wait(&mut program, &interruptions, &terminal) {
                        Some(file) => changed = Some(file),
                        None => return end(program, &interruptions, &terminal),
                    }
                    continue;
                }
                Some(Err(reason)) => say(&format!("restarting: {reason}")),
                None => {}
            }
            program.end(&interruptions, &terminal);
            program.settings = settings;
            let started = launch.and_then(|launch| match (&library, &compilation.executable) {
                (Some(library), _) => program.load(library, compilation, launch),
                (None, Some(executable)) => program.start(launch.command(executable)),
                (None, None) => Err("the build left no program".to_owned()),
            });
            match started {
                Ok(()) => {
                    let took = start.elapsed().as_secs_f64();
                    match &changed {
                        Some(file) => {
                            say(&format!("{} changed, ready in {took:.2} s", shown(file)));
                        }
                        None => say(&format!("ready in {took:.2} s, watching for changes")),
                    }
                }
                Err(error) => say(&format!("could not start the program: {error}")),
            }
        } else if program.child.is_some() {
            say("the build failed; the previous version keeps running");
        } else {
            say("the build failed; waiting for a change");
        }
        match files.wait(&mut program, &interruptions, &terminal) {
            Some(file) => changed = Some(file),
            None => return end(program, &interruptions, &terminal),
        }
    }
}

fn end(mut program: Program, interruptions: &Interruptions, terminal: &Terminal) -> i32 {
    program.end(interruptions, terminal);
    130
}

/// The messages of `watch` go where the errors go, apart from the output of
/// the program.
fn say(message: &str) {
    eprintln!("zirk watch: {message}");
}

fn shown(path: &Path) -> String {
    let directory = std::env::current_dir().and_then(|directory| directory.canonicalize());
    let relative = directory
        .ok()
        .and_then(|directory| path.strip_prefix(directory).ok());
    escape_display(&relative.unwrap_or(path).display().to_string()).into_owned()
}

/// The files with values for the environment, such as `.env`. A program reads
/// them when it starts, by itself.
fn settings_of(root: &Path) -> BTreeMap<PathBuf, Option<Input>> {
    let entries = std::fs::read_dir(root).into_iter().flatten().flatten();
    entries
        .map(|entry| entry.path())
        .filter(|path| holds_settings(path) && path.is_file())
        .map(|path| {
            let content = Input::read(&path);
            (path, content)
        })
        .collect()
}

fn holds_settings(path: &Path) -> bool {
    (path.file_name().and_then(|name| name.to_str()))
        .is_some_and(|name| name.ends_with(".env") || name.starts_with(".env."))
}

/// Whether `now` allows everything that `before` does.
fn allows_as_much(now: &serde_json::Value, before: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (now, before) {
        (Value::Object(now), Value::Object(before)) => before
            .iter()
            .all(|(name, before)| (now.get(name)).is_some_and(|now| allows_as_much(now, before))),
        (Value::Array(now), Value::Array(before)) => {
            before.iter().all(|resource| now.contains(resource))
        }
        (Value::Bool(now), Value::Bool(before)) => *now || !before,
        _ => now == before,
    }
}

/// The permissions a program starts with, as `zirk run` gives them.
#[derive(Clone)]
struct Launch {
    grant: Option<String>,
    environment: Option<BTreeMap<String, String>>,
    json: bool,
}

impl Launch {
    /// The ones that the program at `path` has now.
    fn now(path: &Path, json: bool) -> Result<Self, String> {
        let grant = approvals::runtime_token_for_path(path).map_err(|error| error.to_string())?;
        let environment =
            approvals::runtime_environment_for_path(path).map_err(|error| error.to_string())?;
        Ok(Self {
            grant,
            environment,
            json,
        })
    }

    /// Whether a program that started with these permissions may go on with
    /// `now`. What the user approves while it runs, the program has already,
    /// and it is saved for the next time.
    fn goes_on_with(&self, now: &Self) -> bool {
        // The digest covers the rest of the manifest.
        const GAINED: [&str; 2] = ["ZIRK_RUNTIME_REQUIRES", "ZIRK_RUNTIME_MANIFEST_TEMPLATE"];
        let fixed = |launch: &Self| {
            let mut environment = launch.environment.clone();
            for name in GAINED {
                environment.as_mut().map(|known| known.remove(name));
            }
            environment
        };
        let requires = |launch: &Self| -> BTreeSet<String> {
            (launch.environment.iter())
                .filter_map(|known| known.get(GAINED[0]))
                .flat_map(|names| names.split(',').filter(|name| !name.is_empty()))
                .map(str::to_owned)
                .collect()
        };
        self.json == now.json
            && fixed(self) == fixed(now)
            && requires(self).is_subset(&requires(now))
            && match (&self.grant, &now.grant) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(before), Some(now)) => {
                    let scopes = |grant: &str| {
                        let grant = SignedPermissionGrant::decode(grant).ok()?;
                        serde_json::to_value(grant.scopes()).ok()
                    };
                    before == now
                        || (scopes(now).zip(scopes(before)))
                            .is_some_and(|(now, before)| allows_as_much(&now, &before))
                }
            }
    }

    fn command(&self, executable: &Path) -> Command {
        let (grant, environment) = (self.grant.as_deref(), self.environment.as_ref());
        let mut command = driver::runtime_command(executable, grant, environment);
        if self.json {
            command.env("ZIRK_RUNTIME_DIAGNOSTIC_JSON", "1");
        }
        command
    }
}

/// The program that is running, if any.
#[derive(Default)]
struct Program {
    child: Option<Child>,
    /// What changes it while it runs, if it was loaded.
    loaded: Option<Loaded>,
    /// The files with settings, as they were when it started.
    settings: BTreeMap<PathBuf, Option<Input>>,
}

struct Loaded {
    launch: Launch,
    running: Running,
    channel: Channel,
}

impl Program {
    fn start(&mut self, mut command: Command) -> Result<(), String> {
        self.child = Some(command.spawn().map_err(|error| error.to_string())?);
        Ok(())
    }

    fn load(
        &mut self,
        library: &Path,
        compilation: driver::Compilation,
        launch: Launch,
    ) -> Result<(), String> {
        let failed = |error: std::io::Error| error.to_string();
        let objects = &compilation.objects;
        let (channel, its) = Channel::new().map_err(failed)?;
        let compiler = std::env::current_exe().map_err(failed)?;
        let mut command = launch.command(&compiler);
        let name = objects
            .first()
            .map(|object| object.path.with_extension("").with_extension(""))
            .unwrap_or_default();
        command
            .arg0(name)
            .args(loaded::arguments(library, its.as_raw_fd(), objects).map_err(failed)?);
        replace::hand_over(&mut command, &its);
        self.start(command)?;
        self.loaded = Some(Loaded {
            launch,
            running: Running::new(compilation.code, objects),
            channel,
        });
        Ok(())
    }

    /// Puts the change in the program that is running. The error says why it
    /// has to start again. `None` when there is nothing to change.
    fn replace(
        &mut self,
        launch: &Result<Launch, String>,
        compilation: &driver::Compilation,
        settings: &BTreeMap<PathBuf, Option<Input>>,
    ) -> Option<Result<(), String>> {
        if !matches!(self.child.as_mut()?.try_wait(), Ok(None)) {
            return None;
        }
        let loaded = (self.loaded.as_mut()).filter(|loaded| loaded.running.is_a_server())?;
        let objects = &compilation.objects;
        let changed = (self.settings.keys().chain(settings.keys()))
            .find(|path| self.settings.get(*path) != settings.get(*path));
        let goes_on = (launch.as_ref()).is_ok_and(|now| loaded.launch.goes_on_with(now));
        let applied = if let Some(path) = changed {
            let file = shown(path);
            Err(format!("`{file}` changed, and it is read at the start"))
        } else if !goes_on {
            Err("its permissions changed".into())
        } else {
            (loaded.running.update(&compilation.code, objects))
                .and_then(|update| loaded.channel.apply(&update))
        };
        if applied.is_ok() {
            loaded.running.has(compilation.code.clone(), objects);
            // From now on it may lose what it gained, too.
            if let Ok(now) = launch {
                loaded.launch = now.clone();
            }
        }
        Some(applied)
    }

    /// Notices a program that ended by itself.
    fn check(&mut self, terminal: &Terminal) {
        let Some(child) = &mut self.child else { return };
        let Ok(Some(status)) = child.try_wait() else {
            return;
        };
        self.child = None;
        terminal.restore();
        if !status.success() {
            say(&format!("the program ended with {status}"));
        } else {
            say("the program ended; waiting for a change");
        }
    }

    /// Asks the program to end, and ends it if it does not or if the user
    /// insists.
    fn end(&mut self, interruptions: &Interruptions, terminal: &Terminal) {
        self.loaded = None;
        let Some(mut child) = self.child.take() else {
            return;
        };
        let patience = interruptions.count().max(1);
        let asked = Instant::now();
        // SAFETY: the child is not waited for yet, so its number is its own.
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        while let Ok(None) = child.try_wait() {
            if asked.elapsed() > TIME_TO_END || interruptions.count() > patience {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        terminal.restore();
    }
}

/// How many times the user or the system asked this process to end.
struct Interruptions(Arc<AtomicUsize>);

impl Interruptions {
    fn listen() -> Option<Self> {
        let count = Arc::new(AtomicUsize::new(0));
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            let count = Arc::clone(&count);
            // SAFETY: the action only adds to an atomic number.
            unsafe {
                signal_hook::low_level::register(signal, move || {
                    count.fetch_add(1, Ordering::Relaxed);
                })
            }
            .ok()?;
        }
        Some(Self(count))
    }

    fn count(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

/// The settings of the terminal before any program ran. One that is ended may
/// leave it without echo, or worse.
struct Terminal(Option<libc::termios>);

impl Terminal {
    fn now() -> Self {
        // SAFETY: the structure is only read once the call has filled it.
        unsafe {
            let mut settings = std::mem::zeroed();
            Self((libc::tcgetattr(0, &mut settings) == 0).then_some(settings))
        }
    }

    fn restore(&self) {
        if let Some(settings) = &self.0 {
            // SAFETY: these are the settings the terminal reported.
            unsafe { libc::tcsetattr(0, libc::TCSANOW, settings) };
        }
    }
}

/// Tells whether a file was written without reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp([i64; 6]);

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self([
            metadata.ino() as i64,
            metadata.len() as i64,
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ]))
    }
}

struct Seen {
    stamp: Option<Stamp>,
    content: Option<Input>,
    /// The text of a source that is in the program that runs.
    text: Option<String>,
}

/// Whether two texts of a source make the same program: only their comments
/// differ, and every other thing is at the same line and column, since the
/// errors of a program show where they happened.
fn same_code(before: &str, now: &str) -> bool {
    let code = |text: &str| {
        let source = SourceFile::new("", text);
        let mut sink = DiagnosticSink::new();
        let mut tokens = zirk_lexer::tokenize(&source, &mut sink);
        // The end of the file is nowhere in the program.
        tokens.pop();
        sink.is_empty().then(|| {
            tokens
                .iter()
                .map(|token| {
                    let place = source.line_column(token.span.start);
                    (place, source.slice(token.span).to_owned())
                })
                .collect::<Vec<_>>()
        })
    };
    frontend::NAMES_LOOKED_UP_IN_TEXT
        .iter()
        .all(|name| before.contains(name) == now.contains(name))
        && code(before).is_some_and(|before| Some(before) == code(now))
}

/// The files whose change makes another build.
struct Files {
    root: PathBuf,
    manifest: PathBuf,
    project: Option<ProjectManifest>,
    seen: BTreeMap<PathBuf, Seen>,
    /// What the last program that built was made from.
    last_good: Vec<PathBuf>,
}

impl Files {
    fn new(path: &Path) -> Self {
        let source = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let manifest = project::discover(path).unwrap_or_else(|| {
            let directory = if source.is_dir() {
                source.as_path()
            } else {
                source.parent().unwrap_or(&source)
            };
            directory.join(".zkinit")
        });
        Self {
            root: manifest.parent().unwrap_or(&source).to_path_buf(),
            project: None,
            seen: BTreeMap::new(),
            last_good: vec![source],
            manifest,
        }
    }

    /// A build that fails does not tell what it read, so until one succeeds
    /// every source of the project counts.
    fn look_before_building(&mut self) {
        self.seen.clear();
        self.project = project::read_manifest(&self.manifest).ok();
        self.see_settings();
        let mut paths = self.last_good.clone();
        paths.extend([self.manifest.clone(), self.lockfile()]);
        sources_within(&self.root, &mut paths);
        for path in paths {
            self.see(path);
        }
    }

    /// `.env` counts also while it does not exist.
    fn see_settings(&mut self) {
        let mut paths: Vec<_> = settings_of(&self.root).into_keys().collect();
        paths.push(self.root.join(".env"));
        for path in paths {
            self.see(path);
        }
    }

    fn see(&mut self, path: PathBuf) {
        // The stamp goes first: a change in between is seen later.
        let stamp = Stamp::of(&path);
        let content = Input::read(&path);
        self.seen.insert(
            path,
            Seen {
                stamp,
                content,
                text: None,
            },
        );
    }

    fn lockfile(&self) -> PathBuf {
        self.manifest.with_file_name("zirk.lock")
    }

    /// Only the files of a successful build count from here on, as that build
    /// read them.
    fn built_from(&mut self, inputs: &[Input]) {
        let seen = std::mem::take(&mut self.seen);
        self.last_good = inputs
            .iter()
            .map(|input| input.path().to_path_buf())
            .collect();
        let fixed = [self.manifest.clone(), self.lockfile()];
        self.seen = (seen.into_iter())
            .filter(|(path, _)| fixed.contains(path) || holds_settings(path))
            .collect();
        for input in inputs {
            let path = input.path().to_path_buf();
            let stamp = Stamp::of(&path);
            let current = Input::read_with_content(&path).filter(|(content, _)| content == input);
            // A package is identified by its files, comments included.
            let ours = project::discover(&path).as_ref() == Some(&self.manifest);
            let seen = Seen {
                stamp: stamp.filter(|_| current.is_some()),
                content: Some(input.clone()),
                text: current
                    .filter(|_| ours)
                    .and_then(|(_, bytes)| String::from_utf8(bytes).ok()),
            };
            self.seen.insert(path, seen);
        }
    }

    /// Whether the change of `path` leaves the program that runs as it is.
    /// From then on the file counts as it is now.
    fn only_comments(&mut self, path: &Path) -> bool {
        let Some(seen) = self.seen.get_mut(path) else {
            return false;
        };
        let stamp = Stamp::of(path);
        let Some((content, bytes)) = Input::read_with_content(path) else {
            return false;
        };
        let (Some(before), Ok(now)) = (&seen.text, String::from_utf8(bytes)) else {
            return false;
        };
        if !same_code(before, &now) {
            return false;
        }
        *seen = Seen {
            stamp,
            content: Some(content),
            text: Some(now),
        };
        true
    }

    /// The files that are not as they were.
    fn look(&mut self) -> Vec<PathBuf> {
        let mut changed = Vec::new();
        for (path, seen) in &mut self.seen {
            let stamp = Stamp::of(path);
            if stamp == seen.stamp {
                continue;
            }
            // Saved without changing it, or touched.
            if seen.content.as_ref().is_some_and(Input::is_current) {
                seen.stamp = stamp;
                continue;
            }
            changed.push(path.clone());
        }
        if changed == [self.manifest.clone()] && self.only_approved() {
            self.see(self.manifest.clone());
            changed.clear();
        }
        changed
    }

    /// Whether the manifest only gained requirements, which the program does
    /// by itself when the user approves an operation.
    fn only_approved(&mut self) -> bool {
        let Ok(now) = project::read_manifest(&self.manifest) else {
            return false;
        };
        let gained = match &self.project {
            Some(before) => {
                // The program asks for the named resources when it starts.
                before.resources == now.resources
                    && before.requires.is_subset(&now.requires)
                    && without_requires(before) == without_requires(&now)
            }
            // A script that belonged to no project has one from then on.
            None => !now.requires.is_empty() && now.resources.is_empty(),
        };
        if gained {
            self.project = Some(now);
        }
        gained
    }

    /// Waits for a change and returns one of the files, or `None` when the
    /// user interrupts.
    fn wait(
        &mut self,
        program: &mut Program,
        interruptions: &Interruptions,
        terminal: &Terminal,
    ) -> Option<PathBuf> {
        loop {
            if interruptions.count() > 0 {
                return None;
            }
            program.check(terminal);
            if let Some(file) = self.look().into_iter().next() {
                let mut last = Stamp::of(&file);
                loop {
                    std::thread::sleep(SETTLED_AFTER);
                    let now = Stamp::of(&file);
                    if now == last && now.is_some() || interruptions.count() > 0 {
                        break;
                    }
                    if now.is_none() && last.is_none() {
                        break;
                    }
                    last = now;
                }
                if interruptions.count() == 0 && self.only_comments(&file) {
                    say(&format!(
                        "only comments changed in {}, nothing to build",
                        shown(&file)
                    ));
                    continue;
                }
                return Some(file);
            }
            std::thread::sleep(LOOK_EVERY);
        }
    }
}

fn without_requires(manifest: &ProjectManifest) -> String {
    let mut manifest = manifest.clone();
    manifest.requires = std::collections::BTreeSet::<Capability>::new();
    project::format_manifest(&manifest)
}

fn sources_within(root: &Path, paths: &mut Vec<PathBuf>) {
    let mut directories = vec![root.to_path_buf()];
    let mut entries_left = MOST_FILES;
    while let Some(directory) = directories.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            entries_left = entries_left.saturating_sub(1);
            if entries_left == 0 {
                return;
            }
            let name = entry.file_name();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !name.to_string_lossy().starts_with('.') && name != "build" {
                    directories.push(entry.path());
                }
            } else if Path::new(&name).extension().is_some_and(|end| end == "zrk") {
                paths.push(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comment_that_moves_nothing_leaves_the_same_code() {
        let before = "fn main(): Void {} // one\nmain();\n";
        for same in [
            "fn main(): Void {} // another\nmain();\n",
            "fn main(): Void {}\nmain();\n",
            "fn main(): Void {} // one\nmain(); // two\n// three\n",
        ] {
            assert!(same_code(before, same), "{same}");
        }
        for other in [
            // Errors would show another line, or another column.
            "// one\nfn main(): Void {}\nmain();\n",
            "/* one */ fn main(): Void {}\nmain();\n",
            "fn main(): Void {} // one\n",
            "fn main(): Void {} // one\nMain();\n",
            "fn main(): Void {} /* one\nmain();\n",
            "fn main(): Void {} // HTTPModuleRoutes\nmain();\n",
        ] {
            assert!(!same_code(before, other), "{other}");
        }
        assert!(!same_code("a(\"// x\");", "a(\"// y\");"));
        assert!(!same_code("a(\"${b /* x */}\");", "a(\"${b /* y */}\");"));
    }
}
