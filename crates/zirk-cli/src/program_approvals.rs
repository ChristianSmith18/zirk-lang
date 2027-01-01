//! Approval of a compiled program, which starts without the launcher.
//!
//! The compiler puts a list of what the program may ask for in the file. Here
//! a person approves that list once, and the record is for that exact file. The
//! runtime reads the record when the program starts; on a server it reads what
//! [`export`] writes.

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use zirk_runtime_core::display::escape_display;
use zirk_runtime_core::permission_grant::{
    APPLICATION_REQUESTER, DeclaredPermission, FOLDER_SUFFIX, PermissionHistoryAction, real_folder,
};
use zirk_runtime_core::program_permissions::{
    Approval, Approved, Parts, ProgramList, ServerPermissions, file_hash, path_identity,
    record_name, requests_text,
};

use crate::approvals::{
    ApprovalError, append_history_event, current_user, data_root, ensure_private_directory,
    print_history, read_secure_key,
};
use crate::private_storage;

/// Comes before the list in the file of a program. The runtime does not have
/// it, so it is there only once.
const MARK: &str = "zirk-permission-list-v1:";

fn failure(what: &str, error: impl std::fmt::Display) -> ApprovalError {
    ApprovalError(format!("{what}: {error}"))
}

/// The text that the compiler puts in the program.
pub(crate) fn embedded(list: &ProgramList) -> Result<String, String> {
    let list = serde_json::to_string(list).map_err(|error| error.to_string())?;
    Ok(format!("{MARK}{list}"))
}

/// Whether `path` is a compiled program and not a project or a source file.
pub fn is_program(path: &Path) -> bool {
    path.is_file()
        && path.extension().is_none_or(|extension| extension != "zrk")
        && path.file_name().is_none_or(|name| name != ".zkinit")
}

struct Program {
    /// As the record names it.
    path: String,
    hash: String,
    list: ProgramList,
}

impl Program {
    fn read(path: &Path) -> Result<Self, ApprovalError> {
        let path = name_of(path)?;
        let contents = std::fs::read(&path).map_err(|error| failure("could not read", error))?;
        let list = find_list(&contents)?;
        Ok(Self {
            hash: file_hash(&contents[..]).map_err(|error| failure("could not read", error))?,
            path,
            list,
        })
    }

    fn requester(&self, requester: &str) -> String {
        if requester == APPLICATION_REQUESTER {
            return format!("{} (application)", self.list.program);
        }
        match self.list.parts.get(requester) {
            Some(part) => format!("{requester} {}", part.version),
            None => requester.to_owned(),
        }
    }

    fn print_unnamed(&self) {
        if self.list.unnamed.is_empty() {
            return;
        }
        eprintln!("  Not named in a manifest, so asked for while it runs, and denied on a server:");
        for item in &self.list.unnamed {
            eprintln!(
                "    {} ({})",
                escape_display(&item.capability),
                escape_display(&self.requester(&item.requester))
            );
        }
    }
}

/// The path of a program as its record names it.
fn name_of(path: &Path) -> Result<String, ApprovalError> {
    let path = path
        .canonicalize()
        .map_err(|error| failure("could not find the program", error))?;
    text(&path)
}

/// Like [`name_of`], also for a program that is not there any more.
fn name_of_any(path: &Path) -> Result<String, ApprovalError> {
    let absolute =
        std::path::absolute(path).map_err(|error| failure("could not find the program", error))?;
    // The directories that are still there, as the record has them.
    for directory in absolute.ancestors() {
        if let Ok(real) = directory.canonicalize() {
            let rest = absolute.strip_prefix(directory).unwrap_or(Path::new(""));
            // Nothing after it, without an empty last name.
            return text(
                &real
                    .components()
                    .chain(rest.components())
                    .collect::<PathBuf>(),
            );
        }
    }
    text(&absolute)
}

/// Whether `path` is a program that was deleted and still has an approval.
pub fn is_gone(path: &Path) -> bool {
    !path.exists()
        && data_root().is_ok_and(|security| {
            name_of_any(path).is_ok_and(|name| record_path(&security, &name).is_file())
        })
}

fn text(path: &Path) -> Result<String, ApprovalError> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        ApprovalError("a program can be approved only where the path is valid UTF-8".into())
    })
}

