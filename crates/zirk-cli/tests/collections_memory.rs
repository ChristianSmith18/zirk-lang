//! Lazy adapters hold constant state: the peak memory of a pipeline does not
//! grow with the length of its source.

#![cfg(unix)]

use std::io::Read;
use std::process::{Command, Stdio};

const PIPELINE: &str = r#"import { stdout } from std.io;

class Counter implements Iterator<Int32> {
    private mut n: Int32;
    private mut limit: Int32;
    public construct(limit: Int32) {
        this.n = 0;
        this.limit = limit;
    }
    public next(): Iteration<Int32> {
        if this.n >= this.limit { return Iteration.Done; }
        this.n = this.n + 1;
        return Iteration.Item(this.n);
    }
}

fn main(): Void {
    stdout.println(Counter(LENGTH).map((n: Int32): Int32 => n % 3)
    .filter((n: Int32): Boolean => n == 1)
    .count().to_string());
}
main();
"#;

/// Builds the pipeline over `length` elements, runs it, and returns its output
/// and its peak resident memory in bytes.
// The child is reaped by `wait4`, which also reports its memory.
#[allow(clippy::zombie_processes)]
fn run(length: u32) -> (String, u64) {
    let dir = std::env::temp_dir().join(format!(
        "zirk_collections_memory_{}_{length}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create the workspace");
    std::fs::write(
        dir.join("main.zrk"),
        PIPELINE.replace("LENGTH", &length.to_string()),
    )
    .expect("write the program");
    let build = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .args(["build", "main.zrk"])
        .current_dir(&dir)
        .output()
        .expect("run the compiler");
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let mut child = Command::new(dir.join("build/main"))
        .stdout(Stdio::piped())
        .spawn()
        .expect("run the program");
    let mut output = String::new();
    child
        .stdout
        .take()
        .expect("a piped stdout")
        .read_to_string(&mut output)
        .expect("read the output");
    let mut status = 0;
    // SAFETY: `rusage` is plain data, and the child is waited for only here.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        let waited = libc::wait4(child.id() as libc::pid_t, &mut status, 0, &mut usage);
        assert_eq!(waited, child.id() as libc::pid_t);
        usage
    };
    assert_eq!(status, 0, "{output}");
    std::fs::remove_dir_all(&dir).ok();
    // Linux reports kilobytes, macOS bytes.
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    (output, usage.ru_maxrss as u64 * unit)
}

#[test]
fn a_lazy_pipeline_uses_the_same_memory_for_a_much_longer_source() {
    let (short_output, short_peak) = run(100_000);
    let (long_output, long_peak) = run(2_000_000);
    assert_eq!(short_output.trim(), "33334");
    assert_eq!(long_output.trim(), "666667");
    // Twenty times the elements; keeping them would take tens of megabytes.
    assert!(
        long_peak < short_peak + 8 * 1024 * 1024,
        "peak memory grew from {short_peak} to {long_peak} bytes"
    );
}
