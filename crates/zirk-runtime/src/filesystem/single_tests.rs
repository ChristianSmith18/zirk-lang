use std::cell::Cell;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use super::super::ops::{Value, run_suspending};
use super::super::{FsError, resolve_target_entry};
use super::*;

fn scratch(tag: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("zirk-single-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::canonicalize(directory).unwrap()
}

fn entry(path: &Path) -> ResolvedPath {
    resolve_target_entry(path.to_str().unwrap()).unwrap()
}

fn allow() -> Result<(), FsError> {
    Ok(())
}

fn copy(source: &Path, destination: &Path, replace: bool) -> Result<u64, FsError> {
    copy_entry(&entry(source), &entry(destination), replace, &allow, &allow)
        .map(|(copied, _)| copied)
}

fn names(directory: &Path) -> Vec<String> {
    let mut names = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[test]
fn copy_publishes_a_whole_file_with_the_source_mode() {
    let root = scratch("copy");
    let source = root.join("source");
    let content = vec![7u8; 3 * COPY_CHUNK + 5];
    std::fs::write(&source, &content).unwrap();
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o4750)).unwrap();
    let destination = root.join("destination");

    assert_eq!(copy(&source, &destination, false), Ok(content.len() as u64));
    assert_eq!(std::fs::read(&destination).unwrap(), content);
    let mode = std::fs::metadata(&destination)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o750, "set-id bits are not carried over");
    assert_eq!(names(&root), ["destination", "source"]);
}

#[test]
fn an_interrupted_copy_leaves_the_destination_as_it_was() {
    let root = scratch("interrupted");
    let source = root.join("source");
    std::fs::write(&source, vec![1u8; 4 * COPY_CHUNK]).unwrap();
    for (previous, replace) in [(None, false), (None, true), (Some("old"), true)] {
        let destination = root.join("destination");
        let _ = std::fs::remove_file(&destination);
        if let Some(previous) = previous {
            std::fs::write(&destination, previous).unwrap();
        }
        // Fail at every step in turn, including after bytes were written.
        for allowed in 0..11 {
            let steps = Cell::new(0);
            let checkpoint = || {
                steps.set(steps.get() + 1);
                if steps.get() > allowed {
                    Err(FsError::Cancelled)
                } else {
                    Ok(())
                }
            };
            let result = copy_entry(
                &entry(&source),
                &entry(&destination),
                replace,
                &checkpoint,
                &allow,
            );
            assert_eq!(
                result.map(|_| ()),
                Err(FsError::Cancelled),
                "step {allowed}"
            );
            assert_eq!(
                std::fs::read_to_string(&destination).ok().as_deref(),
                previous
            );
            assert_eq!(names(&root).len(), 1 + usize::from(previous.is_some()));
        }
    }
}

#[test]
fn copying_a_file_onto_itself_by_any_name_fails_without_truncating() {
    let root = scratch("self");
    let source = root.join("source");
    std::fs::write(&source, "content").unwrap();
    symlink(&source, root.join("link")).unwrap();
    std::fs::hard_link(&source, root.join("hard")).unwrap();
    for destination in ["source", "link", "hard"] {
        for replace in [false, true] {
            assert_eq!(
                copy(&source, &root.join(destination), replace),
                Err(FsError::InvalidPath),
                "{destination}"
            );
        }
    }
    assert_eq!(std::fs::read_to_string(&source).unwrap(), "content");
    assert!(root.join("link").symlink_metadata().unwrap().is_symlink());
    assert_eq!(names(&root), ["hard", "link", "source"]);
}

#[test]
fn existing_destinations_and_source_links_are_not_followed_or_overwritten() {
    let root = scratch("existing");
    let source = root.join("source");
    let other = root.join("other");
    std::fs::write(&source, "new").unwrap();
    std::fs::write(&other, "keep").unwrap();
    symlink(&other, root.join("link")).unwrap();
    std::fs::create_dir(root.join("directory")).unwrap();

    assert_eq!(copy(&source, &other, false), Err(FsError::AlreadyExists));
    assert_eq!(
        copy(&source, &root.join("link"), false),
        Err(FsError::AlreadyExists)
    );
    assert_eq!(
        copy(&source, &root.join("directory"), true),
        Err(FsError::WrongType)
    );
    assert_eq!(
        copy(&root.join("link"), &root.join("from-link"), false),
        Err(FsError::WrongType)
    );
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "keep");

    // Replacing a link replaces the link; its target is untouched.
    assert_eq!(copy(&source, &root.join("link"), true), Ok(3));
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "keep");
    assert!(!root.join("link").symlink_metadata().unwrap().is_symlink());
}

#[test]
fn a_destination_that_appears_late_is_replaced_only_after_approval() {
    let root = scratch("late");
    let source = root.join("source");
    std::fs::write(&source, "new").unwrap();
    for approval in [Err(FsError::PermissionDenied), Ok(())] {
        let destination = root.join("destination");
        let _ = std::fs::remove_file(&destination);
        let steps = Cell::new(0);
        // The second checkpoint runs after the destination was looked up.
        let checkpoint = || {
            steps.set(steps.get() + 1);
            if steps.get() == 2 {
                std::fs::write(&destination, "late").unwrap();
            }
            Ok(())
        };
        let result = copy_entry(
            &entry(&source),
            &entry(&destination),
            true,
            &checkpoint,
            &|| approval,
        );
        assert_eq!(result.map(|_| ()), approval);
        let expected = if approval.is_ok() { "new" } else { "late" };
        assert_eq!(std::fs::read_to_string(&destination).unwrap(), expected);
        assert_eq!(names(&root), ["destination", "source"]);
    }
}