/// The list in the file of a program. A second mark could be a text of a
/// package that wants another list to be shown, so it is refused.
fn find_list(contents: &[u8]) -> Result<ProgramList, ApprovalError> {
    let mark = MARK.as_bytes();
    let mut places = contents
        .windows(mark.len())
        .enumerate()
        .filter(|(_, window)| window[0] == mark[0] && *window == mark)
        .map(|(place, _)| place + mark.len());
    let Some(start) = places.next() else {
        return Err(ApprovalError(
            "there is nothing to approve in this file: no manifest of the program asks for a permission, or `zirk build` did not write it"
                .into(),
        ));
    };
    if places.next().is_some() {
        return Err(ApprovalError(
            "the list of permissions is twice in this program, so it cannot be trusted".into(),
        ));
    }
    let rest = &contents[start..];
    let end = rest.iter().position(|byte| *byte == 0);
    end.and_then(|end| ProgramList::decode(&rest[..end]))
        .ok_or_else(|| {
            ApprovalError("the list of permissions was written by another version of Zirk".into())
        })
}

fn record_path(security: &Path, program: &str) -> PathBuf {
    security.join("programs").join(record_name(program))
}

/// The saved approval of `program`. One that does not verify is as none.
fn saved(security: &Path, program: &str) -> Result<Option<Approval>, ApprovalError> {
    let encoded = match private_storage::read_to_string(&record_path(security, program)) {
        Ok(encoded) => encoded,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failure("could not read the saved approval", error)),
    };
    let key = read_secure_key(&security.join("permissions.key"))?;
    Ok(Approval::decode(&encoded, &key, program))
}

fn save(security: &Path, program: &str, approval: Approval) -> Result<(), ApprovalError> {
    let key = read_secure_key(&security.join("permissions.key"))?;
    let encoded = approval
        .encode(&key)
        .ok_or_else(|| ApprovalError("could not sign the approval".into()))?;
    ensure_private_directory(&security.join("programs"))?;
    let path = record_path(security, program);
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    private_storage::write(&temporary, encoded.as_bytes())
        .and_then(|()| std::fs::rename(&temporary, &path))
        .map_err(|error| {
            let _ = std::fs::remove_file(&temporary);
            failure("could not save the approval", error)
        })
}

/// Creates the key of the approvals, as the first approval of a project does.
fn ensure_key(security: &Path) -> Result<(), ApprovalError> {
    use ring::rand::SecureRandom;
    let path = security.join("permissions.key");
    if std::fs::symlink_metadata(&path).is_ok() {
        return Ok(());
    }
    let mut key = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut key)
        .map_err(|_| ApprovalError("could not create the approval key".into()))?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    private_storage::create_new(&options, &path)
        .and_then(|mut file| file.write_all(&key).and_then(|()| file.sync_all()))
        .map_err(|error| failure("could not create the approval key", error))
}

fn lock(security: &Path) -> Result<std::fs::File, ApprovalError> {
    private_storage::lock(security)
        .map_err(|error| failure("could not lock the permission approvals", error))
}

/// The file that `path` names from `directory`, as the runtime finds it. What
/// it finds otherwise when the program starts is not approved.
fn file_named(directory: &Path, path: &str) -> Option<String> {
    let folder = path.strip_suffix(FOLDER_SUFFIX);
    let mut absolute = PathBuf::new();
    for component in directory.join(folder.unwrap_or(path)).components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                absolute.pop();
            }
            component => absolute.push(component),
        }
    }
    if folder.is_some() {
        let folder = real_folder(&absolute)?;
        return Some(format!("{}{FOLDER_SUFFIX}", folder.to_str()?));
    }
    let real = absolute.canonicalize().ok().or_else(|| {
        let parent = absolute.parent()?.canonicalize().ok()?;
        Some(parent.join(absolute.file_name()?))
    });
    real.unwrap_or(absolute).to_str().map(str::to_owned)
}

/// What the list names, as it would be approved from `directory`.
fn requested(list: &ProgramList, directory: &Path) -> Vec<Approved> {
    let mut requested: Vec<Approved> = Vec::new();
    for item in &list.resources {
        let file = if item.capability.starts_with("filesystem.") {
            let Some(file) = file_named(directory, &item.resource) else {
                continue;
            };
            Some(file)
        } else {
            None
        };
        let approved = Approved {
            requester: item.requester.clone(),
            capability: item.capability.clone(),
            resource: item.resource.clone(),
            file,
            shared: item.shared,
        };
        if !requested.contains(&approved) {
            requested.push(approved);
        }
    }
    requested
}

