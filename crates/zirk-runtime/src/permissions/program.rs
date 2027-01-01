//! What was approved for a program that starts without the launcher: on the
//! computer of the person, or on a server.

use std::path::Path;

use zirk_runtime_core::display::escape_display;
use zirk_runtime_core::permission_grant::{APPLICATION_REQUESTER, PermissionScopes};
use zirk_runtime_core::program_permissions::{
    Approval, Approved, Parts, ProgramList, file_hash, record_name,
};

use super::{add_declared, approval_key_path, can_declare, read_approval_key};
use crate::private_storage;

/// Where the administrator of a server approves a program.
pub(super) const SERVER_DIRECTORY: &str = "/etc/zirk";

/// The approvals that hold for the program with `list`. None of them is a
/// reason to stop: what is missing is asked for, or denied.
pub(super) fn approved(list: &ProgramList) -> PermissionScopes {
    if let Some(scopes) = approved_here(list) {
        return scopes;
    }
    #[cfg(target_os = "linux")]
    if let Some(scopes) = server::approved(list) {
        return scopes;
    }
    PermissionScopes::default()
}

/// The path of this program, as an approval names it.
pub(super) fn path() -> Option<String> {
    let path = std::env::current_exe().ok()?.canonicalize().ok()?;
    path.to_str().map(str::to_owned)
}

/// What the person approved on this computer for this exact file.
fn approved_here(list: &ProgramList) -> Option<PermissionScopes> {
    let key_path = approval_key_path()?;
    let path = path()?;
    let record = key_path.parent()?.join("programs").join(record_name(&path));
    let encoded = private_storage::read_to_string(&record).ok()?;
    let key = read_approval_key(&key_path).ok()?;
    let Some(approval) = Approval::decode(&encoded, &key, &path) else {
        eprintln!("zirk: the saved approval of this program was changed, so it is ignored");
        return None;
    };
    // The file that runs, also when another one took its place.
    let running = if cfg!(target_os = "linux") {
        "/proc/self/exe"
    } else {
        &path
    };
    let hash = std::fs::File::open(running).and_then(file_hash).ok()?;
    if hash != approval.executable {
        eprintln!(
            "zirk: this program is not the one that was approved; to approve it, run `zirk \
             permissions approve {}`",
            escape_display(&path)
        );
        return None;
    }
    let directory = Path::new(&approval.directory);
    Some(scopes(
        &approval.permissions,
        &approval.parts,
        list,
        |approved, named| {
            // A link that leads elsewhere now is another file than the one
            // that the question showed.
            let file = crate::filesystem::declared_path_from(Some(directory), named)?;
            (approved.file.as_ref() == Some(&file)).then_some(file)
        },
    ))
}

/// The approvals that the program still asks for and whose code is still the
/// same, as the operations name their
/// resources. `file` finds the one of a path, if it can be allowed.
fn scopes(
    permissions: &[Approved],
    parts: &Parts,
    list: &ProgramList,
    file: impl Fn(&Approved, &str) -> Option<String>,
) -> PermissionScopes {
    let mut scopes = PermissionScopes::default();
    for approved in permissions {
        let asked = list.resources.iter().any(|item| {
            item.requester == approved.requester
                && item.capability == approved.capability
                && item.resource == approved.resource
                && item.shared == approved.shared
        });
        if !asked || !approved.holds(parts, &list.parts) {
            continue;
        }
        let resource = if approved.capability.starts_with("filesystem.") {
            match file(approved, &approved.resource) {
                Some(file) => file,
                None => continue,
            }
        } else {
            approved.resource.clone()
        };
        if can_declare(&approved.capability, &resource) {
            add_declared(
                &mut scopes,
                &approved.requester,
                &approved.capability,
                &resource,
            );
        }
    }
    scopes
}

