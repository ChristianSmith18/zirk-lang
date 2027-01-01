//! Puts a change in the program that `zirk watch` runs, without starting it
//! again.
//!
//! Only the code of functions is replaced, so what the program holds in
//! memory stays and has to go on meaning the same. A change is applied when
//! the types, the globals and every signature are as they were, and when the
//! functions that changed only run to answer requests. What prepared the
//! program would not run again, and the change would seem to do nothing.
//!
//! The program gets its new objects through a socket that only it and the
//! compiler that started it have.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zirk_codegen_llvm::loading::{Program, Refused, Replacement};
use zirk_codegen_llvm::{FunctionCode, Summary};

use crate::driver::{Code, Object};

/// Loading a few objects takes some milliseconds. A program that does not
/// answer is started again.
const TIME_TO_APPLY: Duration = Duration::from_secs(3);

/// What the program that is running has.
pub(crate) struct Running {
    code: Code,
    objects: BTreeMap<PathBuf, String>,
    /// The signature that the door of each function was made with. A door stays
    /// when nothing uses its function any more.
    doors: BTreeMap<(String, String), u64>,
}

/// What makes a program have the change.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Update {
    objects: Vec<(String, String)>,
    /// The slot and the code of each function.
    replacements: Vec<(String, String)>,
    /// How to name each function to the user.
    names: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Answer {
    Applied,
    Ran(usize),
    Failed(String),
}

impl Running {
    pub(crate) fn new(code: Code, objects: &[Object]) -> Self {
        let mut running = Self {
            code: Code::default(),
            objects: BTreeMap::new(),
            doors: BTreeMap::new(),
        };
        running.has(code, objects);
        running
    }

    /// Whether some of its functions answer requests. No other program can
    /// change while it runs.
    pub(crate) fn is_a_server(&self) -> bool {
        !self.code.answering.is_empty()
    }

    /// Whether some function calls `HTTPRequest.create`.
    fn makes_requests(&self) -> bool {
        (self.code.modules.values())
            .flat_map(|summary| summary.functions.values())
            .flat_map(|function| &function.functions)
            .any(|name| shown(name) == "HTTPRequest.create")
    }

    /// The program has this from now on.
    pub(crate) fn has(&mut self, code: Code, objects: &[Object]) {
        for (module, summary) in &code.modules {
            for (name, function) in &summary.functions {
                let door = (module.clone(), name.clone());
                self.doors.entry(door).or_insert(function.signature);
            }
        }
        self.code = code;
        self.objects = (objects.iter())
            .map(|object| (object.path.clone(), object.digest.clone()))
            .collect();
    }

    /// How to make the program be `code`, or why it has to start again.
    pub(crate) fn update(&self, code: &Code, objects: &[Object]) -> Result<Update, String> {
        if !code.modules.keys().eq(self.code.modules.keys()) {
            return Err("the packages of the program changed".into());
        }
        let mut update = Update::default();
        for (module, now) in &code.modules {
            let before = &self.code.modules[module];
            if now.tables != before.tables {
                return Err("a type, a global or a closure changed".into());
            }
            if !now.types.keys().all(|id| before.types.contains_key(id)) {
                return Err("it uses a class that it did not use before".into());
            }
            let changed: Vec<(&String, &FunctionCode)> = (now.functions.iter())
                .filter(|(name, function)| {
                    (before.functions.get(*name)).is_none_or(|old| old.code != function.code)
                })
                .collect();
            if changed.is_empty() {
                continue;
            }
            let mut serving = of_module(&self.code.answering, module);
            let receiving = of_module(&self.code.receiving, module);
            // Without a request of its own, a program cannot call what
            // receives one before a client sends it.
            if !self.makes_requests() {
                serving.extend(receiving);
            }
            let answers = reached(before, &serving, true);
            let prepares = prepares(before, &serving);
            for (name, function) in changed {
                let door = self.doors.get(&(module.clone(), name.clone()));
                if door.is_some_and(|signature| *signature != function.signature) {
                    return Err(format!("the signature of `{}` changed", shown(name)));
                }
                if before.functions.contains_key(name)
                    && (prepares.contains(name.as_str()) || !answers.contains(name.as_str()))
                {
                    return Err(format!("`{}` does not only answer requests", shown(name)));
                }
                // The program may keep a closure. It has the values that it took
                // where it was made, so that place has to be as it was.
                if zirk_ir::is_lifted(name) && !made_as_before(before, now, name) {
                    return Err("a closure is made in another way".into());
                }
                update.replacements.push(function.symbols(module, name));
                update.names.push(shown(name));
            }
        }
        for object in objects {
            if !object.shared && self.objects.get(&object.path) != Some(&object.digest) {
                let path = object.path.to_str().ok_or("a path is not valid UTF-8")?;
                update
                    .objects
                    .push((path.to_owned(), object.digest.clone()));
            }
        }
        Ok(update)
    }
}

