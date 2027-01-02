//! The memory of the runtime's own values on macOS: a few freed pieces of each
//! size stay with the thread that freed them, which is the next to use them.
//!
//! The system's allocator gives what one thread freed to another, so threads
//! that answer requests at the same time kept taking memory from each other's
//! processor cache: two threads in one server answered 30 % less than two
//! servers. Linux with glibc does this by itself, and musl has mimalloc.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::OnceLock;

/// Sizes up to this go by steps of [`STEP`]; above, by powers of two.
const STEPPED: usize = 1024;
const STEP: usize = 16;
const LARGEST: usize = 32 * 1024;
const CLASSES: usize = STEPPED / STEP + (LARGEST / STEPPED).ilog2() as usize;
/// How many bytes of one class a thread keeps, or one piece if it is larger.
const MOST_BYTES: usize = 16 * 1024;

/// The class that serves `layout` and the size of its pieces.
#[inline]
fn class_of(layout: Layout) -> Option<(usize, usize)> {
    let size = layout.size();
    if layout.align() > STEP || size > LARGEST || size == 0 {
        return None;
    }
    if size <= STEPPED {
        let steps = size.div_ceil(STEP);
        return Some((steps - 1, steps * STEP));
    }
    let size = size.next_power_of_two();
    let class = STEPPED / STEP + (size / STEPPED).ilog2() as usize - 1;
    Some((class, size))
}

#[derive(Clone, Copy)]
struct Kept {
    /// A freed piece starts with the address of the next one.
    first: *mut u8,
    count: usize,
}

struct Cache {
    kept: [Kept; CLASSES],
    state: State,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    New,
    /// The end of the thread returns what it keeps.
    InUse,
    /// The thread is ending, and keeps nothing more.
    Ended,
}

thread_local! {
    // Without a destructor: registering one allocates.
    static CACHE: UnsafeCell<Cache> = const {
        UnsafeCell::new(Cache {
            kept: [Kept { first: null_mut(), count: 0 }; CLASSES],
            state: State::New,
        })
    };
}

/// Runs `f` with this thread's cache. `f` must not allocate.
#[inline]
fn with_cache<R>(f: impl FnOnce(&mut Cache) -> R) -> R {
    // SAFETY: only this thread has it, and `f` does not come back here.
    CACHE.with(|cache| f(unsafe { &mut *cache.get() }))
}

impl Cache {
    #[inline]
    fn take(&mut self, class: usize) -> Option<*mut u8> {
        let kept = &mut self.kept[class];
        let piece = kept.first;
        if piece.is_null() {
            return None;
        }
        // SAFETY: `keep` wrote the next address there.
        kept.first = unsafe { piece.cast::<*mut u8>().read() };
        kept.count -= 1;
        Some(piece)
    }

    /// Whether the piece stays here.
    ///
    /// # Safety
    /// `piece` must be a piece of this class that nothing uses.
    #[inline]
    unsafe fn keep(&mut self, piece: *mut u8, class: usize, size: usize) -> bool {
        if self.state != State::InUse && !self.start() {
            return false;
        }
        let kept = &mut self.kept[class];
        if kept.count != 0 && (kept.count + 1) * size > MOST_BYTES {
            return false;
        }
        // SAFETY: every piece has room for an address, and is aligned for it.
        unsafe { piece.cast::<*mut u8>().write(kept.first) };
        kept.first = piece;
        kept.count += 1;
        true
    }

    /// Asks the system to call [`end`] when the thread ends.
    #[cold]
    fn start(&mut self) -> bool {
        static KEY: OnceLock<Option<libc::pthread_key_t>> = OnceLock::new();
        if self.state == State::Ended {
            return false;
        }
        let key = KEY.get_or_init(|| {
            let mut key = 0;
            // SAFETY: `end` is valid for the whole run of the program.
            (unsafe { libc::pthread_key_create(&raw mut key, Some(end)) } == 0).then_some(key)
        });
        let this: *const Self = self;
        // SAFETY: the key exists. Any address but null makes the system call.
        let started =
            key.is_some_and(|key| unsafe { libc::pthread_setspecific(key, this.cast()) } == 0);
        self.state = if started { State::InUse } else { State::Ended };
        started
    }
}

/// Returns everything that the thread keeps.
unsafe extern "C" fn end(_: *mut c_void) {
    with_cache(|cache| {
        cache.state = State::Ended;
        for class in 0..CLASSES {
            while let Some(piece) = cache.take(class) {
                // SAFETY: every piece came from `System` with this layout.
                unsafe { System.dealloc(piece, layout_of(class)) };
            }
        }
    });
}

