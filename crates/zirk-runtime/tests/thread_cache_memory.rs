//! Alone in its process, as it looks at all the memory in use.
#![cfg(target_os = "macos")]

// Brings the runtime, and its allocator with it.
use zirk_runtime as _;

fn in_use() -> usize {
    let mut all = unsafe { std::mem::zeroed::<libc::malloc_statistics_t>() };
    unsafe { libc::malloc_zone_statistics(std::ptr::null_mut(), &raw mut all) };
    all.size_in_use
}

/// Threads that free more than they keep, in every size that they keep.
fn threads(count: usize) {
    for _ in 0..count {
        let work = || {
            for size in [64, 1000, 8192, 32 * 1024] {
                drop((0..20).map(|_| vec![1_u8; size]).collect::<Vec<_>>());
            }
        };
        std::thread::spawn(work).join().unwrap();
    }
}

#[test]
fn threads_return_what_they_kept_when_they_end() {
    threads(50);
    let before = in_use();
    threads(1000);
    let grown = in_use().saturating_sub(before);
    // Each of them kept more than 64 KB.
    assert!(grown < 4 << 20, "{grown} bytes more");
}
