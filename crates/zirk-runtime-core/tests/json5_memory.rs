//! Reading JSON5 needs memory in proportion to the document, not to its depth.
//! The file holds one test, because the allocator counts the whole process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is forwarded unchanged to the system allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(live, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn peak_for_depth(depth: usize) -> usize {
    let document = format!(
        "{}[{}]{}",
        "[".repeat(depth),
        "0,".repeat(20_000),
        "]".repeat(depth)
    );
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    zirk_runtime_core::json::parse_json5(&document).unwrap();
    PEAK.load(Ordering::Relaxed) - before
}

#[test]
fn json5_memory_does_not_grow_with_nesting() {
    let flat = peak_for_depth(1);
    let nested = peak_for_depth(100);
    assert!(nested < 2 * flat, "{flat} bytes became {nested}");
}