fn layout_of(class: usize) -> Layout {
    let stepped = STEPPED / STEP;
    let size = if class < stepped {
        (class + 1) * STEP
    } else {
        STEPPED << (class - stepped + 1)
    };
    Layout::from_size_align(size, STEP).expect("a class is a valid layout")
}

pub(crate) struct ThreadCache;

// SAFETY: a piece is as large as its class, which `layout` alone decides, so
// whoever frees it finds the same class. Everything else is the system's.
//
// None is inlined, or every program would grow with each place that allocates.
unsafe impl GlobalAlloc for ThreadCache {
    #[inline(never)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let Some((class, _)) = class_of(layout) else {
            return unsafe { System.alloc(layout) };
        };
        with_cache(|cache| cache.take(class))
            .unwrap_or_else(|| unsafe { System.alloc(layout_of(class)) })
    }

    #[inline(never)]
    unsafe fn dealloc(&self, piece: *mut u8, layout: Layout) {
        let Some((class, size)) = class_of(layout) else {
            return unsafe { System.dealloc(piece, layout) };
        };
        if !with_cache(|cache| unsafe { cache.keep(piece, class, size) }) {
            unsafe { System.dealloc(piece, layout_of(class)) };
        }
    }

    #[inline(never)]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if class_of(layout).is_none() {
            return unsafe { System.alloc_zeroed(layout) };
        }
        let piece = unsafe { self.alloc(layout) };
        if !piece.is_null() {
            unsafe { piece.write_bytes(0, layout.size()) };
        }
        piece
    }

    #[inline(never)]
    unsafe fn realloc(&self, piece: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller promises that `size` is valid for this alignment.
        let wanted = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        let (old, new) = (class_of(layout), class_of(wanted));
        if old.is_none() && new.is_none() {
            return unsafe { System.realloc(piece, layout, size) };
        }
        if old == new {
            return piece;
        }
        let other = unsafe { self.alloc(wanted) };
        if !other.is_null() {
            unsafe {
                other.copy_from_nonoverlapping(piece, layout.size().min(size));
                self.dealloc(piece, layout);
            }
        }
        other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_size_fits_in_its_class() {
        for size in 1..=LARGEST {
            let layout = Layout::from_size_align(size, 8).unwrap();
            let (class, room) = class_of(layout).unwrap();
            assert!(class < CLASSES && room >= size);
            assert_eq!(layout_of(class).size(), room);
        }
        for (size, align) in [(0, 1), (LARGEST + 1, 8), (64, 32)] {
            assert_eq!(
                class_of(Layout::from_size_align(size, align).unwrap()),
                None
            );
        }
    }

    #[test]
    fn values_survive_growing_shrinking_and_zeroing() {
        for start in [1, 15, 16, 17, 1000, 1024, 1025, 30_000, 40_000] {
            for size in [1, 16, 900, 1024, 1500, 32_768, 32_769, 100_000] {
                let layout = Layout::from_size_align(start, 8).unwrap();
                unsafe {
                    let piece = ThreadCache.alloc(layout);
                    for at in 0..start {
                        piece.add(at).write(at as u8);
                    }
                    let piece = ThreadCache.realloc(piece, layout, size);
                    assert!((0..start.min(size)).all(|at| piece.add(at).read() == at as u8));
                    let layout = Layout::from_size_align(size, 8).unwrap();
                    piece.write_bytes(7, size);
                    ThreadCache.dealloc(piece, layout);
                    let piece = ThreadCache.alloc_zeroed(layout);
                    assert!((0..size).all(|at| piece.add(at).read() == 0));
                    ThreadCache.dealloc(piece, layout);
                }
            }
        }
    }

    #[test]
    fn a_thread_keeps_a_bounded_amount_and_returns_it() {
        std::thread::spawn(|| {
            let layout = Layout::from_size_align(512, 8).unwrap();
            let (class, size) = class_of(layout).unwrap();
            let pieces: Vec<_> = (0..1000)
                .map(|_| unsafe { ThreadCache.alloc(layout) })
                .collect();
            for &piece in &pieces {
                unsafe { ThreadCache.dealloc(piece, layout) };
            }
            let count = with_cache(|cache| cache.kept[class].count);
            assert_eq!(count, MOST_BYTES / size);
            unsafe { end(null_mut()) };
            assert!(with_cache(|cache| cache
                .kept
                .iter()
                .all(|kept| kept.count == 0)));
            // What is freed later goes straight to the system.
            drop(Box::new([0_u64; 64]));
            assert!(with_cache(|cache| cache
                .kept
                .iter()
                .all(|kept| kept.count == 0)));
        })
        .join()
        .unwrap();
    }
}
