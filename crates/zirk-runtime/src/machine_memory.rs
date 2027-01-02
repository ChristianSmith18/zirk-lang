//! How much memory the program may use, so that it does not plan with more: a
//! container that passes its limit is ended at once.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// What is set aside for other than the heap of the program.
static SET_ASIDE: AtomicUsize = AtomicUsize::new(0);

/// Bytes that the heap leaves free while this exists.
pub(crate) struct Aside(usize);

impl Aside {
    pub(crate) fn new(bytes: usize) -> Self {
        let before = SET_ASIDE.fetch_add(bytes, Ordering::AcqRel);
        // The garbage that is there may be what these bytes need. Asking is
        // cheap, and once for every few MB is soon enough.
        const STEP: usize = 16 * 1024 * 1024;
        if before / STEP != (before + bytes) / STEP {
            crate::collector::make_room();
            give_back();
        }
        Self(bytes)
    }
}

impl Drop for Aside {
    fn drop(&mut self) {
        SET_ASIDE.fetch_sub(self.0, Ordering::AcqRel);
    }
}

/// Returns to the system what the allocator holds free, when it was not asked
/// a moment ago.
///
/// mimalloc does it by itself after a delay, until two threads race: one
/// schedules a return just as another clears the time of the next one. From
/// then on nothing is due, and all that is freed stays with the program. Asking
/// by force finds it and sets the schedule right.
pub(crate) fn give_back() {
    #[cfg(target_env = "musl")]
    {
        use std::sync::atomic::AtomicU64;
        use std::time::Instant;
        unsafe extern "C" {
            fn mi_collect(force: bool);
        }
        const MILLISECONDS_BETWEEN: u64 = 20;
        static START: OnceLock<Instant> = OnceLock::new();
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let now = START.get_or_init(Instant::now).elapsed().as_millis() as u64;
        let next = NEXT.load(Ordering::Relaxed);
        let asks = now >= next
            && NEXT
                .compare_exchange(
                    next,
                    now + MILLISECONDS_BETWEEN,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                )
                .is_ok();
        if asks {
            // SAFETY: the allocator of this program has the function, which any
            // thread may call when it is not inside the allocator.
            unsafe { mi_collect(true) };
        }
    }
}

/// How much memory the heap may plan with.
pub(crate) fn for_heap() -> Option<usize> {
    bytes().map(|bytes| bytes.saturating_sub(SET_ASIDE.load(Ordering::Acquire)))
}

/// The limit of the container, or the memory of the machine if it is less. Only
/// Linux says it.
pub(crate) fn bytes() -> Option<usize> {
    static BYTES: OnceLock<Option<usize>> = OnceLock::new();
    *BYTES.get_or_init(|| {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let read = |path| std::fs::read_to_string(path).ok();
        least(
            [
                "/sys/fs/cgroup/memory.max",
                "/sys/fs/cgroup/memory/memory.limit_in_bytes",
            ]
            .map(read),
            read("/proc/meminfo"),
        )
    })
}

/// A limit can be `max`.
fn least(limits: [Option<String>; 2], machine: Option<String>) -> Option<usize> {
    let machine = machine.and_then(|text| {
        let line = text
            .lines()
            .find_map(|line| line.strip_prefix("MemTotal:"))?;
        let kib: usize = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
        kib.checked_mul(1024)
    });
    (limits.iter().flatten())
        .filter_map(|limit| limit.trim().parse().ok())
        .chain(machine)
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1024 * 1024;

    #[test]
    fn the_least_limit_is_the_memory_of_a_container() {
        let text = |text: &str| Some(text.to_owned());
        let machine = || text("MemFree:  1 kB\nMemTotal:    2048 kB\n");
        assert_eq!(least([text("1048576\n"), None], machine()), Some(MIB));
        assert_eq!(least([text("max\n"), None], machine()), Some(2 * MIB));
        assert_eq!(
            least([None, text("9223372036854771712\n")], machine()),
            Some(2 * MIB)
        );
        assert_eq!(least([None, None], None), None);
    }
}