/// The parts that changed, one line for each.
fn changes(before: &Parts, now: &ProgramList) -> Vec<String> {
    let name = |requester: &str| {
        if requester == APPLICATION_REQUESTER {
            "the application".to_owned()
        } else {
            format!("the package {requester}")
        }
    };
    let mut changes = Vec::new();
    for (requester, part) in &now.parts {
        changes.push(match before.get(requester) {
            None => format!("{} {} is new", name(requester), part.version),
            Some(old) if old == part => continue,
            Some(old) if old.version == part.version => {
                format!("the code or the manifest of {} changed", name(requester))
            }
            Some(old) => format!(
                "{} went from {} to {}",
                name(requester),
                old.version,
                part.version
            ),
        });
    }
    for requester in before.keys() {
        if !now.parts.contains_key(requester) {
            changes.push(format!("{} is gone", name(requester)));
        }
    }
    changes
}

fn shown(items: &[&Approved]) -> Vec<DeclaredPermission> {
    items
        .iter()
        .map(|item| DeclaredPermission {
            requester: item.requester.clone(),
            capability: item.capability.clone(),
            resource: item.file.as_ref().unwrap_or(&item.resource).clone(),
            shared: item.shared,
        })
        .collect()
}

/// Shows what the program at `path` asks for and was not approved, and saves
/// the answer for that file. It never runs the program.
pub fn approve(path: &Path) -> Result<(), ApprovalError> {
    let program = Program::read(path)?;
    let list = &program.list;
    let directory = std::env::current_dir()
        .and_then(|directory| directory.canonicalize())
        .map_err(|error| failure("could not find the current directory", error))?;
    let security = data_root()?;
    ensure_private_directory(&security)?;
    let before = saved(&security, &program.path)?;
    let requested = requested(list, &directory);
    let (kept, missing): (Vec<&Approved>, Vec<&Approved>) = requested.iter().partition(|item| {
        before.as_ref().is_some_and(|before| {
            before.permissions.contains(item) && item.holds(&before.parts, &list.parts)
        })
    });
    if requested.is_empty() {
        program.print_unnamed();
        println!("Nothing to approve: no manifest names a resource.");
        return Ok(());
    }
    let same_file = (before.as_ref()).is_some_and(|before| before.executable == program.hash);
    if same_file && missing.is_empty() {
        program.print_unnamed();
        println!("Approved: {}", escape_display(&program.path));
        return Ok(());
    }
    // `zirk build` notes the files that it writes from the same code. Any other
    // file only says itself which code it has, so it is asked for as a new one.
    let (asked, kept) = if missing.is_empty() {
        (kept, Vec::new())
    } else {
        (missing, kept)
    };

    let (requests, count) = requests_text(&shown(&asked), |name| program.requester(name));
    eprint!(
        "Zirk permission approval\n  Program: {}\n  Relative paths start at: {}\n",
        escape_display(&program.path),
        escape_display(&directory.to_string_lossy())
    );
    if let Some(before) = &before {
        let changes = changes(&before.parts, list);
        if changes.is_empty() && !same_file {
            eprintln!(
                "  This is another file than the one that was approved, and `zirk build` did not \
                 write it from the same code"
            );
        }
        for change in changes {
            eprintln!("  Since the last approval, {}", escape_display(&change));
        }
    }
    eprint!("{requests}");
    // The yes is for these too: only the file says that their code is the same.
    let (kept, kept_count) = requests_text(&shown(&kept), |name| program.requester(name));
    if kept_count > 0 {
        eprint!("  Approved before, and also for this file:\n{kept}");
    }
    program.print_unnamed();
    if !(io::stdin().is_terminal() && io::stderr().is_terminal()) {
        return Err(ApprovalError(
            "nothing was approved: the answer has to come from a person in a terminal".into(),
        ));
    }
    discard_typed();
    eprint!(
        "Allow {}{} whenever this program starts? [y/N] ",
        match count {
            1 => "this exact operation".to_owned(),
            count => format!("these {count} exact operations"),
        },
        match kept_count {
            0 => String::new(),
            count => format!(", and the {count} approved before,"),
        }
    );
    let mut answer = String::new();
    let approved = io::stderr().flush().is_ok()
        && io::stdin().read_line(&mut answer).is_ok()
        && matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
    if !approved {
        return Err(ApprovalError("nothing was approved".into()));
    }

    ensure_key(&security)?;
    let _lock = lock(&security)?;
    if saved(&security, &program.path)? != before {
        return Err(ApprovalError(
            "nothing was approved: the saved approval changed while the question was open".into(),
        ));
    }
    save(
        &security,
        &program.path,
        Approval::new(
            list.program.clone(),
            program.path.clone(),
            program.hash.clone(),
            text(&directory)?,
            list.parts.clone(),
            requested.clone(),
        ),
    )?;
    let approved = if same_file {
        asked
    } else {
        requested.iter().collect()
    };
    note(
        &security,
        &program,
        PermissionHistoryAction::Approved,
        &approved,
    );
    println!("Approved: {}", escape_display(&program.path));
    Ok(())
}

