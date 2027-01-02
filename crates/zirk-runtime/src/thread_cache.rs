//! The memory of the runtime's own values on macOS: a few freed pieces of each
//! size stay with the thread that freed them, which is the next to use them.
//!
//! The system's allocator gives what one thread freed to another, so threads
//! that answer requests at the same time kept taking memory from each other's
//! processor cache: two threads in one server answered 30 % less than two
//! servers. Linux with glibc does this by itself, and musl has mimalloc.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};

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
}

/// What a thread has instead of a cache once it is ending.
const ENDED: *mut Cache = std::ptr::without_provenance_mut(1);

thread_local! {
    /// Null until the thread frees something. The cache itself is memory of the
    /// system, as this variable is gone when [`end`] runs. It has no
    /// destructor: registering one allocates.
    static CACHE: Cell<*mut Cache> = const { Cell::new(null_mut()) };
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

    /// Whether the piece stays here. What it held is erased, as the system does.
    ///
    /// # Safety
    /// `piece` must be a piece of this class that nothing uses, of which `used`
    /// bytes were used.
    #[inline]
    unsafe fn keep(&mut self, piece: *mut u8, class: usize, size: usize, used: usize) -> bool {
        let kept = &mut self.kept[class];
        if piece == kept.first {
            // Freed twice in a row: going on would give it to two owners.
            std::process::abort();
        }
        if kept.count != 0 && (kept.count + 1) * size > MOST_BYTES {
            return false;
        }
        // SAFETY: every piece has room for an address, and is aligned for it.
        unsafe {
            piece.write_bytes(0, used);
            piece.cast::<*mut u8>().write(kept.first);
        }
        kept.first = piece;
        kept.count += 1;
        true
    }
}

/// This thread's cache, made when it first frees something. None once the
/// thread is ending.
#[inline]
fn cache() -> Option<*mut Cache> {
    match CACHE.get() {
        ENDED => None,
        cache if cache.is_null() => start(),
        cache => Some(cache),
    }
}

/// Makes this thread's cache, and asks the system to call [`end`] with it.
#[cold]
fn start() -> Option<*mut Cache> {
    CACHE.set(ENDED);
    let key = key()?;
    let layout = Layout::new::<Cache>();
    // SAFETY: a cache of zeros is empty. The key exists.
    unsafe {
        let cache = System.alloc_zeroed(layout).cast::<Cache>();
        if cache.is_null() {
            return None;
        }
        if libc::pthread_setspecific(key, cache.cast()) != 0 {
            System.dealloc(cache.cast(), layout);
            return None;
        }
        CACHE.set(cache);
        Some(cache)
    }
}

/// The key under which the system keeps the cache of each thread. It is made
/// without a lock, as waiting for one may allocate.
fn key() -> Option<libc::pthread_key_t> {
    /// One more than the key, or zero.
    static KEY: AtomicU64 = AtomicU64::new(0);
    let made = KEY.load(Ordering::Acquire);
    if made != 0 {
        return Some(made - 1);
    }
    let mut key = 0;
    // SAFETY: `end` is valid for the whole run of the program.
    if unsafe { libc::pthread_key_create(&raw mut key, Some(end)) } != 0 {
        return None;
    }
    match KEY.compare_exchange(0, key + 1, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => Some(key),
        Err(made) => {
            // SAFETY: nobody else has seen this key.
            unsafe { libc::pthread_key_delete(key) };
            Some(made - 1)
        }
    }
}

/// Returns everything that the thread kept, and its cache.
unsafe extern "C" fn end(cache: *mut c_void) {
    CACHE.set(ENDED);
    let cache = cache.cast::<Cache>();
    for class in 0..CLASSES {
        // SAFETY: the thread does not use its cache any more, and every piece
        // came from `System` with this layout.
        unsafe {
            while let Some(piece) = (*cache).take(class) {
                System.dealloc(piece, layout_of(class));
            }
        }
    }
    // SAFETY: `start` made it with this layout.
    unsafe { System.dealloc(cache.cast(), Layout::new::<Cache>()) };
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
// None is inlined. A task may go on in another thread, so the address of the
// thread's variables must be looked up in every call; and every program would
// grow with each place that allocates.
unsafe impl GlobalAlloc for ThreadCache {
    #[inline(never)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let Some((class, _)) = class_of(layout) else {
            return unsafe { System.alloc(layout) };
        };
        let cache = CACHE.get();
        if !cache.is_null() && cache != ENDED {
            // SAFETY: only this thread uses its cache, one call at a time.
            if let Some(piece) = unsafe { (*cache).take(class) } {
                return piece;
            }
        }
        unsafe { System.alloc(layout_of(class)) }
    }

    #[inline(never)]
    unsafe fn dealloc(&self, piece: *mut u8, layout: Layout) {
        let Some((class, size)) = class_of(layout) else {
            return unsafe { System.dealloc(piece, layout) };
        };
        // SAFETY: as in `alloc`.
        let kept = cache()
            .is_some_and(|cache| unsafe { (*cache).keep(piece, class, size, layout.size()) });
        if !kept {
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
            if size < layout.size() {
                // Whoever frees it only knows, and erases, the new size.
                unsafe { piece.add(size).write_bytes(0, layout.size() - size) };
            }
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

    fn kept(class: usize) -> usize {
        cache().map_or(0, |cache| unsafe { (*cache).kept[class].count })
    }

    #[test]
    fn a_thread_keeps_a_bounded_amount() {
        let layout = Layout::from_size_align(512, 8).unwrap();
        let (class, size) = class_of(layout).unwrap();
        let pieces: Vec<_> = (0..1000)
            .map(|_| unsafe { ThreadCache.alloc(layout) })
            .collect();
        for piece in pieces {
            unsafe { ThreadCache.dealloc(piece, layout) };
        }
        assert_eq!(kept(class), MOST_BYTES / size);
    }

    #[test]
    fn what_a_freed_piece_held_is_erased() {
        for size in [48, 200, 900, 2048, 8192, 20_000] {
            let layout = Layout::from_size_align(size, 8).unwrap();
            unsafe {
                let piece = ThreadCache.alloc(layout);
                piece.write_bytes(b's', size);
                ThreadCache.dealloc(piece, layout);
                let again = ThreadCache.alloc(layout);
                assert_eq!(again, piece);
                assert!((8..size).all(|at| again.add(at).read() == 0));
                ThreadCache.dealloc(again, layout);
            }
        }
        // Also what it held before it was made smaller, in the same class.
        let layout = Layout::from_size_align(2000, 8).unwrap();
        unsafe {
            let piece = ThreadCache.alloc(layout);
            piece.write_bytes(b's', 2000);
            let smaller = ThreadCache.realloc(piece, layout, 1100);
            assert_eq!(smaller, piece);
            ThreadCache.dealloc(smaller, Layout::from_size_align(1100, 8).unwrap());
            let again = ThreadCache.alloc(layout);
            assert_eq!(again, piece);
            assert!((8..2000).all(|at| again.add(at).read() == 0));
            ThreadCache.dealloc(again, layout);
        }
    }
}