fn of_module<'a>(functions: &'a [(String, String)], module: &str) -> Vec<&'a str> {
    (functions.iter())
        .filter(|(of, _)| of == module)
        .map(|(_, name)| name.as_str())
        .collect()
}

/// Everything that `from` may run. With `tables`, also the methods of the
/// classes it names, since which one a call runs is known only then.
fn reached<'a>(summary: &'a Summary, from: &[&'a str], tables: bool) -> HashSet<&'a str> {
    let mut reached: HashSet<&str> = HashSet::new();
    let mut classes = BTreeSet::new();
    let mut pending = from.to_vec();
    while let Some(name) = pending.pop() {
        let Some(function) = summary.functions.get(name) else {
            continue;
        };
        if !reached.insert(name) {
            continue;
        }
        pending.extend(function.functions.iter().map(String::as_str));
        if !tables {
            continue;
        }
        for id in &function.types {
            if classes.insert(id)
                && let Some(methods) = summary.types.get(id)
            {
                pending.extend(methods.iter().map(String::as_str));
            }
        }
    }
    reached
}

/// Whether everything that named `name` has the code it had.
fn made_as_before(before: &Summary, now: &Summary, name: &str) -> bool {
    (before.functions.iter())
        .filter(|(_, function)| function.functions.iter().any(|one| one == name))
        .all(|(by, function)| {
            (now.functions.get(by)).is_some_and(|same| same.code == function.code)
        })
}

/// Everything that is named by what does not answer requests.
fn prepares<'a>(summary: &'a Summary, answering: &[&str]) -> HashSet<&'a str> {
    let mut found: HashSet<&str> = HashSet::new();
    let mut pending: Vec<&str> = (summary.functions.keys())
        .map(String::as_str)
        .filter(|name| *name == zirk_ir::ENTRYPOINT || *name == zirk_ir::UNCAUGHT_REPORT)
        .collect();
    while let Some(name) = pending.pop() {
        if answering.contains(&name) || !found.insert(name) {
            continue;
        }
        if let Some(function) = summary.functions.get(name) {
            pending.extend(function.functions.iter().map(String::as_str));
        }
    }
    found
}

/// The name of a function without what the compiler added to it.
fn shown(name: &str) -> String {
    let own = name.rsplit("::").next().unwrap_or(name);
    let own = match own.split_once("$construct$") {
        Some((class, _)) => format!("{class}.construct"),
        None => own.replace("$static$", ".").replace('$', "."),
    };
    zirk_runtime_core::display::escape_display(&own).into_owned()
}

/// The side of the compiler.
pub(crate) struct Channel(BufReader<UnixStream>);

impl Channel {
    /// The two ends. The second one is for the program.
    pub(crate) fn new() -> std::io::Result<(Self, UnixStream)> {
        let (ours, its) = UnixStream::pair()?;
        ours.set_read_timeout(Some(TIME_TO_APPLY))?;
        ours.set_write_timeout(Some(TIME_TO_APPLY))?;
        Ok((Self(BufReader::new(ours)), its))
    }