/// Drops what was typed before the question, which does not answer it.
fn discard_typed() {
    #[cfg(unix)]
    // SAFETY: it takes any descriptor, and fails on what is not a terminal.
    unsafe {
        libc::tcflush(0, libc::TCIFLUSH);
    }
    #[cfg(windows)]
    // SAFETY: a standard handle; it fails on what is not a console.
    unsafe {
        use windows_sys::Win32::System::Console::{
            FlushConsoleInputBuffer, GetStdHandle, STD_INPUT_HANDLE,
        };
        FlushConsoleInputBuffer(GetStdHandle(STD_INPUT_HANDLE));
    }
}

fn note(security: &Path, program: &Program, action: PermissionHistoryAction, items: &[&Approved]) {
    let actor = current_user();
    for item in items {
        if let Err(error) = append_history_event(
            security,
            (&path_identity(&program.path), &program.hash),
            action,
            &item.capability,
            item.file.as_ref().unwrap_or(&item.resource),
            &program.requester(&item.requester),
            &actor,
        ) {
            eprintln!("warning: the history was not updated: {error}");
            return;
        }
    }
}

/// Prints what the program asks for, and what was approved.
pub fn inspect(path: &Path) -> Result<(), ApprovalError> {
    let program = Program::read(path)?;
    let before = saved(&data_root()?, &program.path)?;
    println!("Program: {}", escape_display(&program.path));
    for (requester, part) in &program.list.parts {
        println!(
            "  {}: {} {}",
            escape_display(&program.requester(requester)),
            escape_display(&part.version),
            escape_display(&part.hash)
        );
    }
    println!("It asks for:");
    let (requests, _) = requests_text(&program.list.resources, |name| program.requester(name));
    print!("{requests}");
    io::stdout().flush().ok();
    program.print_unnamed();
    match before {
        None => println!("Approved: nothing"),
        Some(approval) if approval.executable != program.hash => {
            println!("Approved: nothing, because the saved approval is for another file");
            for change in changes(&approval.parts, &program.list) {
                println!("  {}", escape_display(&change));
            }
        }
        Some(approval) => {
            println!(
                "Approved, with relative paths from {}:",
                escape_display(&approval.directory)
            );
            let items: Vec<_> = approval.permissions.iter().collect();
            let (approved, _) = requests_text(&shown(&items), |name| program.requester(name));
            print!("{approved}");
        }
    }
    Ok(())
}

/// Prints the history of the program.
pub fn history(path: &Path) -> Result<(), ApprovalError> {
    let path = name_of_any(path)?;
    print_history(&path, &path_identity(&path))
}

/// Forgets what was approved for the program, also one that cannot be read or
/// that is not there any more.
pub fn revoke(path: &Path) -> Result<(), ApprovalError> {
    let name = name_of_any(path)?;
    let security = data_root()?;
    if !security.is_dir() {
        println!("No saved permission approval exists for this program.");
        return Ok(());
    }
    let _lock = lock(&security)?;
    let before = saved(&security, &name).unwrap_or(None);
    match std::fs::remove_file(record_path(&security, &name)) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            println!("No saved permission approval exists for this program.");
            return Ok(());
        }
        Err(error) => return Err(failure("could not revoke the approval", error)),
    }
    if let Some(approval) = before {
        let program = Program {
            path: name.clone(),
            hash: approval.executable.clone(),
            list: ProgramList::new(approval.program.clone(), approval.parts.clone()),
        };
        let items: Vec<_> = approval.permissions.iter().collect();
        note(
            &security,
            &program,
            PermissionHistoryAction::Revoked,
            &items,
        );
    }
    println!("Permission approval revoked for {}.", escape_display(&name));
    Ok(())
}