#[test]
fn only_one_of_competing_copies_without_replacement_wins() {
    let root = scratch("race");
    let destination = root.join("destination");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let results = (0..8)
        .map(|index| {
            let source = root.join(format!("source{index}"));
            std::fs::write(&source, format!("{index}")).unwrap();
            let destination = destination.clone();
            let barrier = std::sync::Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                copy(&source, &destination, false)
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert!(
        results
            .iter()
            .all(|result| matches!(result, Ok(1) | Err(FsError::AlreadyExists)))
    );
    assert_eq!(names(&root).len(), 9);
}

#[test]
fn moving_by_copying_removes_only_the_object_it_copied() {
    let root = scratch("fallback");
    let source = root.join("source");
    let destination = root.join("destination");
    std::fs::write(&source, "content").unwrap();
    assert_eq!(
        move_by_copying(&entry(&source), &entry(&destination), false, &allow, &allow),
        Ok(())
    );
    assert!(!source.exists());
    assert_eq!(std::fs::read_to_string(&destination).unwrap(), "content");

    std::fs::write(&source, "second").unwrap();
    let (_, copied) =
        copy_entry(&entry(&source), &entry(&destination), true, &allow, &allow).unwrap();
    std::fs::write(root.join("intruder"), "unrelated").unwrap();
    std::fs::rename(root.join("intruder"), &source).unwrap();
    assert_eq!(
        remove_copied_source(&entry(&source), &copied),
        Err(FsError::InvalidPath)
    );
    assert_eq!(std::fs::read_to_string(&source).unwrap(), "unrelated");

    symlink(&destination, root.join("link")).unwrap();
    assert_eq!(
        move_by_copying(
            &entry(&root.join("link")),
            &entry(&source),
            true,
            &allow,
            &allow
        ),
        Err(FsError::CrossDevice)
    );
}

/// Needs a second device, which a Linux host provides at `/dev/shm`.
#[cfg(target_os = "linux")]
#[test]
fn a_move_between_devices_copies_then_removes() {
    use std::os::unix::fs::MetadataExt;

    let device = |path: &Path| MetadataExt::dev(&std::fs::metadata(path).unwrap());
    let root = scratch("cross-device");
    let other = PathBuf::from(format!("/dev/shm/zirk-single-{}", std::process::id()));
    std::fs::create_dir_all(&other).unwrap();
    assert_ne!(
        device(&root),
        device(&other),
        "this test needs /dev/shm on another device than the temporary directory"
    );
    let source = root.join("source");
    let destination = other.join("destination");
    std::fs::write(&source, "content").unwrap();
    std::fs::write(&destination, "old").unwrap();

    assert_eq!(
        rename_entry(&entry(&source), &entry(&destination), true),
        Err(FsError::CrossDevice)
    );
    std::fs::remove_file(&destination).unwrap();
    assert_eq!(
        rename_entry(&entry(&source), &entry(&destination), false),
        Err(FsError::CrossDevice)
    );
    assert_eq!(
        move_by_copying(&entry(&source), &entry(&destination), false, &allow, &allow),
        Ok(())
    );
    assert!(!source.exists());
    assert_eq!(std::fs::read_to_string(&destination).unwrap(), "content");
    std::fs::remove_dir_all(&other).unwrap();
}

#[test]
fn a_suspending_job_cancelled_before_it_starts_has_no_effect() {
    let _serial = crate::managed_blocking::tests::lock_pool_tests();
    let root = scratch("cancel");
    let target = root.join("created");
    let marker = target.clone();
    let _ = crate::executor::Executor::new().run_with_root(move || {
        crate::executor::cancel_current(crate::executor::current_task());
        let result = run_suspending(move |_| {
            std::fs::write(marker, "x").unwrap();
            Ok(Value::Unit)
        });
        assert!(matches!(result, Err(FsError::Cancelled)));
        0
    });
    crate::managed_blocking::shutdown_managed_pool();
    assert!(!target.exists());
}

#[test]
fn a_suspending_job_that_ran_reports_what_it_did_after_cancellation() {
    let _serial = crate::managed_blocking::tests::lock_pool_tests();
    let _ = crate::executor::Executor::new().run_with_root(move || {
        let parent = crate::executor::current_task();
        let (started, has_started) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        crate::executor::spawn(move || {
            while has_started.try_recv().is_err() {
                crate::executor::yield_now();
            }
            crate::executor::cancel_current(parent);
            release.send(()).unwrap();
            0
        });
        let result = run_suspending(move |_| {
            started.send(()).unwrap();
            released.recv().unwrap();
            Ok(Value::Scalar(7))
        });
        assert!(matches!(result, Ok(Value::Scalar(7))));
        0
    });
    crate::managed_blocking::shutdown_managed_pool();
}