    /// Asks the program to change, or tells why it did not.
    pub(crate) fn apply(&mut self, update: &Update) -> Result<(), String> {
        let answer = send(self.0.get_mut(), update).and_then(|()| receive(&mut self.0));
        match answer {
            Ok(Some(Answer::Applied)) => Ok(()),
            Ok(Some(Answer::Ran(place))) => {
                let name = update.names.get(place).map_or("a function", String::as_str);
                Err(format!("`{name}` also ran while the program started"))
            }
            Ok(Some(Answer::Failed(cause))) => Err(cause),
            Ok(None) => Err("the program ended".into()),
            Err(error) => Err(format!("the program did not answer: {error}")),
        }
    }
}

fn send(stream: &mut UnixStream, message: &impl Serialize) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    stream.write_all(&line)
}

fn receive<T: for<'de> Deserialize<'de>>(
    stream: &mut BufReader<UnixStream>,
) -> std::io::Result<Option<T>> {
    let mut line = Vec::new();
    if stream.read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&line)?))
}

/// Lets the next program that `command` starts have `its` end.
pub(crate) fn hand_over(command: &mut std::process::Command, its: &UnixStream) {
    use std::os::unix::process::CommandExt;
    let descriptor = its.as_raw_fd();
    // SAFETY: it runs in the new process before the program, and only changes
    // a flag of a descriptor that this process keeps open until then.
    unsafe {
        command.pre_exec(move || match libc::fcntl(descriptor, libc::F_SETFD, 0) {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
}

/// The side of the program: takes the changes that come from `descriptor`.
///
/// # Safety
///
/// Nothing else in this process uses the descriptor.
pub(crate) unsafe fn take_changes(program: &'static Program, descriptor: RawFd) {
    // SAFETY: the caller says so. What the program starts must not get it.
    let stream = unsafe {
        libc::fcntl(descriptor, libc::F_SETFD, libc::FD_CLOEXEC);
        UnixStream::from_raw_fd(descriptor)
    };
    std::thread::spawn(move || {
        let mut stream = BufReader::new(stream);
        while let Ok(Some(update)) = receive::<Update>(&mut stream) {
            let answer = apply(program, &update);
            if send(stream.get_mut(), &answer).is_err() {
                return;
            }
        }
    });
}

fn apply(program: &Program, update: &Update) -> Answer {
    let objects: Result<Vec<_>, _> = (update.objects.iter())
        .map(|(path, digest)| crate::loaded::read_object(path, digest))
        .collect();
    let replacements: Vec<_> = (update.replacements.iter())
        .map(|(slot, code)| Replacement {
            slot: slot.clone(),
            code: code.clone(),
        })
        .collect();
    let objects = match objects {
        Ok(objects) => objects,
        Err(cause) => return Answer::Failed(cause),
    };
    // SAFETY: the compiler that started this process made the objects, by
    // their digest, after checking that types and signatures are the same.
    match unsafe { program.replace(&objects, &replacements) } {
        Ok(()) => Answer::Applied,
        Err(Refused::Ran(place)) => Answer::Ran(place),
        Err(Refused::Failed(cause)) => Answer::Failed(cause),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODULE: &str = "program";

    fn function(code: u64, functions: &[&str]) -> FunctionCode {
        FunctionCode {
            code,
            signature: 0,
            functions: functions.iter().map(|name| (*name).to_owned()).collect(),
            types: Vec::new(),
        }
    }

    /// The program starts with `start`, and `handler` answers.
    fn server() -> Code {
        let functions = [
            (zirk_ir::ENTRYPOINT, function(1, &["start", "handler"])),
            ("start", function(2, &["both"])),
            ("handler", function(3, &["both", "answer"])),
            ("both", function(4, &[])),
            ("answer", function(5, &[])),
        ];
        let summary = Summary {
            functions: functions.map(|(name, code)| (name.to_owned(), code)).into(),
            ..Summary::default()
        };
        Code {
            modules: [(MODULE.to_owned(), summary)].into(),
            answering: vec![(MODULE.to_owned(), "handler".to_owned())],
            receiving: Vec::new(),
        }
    }

    fn after(change: impl FnOnce(&mut Summary)) -> Result<Vec<String>, String> {
        let mut code = server();
        let running = Running::new(code.clone(), &[]);
        change(code.modules.get_mut(MODULE).unwrap());
        running.update(&code, &[]).map(|update| update.names)
    }

    fn change(name: &'static str) -> impl FnOnce(&mut Summary) {
        move |summary| summary.functions.get_mut(name).unwrap().code = 100
    }

    #[test]
    fn what_only_answers_is_replaced() {
        assert_eq!(after(|_| {}).unwrap(), [""; 0]);
        assert_eq!(after(change("handler")).unwrap(), ["handler"]);
        assert_eq!(after(change("answer")).unwrap(), ["answer"]);
        let added = after(|summary| {
            change("handler")(summary);
            summary.functions.insert("new".into(), function(6, &[]));
        });
        assert_eq!(added.unwrap(), ["handler", "new"]);
    }

    /// A guard is named where the server is prepared, and runs later, unless
    /// the program can give it a request by itself.
    #[test]
    fn what_receives_a_request_only_answers() {
        for (makes_requests, replaced) in [(false, true), (true, false)] {
            let mut code = server();
            let functions = &mut code.modules.get_mut(MODULE).unwrap().functions;
            let mut start = vec!["both", "guard"];
            start.extend(makes_requests.then_some("HTTPRequest$static$create"));
            functions.insert("start".into(), function(2, &start));
            functions.insert("guard".into(), function(6, &["token"]));
            functions.insert("token".into(), function(7, &[]));
            code.receiving = vec![(MODULE.to_owned(), "guard".to_owned())];
            let running = Running::new(code.clone(), &[]);
            change("token")(code.modules.get_mut(MODULE).unwrap());
            assert_eq!(running.update(&code, &[]).is_ok(), replaced);
        }
    }

    #[test]
    fn what_prepares_the_program_is_not_replaced() {
        for name in ["start", "both", zirk_ir::ENTRYPOINT] {
            assert!(after(change(name)).is_err(), "{name}");
        }
    }

    #[test]
    fn what_memory_or_callers_depend_on_is_not_replaced() {
        assert!(after(|summary| summary.tables = 1).is_err());
        assert!(after(|summary| drop(summary.types.insert(7, Vec::new()))).is_err());
        let signature = after(|summary| {
            let answer = summary.functions.get_mut("answer").unwrap();
            (answer.code, answer.signature) = (100, 1);
        });
        assert!(signature.unwrap_err().contains("signature"));
    }

    #[test]
    fn a_closure_made_in_another_way_is_not_replaced() {
        let with = |maker: u64, code: u64| {
            let mut server = server();
            let functions = &mut server.modules.get_mut(MODULE).unwrap().functions;
            functions.insert("lambda.4".into(), function(code, &[]));
            let handler = functions.get_mut("handler").unwrap();
            handler.functions.push("lambda.4".into());
            handler.code = function(maker, &[]).code;
            server
        };
        let running = Running::new(with(1, 6), &[]);
        assert!(running.update(&with(1, 7), &[]).is_ok());
        assert!(running.update(&with(2, 6), &[]).is_ok());
        assert!(running.update(&with(2, 7), &[]).is_err());
    }

    /// The door of a function that was removed is still there.
    #[test]
    fn a_function_that_comes_back_needs_the_signature_it_had() {
        let code = server();
        let mut running = Running::new(code.clone(), &[]);
        let mut without = code.clone();
        let functions = &mut without.modules.get_mut(MODULE).unwrap().functions;
        functions.remove("answer");
        running.has(without, &[]);
        assert!(running.update(&code, &[]).is_ok());
        let mut other = code;
        let functions = &mut other.modules.get_mut(MODULE).unwrap().functions;
        functions.get_mut("answer").unwrap().signature = 1;
        assert!(running.update(&other, &[]).is_err());
    }
}