/// Prints the file that approves the same on a server.
pub fn export(path: &Path) -> Result<(), ApprovalError> {
    let program = Program::read(path)?;
    let approval = saved(&data_root()?, &program.path)?
        .filter(|approval| approval.executable == program.hash)
        .ok_or_else(|| {
            ApprovalError(format!(
                "this program is not approved; run `zirk permissions approve {}` first",
                path.display()
            ))
        })?;
    let permissions = (approval.permissions.into_iter())
        .map(|item| Approved { file: None, ..item })
        .collect();
    let file = ServerPermissions::new(approval.program, approval.parts, permissions)
        .encode()
        .ok_or_else(|| ApprovalError("could not write the permissions".into()))?;
    program.print_unnamed();
    print!("{file}");
    io::stdout()
        .flush()
        .map_err(|error| failure("could not write the permissions", error))
}

/// Keeps the approval of a program that `zirk` has just built again with the
/// same code of every part. Any other change leaves the record as it was, and
/// it does not count for the new file.
pub(crate) fn note_new_file(executable: &Path, list: &ProgramList) {
    let refreshed = (|| {
        let security = data_root().ok()?;
        let path = name_of(executable).ok()?;
        if !record_path(&security, &path).is_file() {
            return None;
        }
        let _lock = lock(&security).ok()?;
        let mut approval = saved(&security, &path).ok()??;
        let same = approval.parts == list.parts && list.parts.values().all(|p| !p.hash.is_empty());
        if !same {
            return Some(false);
        }
        let hash = std::fs::File::open(&path).and_then(file_hash).ok()?;
        if hash != approval.executable {
            approval.executable = hash;
            save(&security, &path, approval).ok()?;
        }
        Some(true)
    })();
    if refreshed == Some(false) {
        eprintln!(
            "zirk: the program changed since it was approved; to approve it again, run `zirk \
             permissions approve {}`",
            escape_display(&executable.to_string_lossy())
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zirk_runtime_core::program_permissions::Part;

    fn list(application: &str, package: Option<&str>) -> ProgramList {
        let part = |version: &str| Part {
            version: version.into(),
            hash: format!("sha256:{version}"),
        };
        let mut parts = Parts::from([(APPLICATION_REQUESTER.to_owned(), part(application))]);
        parts.extend(package.map(|version| ("acme.web".to_owned(), part(version))));
        ProgramList::new("shop".into(), parts)
    }

    #[test]
    fn the_list_is_found_only_when_it_is_there_once() {
        let list = list("1", None);
        let text = embedded(&list).unwrap();
        let program = |times: usize| {
            let mut contents = b"\x7fELF zirk-permission".to_vec();
            for _ in 0..times {
                contents.extend(text.as_bytes());
                contents.extend(b"\0more");
            }
            contents
        };
        assert_eq!(find_list(&program(1)).unwrap(), list);
        assert!(find_list(&program(0)).is_err());
        assert!(find_list(&program(2)).is_err());
        // Cut, or from another version.
        assert!(find_list(text.as_bytes()).is_err());
        let other = text.replacen("\"version\":1", "\"version\":2", 1) + "\0";
        assert!(find_list(other.as_bytes()).is_err());
    }

    #[test]
    fn each_part_that_changed_is_named() {
        let before = list("1", Some("1")).parts;
        assert!(changes(&before, &list("1", Some("1"))).is_empty());
        let mut edited = list("1", Some("2"));
        edited.parts.get_mut(APPLICATION_REQUESTER).unwrap().hash = "x".into();
        assert_eq!(
            changes(&before, &edited),
            [
                "the package acme.web went from 1 to 2",
                "the code or the manifest of the application changed",
            ]
        );
        assert_eq!(
            changes(&before, &list("1", None)),
            ["the package acme.web is gone"]
        );
        assert_eq!(
            changes(&list("1", None).parts, &list("1", Some("1"))),
            ["the package acme.web 1 is new"]
        );
    }
}
