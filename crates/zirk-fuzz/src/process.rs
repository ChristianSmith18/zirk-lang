//! Runs one child process under a time, memory, and output limit.
//!
//! The limits do not depend on what the child does:
//!
//! - **time:** a deadline checked by the monitoring loop;
//! - **output:** standard output and error are read through non-blocking
//!   pipes, and at most `output` bytes of the two together are kept;
//! - **memory:** every few milliseconds the memory of the whole process tree
//!   is added up (the physical footprint on macOS, which includes compressed
//!   and swapped pages; `VmRSS + VmSwap` on Linux). This is polling, not a
//!   kernel limit: a tree can pass the limit by what it allocates between two
//!   samples. It fails closed: if a running child, or a member of its tree,
//!   cannot be found or measured for [`UNMEASURED_SAMPLES`] samples in a row
//!   and is not already exiting, the tree is killed and the run ends as
//!   [`Ending::Unmeasured`].
//!
//! The child leads its own process group. The tree is that group, every
//! descendant found through parent ids, and everything seen earlier that is
//! still alive. When the run ends, for any reason, what is left is killed. A
//! descendant that starts its own session and loses its parent between two
//! samples would be missed; generated programs cannot start processes.
//! Only macOS and Linux are supported; elsewhere nothing is run.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

/// Consecutive samples that may fail before a run is given up.
pub const UNMEASURED_SAMPLES: u32 = 5;

/// What one child process may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub time: Duration,
    /// Bytes, for the whole process tree.
    pub memory: u64,
    /// Bytes of standard output and error together.
    pub output: usize,
}

/// How a child ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Exited(i32),
    Signaled(i32),
    TimedOut,
    MemoryExceeded,
    OutputExceeded,
    Interrupted,
    /// The memory limit could not be enforced. This says nothing about the
    /// program.
    Unmeasured,
}

impl Ending {
    pub(crate) fn encode(self) -> String {
        match self {
            Ending::Exited(code) => format!("exit {code}"),
            Ending::Signaled(signal) => format!("signal {signal}"),
            Ending::TimedOut => "time 0".into(),
            Ending::MemoryExceeded => "memory 0".into(),
            Ending::OutputExceeded => "output 0".into(),
            Ending::Interrupted => "interrupted 0".into(),
            Ending::Unmeasured => "unmeasured 0".into(),
        }
    }

    pub(crate) fn decode(kind: &str, value: i32) -> Option<Self> {
        Some(match kind {
            "exit" => Ending::Exited(value),
            "signal" => Ending::Signaled(value),
            "time" => Ending::TimedOut,
            "memory" => Ending::MemoryExceeded,
            "output" => Ending::OutputExceeded,
            "interrupted" => Ending::Interrupted,
            "unmeasured" => Ending::Unmeasured,
            _ => return None,
        })
    }
}

/// The result of one limited run.
#[derive(Debug, Clone)]
pub struct Finished {
    pub ending: Ending,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Largest memory of the tree that was sampled.
    pub peak_memory: u64,
}

