//! A compiled program outlives a test run that is interrupted, and one that
//! loops can then grow until it exhausts the machine. A watcher outside this
//! process ends what the test process started if it dies.

/// Starts watching this test process. Call it before spawning a program.
pub fn end_programs_if_interrupted() {
    #[cfg(unix)]
    {
        static WATCHER: std::sync::Once = std::sync::Once::new();
        WATCHER.call_once(|| {
            let mut watcher = watch(std::process::id(), None).expect("start the orphan watcher");
            // Reaps the watcher should it end before this process does.
            std::thread::spawn(move || watcher.wait());
        });
    }
}

/// Every second, remembers the descendants of `parent`; once `parent` is gone,
/// kills the ones it last saw. It writes them in the file `seen`, if any.
#[cfg(unix)]
pub fn watch(parent: u32, seen: Option<&std::path::Path>) -> std::io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    const SCRIPT: &str = r#"
seen=
while kill -0 "$1" 2>/dev/null; do
    level=$1
    found=
    while [ -n "$level" ]; do
        level=$(pgrep -d, -P "$level")
        [ -n "$level" ] && found="$found $(echo "$level" | tr , ' ')"
    done
    # A parent that ended in the meantime has no children to find.
    if kill -0 "$1" 2>/dev/null; then
        seen=$found
        [ -n "$2" ] && echo "$seen" > "$2"
    fi
    sleep 1
done
for pid in $seen; do
    [ "$pid" = "$$" ] || kill -9 "$pid" 2>/dev/null
done
"#;
    Command::new("/bin/sh")
        .args(["-c", SCRIPT, "zirk-orphan-watcher", &parent.to_string()])
        .args(seen)
        // Its own group, so an interrupt sent to the test run leaves it alive,
        // and no inherited pipes, so it does not hold the run's output open.
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}