/// The parts that are not the approved ones, as a person reads them.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn changed_parts(approved: &Parts, list: &ProgramList) -> Vec<String> {
    approved
        .iter()
        .filter(|(name, part)| list.parts.get(*name) != Some(part) || part.hash.is_empty())
        .map(|(name, _)| {
            if name == APPLICATION_REQUESTER {
                "the application".to_owned()
            } else {
                format!("the package {}", escape_display(name))
            }
        })
        .collect()
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[cfg(unix)]
mod server {
    use std::io::{self, Read};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Component, Path, PathBuf};

    use super::*;
    use zirk_runtime_core::permission_grant::FOLDER_SUFFIX;
    use zirk_runtime_core::program_permissions::ServerPermissions;

    const ROOT: u32 = 0;
    const FILE: &str = "permissions";

    pub(super) fn approved(list: &ProgramList) -> Option<PermissionScopes> {
        let path = Path::new(SERVER_DIRECTORY).join(FILE);
        let approved = match read(Path::new("/"), &path, ROOT) {
            Ok(Some(contents)) => ServerPermissions::decode(&contents),
            Ok(None) => return None,
            Err(problem) => Err(problem),
        };
        let approved = match approved {
            Ok(approved) => approved,
            Err(problem) => {
                eprintln!(
                    "zirk: {} is ignored: {}",
                    path.display(),
                    escape_display(&problem)
                );
                return None;
            }
        };
        // A package can be in several programs, and it was approved for one.
        if approved.program != list.program {
            eprintln!(
                "zirk: {} is ignored: it is for the program {}",
                path.display(),
                escape_display(&approved.program)
            );
            return None;
        }
        for part in changed_parts(&approved.parts, list) {
            eprintln!(
                "zirk: {} approved other code of {part}, so its permissions are ignored",
                path.display()
            );
        }
        Some(scopes(
            &approved.permissions,
            &approved.parts,
            list,
            |_, named| {
                let ignored = |why: String| {
                    eprintln!(
                        "zirk: the permission for {} is ignored: {}",
                        escape_display(named),
                        escape_display(&why)
                    );
                };
                let folder = named.strip_suffix(FOLDER_SUFFIX);
                let real = follow(folder.unwrap_or(named), ROOT)
                    .map_err(ignored)
                    .ok()?;
                // The path that was checked, without following anything again.
                let real = crate::filesystem::paths::spelled(&real).ok()?;
                let suffix = folder.map_or("", |_| FOLDER_SUFFIX);
                Some(format!("{real}{suffix}"))
            },
        ))
    }

    /// The contents of `path` when only `owner` can change it: the file and
    /// every directory from `top` belong to it, are not links, and nobody else
    /// may write them. `None` when there is no such file.
    pub(super) fn read(top: &Path, path: &Path, owner: u32) -> Result<Option<Vec<u8>>, String> {
        let problem = |path: &Path, metadata: &std::fs::Metadata, directory: bool| {
            let kind = metadata.file_type();
            let why = if kind.is_symlink() {
                "is a link"
            } else if kind.is_dir() != directory || !(directory || kind.is_file()) {
                "is not what it should be"
            } else if metadata.uid() != owner {
                "does not belong to root"
            } else if metadata.mode() & 0o022 != 0 {
                "can be changed by others than root"
            } else {
                return Ok(());
            };
            Err(format!("{} {why}", path.display()))
        };
        let mut directories: Vec<_> = path
            .ancestors()
            .skip(1)
            .take_while(|directory| directory.starts_with(top))
            .collect();
        directories.reverse();
        for directory in directories {
            match std::fs::symlink_metadata(directory) {
                Ok(metadata) => problem(directory, &metadata, true)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(format!("{}: {error}", directory.display())),
            }
        }
        // Opening does not follow a link nor wait for a pipe.
        let mut file = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {
                return Err(format!("{} is a link", path.display()));
            }
            Err(error) => return Err(error.to_string()),
        };
        let metadata = file.metadata().map_err(|error| error.to_string())?;
        problem(path, &metadata, false)?;
        let mut contents = Vec::new();
        (&mut file)
            .take(16 * 1024 * 1024)
            .read_to_end(&mut contents)
            .map_err(|error| error.to_string())?;
        Ok(Some(contents))
    }

    /// Where `path` leads through links that only `owner` made. The program
    /// itself could have made another one, to reach a file that nobody
    /// approved.
    pub(super) fn follow(path: &str, owner: u32) -> Result<PathBuf, String> {
        const MAX_LINKS: usize = 40;
        let parts = |path: &Path| -> Vec<std::ffi::OsString> {
            let names = path.components().map(|name| name.as_os_str().to_owned());
            names.rev().collect()
        };
        let start = std::env::current_dir().map_err(|error| error.to_string())?;
        // What is left to walk, the next name last.
        let mut left = parts(&start.join(path));
        let mut so_far = PathBuf::new();
        let mut links = 0;
        while let Some(name) = left.pop() {
            match Path::new(&name).components().next() {
                Some(Component::ParentDir) => {
                    so_far.pop();
                    continue;
                }
                Some(Component::CurDir) | None => continue,
                _ => {}
            }
            let next = so_far.join(&name);
            let link = std::fs::symlink_metadata(&next)
                .ok()
                .filter(|metadata| metadata.file_type().is_symlink());
            let Some(metadata) = link else {
                so_far = next;
                continue;
            };
            links += 1;
            if metadata.uid() != owner {
                return Err(format!(
                    "{} is a link that does not belong to root",
                    next.display()
                ));
            }
            if links > MAX_LINKS {
                return Err("it goes through too many links".into());
            }
            let target = std::fs::read_link(&next).map_err(|error| error.to_string())?;
            left.extend(parts(&target));
        }
        Ok(so_far)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use super::*;
    use zirk_runtime_core::permission_grant::DeclaredPermission;
    use zirk_runtime_core::program_permissions::Part;

    fn part(hash: &str) -> Part {
        Part {
            version: "1.0.0".into(),
            hash: hash.into(),
        }
    }

    fn named(requester: &str, capability: &str, resource: &str) -> Approved {
        Approved {
            requester: requester.into(),
            capability: capability.into(),
            resource: resource.into(),
            file: None,
            shared: false,
        }
    }

    #[test]
    fn only_the_same_code_keeps_its_approvals() {
        let parts: Parts = [
            (APPLICATION_REQUESTER.to_owned(), part("a")),
            ("acme.web".to_owned(), part("b")),
        ]
        .into();
        let mut list = ProgramList::new("shop".into(), parts.clone());
        let permissions = [
            named(APPLICATION_REQUESTER, "environment.read", "PORT"),
            named("acme.web", "network.listen", "0.0.0.0:80"),
            named("acme.web", "filesystem.read", "config.txt"),
            // Nothing that could not be named in a manifest.
            named("acme.web", "process.shell", "ls"),
        ];
        list.resources = permissions
            .iter()
            .map(|item| DeclaredPermission {
                requester: item.requester.clone(),
                capability: item.capability.clone(),
                resource: item.resource.clone(),
                shared: item.shared,
            })
            .collect();
        let file = |_: &Approved, name: &str| Some(format!("/srv/{name}"));
        let all = scopes(&permissions, &parts, &list, file);
        assert!(
            all.of(APPLICATION_REQUESTER)
                .environment_read
                .contains("PORT")
        );
        let web = all.of("acme.web");
        assert!(web.network_listen.contains("0.0.0.0:80"));
        assert!(web.filesystem_read.contains("/srv/config.txt"));
        assert!(web.process_shell.is_empty());
        assert!(changed_parts(&parts, &list).is_empty());

        let port = list.resources.remove(0);
        let fewer = scopes(&permissions, &parts, &list, file);
        assert!(fewer.of(APPLICATION_REQUESTER).environment_read.is_empty());
        assert!(fewer.of("acme.web").network_listen.contains("0.0.0.0:80"));
        list.resources.push(port);

        list.parts.insert("acme.web".into(), part("c"));
        let some = scopes(&permissions, &parts, &list, file);
        assert_eq!(some.requesters.len(), 1);
        assert_eq!(changed_parts(&parts, &list), ["the package acme.web"]);
    }

    #[test]
    fn a_server_file_counts_only_when_nobody_else_can_change_it() {
        let top = std::env::temp_dir().join(format!("zirk-server-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let directory = top.join("zirk");
        std::fs::create_dir_all(&directory).unwrap();
        let mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(&top, 0o755);
        mode(&directory, 0o755);
        let file = directory.join("permissions");
        let owner = std::fs::metadata(&top).unwrap().uid();
        let read = |owner| server::read(&top, &file, owner);
        assert_eq!(read(owner), Ok(None));
        std::fs::write(&file, "x").unwrap();
        mode(&file, 0o644);
        assert_eq!(read(owner), Ok(Some(b"x".to_vec())));
        assert!(read(owner + 1).unwrap_err().contains("does not belong"));
        for (path, loose, right) in [
            (&file, 0o664, 0o644),
            (&file, 0o646, 0o644),
            (&directory, 0o775, 0o755),
            (&top, 0o757, 0o755),
        ] {
            mode(path, loose);
            assert!(read(owner).unwrap_err().contains("can be changed"));
            mode(path, right);
        }
        let real = directory.join("real");
        std::fs::rename(&file, &real).unwrap();
        symlink(&real, &file).unwrap();
        assert!(read(owner).unwrap_err().contains("is a link"));

        // A link is followed to the end, and each one has to be of the owner.
        let (far, near) = (directory.join("far"), directory.join("near"));
        symlink("real", &far).unwrap();
        symlink(&far, &near).unwrap();
        let follow = |owner| server::follow(near.to_str().unwrap(), owner);
        let top = top.canonicalize().unwrap();
        if top == directory.parent().unwrap() {
            assert_eq!(follow(owner), Ok(real.clone()));
        }
        assert!(follow(owner + 1).unwrap_err().contains("is a link"));
        std::fs::remove_dir_all(&top).unwrap();
    }
}