/// A program and its arguments.
#[derive(Debug, Clone)]
pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use unix::{interrupted, supervise, watch_interrupts};

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod unsupported {
    use super::{Finished, Invocation, Limits};

    /// Limits cannot be enforced here, so nothing is run.
    pub fn supervise(
        _invocation: &Invocation,
        _limits: Limits,
        _parent: Option<u32>,
    ) -> std::io::Result<Finished> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "zirk-fuzz cannot limit processes on this platform",
        ))
    }

    pub fn watch_interrupts() {}

    pub fn interrupted() -> bool {
        false
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub use unsupported::{interrupted, supervise, watch_interrupts};

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod unix {
    use super::{Ending, Finished, Invocation, Limits};
    use std::collections::BTreeMap;
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    static INTERRUPTED: AtomicBool = AtomicBool::new(false);
    const SAMPLE_MS: i32 = 10;

    extern "C" fn on_signal(_: libc::c_int) {
        INTERRUPTED.store(true, Ordering::SeqCst);
    }

    /// Turns SIGINT, SIGTERM, and SIGHUP into a flag, so that running children
    /// are ended and temporary files removed before the tool exits.
    pub fn watch_interrupts() {
        let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: the handler only stores to an atomic.
            unsafe { libc::signal(signal, handler) };
        }
    }

    pub fn interrupted() -> bool {
        INTERRUPTED.load(Ordering::SeqCst)
    }

    #[derive(Debug, Clone, Copy)]
    struct Row {
        pid: i32,
        parent: i32,
        group: i32,
        /// Tells a process from a later one with the same id.
        start: u64,
        /// Its threads are gone and the system is giving back what it held,
        /// which a busy machine can take many samples to do.
        exiting: bool,
    }

    /// Where the process list and memory figures come from, replaced in tests.
    trait Probe {
        /// The processes of the machine; empty when they cannot be listed.
        fn processes(&mut self) -> Vec<Row>;
        /// The memory of a process, or `None` when it cannot be read.
        fn memory_of(&mut self, pid: i32) -> Option<u64>;
    }

    struct System;

    impl Probe for System {
        fn processes(&mut self) -> Vec<Row> {
            processes()
        }

        fn memory_of(&mut self, pid: i32) -> Option<u64> {
            memory_of(pid)
        }
    }

    #[cfg(target_os = "macos")]
    fn processes() -> Vec<Row> {
        // SAFETY: a null buffer asks for the number of processes.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        let mut pids = vec![0_i32; count.max(0) as usize + 256];
        let size = (pids.len() * size_of::<i32>()) as libc::c_int;
        // SAFETY: the buffer holds `size` bytes.
        let found = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
        pids.truncate(found.max(0) as usize);
        /// From `sys/proc_info.h`: the process is inside `exit`.
        const PROC_FLAG_INEXIT: u32 = 4;
        pids.into_iter()
            .filter_map(|pid| {
                // SAFETY: an all-zero proc_bsdinfo is a valid value.
                let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
                let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
                // SAFETY: `info` is exactly `size` bytes.
                let read = unsafe {
                    libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
                };
                (read == size).then_some(Row {
                    pid,
                    parent: info.pbi_ppid as i32,
                    group: info.pbi_pgid as i32,
                    start: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
                    exiting: info.pbi_flags & PROC_FLAG_INEXIT != 0,
                })
            })
            .collect()
    }

    #[cfg(target_os = "macos")]
    fn memory_of(pid: i32) -> Option<u64> {
        // SAFETY: an all-zero rusage_info_v0 is a valid value.
        let mut info: libc::rusage_info_v0 = unsafe { std::mem::zeroed() };
        // SAFETY: flavor 0 writes a rusage_info_v0 into the buffer.
        let status = unsafe { libc::proc_pid_rusage(pid, 0, (&raw mut info).cast()) };
        (status == 0).then_some(info.ri_phys_footprint)
    }

    #[cfg(target_os = "linux")]
    fn processes() -> Vec<Row> {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        entries
            .filter_map(|entry| {
                let pid: i32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
                // The command name may contain spaces; fields follow its `)`.
                let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
                Some(Row {
                    pid,
                    parent: fields.get(1)?.parse().ok()?,
                    group: fields.get(2)?.parse().ok()?,
                    start: fields.get(19)?.parse().ok()?,
                    // A zombie here can have threads that go on running.
                    exiting: false,
                })
            })
            .collect()
    }

    #[cfg(target_os = "linux")]
    fn memory_of(pid: i32) -> Option<u64> {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        // A process that is ending gives up its memory, and with it the `Vm`
        // lines, some time before it is a zombie.
        let lines = status
            .lines()
            .filter(|line| line.starts_with("VmRSS:") || line.starts_with("VmSwap:"));
        lines
            .map(|line| line.split_whitespace().nth(1)?.parse::<u64>().ok())
            .try_fold(0, |total, kilobytes| Some(total + kilobytes? * 1024))
    }

    /// The processes of one run: the child's group and descendants.
    struct Tree {
        root: i32,
        /// Every member seen that was alive at the last sample: id to start.
        seen: BTreeMap<i32, u64>,
        /// Samples in a row in which a member could not be measured.
        failures: BTreeMap<i32, u32>,
    }

    impl Tree {
        /// Finds the live members again and returns their total memory, or
        /// `None` once the child or a member has gone unmeasured too often.
        fn sample(&mut self, probe: &mut dyn Probe) -> Option<u64> {
            let rows = probe.processes();
            let mut members: BTreeMap<i32, u64> = rows
                .iter()
                .filter(|row| {
                    row.group == self.root
                        || row.pid == self.root
                        || self.seen.get(&row.pid) == Some(&row.start)
                })
                .map(|row| (row.pid, row.start))
                .collect();
            loop {
                let before = members.len();
                for row in &rows {
                    if members.contains_key(&row.parent) {
                        members.insert(row.pid, row.start);
                    }
                }
                if members.len() == before {
                    break;
                }
            }
            members.remove(&(std::process::id() as i32));
            // The child has not been reaped, so it must be in the list.
            let missing = !members.contains_key(&self.root);
            if !members.is_empty() || !missing {
                self.seen = members;
            }
            let mut total = 0;
            let mut failed = BTreeMap::new();
            if missing {
                failed.insert(self.root, 0);
            }
            for &pid in self.seen.keys() {
                match probe.memory_of(pid) {
                    Some(memory) => total += memory,
                    None if exiting(&rows, pid) => {}
                    None => {
                        failed.insert(pid, 0);
                    }
                }
            }
            for (pid, count) in &mut failed {
                *count = self.failures.get(pid).copied().unwrap_or(0) + 1;
            }
            self.failures = failed;
            let lost = self
                .failures
                .values()
                .any(|&count| count >= super::UNMEASURED_SAMPLES);
            (!lost).then_some(total)
        }

        fn signal(&self, signal: libc::c_int) {
            // SAFETY: plain signal delivery. The root has not been reaped yet,
            // so its group id cannot have been reused.
            unsafe {
                libc::kill(-self.root, signal);
                for &pid in self.seen.keys() {
                    libc::kill(pid, signal);
                }
            }
        }

        /// Stops the tree, so that it cannot grow or fork, then kills it.
        fn kill(&mut self, probe: &mut dyn Probe) {
            self.signal(libc::SIGSTOP);
            self.sample(probe);
            self.signal(libc::SIGSTOP);
            self.sample(probe);
            self.signal(libc::SIGKILL);
        }
    }

    fn exiting(rows: &[Row], pid: i32) -> bool {
        rows.iter().any(|row| row.pid == pid && row.exiting)
    }

    /// Whether the child has ended, without reaping it.
    fn ended(child: &Child) -> bool {
        // SAFETY: an all-zero siginfo_t is a valid value.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: `info` is valid for writing.
        let status = unsafe {
            libc::waitid(
                libc::P_PID,
                child.id() as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        // SAFETY: waitid filled `info`, or left it zeroed.
        status == 0 && unsafe { info.si_pid() } != 0
    }

    struct Capture {
        pipe: Option<Box<dyn Read>>,
        fd: libc::c_int,
        data: Vec<u8>,
    }

    impl Capture {
        fn new<P: Read + AsRawFd + 'static>(pipe: P) -> Self {
            let fd = pipe.as_raw_fd();
            // SAFETY: changes the flags of a descriptor owned by `pipe`.
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
            Self {
                pipe: Some(Box::new(pipe)),
                fd,
                data: Vec::new(),
            }
        }

        /// Reads what is ready, keeping at most `room` more bytes. Returns
        /// false when more was waiting than there is room for.
        fn drain(&mut self, mut room: usize) -> bool {
            let mut chunk = [0_u8; 16 * 1024];
            // Bounded, so that endless output cannot keep the loop here.
            for _ in 0..64 {
                let Some(pipe) = self.pipe.as_mut() else {
                    break;
                };
                match pipe.read(&mut chunk) {
                    Ok(0) => self.pipe = None,
                    Ok(read) => {
                        let kept = read.min(room);
                        self.data.extend_from_slice(&chunk[..kept]);
                        room -= kept;
                        if kept < read {
                            return false;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            true
        }
    }

    /// Waits until a pipe has data or the sampling interval passes.
    fn wait_for_data(captures: &[Capture; 2]) {
        let mut fds: Vec<libc::pollfd> = captures
            .iter()
            .filter(|capture| capture.pipe.is_some())
            .map(|capture| libc::pollfd {
                fd: capture.fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        if fds.is_empty() {
            std::thread::sleep(Duration::from_millis(SAMPLE_MS as u64));
        } else {
            // SAFETY: `fds` holds `fds.len()` entries.
            unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, SAMPLE_MS) };
        }
    }

    /// Runs `invocation` under `limits`. When `parent` is given and this
    /// process stops being its child, the run is ended as interrupted.
    pub fn supervise(
        invocation: &Invocation,
        limits: Limits,
        parent: Option<u32>,
    ) -> std::io::Result<Finished> {
        supervise_with(&mut System, invocation, limits, parent)
    }

    fn supervise_with(
        probe: &mut dyn Probe,
        invocation: &Invocation,
        limits: Limits,
        parent: Option<u32>,
    ) -> std::io::Result<Finished> {
        let mut command = Command::new(&invocation.program);
        command
            .args(&invocation.args)
            .env_remove("ZIRK_GC_THRESHOLD")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("ZIRK_RUNTIME_") {
                command.env_remove(key);
            }
        }
        let start = Instant::now();
        let mut child = command.spawn()?;
        let mut captures = [
            Capture::new(child.stdout.take().expect("piped stdout")),
            Capture::new(child.stderr.take().expect("piped stderr")),
        ];
        let mut tree = Tree {
            root: child.id() as i32,
            seen: BTreeMap::new(),
            failures: BTreeMap::new(),
        };
        let mut peak = 0;
        let mut last_sample: Option<Instant> = None;
        let mut limit = None;
        while limit.is_none() && !ended(&child) {
            wait_for_data(&captures);
            if !drain_all(&mut captures, limits.output) {
                limit = Some(Ending::OutputExceeded);
            }
            if last_sample.is_none_or(|at| at.elapsed() >= Duration::from_millis(SAMPLE_MS as u64))
            {
                let memory = tree.sample(probe);
                last_sample = Some(Instant::now());
                match memory {
                    Some(memory) => {
                        peak = peak.max(memory);
                        if memory > limits.memory {
                            limit = Some(Ending::MemoryExceeded);
                        }
                    }
                    // A child that just ended cannot be measured any more.
                    None if ended(&child) => break,
                    None => limit = Some(Ending::Unmeasured),
                }
            }
            if start.elapsed() > limits.time {
                limit = limit.or(Some(Ending::TimedOut));
            }
            let orphaned =
                parent.is_some_and(|parent| std::os::unix::process::parent_id() != parent);
            if interrupted() || orphaned {
                limit = Some(Ending::Interrupted);
            }
        }
        // Also ends whatever a finished child left behind.
        tree.kill(probe);
        let status = child.wait()?;
        if !drain_all(&mut captures, limits.output) {
            limit = limit.or(Some(Ending::OutputExceeded));
        }
        let ending = limit.unwrap_or_else(|| match status.code() {
            Some(code) => Ending::Exited(code),
            None => Ending::Signaled(status.signal().unwrap_or(0)),
        });
        let [stdout, stderr] = captures.map(|capture| capture.data);
        Ok(Finished {
            ending,
            stdout,
            stderr,
            peak_memory: peak,
        })
    }

    /// Reads both pipes within the shared output limit.
    fn drain_all(captures: &mut [Capture; 2], limit: usize) -> bool {
        let mut fits = true;
        for index in 0..captures.len() {
            let used: usize = captures.iter().map(|capture| capture.data.len()).sum();
            fits &= captures[index].drain(limit.saturating_sub(used));
        }
        fits
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::ffi::OsString;

        /// The system's figures, except between samples `good` and `until`.
        struct Failing {
            good: u32,
            until: u32,
            samples: u32,
            list_fails: bool,
            /// Those that cannot be measured are on their way out.
            exiting: bool,
        }

        impl Failing {
            fn new(good: u32, until: u32, list_fails: bool) -> Self {
                Self {
                    good,
                    until,
                    samples: 0,
                    list_fails,
                    exiting: false,
                }
            }

            fn broken(&self) -> bool {
                self.samples > self.good && self.samples <= self.until
            }
        }

        impl Probe for Failing {
            fn processes(&mut self) -> Vec<Row> {
                self.samples += 1;
                if self.broken() && self.list_fails {
                    return Vec::new();
                }
                let mut rows = System.processes();
                if self.broken() && self.exiting {
                    rows.iter_mut().for_each(|row| row.exiting = true);
                }
                rows
            }

            fn memory_of(&mut self, pid: i32) -> Option<u64> {
                if self.broken() && !self.list_fails {
                    return None;
                }
                System.memory_of(pid)
            }
        }

        fn run(script: &str, probe: &mut Failing) -> Ending {
            let invocation = Invocation {
                program: "/bin/sh".into(),
                args: vec![OsString::from("-c"), OsString::from(script)],
            };
            let limits = Limits {
                time: Duration::from_secs(10),
                memory: 256 << 20,
                output: 4096,
            };
            supervise_with(probe, &invocation, limits, None)
                .expect("run the shell")
                .ending
        }

        #[test]
        fn a_running_child_that_cannot_be_measured_is_killed() {
            for list_fails in [true, false] {
                for good in [0, 3] {
                    let mut probe = Failing::new(good, u32::MAX, list_fails);
                    let started = Instant::now();
                    let ending = run("sleep 30", &mut probe);
                    assert_eq!(ending, Ending::Unmeasured, "{list_fails} {good}");
                    assert!(started.elapsed() < Duration::from_secs(5));
                }
            }
        }

        #[test]
        fn a_process_slow_to_exit_is_waited_for() {
            let mut probe = Failing::new(1, u32::MAX, false);
            probe.exiting = true;
            assert_eq!(run("sleep 0.5; exit 3", &mut probe), Ending::Exited(3));
            assert!(probe.samples > super::super::UNMEASURED_SAMPLES + 1);
        }

        #[test]
        fn a_few_failed_samples_are_tolerated() {
            for list_fails in [true, false] {
                let mut probe = Failing::new(1, super::super::UNMEASURED_SAMPLES, list_fails);
                assert_eq!(run("sleep 0.3; exit 3", &mut probe), Ending::Exited(3));
                assert!(probe.samples > super::super::UNMEASURED_SAMPLES);
            }
        }
    }
}
