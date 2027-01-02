//! Mark-sweep garbage collector (roadmap Phase 4e, `fase-4e-colector-mark-sweep`).
//!
//! `docs/decisions/ADR-003-memoria.md`'s "Cierre de la decisión" fixed the
//! strategy this module implements: non-moving mark-sweep, root enumeration
//! through a function-granularity shadow stack built by codegen
//! (`crates/zirk-codegen-llvm/src/emit.rs`), collection triggered
//! cooperatively inside [`crate::memory::zirk_rt_alloc`] itself.
//!
//! # Threads (`ADR-019`, `parallel-cpu-regions`)
//!
//! The cooperative executor is still single-threaded, but a `parallel` region
//! runs CPU work on a pool of OS worker threads that allocate onto the same
//! heap. Collection is therefore *thread-aware* when — and only when — such a
//! region is active (`mod heap` picks the running executor's published heap;
//! `worker_pool_is_multithreaded` gates the path): a threshold crossing raises
//! [`stw::REQUESTED`] instead of collecting inline. Every registered mutator
//! parks at its next [`safepoint_poll`] or enters the quiescent native-call
//! state, and the executor coordinates collection over every registered
//! shadow-frame chain plus its own task chains. Threads outside the executor's
//! published heap keep using their thread-local bootstrap heaps.
//!
//! # Object header
//!
//! Every object `zirk_rt_alloc` returns starts with three pointer-sized
//! words (design D1 — grown from the one word codegen has always written,
//! the dispatch descriptor):
//!
//! ```text
//!    [ descriptor | unused | size | field₁ | … ]
//! ```
//!
//! `descriptor` is written by codegen (`FunctionEmitter`'s `Alloc` case) or by
//! the runtime for its own objects. `size` is what was asked for. Which objects
//! exist and which are marked lives outside them: see [`blocks`].
//!
//! The descriptor itself carries one more table than it used to
//! (`crates/zirk-codegen-llvm/src/emit.rs`'s own descriptor-building loop,
//! design D6): after the existing method table / ancestor list / contract
//! tables, a count and then that many byte offsets — where, inside an
//! object of this class, a collector-managed reference field lives. Mark
//! reads this table to walk an object's own fields the same way
//! [`crate::memory::zirk_rt_check_cast`] already walks its ancestor list;
//! nothing about those existing reads changes, since this table sits
//! strictly after everything they already stop at.

use std::alloc::{Layout, dealloc};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

#[path = "gc_mutex.rs"]
pub(crate) mod gc_mutex;

/// Total collector-managed objects registered since runtime initialization.
/// This excludes Rust allocator activity and static IR allocation sites.
static REGISTERED_OBJECTS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn reset_registered_object_count() {
    blocks::forget_runs();
    REGISTERED_OBJECTS.store(0, Ordering::Relaxed);
}

pub(crate) fn registered_object_count() -> u64 {
    // Other threads add theirs when they stop using the heap.
    REGISTERED_OBJECTS.load(Ordering::Relaxed) + blocks::used_slots()
}

/// Allocation membership is indexed only by allocator-issued addresses. A
/// compact integer mixer avoids paying the default randomized byte hasher on
/// every collector edge while HashSet still performs exact key equality.
#[derive(Default)]
pub(crate) struct AddressHasher(u64);

impl std::hash::Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        let mut value = self.0;
        value ^= value >> 30;
        value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value ^= value >> 27;
        value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut value = 0xcbf2_9ce4_8422_2325_u64;
        for byte in bytes {
            value = (value ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3);
        }
        self.0 = value;
    }

    fn write_usize(&mut self, value: usize) {
        self.0 = value as u64;
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = value;
    }
}

#[path = "blocks.rs"]
pub(crate) mod blocks;

/// What the heap holds, as the marking functions of other modules see it.
pub(crate) type AllocationSet = blocks::Space;

/// Adds the objects taken from a thread's runs, or allocated on their own.
pub(crate) fn count_objects(count: u64) {
    if count != 0 {
        REGISTERED_OBJECTS.fetch_add(count, Ordering::Relaxed);
    }
}

/// Every collector allocation is aligned to at least this many bytes,
/// regardless of what codegen actually requested for a given class' fields:
/// slot sizes are multiples of it. The widest field type this compiler builds
/// today is `Float128`, so 16 bytes covers every alignment codegen can ask for;
/// a wider one later would need this constant raised, not a fourth header word,
/// since over-aligning the base allocation never perturbs the *internal* field
/// offsets LLVM computed independently.
const GC_ALIGN: usize = 16;

/// Byte size of the header every collector allocation carries. Every real,
/// codegen-driven allocation is already at least this large, but
/// [`crate::memory::zirk_rt_alloc`] clamps up to this floor regardless, since
/// the size is always written.
pub(crate) const HEADER_BYTES: usize = zirk_runtime_core::heap_abi::HEADER_BYTES as usize;
const _: () = assert!(HEADER_BYTES == 2 * std::mem::size_of::<usize>());
/// Raw descriptors used by dynamic array/list backing buffers. They are
/// metadata rather than collector objects, so sweep must release them with
/// the exact layout used at allocation time.
type DynamicDescriptors = HashMap<usize, Layout, std::hash::BuildHasherDefault<AddressHasher>>;
static DYNAMIC_DESCRIPTORS: OnceLock<Mutex<DynamicDescriptors>> = OnceLock::new();

/// Entries in [`DYNAMIC_DESCRIPTORS`], so that a sweep takes its lock only
/// when there is something to find. Written under that lock.
static DYNAMIC_DESCRIPTORS_LEN: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn register_dynamic_descriptor(pointer: *mut c_void, layout: Layout) {
    let mut descriptors = DYNAMIC_DESCRIPTORS
        .get_or_init(Mutex::default)
        .lock()
        .expect("dynamic descriptor registry poisoned");
    descriptors.insert(pointer as usize, layout);
    DYNAMIC_DESCRIPTORS_LEN.store(descriptors.len(), Ordering::Relaxed);
}

/// A descriptor for a byte copy of an object described by `descriptor`. A
/// descriptor built for one object is released with it, so the copy gets its
/// own; a static one is shared.
pub(crate) fn copy_descriptor(descriptor: *mut c_void) -> *mut c_void {
    if DYNAMIC_DESCRIPTORS_LEN.load(Ordering::Relaxed) == 0 {
        return descriptor;
    }
    let layout = DYNAMIC_DESCRIPTORS
        .get_or_init(Mutex::default)
        .lock()
        .expect("dynamic descriptor registry poisoned")
        .get(&(descriptor as usize))
        .copied();
    let Some(layout) = layout else {
        return descriptor;
    };
    let copy = unsafe { std::alloc::alloc(layout) };
    if copy.is_null() {
        crate::failure::zirk_rt_allocation_failed();
    }
    unsafe { std::ptr::copy_nonoverlapping(descriptor as *const u8, copy, layout.size()) };
    register_dynamic_descriptor(copy.cast(), layout);
    crate::array::copy_union_layout(descriptor, copy.cast());
    copy.cast()
}

pub(crate) unsafe fn release_dynamic_descriptor(pointer: *mut c_void) {
    // Every dead object comes through here, and most programs build no
    // descriptor at all.
    if pointer.is_null()
        || pointer == string_descriptor()
        || DYNAMIC_DESCRIPTORS_LEN.load(Ordering::Relaxed) == 0
    {
        return;
    }
    let layout = {
        let mut descriptors = DYNAMIC_DESCRIPTORS
            .get_or_init(Mutex::default)
            .lock()
            .expect("dynamic descriptor registry poisoned");
        let layout = descriptors.remove(&(pointer as usize));
        DYNAMIC_DESCRIPTORS_LEN.store(descriptors.len(), Ordering::Relaxed);
        layout
    };
    if let Some(layout) = layout {
        crate::array::release_union_layout(pointer);
        unsafe { dealloc(pointer as *mut u8, layout) };
    }
}

#[cfg(test)]
pub(crate) fn dynamic_descriptor_count_for_tests() -> usize {
    DYNAMIC_DESCRIPTORS_LEN.load(Ordering::Relaxed)
}

/// Word offset of a WeakCell's own single field — the target's address
/// (`fase-4e-weak`, design D1/D2) — right after the header,
/// the same convention `crates/zirk-codegen-llvm/src/emit.rs`'s
/// `OBJECT_HEADER_FIELDS` uses for an ordinary object's own first field.
const WEAK_TARGET_WORD: usize = HEADER_BYTES / size_of::<usize>();

/// The WeakCell sentinel descriptor (`fase-4e-weak`, design D2): a fixed
/// static, not a per-class table like an ordinary object's own descriptor.
/// `crates/zirk-codegen-llvm/src/runtime.rs` declares an external global of
/// the same name and stores its address into a fresh WeakCell's header word
/// 0 (`InstKind::WeakFrom`'s own lowering) — this is the one real
/// definition, resolved at link time.
///
/// Its value is never read; only its address matters, as a sentinel every
/// WeakCell's descriptor word compares equal to and no real class descriptor
/// ever does (those are codegen-emitted per-class globals of their own).
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static zirk_rt_weak_cell_descriptor: u8 = 0;

/// Set to a nonzero byte the first time a `Weak<T>` is ever allocated
/// (`fase-4e-weak`, design's own risk mitigation) — [`InstKind::WeakFrom`]'s
/// own lowering stores `1` into it directly (a plain store, no runtime
/// call), and [`clear_dead_weak_cells`] reads it before walking the
/// allocation list at all, so a program that never uses `Weak<T>` pays only
/// the one check per collection.
///
/// `static mut` rather than an ordinary immutable `static`, since generated
/// code writes to it directly — read and written only as a whole byte, never
/// referenced, so this is sound under the single-threaded execution model
/// this collector already assumes everywhere else (no `parallel`/`thread`
/// until Phase 5, `docs/decisions/ADR-003-memoria.md`'s own closing note).
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static mut zirk_rt_weak_cell_ever_allocated: u8 = 0;

/// Descriptor for collector-managed `String`/`Char` objects.
///
/// The payload is a `ZirkString` (private to `crates/zirk-runtime/src/string.rs`).
/// Its optional backing handle is a strong GC edge after an indexed mutation;
/// inline bytes remain ordinary owned data rather than GC references.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static zirk_rt_string_descriptor: [usize; 5] = [
    0,
    0,
    0,
    1,
    crate::string::ZirkString::OFFSET + crate::string::ZirkString::BACKING_OFFSET,
];

#[inline]
fn weak_cell_descriptor() -> *mut c_void {
    (&raw const zirk_rt_weak_cell_descriptor) as *mut c_void
}

/// Whether an object of this kind cannot be copied byte for byte: it releases
/// something held outside the heap when it dies, or the collector tracks it by
/// address.
pub(crate) fn is_uncopyable(descriptor: *mut c_void) -> bool {
    descriptor == weak_cell_descriptor() || native_drop(descriptor).is_some()
}

#[inline]
pub(crate) fn string_descriptor() -> *mut c_void {
    zirk_rt_string_descriptor.as_ptr() as *mut c_void
}

#[inline]
fn weak_cell_ever_allocated() -> bool {
    unsafe { zirk_rt_weak_cell_ever_allocated != 0 }
}

#[inline]
unsafe fn get_weak_target(object: *mut c_void) -> *mut c_void {
    unsafe { *(header_word(object, WEAK_TARGET_WORD) as *mut *mut c_void) }
}

#[inline]
unsafe fn set_weak_target(object: *mut c_void, value: *mut c_void) {
    unsafe { *(header_word(object, WEAK_TARGET_WORD) as *mut *mut c_void) = value };
}

/// A function that visits every garbage-collection root in every live task's
/// frame chain, calling the supplied marker on each candidate object. The
/// executor registers one for the duration of a run (design D4). Returns how
/// many tasks there are.
pub(crate) type TaskRootWalker = fn(&mut dyn FnMut(*mut c_void)) -> usize;

#[repr(C)]
pub(crate) struct Frame {
    /// Address of an array of root addresses (design D2): element `i` is
    /// the address of a reference-typed slot (or one of its own
    /// reference-typed fields) — not the reference's value, which is why
    /// [`mark`] dereferences each entry once more to reach the candidate
    /// object. With a negative `count`, `roots` holds that many references
    /// itself, and the fields below were never written.
    pub(crate) roots: *mut *mut c_void,
    pub(crate) count: isize,
    /// Union roots are inspected by tag so their inactive alternatives are
    /// never treated as managed pointers. The backing array lives in the
    /// generated stack frame just like `roots` above.
    pub(crate) union_roots: *mut UnionRoot,
    pub(crate) union_count: usize,
}

impl Frame {
    /// The addresses of the places that hold its plain references.
    pub(crate) fn slots(&self) -> impl Iterator<Item = *mut c_void> + '_ {
        (0..self.count.unsigned_abs()).map(|index| {
            // SAFETY: `count` is how many entries `roots` has, and a frame in a
            // chain is that of a function that has not returned.
            unsafe {
                let entry = self.roots.add(index);
                if self.count < 0 { entry.cast() } else { *entry }
            }
        })
    }
}

/// A [`Frame`] in the stack of the generated function that links it, instead of
/// pushing it through a call.
#[repr(C)]
pub(crate) struct LinkedFrame {
    prev: *const LinkedFrame,
    frame: Frame,
}

// Generated code takes this layout from `heap_abi`.
const _: () = {
    use zirk_runtime_core::heap_abi as abi;
    const WORD: usize = size_of::<usize>();
    const AT: usize = std::mem::offset_of!(LinkedFrame, frame);
    assert!(std::mem::offset_of!(LinkedFrame, prev) == abi::LINKED_PREV as usize * WORD);
    assert!(AT + std::mem::offset_of!(Frame, roots) == abi::LINKED_ROOTS as usize * WORD);
    assert!(AT + std::mem::offset_of!(Frame, count) == abi::LINKED_COUNT as usize * WORD);
    assert!(
        AT + std::mem::offset_of!(Frame, union_roots) == abi::LINKED_UNION_ROOTS as usize * WORD
    );
    assert!(
        AT + std::mem::offset_of!(Frame, union_count) == abi::LINKED_UNION_COUNT as usize * WORD
    );
    assert!(size_of::<LinkedFrame>() == abi::LINKED_WORDS as usize * WORD);
};

/// The frames of one stack: those the runtime pushes, and the list generated
/// code links itself. Each is a stack of its own; a collection reads both.
pub(crate) struct FrameChain {
    pushed: Vec<Frame>,
    linked: *const LinkedFrame,
}

impl FrameChain {
    pub(crate) const fn new() -> Self {
        FrameChain {
            pushed: Vec::new(),
            linked: std::ptr::null(),
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Frame> {
        // SAFETY: a linked frame stays in its function's stack until that
        // function unlinks it, and its stack is not read while it runs.
        let linked = std::iter::successors(unsafe { self.linked.as_ref() }, |frame| unsafe {
            frame.prev.as_ref()
        });
        self.pushed.iter().chain(linked.map(|linked| &linked.frame))
    }

    /// Forgets every frame, when the stack they live in is gone.
    pub(crate) fn clear(&mut self) {
        self.pushed.clear();
        self.linked = std::ptr::null();
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }
}

/// One stack-resident tagged union and its static, compiler-emitted
/// alternative-to-reference-offset map.
#[repr(C)]
pub struct UnionRoot {
    pub base: *const u8,
    pub descriptor: *const usize,
    /// Optional nullable `present` byte. A null pointer means the root is a
    /// non-nullable union; a false byte makes the payload inaccessible.
    pub present: *const u8,
}

/// Most objects that one part of the global roots retains.
const MAX_GLOBAL_ROOTS: usize = 4_096;

/// Parts of the global roots. Creating a text or a value takes and releases
/// some of them, so threads that answer requests would meet at a single lock.
const ROOT_PARTS: usize = 32;

/// Some of the global roots, on cache lines that no other part has.
#[derive(Default)]
#[repr(align(128))]
struct RootPart(Mutex<Roots>);

#[derive(Default)]
struct Roots {
    /// How many it has given, so that no handle returns.
    given: u64,
    kept: HashMap<u64, usize, std::hash::BuildHasherDefault<AddressHasher>>,
}

static GLOBAL_ROOTS: std::sync::LazyLock<[RootPart; ROOT_PARTS]> =
    std::sync::LazyLock::new(Default::default);

fn lock_roots(part: &RootPart) -> std::sync::MutexGuard<'_, Roots> {
    (part.0.lock()).unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The part where this thread adds its roots.
fn own_root_part() -> usize {
    static THREADS: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        static PART: usize = THREADS.fetch_add(1, Ordering::Relaxed) % ROOT_PARTS;
    }
    // A thread that is ending has no part of its own any more.
    PART.try_with(|part| *part).unwrap_or(0)
}

/// Retains a managed object independently of the current generated stack
/// frame. Long-lived native callbacks must release the returned handle on
/// every completion and cancellation path.
///
/// # Safety
/// `value` must be null or a pointer value previously issued by this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_global_root_add(value: *mut c_void) -> u64 {
    if value.is_null() {
        return 0;
    }
    let part = own_root_part();
    let mut roots = lock_roots(&GLOBAL_ROOTS[part]);
    if roots.kept.len() >= MAX_GLOBAL_ROOTS {
        return 0;
    }
    roots.given += 1;
    // Any thread may release it, so it says where it is. Never zero.
    let handle = roots.given * ROOT_PARTS as u64 + part as u64;
    roots.kept.insert(handle, value as usize);
    handle
}

/// Releases a root previously registered with [`zirk_rt_global_root_add`].
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_global_root_remove(handle: u64) -> bool {
    let part = (handle % ROOT_PARTS as u64) as usize;
    (lock_roots(&GLOBAL_ROOTS[part]).kept.remove(&handle)).is_some()
}

thread_local! {
    /// The **bootstrap** pushed-frame stack: the root chain used before task 0
    /// exists (a compiled `main` prologue can allocate before the executor has
    /// finished wiring itself) and whenever no task is running. Once the
    /// executor is driving a task, [`ACTIVE_FRAMES`] points at *that task's*
    /// chain instead (`fase-5-executor-core` design D4).
    ///
    /// The runtime's own frames are a `Vec`; generated code links its frames
    /// into the list beside it (see [`FrameChain`]).
    static BOOTSTRAP_FRAMES: RefCell<FrameChain> = const { RefCell::new(FrameChain::new()) };

    /// The running task's frame chain, or null to fall back to
    /// [`BOOTSTRAP_FRAMES`]. Set by the executor around every
    /// `TaskContext::resume` to a `*mut FrameChain` living inside that task's
    /// (boxed, address-stable) control block.
    static ACTIVE_FRAMES: Cell<*mut FrameChain> = const { Cell::new(std::ptr::null_mut()) };

    /// When the executor is running, a function that visits the roots of
    /// *every live task's* frame chain (design D4). `mark` calls it in addition
    /// to the bootstrap chain.
    static TASK_ROOT_WALKER: Cell<Option<TaskRootWalker>> =
        const { Cell::new(None) };

    /// Identity of a non-coordinator thread in the published heap's mutator
    /// registry. The coordinator is identified by TASK_ROOT_WALKER instead.
    static MUTATOR_ID: Cell<Option<u64>> = const { Cell::new(None) };
}

/// The non-moving heap (`ADR-003`).
///
/// # Which heap
///
/// Before `parallel-cpu-regions` every allocation and collection happened on
/// the one executor thread, so this state was `thread_local!`. The worker pool
/// now allocates from other OS threads while running a `parallel` region, and
/// those allocations must land on the *same* list the executor's collector
/// sweeps.
///
/// So there are two heaps and [`with_heap`] picks between them:
///
/// - a **published** heap owned by the running [`crate::executor::Executor`]
///   (a boxed, address-stable [`HeapState`] behind a `Mutex`, its pointer in
///   [`PUBLISHED_HEAP`]) — used whenever an executor is running, by the
///   executor thread *and* by every `parallel` worker thread;
/// - a per-thread **bootstrap** heap ([`BOOTSTRAP_HEAP`]) — used before any
///   executor starts and by unit tests that allocate without one.
///
/// `crate::executor::Executor::run_with_root` holds a process-wide mutex for
/// its whole run and publishes its heap for the duration, so at most one
/// executor heap is ever live and a stop-the-world collection over it only
/// races the executor's own parked workers (`ADR-019` D4) — never another
/// executor.
mod heap {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicPtr, Ordering};
    use std::sync::{Mutex, MutexGuard};

    pub(super) struct HeapState {
        /// Bytes charged to live slots and large objects — compared against
        /// `threshold` before serving a new allocation (design D3).
        pub(super) live_bytes: usize,
        /// Bytes of live allocation allowed before a collection runs.
        /// Recomputed after each collection from what survived it.
        pub(super) threshold: usize,
        /// The configured floor `threshold` never drops below.
        pub(super) min_threshold: usize,
        /// What the last collection left.
        pub(super) survivors: usize,
        /// The tasks that there were in it.
        pub(super) tasks: usize,
        /// Stress mode: `threshold` stays at `min_threshold`, however much
        /// survives a collection.
        pub(super) fixed_threshold: bool,
        /// The blocks and large objects. Membership is checked before reading
        /// a candidate object's header.
        pub(super) space: super::AllocationSet,
    }

    impl HeapState {
        fn new() -> Self {
            HeapState {
                live_bytes: 0,
                threshold: super::default_threshold(),
                min_threshold: super::default_threshold(),
                survivors: 0,
                tasks: 0,
                fixed_threshold: super::stress_mode(),
                space: super::AllocationSet::default(),
            }
        }
    }

    /// A published executor heap. `Mutex` because several `parallel` worker
    /// threads register allocations onto it concurrently.
    pub(crate) struct PublishedHeap {
        pub(super) state: Mutex<HeapState>,
        /// What the page map calls this heap, to read without the lock.
        id: u64,
    }
    impl PublishedHeap {
        pub(crate) fn new() -> Box<Self> {
            let state = HeapState::new();
            Box::new(PublishedHeap {
                id: state.space.id(),
                state: Mutex::new(state),
            })
        }
    }

    static PUBLISHED_HEAP: AtomicPtr<PublishedHeap> = AtomicPtr::new(std::ptr::null_mut());

    thread_local! {
        static BOOTSTRAP_HEAP: RefCell<HeapState> = RefCell::new(HeapState::new());
        /// Whether *this* thread is part of the running executor's world — the
        /// executor thread itself, and a `parallel` worker while it runs a
        /// chunk. Only such threads allocate onto the published heap; every
        /// other thread (bootstrap, and unrelated threads in the unit-test
        /// binary) keeps using its own bootstrap heap. This is what stops a
        /// published heap from hijacking allocations it has nothing to do with.
        static IN_EXECUTOR_WORLD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Publishes `heap` as the current executor heap. Called by
    /// `Executor::run_with_root` under the process-wide GC-world mutex, so
    /// there is never a second publisher.
    pub(super) fn publish(heap: *mut PublishedHeap) {
        PUBLISHED_HEAP.store(heap, Ordering::Release);
    }

    pub(super) fn unpublish() {
        PUBLISHED_HEAP.store(std::ptr::null_mut(), Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn is_published_for_tests() -> bool {
        !PUBLISHED_HEAP.load(Ordering::Acquire).is_null()
    }

    /// Marks the calling thread as part of the executor's world for as long as
    /// the returned guard lives.
    pub(super) fn enter_world() -> WorldGuard {
        if !IN_EXECUTOR_WORLD.get() {
            // The runs held so far are of this thread's own heap.
            super::blocks::forget_runs();
        }
        let previous = IN_EXECUTOR_WORLD.replace(true);
        WorldGuard(previous)
    }

    pub(crate) struct WorldGuard(bool);
    impl Drop for WorldGuard {
        fn drop(&mut self) {
            if !self.0 {
                super::blocks::forget_runs();
            }
            IN_EXECUTOR_WORLD.with(|c| c.set(self.0));
        }
    }

    pub(crate) fn in_executor_world() -> bool {
        IN_EXECUTOR_WORLD.with(std::cell::Cell::get)
    }

    /// The id of the published heap, if that is this thread's current one.
    #[inline]
    pub(super) fn published_id() -> Option<u64> {
        // SAFETY: as in `with_heap`.
        in_executor_world().then(|| unsafe { (*PUBLISHED_HEAP.load(Ordering::Acquire)).id })
    }

    /// Runs `f` against whichever heap is current: the published executor heap
    /// if this thread is in the executor's world, else this thread's bootstrap
    /// heap.
    /// How often a thread asks for a held heap before it sleeps.
    const TRIES: usize = 500;

    /// Locks the heap, trying for a moment before the thread sleeps: it is held
    /// for less time than a thread takes to sleep and wake up.
    #[inline]
    fn lock_soon(state: &Mutex<HeapState>) -> MutexGuard<'_, HeapState> {
        if let Ok(held) = state.try_lock() {
            return held;
        }
        for _ in 0..TRIES {
            std::hint::spin_loop();
            if let Ok(held) = state.try_lock() {
                return held;
            }
        }
        state.lock().unwrap()
    }

    pub(super) fn with_heap<R>(f: impl FnOnce(&mut HeapState) -> R) -> R {
        if in_executor_world() {
            let published = PUBLISHED_HEAP.load(Ordering::Acquire);
            debug_assert!(
                !published.is_null(),
                "in executor world with no published heap"
            );
            // SAFETY: the pointer targets a boxed `PublishedHeap` kept alive by
            // the running `Executor` for its whole run; a thread only has
            // `IN_EXECUTOR_WORLD` set while that run is in progress. Concurrent
            // access is serialized by the inner `Mutex`.
            let heap: &PublishedHeap = unsafe { &*published };
            f(&mut lock_soon(&heap.state))
        } else {
            BOOTSTRAP_HEAP.with(|h| f(&mut h.borrow_mut()))
        }
    }
}

use heap::with_heap;
pub(crate) use heap::{WorldGuard, in_executor_world};

/// RAII guard: the calling thread is part of the running executor's world (uses
/// the published heap, may take the stop-the-world path) until it is dropped.
pub(crate) fn enter_executor_world() -> heap::WorldGuard {
    heap::enter_world()
}

/// Test-only: run `f` over what the current heap holds.
#[cfg(test)]
pub(crate) fn with_space_for_tests<R>(f: impl FnOnce(&AllocationSet) -> R) -> R {
    with_heap(|heap| f(&heap.space))
}

/// Current live-byte total.
#[cfg(test)]
fn live_bytes_total() -> usize {
    with_heap(|h| h.live_bytes)
}

/// The executor publishes its heap for the duration of a run — re-exported so
/// `crate::executor` can call it without reaching into `mod heap`.
pub(crate) fn publish_executor_heap(heap: *mut heap::PublishedHeap) {
    heap::publish(heap);
}
pub(crate) fn unpublish_executor_heap() {
    stw::dismiss_resting(blocks::empty_runs_of);
    heap::unpublish();
}
pub(crate) use heap::PublishedHeap;

/// Frees every allocation of `heap` — the executor calls this on its own heap
/// right after unpublishing it, at the end of a run, so a program does not leak
/// its whole live set until process exit (`ADR-003`'s bound is now met
/// eagerly). No marking: at end of run nothing is a root any more.
pub(crate) fn free_all(heap: &mut heap::PublishedHeap) {
    empty(heap.state.get_mut().unwrap());
}

/// Tears down and frees everything. Nothing is marked outside a collection, so
/// a sweep does it.
fn empty(heap: &mut heap::HeapState) {
    // No run of this thread may outlive the blocks it points into.
    blocks::forget_runs();
    let _ = sweep(&mut heap.space);
    heap.space.release_blocks();
    heap.live_bytes = 0;
}

/// Test-only: free every object of the heap and zero the totals.
#[cfg(test)]
fn heap_hard_reset() {
    with_heap(empty);
}

/// Test-only: pin the current heap's collection threshold.
#[cfg(test)]
fn set_threshold_bytes(bytes: usize) {
    with_heap(|heap| {
        heap.threshold = bytes.max(1);
        heap.min_threshold = bytes.max(1);
        heap.fixed_threshold = true;
    });
}

/// Test-only: restore the current heap's configured threshold policy.
#[cfg(test)]
fn reset_threshold() {
    with_heap(|heap| {
        heap.threshold = default_threshold();
        heap.min_threshold = default_threshold();
        heap.fixed_threshold = stress_mode();
    });
}

/// 1 MiB: generous enough that an ordinary short-lived program never
/// collects at all, small enough that a genuinely long-running one bounds
/// its own memory rather than growing forever, the way `memory.rs`'s old
/// "never frees" comment used to require the operating system to do at
/// process exit.
const DEFAULT_THRESHOLD_BYTES: usize = 1 << 20;

fn default_threshold() -> usize {
    std::env::var("ZIRK_GC_THRESHOLD")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_THRESHOLD_BYTES)
        .max(1)
}

/// `ZIRK_GC_STRESS` (any value but `0`) keeps the threshold at its configured
/// minimum, so a small `ZIRK_GC_THRESHOLD` collects at almost every allocation.
fn stress_mode() -> bool {
    std::env::var_os("ZIRK_GC_STRESS").is_some_and(|value| value != "0")
}

/// `ZIRK_GC_POISON` (any value but `0`) overwrites dead objects, so that a test
/// run fails at once on a reference that was not kept alive.
fn poison_mode() -> bool {
    static POISON: OnceLock<bool> = OnceLock::new();
    *POISON.get_or_init(|| std::env::var_os("ZIRK_GC_POISON").is_some_and(|value| value != "0"))
}

/// How many empty blocks a heap keeps after a collection: what the next cycle
/// can fill, so that it does not give blocks back only to ask for them again,
/// and never fewer than [`MIN_CACHED_BLOCKS`].
fn cached_blocks(threshold: usize, live: usize) -> usize {
    (threshold.saturating_sub(live) / blocks::BLOCK_BYTES).max(MIN_CACHED_BLOCKS)
}

const MIN_CACHED_BLOCKS: usize = 16;

/// The most a threshold exceeds twice the survivors by.
const MAX_EXTRA_HEADROOM: usize = 64 << 20;

/// A part of what the stack of a task takes already. With 4,000 tasks that
/// waited, a server stopped for 5 ms every 12 MB, and answered 8% more with half
/// as many stops.
const HEADROOM_PER_TASK: usize = 4 << 10;

/// The threshold that follows a collection which left `live` bytes: twice the
/// survivors, so the work spent marking them is amortized over at least as many
/// newly allocated bytes, and never below the configured minimum. A small heap,
/// which collects often for little memory, gets up to as much again, but never
/// more than [`MAX_EXTRA_HEADROOM`].
///
/// The roots of each of the `tasks` are visited too, wherever its stack is. With
/// thousands of them a collection takes long however little they keep, so each
/// one adds [`HEADROOM_PER_TASK`].
///
/// Where the `memory` is known, such as in a container, a heap does not plan to
/// pass a quarter of it while what it keeps leaves a quarter more to allocate: the
/// rest is for what is outside the heap.
#[must_use]
fn next_threshold(minimum: usize, live: usize, tasks: usize, memory: Option<usize>) -> usize {
    let doubled = live.saturating_mul(2);
    let planned = doubled
        .saturating_add(doubled.min(MAX_EXTRA_HEADROOM))
        .saturating_add(tasks.saturating_mul(HEADROOM_PER_TASK));
    let allowed = memory.map_or(usize::MAX, |memory| {
        (memory / 4).max(live.saturating_add(live / 4))
    });
    minimum.max(planned.min(allowed))
}

/// Makes the next collection come sooner when less memory is left for the heap
/// than when its threshold was set.
pub(crate) fn make_room() {
    if let Some(memory) = crate::machine_memory::for_heap() {
        make_room_in(memory);
    }
}

fn make_room_in(memory: usize) {
    with_heap(|heap| {
        if !heap.fixed_threshold {
            let minimum = minimum_for(heap.min_threshold, stw::participant_count());
            // From what the last one left, so that asking again and again does
            // not collect again until there is garbage.
            let wanted = next_threshold(minimum, heap.survivors, heap.tasks, Some(memory));
            heap.threshold = heap.threshold.min(wanted);
        }
    });
}

/// The floor of the threshold while `mutators` other threads allocate too. Each
/// collection stops them all, so what they may allocate between two grows with
/// how many they are, up to [`MOST_SHARES`] times the usual.
fn minimum_for(configured: usize, mutators: usize) -> usize {
    configured.saturating_mul((2 * mutators).clamp(1, MOST_SHARES))
}

const MOST_SHARES: usize = 16;

#[inline]
unsafe fn header_word(object: *mut c_void, word: usize) -> *mut usize {
    unsafe { (object as *mut usize).add(word) }
}

/// The size in `object`'s own header — [`crate::clone`]'s own read of "how
/// many bytes does this allocation occupy", exposed across the module boundary since the deep-clone
/// traversal needs it to size its own allocation identically (design D2).
///
/// # Safety
///
/// `object` must be a live, non-null allocation this collector produced.
pub(crate) unsafe fn object_size(object: *mut c_void) -> usize {
    match unsafe { *size_field(object) } {
        u32::MAX => with_heap(|heap| heap.space.large_size(object as usize))
            .expect("only a large object leaves its size out of its header"),
        size => size as usize,
    }
}

/// The header's own size: see [`blocks::OBJECT_SIZE`].
#[inline]
unsafe fn size_field(object: *mut c_void) -> *mut u32 {
    unsafe { object.byte_add(blocks::OBJECT_SIZE as usize) }.cast()
}

/// Writes the size of a fresh allocation into its header.
///
/// # Safety
///
/// `object` must be at least a header long.
#[inline]
pub(crate) unsafe fn write_size(object: *mut c_void, size: usize) {
    unsafe { *size_field(object) = u32::try_from(size).unwrap_or(u32::MAX) };
}

/// `object`'s own header descriptor word (word 0) — [`crate::clone`]'s own
/// read of "what class is this", needed both to copy into the fresh clone
/// and to find its [`gc_field_offsets`] table.
///
/// # Safety
///
/// `object` must be a live, non-null allocation this collector produced.
pub(crate) unsafe fn object_descriptor(object: *mut c_void) -> *mut c_void {
    unsafe { *(object as *mut *mut c_void) }
}

/// Checks exact-base membership without reading a candidate pointer's header.
/// Runtime handle ABIs use this before inspecting a managed object supplied by
/// generated code.
pub(crate) fn is_managed_allocation(object: *mut c_void) -> bool {
    !object.is_null() && with_heap(|heap| heap.space.contains(&(object as usize)))
}

/// [`is_managed_allocation`] for running code, which is what generated code
/// calls: the usual answer takes no lock, so threads do not wait for each other.
///
/// # Safety
///
/// The caller is neither parked at a safepoint nor in a blocked section.
#[inline]
pub(crate) unsafe fn is_managed_while_running(object: *mut c_void) -> bool {
    debug_assert!(
        MUTATOR_ID.get().is_none_or(|id| !stw::is_quiescent(id)),
        "a blocked mutator looked an object up without the lock"
    );
    // SAFETY: a collection waits for this thread, by the caller's promise, or
    // runs on it.
    heap::published_id().is_some_and(|heap| unsafe { blocks::holds_small(heap, object as usize) })
        || is_managed_allocation(object)
}

/// Reads a class descriptor's own GC-field-offset table
/// (`crates/zirk-codegen-llvm/src/emit.rs`'s descriptor-building loop,
/// design D6): the same descriptor `zirk_rt_check_cast` already reads,
/// with one more section appended past everything it stops at —
/// `[ ... existing sections ... | gc_field_count | gc_field_offset* ]`.
///
/// # Safety
///
/// `descriptor` must be one this compiler emitted (or null, in which case
/// an empty slice is returned — a `Value`/`Enum` field that is itself a
/// contract-typed null has nothing to walk).
pub(crate) unsafe fn gc_field_offsets<'a>(descriptor: *const c_void) -> &'a [usize] {
    if descriptor.is_null() {
        return &[];
    }
    unsafe {
        let words = descriptor as *const usize;
        let ancestor_count = *words.add(1);
        let contract_count_slot = 2 + ancestor_count;
        let contract_count = *words.add(contract_count_slot);
        let gc_count_slot = contract_count_slot + 1 + contract_count * 2;
        let gc_count = *words.add(gc_count_slot);
        std::slice::from_raw_parts(words.add(gc_count_slot + 1), gc_count)
    }
}

/// Reads compiler-emitted tag-dispatched union fields appended after a class
/// descriptor's declared field metadata. Each entry is `[value_offset,
/// union_descriptor, present_offset]`; `usize::MAX` means non-nullable.
pub(crate) unsafe fn gc_union_fields<'a>(descriptor: *const c_void) -> &'a [usize] {
    if descriptor.is_null() {
        return &[];
    }
    unsafe {
        let words = descriptor.cast::<usize>();
        // Runtime-owned opaque objects such as String use a shorter
        // descriptor whose first word is null. Generated class descriptors
        // always point to their method table, including an empty table.
        if *words == 0 {
            return &[];
        }
        let ancestor_count = *words.add(1);
        let contract_count_slot = 2 + ancestor_count;
        let contract_count = *words.add(contract_count_slot);
        let gc_count_slot = contract_count_slot + 1 + contract_count * 2;
        let gc_count = *words.add(gc_count_slot);
        let field_count_slot = gc_count_slot + 1 + gc_count;
        let field_count = *words.add(field_count_slot);
        let mut cursor = field_count_slot + 1;
        for _ in 0..field_count {
            let reference_count = *words.add(cursor + 5);
            cursor += 6 + reference_count;
        }
        let union_count = *words.add(cursor);
        std::slice::from_raw_parts(words.add(cursor + 1), union_count * 3)
    }
}

/// The union fields of one object, ready to be traced.
///
/// # Safety
/// `descriptor` must be the descriptor of the live object `object`.
pub(crate) unsafe fn object_union_roots<'a>(
    object: *mut c_void,
    descriptor: *const c_void,
) -> impl Iterator<Item = UnionRoot> + 'a {
    let union_fields = unsafe { gc_union_fields::<'a>(descriptor) };
    union_fields.chunks_exact(3).map(move |fields| {
        let present_offset = fields[2];
        UnionRoot {
            base: (object as usize + fields[0]) as *const u8,
            descriptor: fields[1] as *const usize,
            present: if present_offset == usize::MAX {
                std::ptr::null()
            } else {
                (object as usize + present_offset) as *const u8
            },
        }
    })
}

/// Pushes this function activation's shadow-stack frame (design D2) —
/// codegen calls this once at function entry, after every reference-typed
/// slot has been zero-initialized (design D5).
///
/// # Safety
///
/// `roots` must be null (when `count` is 0) or point to an array of
/// `count` addresses, each themselves pointing at a reference-typed slot
/// (or field) that outlives this frame — exactly what codegen builds. Must
/// be paired with exactly one [`zirk_rt_pop_frame`] before this activation
/// returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_push_frame(roots: *mut *mut c_void, count: i64) {
    with_active_frames(|frames| {
        frames.pushed.push(Frame {
            roots,
            count: count as isize,
            union_roots: std::ptr::null_mut(),
            union_count: 0,
        });
    });
}

/// Adds tag-dispatched union roots to the current shadow-stack frame.
///
/// # Safety
/// `roots` points to `count` valid [`UnionRoot`] entries whose base slots and
/// descriptors outlive the paired `zirk_rt_pop_frame`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_push_union_roots(roots: *mut UnionRoot, count: i64) {
    if count <= 0 {
        return;
    }
    with_active_frames(|frames| {
        let Some(frame) = frames.pushed.last_mut() else {
            crate::failure::fatal("internal error: union roots were pushed without a GC frame")
        };
        frame.union_roots = roots;
        frame.union_count = count as usize;
    });
}

/// Pops the shadow-stack frame [`zirk_rt_push_frame`] pushed — codegen calls
/// this immediately before every `Terminator::Return` lowers to `ret`
/// (design D2).
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_pop_frame() {
    with_active_frames(|frames| {
        frames.pushed.pop();
    });
}

/// Runs `f` on whichever frame chain is active on this thread: the running
/// task's ([`ACTIVE_FRAMES`]), or [`BOOTSTRAP_FRAMES`] when no task is.
fn with_active_frames<R>(f: impl FnOnce(&mut FrameChain) -> R) -> R {
    let active = ACTIVE_FRAMES.get();
    if active.is_null() {
        BOOTSTRAP_FRAMES.with(|frames| f(&mut frames.borrow_mut()))
    } else {
        // SAFETY: the executor points `ACTIVE_FRAMES` at a `FrameChain` inside a
        // boxed, address-stable `TaskControlBlock`, and clears it before that
        // box can be dropped. Single-threaded, so there is no concurrent access.
        f(unsafe { &mut *active })
    }
}

/// The executor calls this around each `TaskContext::resume`: a `*mut FrameChain`
/// into the running task's control block while it runs, null afterwards.
pub(crate) fn set_active_frames(frames: *mut FrameChain) {
    ACTIVE_FRAMES.set(frames);
    // SAFETY: only this thread writes its own.
    unsafe { (*blocks::thread_heap()).frame_head = linked_head() };
}

/// Where generated code on this thread links its frames.
pub(crate) fn linked_head() -> *mut *const LinkedFrame {
    let mut chain = ACTIVE_FRAMES.get();
    if chain.is_null() {
        chain = BOOTSTRAP_FRAMES.with(RefCell::as_ptr);
    }
    // SAFETY: both chains outlive what runs on them, and only the address of
    // the field is taken.
    unsafe { &raw mut (*chain).linked }
}

/// The executor registers a walker over every live task's frame chain for the
/// duration of its run, and clears it (null) on exit.
pub(crate) fn set_task_root_walker(walker: Option<TaskRootWalker>) {
    TASK_ROOT_WALKER.set(walker);
}

/// The stop-the-world safepoint protocol (`ADR-019` D4, `parallel-cpu-regions`
/// tasks 3.1–3.3), generalized to every registered mutator.
///
/// A collection in the published executor world is coordinated by the
/// executor. A gate-protected participant registry freezes admission/removal,
/// waits for each mutator to park or enter `InNative`, then scans every root
/// chain before reopening the gate. Bootstrap heaps still collect inline.
mod stw {
    use super::FrameChain;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Condvar, Mutex};

    /// A stop-the-world collection has been requested and not yet completed.
    /// Generated code reads it to skip the poll call.
    #[unsafe(export_name = "ZIRK_RT_STW_REQUESTED")]
    pub(super) static REQUESTED: AtomicBool = AtomicBool::new(false);
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    #[allow(dead_code)] // `InNative` is wired when the compiler enables managed FFI calls.
    enum ParticipantState {
        Running,
        Parked,
        InNative,
        /// As `InNative`, of a thread that waits for work with no roots. The
        /// end of the program removes it, which it learns when it resumes.
        Resting,
    }

    struct Participant {
        roots: *mut FrameChain,
        state: ParticipantState,
    }
    // Only the coordinator reads a root pointer, after all participants have
    // become quiescent. GATE serializes registration, transitions, and removal.
    unsafe impl Send for Participant {}

    /// Admission and participant identity/state share one lock. Counts alone
    /// cannot provide the stable root-chain set required by mark/sweep.
    struct Gate {
        next_id: u64,
        participants: HashMap<u64, Participant>,
    }
    static GATE: std::sync::LazyLock<Mutex<Gate>> = std::sync::LazyLock::new(|| {
        Mutex::new(Gate {
            next_id: 1,
            participants: HashMap::new(),
        })
    });
    static PARK_CV: Condvar = Condvar::new();
    static ALL_PARKED_CV: Condvar = Condvar::new();

    /// Reopens the mutator gate even if mark/sweep unwinds. Otherwise parked,
    /// native-returning, and unregistering participants can wait forever.
    struct CollectionRequestReset;

    impl Drop for CollectionRequestReset {
        fn drop(&mut self) {
            let _gate = GATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            REQUESTED.store(false, Ordering::SeqCst);
            PARK_CV.notify_all();
            ALL_PARKED_CV.notify_all();
        }
    }

    fn participant_mut(gate: &mut Gate, id: u64) -> &mut Participant {
        gate.participants
            .get_mut(&id)
            .unwrap_or_else(|| panic!("GC mutator {id} is not registered"))
    }

    pub(super) fn register(roots: *mut FrameChain) -> u64 {
        let mut gate = GATE.lock().unwrap();
        while REQUESTED.load(Ordering::SeqCst) {
            gate = PARK_CV.wait(gate).unwrap();
        }
        let id = gate.next_id;
        gate.next_id = gate.next_id.checked_add(1).expect("mutator id exhausted");
        let previous = gate.participants.insert(
            id,
            Participant {
                roots,
                state: ParticipantState::Running,
            },
        );
        debug_assert!(previous.is_none());
        id
    }

    pub(super) fn unregister(id: u64) {
        let mut gate = GATE.lock().unwrap();
        while REQUESTED.load(Ordering::SeqCst) {
            participant_mut(&mut gate, id).state = ParticipantState::Parked;
            ALL_PARKED_CV.notify_all();
            gate = PARK_CV.wait(gate).unwrap();
        }
        assert!(
            gate.participants.remove(&id).is_some(),
            "unregister called for unknown GC mutator {id}"
        );
    }

    /// Closes admission before waking the executor coordinator. The same
    /// mutex protects worker entry, so no participant can slip into the heap
    /// after the coordinator takes its parked-set snapshot.
    pub(super) fn request_collection() {
        let _gate = GATE.lock().unwrap();
        REQUESTED.store(true, Ordering::SeqCst);
        ALL_PARKED_CV.notify_all();
    }

    /// A worker parks here until the coordinator finishes the collection.
    pub(super) fn park(id: u64) {
        let mut generation = GATE.lock().unwrap();
        while REQUESTED.load(Ordering::SeqCst) {
            participant_mut(&mut generation, id).state = ParticipantState::Parked;
            ALL_PARKED_CV.notify_all();
            generation = PARK_CV.wait(generation).unwrap();
        }
        participant_mut(&mut generation, id).state = ParticipantState::Running;
    }

    #[allow(dead_code)] // Kept crate-private until FFI call sites carry the audited contract.
    pub(super) fn enter_native(id: u64) {
        enter(id, ParticipantState::InNative);
    }

    fn enter(id: u64, state: ParticipantState) {
        let mut gate = GATE.lock().unwrap();
        loop {
            if REQUESTED.load(Ordering::SeqCst) {
                participant_mut(&mut gate, id).state = ParticipantState::Parked;
                ALL_PARKED_CV.notify_all();
                gate = PARK_CV.wait(gate).unwrap();
            } else {
                participant_mut(&mut gate, id).state = state;
                return;
            }
        }
    }

    /// The mutator stops using the heap for a while, and stays registered.
    pub(super) fn rest(id: u64) {
        enter(id, ParticipantState::Resting);
    }

    /// Whether the mutator may use the heap again. It may not when the program
    /// whose heap it was ended meanwhile.
    pub(super) fn resume_from_rest(id: u64) -> bool {
        let mut gate = GATE.lock().unwrap();
        while REQUESTED.load(Ordering::SeqCst) {
            gate = PARK_CV.wait(gate).unwrap();
        }
        let Some(participant) = gate.participants.get_mut(&id) else {
            return false;
        };
        assert_eq!(participant.state, ParticipantState::Resting);
        participant.state = ParticipantState::Running;
        true
    }

    /// Removes the mutators that rest, and returns their ids. `retire` runs
    /// before any of them can resume.
    pub(super) fn dismiss_resting(retire: impl FnOnce(&[u64])) {
        let mut gate = GATE.lock().unwrap();
        let resting: Vec<u64> = gate
            .participants
            .extract_if(|_, participant| participant.state == ParticipantState::Resting)
            .map(|(id, _)| id)
            .collect();
        retire(&resting);
    }

    #[allow(dead_code)] // Kept crate-private until FFI call sites carry the audited contract.
    pub(super) fn resume_from_native(id: u64) {
        let mut gate = GATE.lock().unwrap();
        while REQUESTED.load(Ordering::SeqCst) {
            assert_eq!(
                participant_mut(&mut gate, id).state,
                ParticipantState::InNative,
                "only an InNative GC mutator may wait to resume"
            );
            gate = PARK_CV.wait(gate).unwrap();
        }
        assert_eq!(
            participant_mut(&mut gate, id).state,
            ParticipantState::InNative,
            "only an InNative GC mutator may resume"
        );
        participant_mut(&mut gate, id).state = ParticipantState::Running;
    }

    /// Whether mutator `id` is parked at a safepoint or in a blocked section.
    /// While a collection runs it can leave neither.
    pub(super) fn is_quiescent(id: u64) -> bool {
        GATE.lock()
            .unwrap()
            .participants
            .get(&id)
            .is_some_and(|participant| participant.state != ParticipantState::Running)
    }

    pub(super) fn has_participants() -> bool {
        !GATE.lock().unwrap().participants.is_empty()
    }

    /// The mutators that are at work, without those that rest.
    pub(super) fn participant_count() -> usize {
        let gate = GATE.lock().unwrap();
        (gate.participants.values())
            .filter(|participant| participant.state != ParticipantState::Resting)
            .count()
    }

    pub(super) fn participant_roots() -> Vec<*mut FrameChain> {
        let gate = GATE.lock().unwrap();
        debug_assert!(REQUESTED.load(Ordering::SeqCst));
        debug_assert!(
            gate.participants
                .values()
                .all(|participant| participant.state != ParticipantState::Running)
        );
        gate.participants
            .values()
            .map(|participant| participant.roots)
            .collect()
    }

    /// The executor thread coordinates one collection: wait for every active
    /// worker to park, run `collect`, then release them.
    pub(super) fn coordinate(collect: impl FnOnce()) {
        let reset_request = CollectionRequestReset;
        let mut gate = GATE.lock().unwrap();
        while gate
            .participants
            .values()
            .any(|participant| participant.state == ParticipantState::Running)
        {
            gate = ALL_PARKED_CV.wait(gate).unwrap();
        }
        drop(gate);

        // Admission, resume from native code, and unregistration remain closed
        // until the request is cleared, so both the set and roots stay stable.
        collect();

        drop(reset_request);
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::collector::{
            MUTATOR_ID, PublishedHeap, RestingMutator, enter_executor_world, free_all,
            is_live_for_tests, publish_executor_heap, unpublish_executor_heap,
        };
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Barrier, mpsc};

        #[test]
        fn coordinator_waits_for_active_worker_and_releases_it_after_collection() {
            let _guard = crate::collector::test_support::test_guard();
            let _gc_world = crate::executor::lock_gc_world_for_test();
            let mutator = super::super::register_managed_mutator();
            request_collection();

            let (collected_tx, collected_rx) = mpsc::channel();
            let coordinator = std::thread::spawn(move || {
                coordinate(|| collected_tx.send(()).unwrap());
            });

            park(mutator.id);
            collected_rx
                .recv_timeout(std::time::Duration::from_secs(1))
                .expect("coordinator must collect after the worker parks");
            coordinator.join().unwrap();
            drop(mutator);

            let gate = GATE.lock().unwrap();
            assert!(gate.participants.is_empty());
            assert!(!REQUESTED.load(Ordering::SeqCst));
        }

        #[test]
        fn a_resting_mutator_lets_collections_go_on_and_keeps_its_place() {
            let _guard = crate::collector::test_support::test_guard();
            let _gc_world = crate::executor::lock_gc_world_for_test();
            let resting = super::super::register_managed_mutator().rest();
            assert!(has_participants());
            assert_eq!(participant_count(), 0);

            request_collection();
            let mut collected = false;
            coordinate(|| collected = true);
            assert!(collected);

            let id = MUTATOR_ID.get();
            let mutator = resting.resume();
            assert_eq!(Some(mutator.id), id);
            assert_eq!(participant_count(), 1);
            drop(mutator.rest());
            assert!(!has_participants());
            assert_eq!(MUTATOR_ID.get(), None);
        }

        #[test]
        fn a_resting_mutator_joins_again_after_its_program_ends() {
            let _guard = crate::collector::test_support::test_guard();
            let _gc_world = crate::executor::lock_gc_world_for_test();
            let run = |heap: &mut PublishedHeap, rested: Option<RestingMutator>| {
                publish_executor_heap(heap);
                let mutator = match rested {
                    Some(rested) => rested.resume(),
                    None => super::super::register_managed_mutator(),
                };
                let object = crate::collector::allocate(32);
                assert!(is_live_for_tests(object));
                let id = mutator.id;
                let rested = mutator.rest();
                unpublish_executor_heap();
                assert!(!has_participants());
                free_all(heap);
                (id, rested)
            };
            let (first, rested) = run(&mut PublishedHeap::new(), None);
            let (second, rested) = run(&mut PublishedHeap::new(), Some(rested));
            assert_ne!(first, second);
            drop(rested);
            assert_eq!(MUTATOR_ID.get(), None);
        }

        #[test]
        fn admission_waits_until_collection_reopens_the_gate() {
            let _guard = crate::collector::test_support::test_guard();
            let _gc_world = crate::executor::lock_gc_world_for_test();
            request_collection();
            let collection_finished = std::sync::Arc::new(AtomicBool::new(false));
            let thread_finished = std::sync::Arc::clone(&collection_finished);
            let start = std::sync::Arc::new(Barrier::new(2));
            let thread_start = std::sync::Arc::clone(&start);
            let entrant = std::thread::spawn(move || {
                thread_start.wait();
                let mutator = super::super::register_managed_mutator();
                let collection_was_finished = thread_finished.load(Ordering::SeqCst);
                drop(mutator);
                collection_was_finished
            });

            start.wait();
            coordinate(|| collection_finished.store(true, Ordering::SeqCst));
            assert!(entrant.join().unwrap());

            let gate = GATE.lock().unwrap();
            assert!(gate.participants.is_empty());
            assert!(!REQUESTED.load(Ordering::SeqCst));
        }

        #[test]
        fn blocked_native_mutator_keeps_stable_roots_visible_to_collection() {
            let _guard = crate::collector::test_support::test_guard();
            let _gc_world = crate::executor::lock_gc_world_for_test();
            let mutator = super::super::register_managed_mutator();
            let mutator_id = mutator.id;
            let native = mutator.enter_blocking_native();
            request_collection();

            let (collected_tx, collected_rx) = mpsc::channel();
            let coordinator = std::thread::spawn(move || {
                coordinate(|| {
                    let roots = participant_roots();
                    assert_eq!(roots.len(), 1);
                    assert!(!roots[0].is_null());
                    let gate = GATE.lock().unwrap();
                    assert_eq!(
                        gate.participants[&mutator_id].state,
                        ParticipantState::InNative
                    );
                    collected_tx.send(()).unwrap();
                });
            });
            collected_rx
                .recv_timeout(std::time::Duration::from_secs(1))
                .expect("collection must finish while the mutator remains in native code");
            coordinator.join().unwrap();

            drop(native);
            drop(mutator);
            let gate = GATE.lock().unwrap();
            assert!(gate.participants.is_empty());
            assert!(!REQUESTED.load(Ordering::SeqCst));
        }

        #[test]
        fn unregister_waits_until_collection_stops_scanning_its_roots() {
            let _guard = crate::collector::test_support::test_guard();
            let _gc_world = crate::executor::lock_gc_world_for_test();
            let mutator = super::super::register_managed_mutator();
            request_collection();
            let collection_finished = std::sync::Arc::new(AtomicBool::new(false));
            let thread_finished = std::sync::Arc::clone(&collection_finished);
            let coordinator = std::thread::spawn(move || {
                coordinate(|| thread_finished.store(true, Ordering::SeqCst));
            });

            // Drop publishes the participant as quiescent, then remains
            // blocked until the coordinator has completed its root walk.
            drop(mutator);
            coordinator.join().unwrap();
            assert!(collection_finished.load(Ordering::SeqCst));
            assert!(GATE.lock().unwrap().participants.is_empty());
        }

        #[test]
        fn native_reentry_waits_until_collection_reopens_admission() {
            let _guard = crate::collector::test_support::test_guard();
            let _gc_world = crate::executor::lock_gc_world_for_test();
            let mutator = super::super::register_managed_mutator();
            let native = mutator.enter_blocking_native();
            request_collection();
            let collection_finished = std::sync::Arc::new(AtomicBool::new(false));
            let thread_finished = std::sync::Arc::clone(&collection_finished);
            let coordinator = std::thread::spawn(move || {
                coordinate(|| thread_finished.store(true, Ordering::SeqCst));
            });

            drop(native);
            assert!(collection_finished.load(Ordering::SeqCst));
            coordinator.join().unwrap();
            drop(mutator);
            assert!(GATE.lock().unwrap().participants.is_empty());
        }

        #[test]
        fn collection_unwind_reopens_gate_and_allows_native_cleanup() {
            let _guard = crate::collector::test_support::test_guard();
            let _gc_world = crate::executor::lock_gc_world_for_test();
            let mutator = super::super::register_managed_mutator();
            let native = mutator.enter_blocking_native();
            request_collection();

            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                coordinate(|| panic!("injected collector unwind"));
            }));
            assert!(result.is_err());
            assert!(!REQUESTED.load(Ordering::SeqCst));

            // Cleanup after a failed collection must restore Running so future
            // stop-the-world requests and unregister can make progress.
            drop(native);
            drop(mutator);
            assert!(GATE.lock().unwrap().participants.is_empty());
        }

        #[test]
        fn a_collection_by_another_thread_keeps_an_unfinished_clone() {
            let _guard = crate::collector::test_support::test_guard();
            let _gc_world = crate::executor::lock_gc_world_for_test();
            let mut heap = PublishedHeap::new();
            publish_executor_heap(&mut *heap as *mut _);
            let world = enter_executor_world();
            let descriptor = crate::collector::test_support::descriptor_with_fields_for_tests(&[
                crate::collector::HEADER_BYTES,
            ]);
            let descriptor_addr = descriptor.as_ptr() as usize;
            let (ready_tx, ready_rx) = mpsc::channel();
            let finished = std::sync::Arc::new(AtomicBool::new(false));
            let thread_finished = std::sync::Arc::clone(&finished);
            let worker = std::thread::spawn(move || {
                let mutator = super::super::register_managed_mutator();
                let new_link = |next: *mut c_void| unsafe {
                    let object = crate::collector::test_support::synthetic_object_for_tests(
                        descriptor_addr as *const c_void,
                        8,
                    );
                    *((object as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void) =
                        next;
                    object
                };
                let mut source = new_link(new_link(new_link(std::ptr::null_mut())));
                let mut roots = [(&raw mut source).cast::<c_void>()];
                unsafe { crate::collector::zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
                crate::collector::set_threshold_for_tests(1);
                ready_tx.send(()).unwrap();
                // Every allocation of the clone parks here until the other
                // thread has collected.
                let mut cloned = unsafe { crate::clone::zirk_rt_clone(source) };
                let mut chain = Vec::new();
                while !cloned.is_null() {
                    chain.push(cloned as usize);
                    assert!(is_live_for_tests(cloned));
                    cloned = unsafe {
                        *((cloned as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void)
                    };
                }
                crate::collector::zirk_rt_pop_frame();
                thread_finished.store(true, Ordering::SeqCst);
                drop(mutator);
                chain.len()
            });

            ready_rx.recv().unwrap();
            while !finished.load(Ordering::SeqCst) && !worker.is_finished() {
                if REQUESTED.load(Ordering::SeqCst) {
                    coordinate(crate::collector::collect_stw);
                }
                std::thread::yield_now();
            }
            assert_eq!(worker.join().unwrap(), 3);

            unpublish_executor_heap();
            free_all(&mut heap);
            drop(world);
        }

        #[test]
        fn collection_preserves_object_rooted_by_registered_native_thread() {
            let _guard = crate::collector::test_support::test_guard();
            let _gc_world = crate::executor::lock_gc_world_for_test();
            let mut heap = PublishedHeap::new();
            publish_executor_heap(&mut *heap as *mut _);
            let world = enter_executor_world();
            let descriptor = crate::collector::test_support::descriptor_with_fields_for_tests(&[]);
            let descriptor_addr = descriptor.as_ptr() as usize;
            let (ready_tx, ready_rx) = mpsc::channel();
            let (resume_tx, resume_rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let mutator = super::super::register_managed_mutator();
                let object = unsafe {
                    crate::collector::test_support::synthetic_object_for_tests(
                        descriptor_addr as *const c_void,
                        0,
                    )
                };
                let mut slot = object;
                let mut roots = [&mut slot as *mut *mut c_void as *mut c_void];
                unsafe { crate::collector::zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
                let native = mutator.enter_blocking_native();
                ready_tx.send(object as usize).unwrap();
                resume_rx.recv().unwrap();
                drop(native);
                crate::collector::zirk_rt_pop_frame();
                drop(mutator);
                object as usize
            });

            let object_addr = ready_rx.recv().unwrap();
            request_collection();
            coordinate(crate::collector::collect_stw);
            resume_tx.send(()).unwrap();
            worker.join().unwrap();
            assert!(is_live_for_tests(object_addr as *mut c_void));

            unpublish_executor_heap();
            free_all(&mut heap);
            drop(world);
            assert!(GATE.lock().unwrap().participants.is_empty());
        }
    }
}

#[cfg(test)]
pub(crate) fn shutdown_snapshot_for_tests() -> (bool, usize) {
    (heap::is_published_for_tests(), stw::participant_count())
}

/// Scoped registration for a non-coordinator thread that can access the
/// executor's published heap. Its shadow-frame chain remains registered until
/// it has stopped using the heap and any in-flight collection has completed.
pub(crate) struct MutatorRegistration {
    id: u64,
    exists: bool,
    _world: WorldGuard,
    // Registration is tied to TLS roots and executor-world state; moving the
    // guard to a different OS thread would unregister/clear the wrong chain.
    _thread_bound: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl MutatorRegistration {
    /// Temporarily leave managed execution around a blocking native call.
    /// While this guard is live, the native call must not touch managed values
    /// or call back into Zirk/runtime code; the stable shadow frames remain
    /// visible to the collector.
    #[allow(dead_code)] // No source/IR path may use this until FFI effects are enforced.
    pub(crate) fn enter_blocking_native(&self) -> BlockingNativeGuard {
        enter_blocking_native(self.id)
    }

    /// Lets collections go on without this thread, which must have no managed
    /// value, until [`RestingMutator::resume`]. It keeps its place in the heap,
    /// so the next piece of work does not have to ask for everything again.
    pub(crate) fn rest(self) -> RestingMutator {
        BOOTSTRAP_FRAMES.with(|frames| debug_assert!(frames.borrow().iter().next().is_none()));
        stw::rest(self.id);
        RestingMutator(Some(self))
    }
}

/// A registered thread between two pieces of managed work.
pub(crate) struct RestingMutator(Option<MutatorRegistration>);

impl RestingMutator {
    /// The registration again, or a new one if that program has ended.
    pub(crate) fn resume(mut self) -> MutatorRegistration {
        let registration = self.0.take().expect("it is taken once");
        if stw::resume_from_rest(registration.id) {
            return registration;
        }
        registration.forget();
        register_managed_mutator()
    }
}

impl Drop for RestingMutator {
    fn drop(&mut self) {
        if let Some(registration) = self.0.take()
            && !stw::resume_from_rest(registration.id)
        {
            registration.forget();
        }
    }
}

impl MutatorRegistration {
    /// Drops what the thread keeps of a registration that no longer exists.
    fn forget(mut self) {
        self.exists = false;
    }
}

impl Drop for MutatorRegistration {
    fn drop(&mut self) {
        if self.exists {
            // While still registered and running: no collection is under way.
            blocks::forget_runs();
            stw::unregister(self.id);
        }
        MUTATOR_ID.set(None);
        BOOTSTRAP_FRAMES.with(|frames| frames.borrow_mut().clear());
    }
}

/// RAII transition for a native call that cannot execute compiler safepoints.
#[allow(dead_code)] // Constructed by the future managed-FFI lowering.
pub(crate) struct BlockingNativeGuard {
    mutator_id: u64,
}

impl Drop for BlockingNativeGuard {
    fn drop(&mut self) {
        stw::resume_from_native(self.mutator_id);
    }
}

fn enter_blocking_native(mutator_id: u64) -> BlockingNativeGuard {
    stw::enter_native(mutator_id);
    BlockingNativeGuard { mutator_id }
}

/// Enters the collector's stable native state for a blocking runtime wait on a
/// registered managed worker. The caller must not access managed values while
/// the guard is live; dropping it resumes only after any active collection.
pub(crate) fn enter_blocking_native_current() -> Option<BlockingNativeGuard> {
    MUTATOR_ID.get().map(enter_blocking_native)
}

/// Whether the current thread is a registered non-coordinator managed worker.
pub(crate) fn is_registered_managed_worker() -> bool {
    MUTATOR_ID.get().is_some()
}

pub(crate) fn register_managed_mutator() -> MutatorRegistration {
    assert!(
        MUTATOR_ID.get().is_none(),
        "mutator already registered on this thread"
    );
    let world = enter_executor_world();
    // Runs taken before this thread was a mutator are not known to be one's.
    blocks::forget_runs();
    let roots = BOOTSTRAP_FRAMES.with(|frames| frames.as_ptr());
    let id = stw::register(roots);
    MUTATOR_ID.set(Some(id));
    MutatorRegistration {
        id,
        exists: true,
        _world: world,
        _thread_bound: std::marker::PhantomData,
    }
}

/// Drops shadow-frame entries only after generated code has fully unwound and
/// its stack slots are no longer valid. Call this before the next safepoint in
/// a native wrapper that catches an unwind from managed execution.
pub(crate) fn clear_unwound_mutator_roots() {
    assert!(
        MUTATOR_ID.get().is_some(),
        "mutator roots require registration"
    );
    BOOTSTRAP_FRAMES.with(|frames| frames.borrow_mut().clear());
}

/// Whether a multi-threaded `parallel` region is running right now — the
/// condition under which a threshold crossing defers to a safepoint instead of
/// collecting inline (`ADR-019` D4). False whenever the pool is size 1 or no
/// region is active.
fn executor_has_concurrent_mutators() -> bool {
    // Bootstrap heaps remain thread-local. Threads that join the published
    // heap use one registry regardless of whether they came from `parallel`
    // or a managed native-thread API.
    in_executor_world() && (crate::pool::pool_is_multithreaded() || stw::has_participants())
}

/// Whether this is the cooperative-executor thread (the only thread that may
/// coordinate a collection, since it alone can enumerate task roots).
fn on_executor_thread() -> bool {
    TASK_ROOT_WALKER.get().is_some()
}

/// Runs a collection if serving an allocation of `incoming` bytes would
/// cross the configured threshold (design D3) — called by
/// [`crate::memory::zirk_rt_alloc`] before it allocates anything.
///
/// While another registered mutator can access the published heap, this
/// raises [`stw::REQUESTED`] and cooperates at a [`safepoint_poll`] instead of
/// collecting inline: every participant must be quiescent and its roots
/// published before mark/sweep begins.
pub(crate) fn maybe_collect(incoming: usize) {
    if with_heap(|heap| heap.live_bytes + incoming > heap.threshold) {
        collect_or_wait();
    }
}

/// Collects now, or takes part in a collection with the other threads.
fn collect_or_wait() {
    if executor_has_concurrent_mutators() {
        stw::request_collection();
        crate::executor::notify_pool_event();
        safepoint_poll();
    } else {
        collect();
    }
    crate::machine_memory::give_back();
}

/// A safepoint: called at every `parallel` loop back-edge, after each region
/// chunk, and by the executor at its next scheduling turn. A registered
/// mutator parks; the executor thread coordinates the collection.
#[inline]
pub(crate) fn safepoint_poll() {
    if !stw::REQUESTED.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    if on_executor_thread() {
        stw::coordinate(collect_stw);
    } else {
        let id = MUTATOR_ID
            .get()
            .expect("only a registered executor mutator may park for stop-the-world");
        stw::park(id);
    }
}

/// Returns `size` zeroed bytes, `size` at least [`HEADER_BYTES`], with the size
/// word written. May collect first.
pub(crate) fn allocate(size: usize) -> *mut c_void {
    allocate_cleared(size, size)
}

/// [`allocate`] for a caller that writes everything after the header itself,
/// before anything can read the object: only the header is zeroed.
pub(crate) fn allocate_unset(size: usize) -> *mut c_void {
    allocate_cleared(size, HEADER_BYTES)
}

#[inline]
fn allocate_cleared(size: usize, cleared: usize) -> *mut c_void {
    let object = match blocks::class_of(size) {
        Some(class) => loop {
            if let Some(slot) = blocks::bump(class) {
                // SAFETY: the slot is new and has room for `size` bytes.
                unsafe { clear(slot, cleared) };
                break slot as *mut c_void;
            }
            refill(class);
        },
        None => {
            maybe_collect(size);
            count_objects(1);
            with_heap(|heap| {
                heap.live_bytes += size;
                heap.space.allocate_large(size)
            })
        }
    };
    // SAFETY: the object is at least a header long.
    unsafe { write_size(object, size) };
    object
}

/// [`allocate`] when it takes no collection: a slot of this thread's run, or
/// nothing when the run is used up or `size` has no class. This is not a
/// safepoint, so what the caller read before it still holds after.
pub(crate) fn allocate_from_run(size: usize) -> Option<*mut c_void> {
    from_run_cleared(size, size)
}

/// [`allocate_from_run`] with only the header zeroed, as [`allocate_unset`].
pub(crate) fn allocate_unset_from_run(size: usize) -> Option<*mut c_void> {
    from_run_cleared(size, HEADER_BYTES)
}

#[inline]
fn from_run_cleared(size: usize, cleared: usize) -> Option<*mut c_void> {
    let slot = blocks::bump(blocks::class_of(size)?)?;
    let object = slot as *mut c_void;
    // SAFETY: the slot is new, and at least a header long.
    unsafe {
        clear(slot, cleared);
        write_size(object, size);
    }
    Some(object)
}

/// Zeroes the first `size` bytes of a slot, rounded up to a granule, which a
/// slot always has room for. Most objects are small, and for those a few stores
/// cost less than a call.
///
/// # Safety
///
/// `slot` must be a slot of a class for `size` that nothing uses yet.
#[inline]
unsafe fn clear(slot: usize, size: usize) {
    const GRANULE: usize = blocks::CLASS_GRANULE;
    let start = slot as *mut [u64; 2];
    let granules = size.div_ceil(GRANULE).max(1);
    // SAFETY: every granule written is inside the slot.
    unsafe {
        if granules > 4 {
            start.write_bytes(0, granules);
            return;
        }
        // The ends first, and between them the two that may be left.
        start.write([0; 2]);
        start.add(granules - 1).write([0; 2]);
        if granules > 2 {
            start.add(1).write([0; 2]);
            start.add(granules - 2).write([0; 2]);
        }
    }
}

/// Takes a new run of `class` for this thread, collecting first if its first
/// slot would cross the threshold. The run never charges more than what is left
/// under the threshold, beyond that one slot.
#[cold]
fn refill(class: usize) {
    // A collection writes the runs of a blocked mutator, so one must not
    // allocate. Only this slow path checks: the inline one takes no lock.
    debug_assert!(
        MUTATOR_ID.get().is_none_or(|id| !stw::is_quiescent(id)),
        "a mutator allocated while blocked"
    );
    let take = |heap: &mut heap::HeapState| {
        let budget = heap.threshold.saturating_sub(heap.live_bytes);
        heap.live_bytes += blocks::take_run(&mut heap.space, class, budget, MUTATOR_ID.get());
    };
    // Threads that allocate at once meet at this lock, so it is taken once.
    let taken = with_heap(|heap| {
        let fits = heap.live_bytes + blocks::CLASS_SIZES[class] <= heap.threshold;
        if fits {
            take(heap);
        }
        fits
    });
    if !taken {
        collect_or_wait();
        with_heap(take);
    }
}

/// Stores a fresh object's descriptor, recording the teardown that objects of
/// this kind owe when they die. The runtime's own objects get theirs here;
/// generated code writes a class descriptor, which owes none.
///
/// # Safety
///
/// `object` must be a fresh allocation of this thread's heap.
pub(crate) unsafe fn set_descriptor(object: *mut c_void, descriptor: *mut c_void) {
    unsafe { *(object as *mut *mut c_void) = descriptor };
    if owes_teardown(descriptor) {
        // SAFETY: the thread that has just allocated the object is running.
        let noted = heap::published_id()
            .is_some_and(|heap| unsafe { blocks::set_small_teardown(heap, object as usize) });
        if !noted {
            with_heap(|heap| heap.space.set_teardown(object as usize));
        }
    }
}

/// How to release what an object of this kind holds outside the heap.
fn native_drop(descriptor: *mut c_void) -> Option<unsafe fn(*mut c_void)> {
    let is = |other: *mut c_void| std::ptr::eq(descriptor, other);
    Some(match () {
        () if is(crate::channel::channel_descriptor()) => crate::channel::drop_body,
        () if is(gc_mutex::descriptor()) => gc_mutex::drop_object,
        () if is(crate::list::list_descriptor()) => crate::list::drop_body,
        () if is(crate::map::map_descriptor()) => crate::map::drop_body,
        () if is(crate::object::object_descriptor()) => crate::object::drop_object_body,
        () if is(crate::object::dynamic_value_descriptor()) => {
            crate::object::drop_dynamic_value_body
        }
        () if is(crate::set::set_descriptor()) => crate::set::drop_body,
        () if is(crate::deque::deque_descriptor()) => crate::deque::drop_body,
        () if is(crate::priority_queue::priority_queue_descriptor()) => {
            crate::priority_queue::drop_body
        }
        () => return None,
    })
}

fn owes_teardown(descriptor: *mut c_void) -> bool {
    native_drop(descriptor).is_some()
        || (DYNAMIC_DESCRIPTORS_LEN.load(Ordering::Relaxed) != 0
            && DYNAMIC_DESCRIPTORS
                .get_or_init(Mutex::default)
                .lock()
                .expect("dynamic descriptor registry poisoned")
                .contains_key(&(descriptor as usize)))
}

/// Releases what a dead object holds outside the heap.
///
/// # Safety
///
/// `object` must be a dead object of the heap being swept, not freed yet.
unsafe fn teardown(object: *mut c_void) {
    let descriptor = unsafe { object_descriptor(object) };
    let drop = native_drop(descriptor);
    unsafe { release_dynamic_descriptor(descriptor) };
    if let Some(drop) = drop {
        unsafe { drop(object) };
    }
}

/// The alignment every collector allocation actually uses: always exactly
/// [`GC_ALIGN`], regardless of `requested` — not `requested.max(GC_ALIGN)`.
/// Slot sizes are multiples of it and a large object's `Layout` uses it, so no
/// alignment is recorded per object. `GC_ALIGN` (16 bytes) already covers every
/// alignment this compiler's own types can demand (see its own doc comment);
/// the debug assertion is what would catch it the day that stops being true,
/// instead of silently under-aligning.
pub(crate) fn allocation_align(requested: usize) -> usize {
    debug_assert!(
        requested <= GC_ALIGN,
        "a type needs {requested}-byte alignment, wider than the collector's fixed {GC_ALIGN}-byte floor"
    );
    GC_ALIGN
}

/// A single-threaded / bootstrap collection: only this thread runs Zirk code,
/// so only this thread's roots are walked.
fn collect() {
    collect_with(false);
}

/// A stop-the-world collection, run by the executor after every registered
/// mutator is parked or in the stable native-call state.
fn collect_stw() {
    collect_with(true);
}

fn collect_with(walk_mutator_chains: bool) {
    if std::env::var_os("ZIRK_GC_TRACE").is_some() {
        eprintln!("[zirk-gc] collection");
    }
    // One lock on the current heap for the whole collection. Every other
    // registered thread is parked or in the stable native-call state, so no
    // participant mutates the list or object headers during mark/sweep.
    with_heap(|heap| {
        blocks::retire_all(&mut heap.space, stw::is_quiescent);
        let (weak_cells, tasks) = mark(walk_mutator_chains, &heap.space);
        clear_dead_weak_cells(&heap.space, &weak_cells);
        heap.live_bytes = sweep(&mut heap.space);
        heap.survivors = heap.live_bytes;
        heap.tasks = tasks;
        if !heap.fixed_threshold {
            let minimum = minimum_for(heap.min_threshold, stw::participant_count());
            heap.threshold = next_threshold(
                minimum,
                heap.live_bytes,
                tasks,
                crate::machine_memory::for_heap(),
            );
        }
        heap.space
            .release_empty(cached_blocks(heap.threshold, heap.live_bytes));
    });
}

/// Marks everything reachable. Returns the live WeakCells, and how many tasks
/// there are.
fn mark(walk_mutator_chains: bool, allocations: &AllocationSet) -> (Vec<*mut c_void>, usize) {
    let mut weak_cells = Vec::new();
    let mut tasks = 0;
    let pending = std::cell::RefCell::new(Vec::new());
    let mut enqueue = |object| enqueue_candidate(&pending, allocations, object);

    crate::exceptions::visit_pending(&mut enqueue);
    crate::journal::mark_saved(&mut enqueue);

    // The bootstrap chain (roots held before task 0, or with no task running).
    BOOTSTRAP_FRAMES.with(|frames| {
        for frame in frames.borrow().iter() {
            mark_frame_roots(frame, &mut enqueue);
        }
    });

    // Long-lived native callbacks have no live generated stack activation to
    // own their captures. Their explicit handles are bounded and removed by
    // the runtime when the callback completes or is canceled.
    for part in GLOBAL_ROOTS.iter() {
        for value in lock_roots(part).kept.values() {
            enqueue(*value as *mut c_void);
        }
    }

    // Every registered non-coordinator mutator's chain. During stop-the-world
    // all are parked or inside an explicitly quiescent native call, and both
    // admission and unregistration remain closed.
    if walk_mutator_chains {
        for chain in stw::participant_roots() {
            let frames = unsafe { &*chain };
            for frame in frames.iter() {
                mark_frame_roots(frame, &mut enqueue);
            }
        }
    }

    // Every live task's chain (design D4) — including the one running right now
    // (whose chain `ACTIVE_FRAMES` also points at); marking is idempotent, so
    // visiting it twice is harmless.
    if let Some(walker) = TASK_ROOT_WALKER.get() {
        tasks = walker(&mut enqueue);
    }

    let mark_references = |object: *mut c_void, offsets: &[usize]| {
        for &offset in offsets {
            // SAFETY: the offsets of an object's own class are inside it.
            let child = unsafe { *((object as usize + offset) as *mut *mut c_void) };
            if allocations.mark_field(child as usize) {
                push_pending(&pending, child);
            }
        }
    };
    // The class traced last, when its reference fields are all it holds. Most
    // objects are of the same class as the one before, and need no other
    // question. Nothing is registered or added while the world is stopped.
    let mut plain: (*mut c_void, &[usize]) = (std::ptr::null_mut(), &[]);
    let added_properties = crate::object::any_class_properties();

    let mut visited_exception_edges = HashSet::new();
    loop {
        loop {
            let object = { pending.borrow_mut().pop() };
            let Some(object) = object else { break };
            let descriptor = unsafe { *(object as *mut *mut c_void) };
            if descriptor == plain.0 && !descriptor.is_null() {
                mark_plain(object, plain, &mut pending.borrow_mut(), allocations);
                continue;
            }
            unsafe { crate::array::mark_union_entries(object, descriptor, &mut enqueue) };

            // WeakCell is a live object but its target is deliberately weak.
            if std::ptr::eq(descriptor, weak_cell_descriptor()) {
                weak_cells.push(object);
                continue;
            }
            if std::ptr::eq(descriptor, crate::channel::channel_descriptor()) {
                unsafe { crate::channel::mark_queued(object, &mut enqueue) };
                continue;
            }
            if std::ptr::eq(descriptor, crate::list::list_descriptor()) {
                unsafe { crate::list::mark_union_entries(object, allocations, &mut enqueue) };
                continue;
            }
            if std::ptr::eq(descriptor, gc_mutex::descriptor()) {
                unsafe { gc_mutex::mark_payload(object, &mut enqueue) };
                continue;
            }
            if std::ptr::eq(descriptor, crate::map::map_descriptor()) {
                unsafe { crate::map::mark_entries(object, allocations, &mut enqueue) };
                continue;
            }
            if std::ptr::eq(descriptor, crate::object::object_descriptor()) {
                unsafe { crate::object::mark_properties(object, allocations, &mut enqueue) };
                continue;
            }
            if std::ptr::eq(descriptor, crate::object::dynamic_value_descriptor()) {
                unsafe { crate::object::mark_dynamic_value(object, allocations, &mut enqueue) };
                continue;
            }
            if std::ptr::eq(descriptor, crate::set::set_descriptor()) {
                unsafe { crate::set::mark_entries(object, allocations, &mut enqueue) };
                continue;
            }
            if std::ptr::eq(descriptor, crate::deque::deque_descriptor()) {
                unsafe { crate::deque::mark_entries(object, allocations, &mut enqueue) };
                continue;
            }
            if std::ptr::eq(
                descriptor,
                crate::priority_queue::priority_queue_descriptor(),
            ) {
                unsafe { crate::priority_queue::mark_entries(object, allocations, &mut enqueue) };
                continue;
            }
            // Class instances use their fixed generated layout for declared
            // fields and an object sidecar for properties added through an
            // `Object` view. Trace that sidecar alongside the class fields.
            unsafe { crate::object::mark_properties(object, allocations, &mut enqueue) };
            let offsets = unsafe { gc_field_offsets(descriptor as *const c_void) };
            mark_references(object, offsets);
            if !added_properties
                && unsafe { gc_union_fields(descriptor) }.is_empty()
                && !crate::array::has_union_elements(descriptor)
            {
                plain = (descriptor, offsets);
                continue;
            }
            for root in unsafe { object_union_roots(object, descriptor as *const c_void) } {
                mark_union_root(&root, &mut enqueue);
            }
        }

        let mut added_exception_edge = false;
        crate::exceptions::visit_owned_edges(|owner, edge| {
            if allocations.is_marked(owner as usize)
                && visited_exception_edges.insert((owner as usize, edge as usize))
            {
                enqueue_candidate(&pending, allocations, edge);
                added_exception_edge = true;
            }
        });
        if pending.borrow().is_empty() && !added_exception_edge {
            break;
        }
    }
    (weak_cells, tasks)
}

/// Marks what `object` refers to, and goes on with what it queued for as long as
/// it is of the same class. The references of the class are all it holds.
#[inline]
fn mark_plain(
    mut object: *mut c_void,
    (descriptor, offsets): (*mut c_void, &[usize]),
    pending: &mut Vec<*mut c_void>,
    allocations: &AllocationSet,
) {
    loop {
        if pending.try_reserve(offsets.len()).is_err() {
            crate::failure::zirk_rt_allocation_failed();
        }
        for &offset in offsets {
            // SAFETY: the offsets of an object's own class are inside it.
            let child = unsafe { *((object as usize + offset) as *mut *mut c_void) };
            if allocations.mark_field(child as usize) {
                pending.push(child);
            }
        }
        // SAFETY: only objects are queued.
        match pending.pop_if(|next| unsafe { object_descriptor(*next) } == descriptor) {
            Some(next) => object = next,
            None => return,
        }
    }
}

/// Marks everything one shadow-stack frame holds: its reference slots and the
/// active alternative of each of its union slots.
pub(crate) fn mark_frame_roots(frame: &Frame, enqueue: &mut dyn FnMut(*mut c_void)) {
    if frame.count < 0 {
        for index in 0..frame.count.unsigned_abs() {
            enqueue(unsafe { *frame.roots.add(index) });
        }
        return;
    }
    for index in 0..frame.count as usize {
        let root_addr = unsafe { *frame.roots.add(index) };
        if !root_addr.is_null() {
            let object = unsafe { *(root_addr as *mut *mut c_void) };
            enqueue(object);
        }
    }
    for index in 0..frame.union_count {
        let root = unsafe { &*frame.union_roots.add(index) };
        mark_union_root(root, enqueue);
    }
}

pub(crate) fn mark_union_root(root: &UnionRoot, enqueue: &mut dyn FnMut(*mut c_void)) {
    visit_union_references(root, &mut |slot| enqueue(unsafe { *slot }));
}

/// Calls `visit` with the address of every reference slot the union's active
/// alternative holds, including those of unions nested inside it.
pub(crate) fn visit_union_references(root: &UnionRoot, visit: &mut dyn FnMut(*mut *mut c_void)) {
    if root.base.is_null() || root.descriptor.is_null() {
        crate::failure::fatal("internal error: a union GC root has missing metadata");
    }
    if !root.present.is_null() && unsafe { *root.present } == 0 {
        return;
    }
    let descriptor = root.descriptor;
    let alternative_count = unsafe { *descriptor };
    if !(2..=256).contains(&alternative_count) {
        crate::failure::fatal("internal error: a union GC descriptor has an invalid tag count");
    }
    let tag = unsafe { *(root.base.cast::<u32>()) } as usize;
    if tag >= alternative_count {
        crate::failure::zirk_rt_invalid_union_tag();
    }
    let mut cursor = 1usize;
    for alternative in 0..alternative_count {
        let reference_count = unsafe { *descriptor.add(cursor) };
        cursor += 1;
        if reference_count > 4096 {
            crate::failure::fatal("internal error: a union GC descriptor has too many references");
        }
        for _ in 0..reference_count {
            let offset = unsafe { *descriptor.add(cursor) };
            cursor += 1;
            if alternative == tag {
                visit(unsafe { root.base.add(offset).cast_mut().cast::<*mut c_void>() });
            }
        }
        let nested_count = unsafe { *descriptor.add(cursor) };
        cursor += 1;
        if nested_count > 4096 {
            crate::failure::fatal(
                "internal error: a union GC descriptor has too many nested unions",
            );
        }
        for _ in 0..nested_count {
            let offset = unsafe { *descriptor.add(cursor) };
            let nested_descriptor = unsafe { *descriptor.add(cursor + 1) } as *const usize;
            let present_offset = unsafe { *descriptor.add(cursor + 2) };
            let guard_count = unsafe { *descriptor.add(cursor + 3) };
            cursor += 4;
            if guard_count > 64 {
                crate::failure::fatal(
                    "internal error: a union GC descriptor has too many enum guards",
                );
            }
            let guards_start = cursor;
            cursor = cursor.saturating_add(guard_count.saturating_mul(2));
            if alternative != tag {
                continue;
            }
            let mut enum_path_matches = true;
            for guard in 0..guard_count {
                let tag_offset = unsafe { *descriptor.add(guards_start + guard * 2) };
                let expected_tag = unsafe { *descriptor.add(guards_start + guard * 2 + 1) };
                let actual_tag = unsafe { *root.base.add(tag_offset).cast::<u32>() } as usize;
                if actual_tag != expected_tag {
                    enum_path_matches = false;
                    break;
                }
            }
            if enum_path_matches {
                let nested_root = UnionRoot {
                    base: unsafe { root.base.add(offset) },
                    descriptor: nested_descriptor,
                    present: if present_offset == u64::MAX as usize {
                        std::ptr::null()
                    } else {
                        unsafe { root.base.add(present_offset) }
                    },
                };
                visit_union_references(&nested_root, visit);
            }
        }
    }
}

fn enqueue_candidate(
    pending: &std::cell::RefCell<Vec<*mut c_void>>,
    allocations: &AllocationSet,
    object: *mut c_void,
) {
    if allocations.mark(object as usize) {
        push_pending(pending, object);
    }
}

/// Queues a marked object to have what it refers to marked.
#[inline]
fn push_pending(pending: &std::cell::RefCell<Vec<*mut c_void>>, object: *mut c_void) {
    let mut pending = pending.borrow_mut();
    if pending.try_reserve(1).is_err() {
        crate::failure::zirk_rt_allocation_failed();
    }
    pending.push(object);
}

/// Nulls every live WeakCell's target field whose referent turns out to be
/// unreachable after [`mark`] — strictly before [`sweep`] frees that
/// referent's storage (`fase-4e-weak`, design D3): `.upgrade()`/`.is_alive`
/// must never observe reclaimed memory, by construction, not by a race
/// against `dealloc`.
///
/// The cells are those the mark traced; the walk is skipped entirely when no
/// `Weak<T>` has ever been allocated in the running program.
fn clear_dead_weak_cells(space: &AllocationSet, cells: &[*mut c_void]) {
    if !weak_cell_ever_allocated() {
        return;
    }

    #[cfg(test)]
    tests::note_clear_dead_weak_cells_ran();

    for &cell in cells {
        let target = unsafe { get_weak_target(cell) };
        if !target.is_null() && !space.is_marked(target as usize) {
            unsafe { set_weak_target(cell, std::ptr::null_mut()) };
        }
    }
}

/// Frees what is not marked and returns the bytes that stay allocated.
fn sweep(space: &mut AllocationSet) -> usize {
    // Before anything is freed, so that no address is reused while a side
    // table still speaks of the object that had it.
    crate::exceptions::drop_dead_owners(|owner| space.is_dead(owner));
    crate::object::drop_dead_owners(|owner| space.is_dead(owner));
    space.sweep(
        poison_mode(),
        |object| unsafe { teardown(object) },
        |object| {
            let descriptor = unsafe { object_descriptor(object) };
            assert!(
                !owes_teardown(descriptor),
                "a dead object owes a teardown that was never recorded"
            );
        },
    )
}

/// Test-only support for `crate::clone`'s own synthetic-object tests
/// (`fase-4e-clone`) — thin `pub(crate)` wrappers around this module's own
/// private test helpers below, since a sibling module's `#[cfg(test)]` code
/// cannot reach into `mod tests`' private items directly.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// The one process-wide lock every collector-touching test holds for its
    /// whole body. The heap list, the live-byte total and the WeakCell
    /// "ever allocated" flag are all process-global now (`ADR-019` made the
    /// heap process-wide), and libtest runs `#[test]`s across worker threads,
    /// so `collector`'s own tests and `crate::clone`'s synthetic-object tests
    /// must serialize against the *same* mutex.
    pub(crate) static TEST_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[must_use = "hold the guard for the whole test body"]
    pub(crate) fn test_guard() -> std::sync::MutexGuard<'static, ()> {
        TEST_GUARD.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Reports whether any registered native mutator remains after a managed
    /// worker has joined and the runtime has shut its worker pool down.
    pub(crate) fn has_registered_participants_for_tests() -> bool {
        stw::has_participants()
    }

    /// See `mod tests`' own `synthetic_object` — identical shape, exposed
    /// across the module boundary. `extra_bytes` is in bytes, not fields.
    pub(crate) unsafe fn synthetic_object_for_tests(
        descriptor: *const c_void,
        extra_bytes: usize,
    ) -> *mut c_void {
        let object = allocate(HEADER_BYTES + extra_bytes);
        unsafe { set_descriptor(object, descriptor as *mut c_void) };
        object
    }

    /// See `mod tests`' own `descriptor_with_fields`.
    pub(crate) fn descriptor_with_fields_for_tests(field_offsets: &[usize]) -> Vec<usize> {
        let mut words = vec![0usize, 0, 0, field_offsets.len()];
        words.extend_from_slice(field_offsets);
        // Runtime object descriptors now append declared-field metadata
        // after the collector reference paths. These synthetic descriptors
        // have no language fields or union fields, so terminate both tables.
        words.push(0);
        words.push(0);
        words
    }

    /// Sets this thread's own collection threshold (bytes) — the same
    /// mechanism `ZIRK_GC_THRESHOLD` configures for a real compiled
    /// program, set directly here so a test can force a collection without
    /// depending on process environment variables.
    pub(crate) fn set_threshold_for_tests(bytes: usize) {
        set_threshold_bytes(bytes);
    }

    pub(crate) fn collect_for_tests() {
        collect();
    }

    pub(crate) fn is_live_for_tests(object: *mut c_void) -> bool {
        blocks::forget_runs();
        with_heap(|heap| heap.space.contains(&(object as usize)))
    }

    /// Resets every piece of this thread's own collector state to a fresh
    /// start — everything `mod tests`' own `reset_state` resets except the
    /// process-global WeakCell flag/guard, which `crate::clone`'s own tests
    /// never touch (they hold no descriptor `crate::collector::mark_object`
    /// would ever recognize as a WeakCell sentinel).
    pub(crate) fn reset_state_for_tests() {
        BOOTSTRAP_FRAMES.with(|f| f.borrow_mut().clear());
        ACTIVE_FRAMES.set(std::ptr::null_mut());
        for part in GLOBAL_ROOTS.iter() {
            lock_roots(part).kept.clear();
        }
        crate::object::reset_class_properties_for_tests();
        heap_hard_reset();
        reset_threshold();
    }
}
#[cfg(test)]
pub(crate) use test_support::{
    collect_for_tests, descriptor_with_fields_for_tests, is_live_for_tests, reset_state_for_tests,
    set_threshold_for_tests, synthetic_object_for_tests,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn union_gc_root_visits_only_the_active_alternatives_references() {
        let mut storage = [0usize; 2];
        storage[1] = 0x1234;
        let descriptor = [2usize, 0, 0, 1, std::mem::size_of::<usize>(), 0];
        let mut root = UnionRoot {
            base: storage.as_ptr().cast(),
            descriptor: descriptor.as_ptr(),
            present: std::ptr::null(),
        };
        let frame = Frame {
            roots: std::ptr::null_mut(),
            count: 0,
            union_roots: &mut root,
            union_count: 1,
        };

        // Pointer-shaped bytes in the inactive reference alternative must
        // not be visited when the scalar alternative is selected.
        let mut visited = Vec::new();
        mark_frame_roots(&frame, &mut |candidate| visited.push(candidate as usize));
        assert!(visited.is_empty());

        unsafe { std::ptr::write(root.base.cast::<u32>() as *mut u32, 1) };
        visited.clear();
        mark_frame_roots(&frame, &mut |candidate| visited.push(candidate as usize));
        assert_eq!(visited, [0x1234]);
    }

    #[test]
    fn nested_union_gc_root_recursively_traces_only_the_active_reference() {
        let mut storage = [0usize; 3];
        let inner_descriptor = [2usize, 0, 0, 1, 8, 0];
        let outer_descriptor = [
            2usize,
            0,
            1,
            8,
            inner_descriptor.as_ptr() as usize,
            usize::MAX,
            0,
            0,
            0,
        ];
        let bytes = storage.as_mut_ptr().cast::<u8>();
        unsafe {
            bytes.cast::<u32>().write(0);
            bytes.add(8).cast::<u32>().write(1);
            bytes.add(16).cast::<usize>().write(0x1234);
        }
        let root = UnionRoot {
            base: bytes,
            descriptor: outer_descriptor.as_ptr(),
            present: std::ptr::null(),
        };
        let mut visited = Vec::new();
        mark_union_root(&root, &mut |candidate| visited.push(candidate as usize));
        assert_eq!(visited, [0x1234]);

        // Switching the nested tag to the scalar case leaves the pointer-like
        // payload bytes inactive, so recursion must not report them.
        unsafe { bytes.add(8).cast::<u32>().write(0) };
        visited.clear();
        mark_union_root(&root, &mut |candidate| visited.push(candidate as usize));
        assert!(visited.is_empty());
    }

    #[test]
    fn enum_nested_union_is_traced_only_for_its_active_variant() {
        let mut storage = [0usize; 4];
        let inner_descriptor = [2usize, 0, 0, 1, 8, 0];
        // Alternative zero contains an enum payload at byte 8. Its union is
        // at byte 16 and may only be followed when the enum discriminant at
        // byte 8 selects variant one.
        let outer_descriptor = [
            2usize,
            0,
            1,
            16,
            inner_descriptor.as_ptr() as usize,
            usize::MAX,
            1,
            8,
            1,
            0,
            0,
        ];
        let bytes = storage.as_mut_ptr().cast::<u8>();
        unsafe {
            bytes.cast::<u32>().write(0); // outer union alternative
            bytes.add(8).cast::<u32>().write(0); // inactive enum variant
            bytes.add(16).cast::<u32>().write(1); // nested union pointer alternative
            bytes.add(24).cast::<usize>().write(0x1234);
        }
        let root = UnionRoot {
            base: bytes,
            descriptor: outer_descriptor.as_ptr(),
            present: std::ptr::null(),
        };
        let mut visited = Vec::new();
        mark_union_root(&root, &mut |candidate| visited.push(candidate as usize));
        assert!(
            visited.is_empty(),
            "inactive enum payload must not be followed"
        );

        unsafe { bytes.add(8).cast::<u32>().write(1) };
        mark_union_root(&root, &mut |candidate| visited.push(candidate as usize));
        assert_eq!(visited, [0x1234]);
    }

    #[test]
    fn absent_nullable_nested_union_skips_its_tag_and_present_value_is_traced() {
        let mut storage = [0usize; 4];
        let inner_descriptor = [2usize, 0, 0, 1, 8, 0];
        let outer_descriptor = [
            2usize,
            0,
            1,
            16,
            inner_descriptor.as_ptr() as usize,
            8,
            0,
            0,
            0,
        ];
        let bytes = storage.as_mut_ptr().cast::<u8>();
        unsafe {
            bytes.cast::<u32>().write(0);
            bytes.add(8).write(0); // absent
            bytes.add(16).cast::<u32>().write(u32::MAX); // invalid but absent
            bytes.add(24).cast::<usize>().write(0x5678);
        }
        let root = UnionRoot {
            base: bytes,
            descriptor: outer_descriptor.as_ptr(),
            present: std::ptr::null(),
        };
        let mut visited = Vec::new();
        mark_union_root(&root, &mut |candidate| visited.push(candidate as usize));
        assert!(visited.is_empty());

        unsafe {
            bytes.add(8).write(1);
            bytes.add(16).cast::<u32>().write(1);
        }
        mark_union_root(&root, &mut |candidate| visited.push(candidate as usize));
        assert_eq!(visited, [0x5678]);
    }

    #[test]
    fn absent_nullable_union_root_does_not_inspect_its_payload_tag() {
        let storage = [2usize, 0x1234]; // Invalid tag, but payload is absent.
        let descriptor = [2usize, 0, 0, 0, 0];
        let present = 0u8;
        let root = UnionRoot {
            base: storage.as_ptr().cast(),
            descriptor: descriptor.as_ptr(),
            present: &present,
        };
        let frame = Frame {
            roots: std::ptr::null_mut(),
            count: 0,
            union_roots: &root as *const UnionRoot as *mut UnionRoot,
            union_count: 1,
        };
        let mut visited = Vec::new();

        mark_frame_roots(&frame, &mut |candidate| visited.push(candidate as usize));

        assert!(visited.is_empty());
    }

    #[test]
    fn union_gc_root_rejects_invalid_tag_before_reading_payload() {
        const CHILD: &str = "ZIRK_TEST_INVALID_UNION_GC_TAG_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let storage = [2usize, 0x1234]; // Tag 2 is outside this two-way union.
            let descriptor = [2usize, 0, 0, 0, 0];
            let root = UnionRoot {
                base: storage.as_ptr().cast(),
                descriptor: descriptor.as_ptr(),
                present: std::ptr::null(),
            };
            let frame = Frame {
                roots: std::ptr::null_mut(),
                count: 0,
                union_roots: &root as *const UnionRoot as *mut UnionRoot,
                union_count: 1,
            };
            mark_frame_roots(&frame, &mut |_| panic!("invalid tag read a payload"));
            panic!("invalid union tag was accepted");
        }

        let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .arg("--exact")
            .arg("collector::tests::union_gc_root_rejects_invalid_tag_before_reading_payload")
            .arg("--nocapture")
            .env(CHILD, "1")
            .output()
            .expect("run corrupt GC tag in a subprocess");

        assert_eq!(output.status.code(), Some(70));
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("a tagged union contains an invalid alternative tag"),
            "unexpected diagnostic: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn nested_union_gc_root_rejects_invalid_active_tag_before_reading_payload() {
        const CHILD: &str = "ZIRK_TEST_INVALID_NESTED_UNION_GC_TAG_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let mut storage = [0usize; 3];
            let inner_descriptor = [2usize, 0, 0, 1, 8, 0];
            let outer_descriptor = [
                2usize,
                0,
                1,
                8,
                inner_descriptor.as_ptr() as usize,
                usize::MAX,
                0,
                0,
                0,
            ];
            let bytes = storage.as_mut_ptr().cast::<u8>();
            unsafe {
                bytes.cast::<u32>().write(0);
                bytes.add(8).cast::<u32>().write(2);
            }
            let root = UnionRoot {
                base: bytes,
                descriptor: outer_descriptor.as_ptr(),
                present: std::ptr::null(),
            };
            mark_union_root(&root, &mut |_| panic!("invalid nested tag read a payload"));
            panic!("invalid nested union tag was accepted");
        }

        let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .arg("--exact")
            .arg("collector::tests::nested_union_gc_root_rejects_invalid_active_tag_before_reading_payload")
            .arg("--nocapture")
            .env(CHILD, "1")
            .output()
            .expect("run corrupt nested GC tag in a subprocess");
        assert_eq!(output.status.code(), Some(70));
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("a tagged union contains an invalid alternative tag"),
            "unexpected diagnostic: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn invalid_gc_candidate_is_rejected_before_header_access() {
        let _guard = test_support::test_guard();
        reset_state_for_tests();
        let mut invalid = 0x1234usize as *mut c_void;
        let mut roots = [&mut invalid as *mut *mut c_void as *mut c_void];
        unsafe { zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(collect));
        zirk_rt_pop_frame();
        assert!(
            result.is_ok(),
            "invalid candidates must be skipped without dereferencing them"
        );
        reset_state_for_tests();
    }

    #[test]
    fn stale_gc_candidate_is_rejected_after_its_allocation_is_swept() {
        let _guard = test_support::test_guard();
        reset_state_for_tests();
        let descriptor = descriptor_with_fields(&[]);
        let stale = unsafe { synthetic_object(descriptor.as_ptr().cast(), 0) };
        collect();
        assert!(!test_support::is_live_for_tests(stale));
        let mut candidate = stale;
        let mut roots = [&mut candidate as *mut *mut c_void as *mut c_void];
        unsafe { zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(collect));
        zirk_rt_pop_frame();
        assert!(
            result.is_ok(),
            "stale candidates must be skipped without dereferencing them"
        );
        reset_state_for_tests();
    }

    #[test]
    fn explicit_global_root_retains_a_managed_value_until_removed() {
        let _guard = test_support::test_guard();
        reset_state_for_tests();
        let descriptor = descriptor_with_fields(&[]);
        let object = unsafe { synthetic_object(descriptor.as_ptr().cast(), 0) };
        let handle = unsafe { zirk_rt_global_root_add(object) };
        assert_ne!(handle, 0);

        collect();
        assert!(test_support::is_live_for_tests(object));
        assert!(zirk_rt_global_root_remove(handle));
        assert!(!zirk_rt_global_root_remove(handle));
        collect();
        assert!(!test_support::is_live_for_tests(object));
        reset_state_for_tests();
    }

    #[test]
    fn iterative_marking_handles_a_deep_reference_chain() {
        let _guard = test_support::test_guard();
        reset_state_for_tests();
        const DEPTH: usize = 25_000;
        let descriptor = descriptor_with_fields(&[HEADER_BYTES]);
        let mut objects = Vec::with_capacity(DEPTH);
        for _ in 0..DEPTH {
            objects.push(unsafe {
                synthetic_object(descriptor.as_ptr().cast(), std::mem::size_of::<usize>())
            });
        }
        for pair in objects.windows(2) {
            unsafe { *((pair[0] as *mut u8).add(HEADER_BYTES) as *mut *mut c_void) = pair[1] };
        }
        let root = objects[0];
        let mut root_slot = root;
        let mut roots = [&mut root_slot as *mut *mut c_void as *mut c_void];
        unsafe { zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        collect();
        assert!(
            objects
                .iter()
                .all(|&object| test_support::is_live_for_tests(object))
        );
        zirk_rt_pop_frame();
        collect();
        assert!(
            objects
                .iter()
                .all(|&object| !test_support::is_live_for_tests(object))
        );
        reset_state_for_tests();
    }

    #[test]
    fn typed_map_keys_and_set_elements_trace_nested_reference_slots() {
        let _guard = test_support::test_guard();
        reset_state_for_tests();
        const WORD: usize = std::mem::size_of::<usize>();
        test_support::set_threshold_for_tests(usize::MAX / 2);

        let map_child = crate::string::alloc_owned("typed-map-key-child");
        let set_child = crate::string::alloc_owned("typed-set-element-child");
        let key_offsets = [WORD];
        let map = unsafe {
            crate::map::zirk_rt_map_new_with_layout(
                key_offsets.as_ptr(),
                key_offsets.len(),
                2 * WORD,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                false,
                WORD,
            )
        };
        let key = [17usize, map_child as usize];
        let value = 23usize;
        unsafe {
            crate::map::zirk_rt_map_set_typed(
                map,
                key.as_ptr().cast(),
                std::mem::size_of_val(&key),
                (&value as *const usize).cast(),
                WORD,
            );
        }

        let set = unsafe {
            crate::set::zirk_rt_set_new_with_layout(
                key_offsets.as_ptr(),
                key_offsets.len(),
                2 * WORD,
                false,
            )
        };
        let element = [31usize, set_child as usize];
        unsafe {
            crate::set::zirk_rt_set_add_typed(
                set,
                element.as_ptr().cast(),
                std::mem::size_of_val(&element),
            );
        }

        let mut root_values = [map, set];
        let mut roots: Vec<*mut c_void> = root_values
            .iter_mut()
            .map(|root| (root as *mut *mut c_void).cast())
            .collect();
        unsafe { zirk_rt_push_frame(roots.as_mut_ptr(), roots.len() as i64) };
        test_support::collect_for_tests();
        assert!(test_support::is_live_for_tests(map_child));
        assert!(test_support::is_live_for_tests(set_child));

        assert_eq!(
            unsafe {
                crate::map::zirk_rt_map_remove_typed(
                    map,
                    key.as_ptr().cast(),
                    std::mem::size_of_val(&key),
                )
            },
            1
        );
        assert_eq!(
            unsafe {
                crate::set::zirk_rt_set_remove_typed(
                    set,
                    element.as_ptr().cast(),
                    std::mem::size_of_val(&element),
                )
            },
            1
        );
        test_support::collect_for_tests();
        assert!(!test_support::is_live_for_tests(map_child));
        assert!(!test_support::is_live_for_tests(set_child));

        zirk_rt_pop_frame();
        reset_state_for_tests();
    }

    #[test]
    fn priority_queue_traces_and_releases_string_elements() {
        let _guard = test_support::test_guard();
        reset_state_for_tests();
        test_support::set_threshold_for_tests(usize::MAX / 2);
        let child = crate::string::alloc_owned("priority-queue-child");
        let offsets = [0_usize];
        let queue = unsafe {
            crate::priority_queue::zirk_rt_priority_queue_new_with_layout(
                std::mem::size_of::<usize>(),
                offsets.as_ptr(),
                offsets.len(),
                crate::priority_queue::PriorityOrder::String as i32,
            )
        };
        assert_eq!(
            unsafe {
                crate::priority_queue::zirk_rt_priority_queue_enqueue(
                    queue,
                    (&child as *const *mut c_void).cast(),
                )
            },
            0
        );
        let mut root = queue;
        let mut roots = [(&mut root as *mut *mut c_void).cast()];
        unsafe { zirk_rt_push_frame(roots.as_mut_ptr(), roots.len() as i64) };
        test_support::collect_for_tests();
        assert!(test_support::is_live_for_tests(child));

        let mut output = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                crate::priority_queue::zirk_rt_priority_queue_dequeue(
                    queue,
                    (&mut output as *mut *mut c_void).cast(),
                )
            },
            1
        );
        test_support::collect_for_tests();
        assert!(!test_support::is_live_for_tests(child));
        zirk_rt_pop_frame();
        reset_state_for_tests();
    }

    #[test]
    fn deque_traces_reference_elements_and_releases_edges_on_pop() {
        let _guard = test_support::test_guard();
        reset_state_for_tests();
        let word = std::mem::size_of::<usize>();
        test_support::set_threshold_for_tests(usize::MAX / 2);
        let child = crate::string::alloc_owned("deque-child");
        let offset = [0usize];
        let deque = unsafe {
            crate::deque::zirk_rt_deque_new_with_layout(word, offset.as_ptr(), offset.len())
        };
        assert_eq!(
            unsafe {
                crate::deque::zirk_rt_deque_push_back(deque, (&child as *const *mut c_void).cast())
            },
            0
        );
        let mut deque_root = deque;
        let mut roots = [&mut deque_root as *mut *mut c_void as *mut c_void];
        unsafe { zirk_rt_push_frame(roots.as_mut_ptr(), roots.len() as i64) };
        test_support::collect_for_tests();
        assert!(test_support::is_live_for_tests(child));

        let mut popped: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                crate::deque::zirk_rt_deque_pop_back(
                    deque,
                    (&mut popped as *mut *mut c_void).cast(),
                )
            },
            1
        );
        assert_eq!(popped, child);
        test_support::collect_for_tests();
        assert!(!test_support::is_live_for_tests(child));

        zirk_rt_pop_frame();
        reset_state_for_tests();
    }

    #[test]
    fn failed_map_and_set_insertions_do_not_change_gc_edges() {
        let _guard = test_support::test_guard();
        reset_state_for_tests();
        test_support::set_threshold_for_tests(usize::MAX / 2);
        let word = std::mem::size_of::<usize>();
        let reference_offsets = [0usize];

        let retained_map_value = crate::string::alloc_owned("retained-map-value");
        let rejected_map_value = crate::string::alloc_owned("rejected-map-value");
        let map = unsafe {
            crate::map::zirk_rt_map_new_with_layout(
                std::ptr::null(),
                0,
                word,
                std::ptr::null(),
                0,
                reference_offsets.as_ptr(),
                reference_offsets.len(),
                std::ptr::null(),
                0,
                false,
                word,
            )
        };
        let first_key = 1usize;
        let second_key = 2usize;
        assert_eq!(
            unsafe {
                crate::map::zirk_rt_map_set_typed(
                    map,
                    (&first_key as *const usize).cast(),
                    word,
                    (&retained_map_value as *const *mut c_void).cast(),
                    word,
                )
            },
            0
        );
        crate::ordered::fail_next_insert_reservation_for_tests();
        assert_eq!(
            unsafe {
                crate::map::zirk_rt_map_set_typed(
                    map,
                    (&second_key as *const usize).cast(),
                    word,
                    (&rejected_map_value as *const *mut c_void).cast(),
                    word,
                )
            },
            2
        );

        let retained_set_value = crate::string::alloc_owned("retained-set-value");
        let rejected_set_value = crate::string::alloc_owned("rejected-set-value");
        let set = unsafe {
            crate::set::zirk_rt_set_new_with_layout(
                reference_offsets.as_ptr(),
                reference_offsets.len(),
                word,
                false,
            )
        };
        assert_eq!(
            unsafe {
                crate::set::zirk_rt_set_add_typed(
                    set,
                    (&retained_set_value as *const *mut c_void).cast(),
                    word,
                )
            },
            1
        );
        crate::ordered::fail_next_insert_reservation_for_tests();
        assert_eq!(
            unsafe {
                crate::set::zirk_rt_set_add_typed(
                    set,
                    (&rejected_set_value as *const *mut c_void).cast(),
                    word,
                )
            },
            2
        );

        let mut roots = [map, set];
        let mut root_slots: Vec<*mut c_void> = roots
            .iter_mut()
            .map(|root| (root as *mut *mut c_void).cast())
            .collect();
        unsafe { zirk_rt_push_frame(root_slots.as_mut_ptr(), root_slots.len() as i64) };
        assert_eq!(crate::map::zirk_rt_map_length(map), 1);
        assert_eq!(crate::set::zirk_rt_set_length(set), 1);
        test_support::collect_for_tests();
        assert!(test_support::is_live_for_tests(retained_map_value));
        assert!(test_support::is_live_for_tests(retained_set_value));
        assert!(!test_support::is_live_for_tests(rejected_map_value));
        assert!(!test_support::is_live_for_tests(rejected_set_value));
        zirk_rt_pop_frame();
        reset_state_for_tests();
    }

    #[test]
    fn map_replacement_and_map_set_removal_update_managed_gc_edges() {
        let _guard = test_support::test_guard();
        reset_state_for_tests();
        test_support::set_threshold_for_tests(usize::MAX / 2);
        let word = std::mem::size_of::<usize>();
        let reference_offsets = [0usize];
        let map = unsafe {
            crate::map::zirk_rt_map_new_with_layout(
                reference_offsets.as_ptr(),
                reference_offsets.len(),
                word,
                std::ptr::null(),
                0,
                reference_offsets.as_ptr(),
                reference_offsets.len(),
                std::ptr::null(),
                0,
                false,
                word,
            )
        };
        let set = unsafe {
            crate::set::zirk_rt_set_new_with_layout(
                reference_offsets.as_ptr(),
                reference_offsets.len(),
                word,
                false,
            )
        };
        let key = crate::string::alloc_owned("gc-map-key");
        let old_map_value = crate::string::alloc_owned("gc-map-old-value");
        let removed_set_element = crate::string::alloc_owned("gc-set-removed-element");

        assert_eq!(
            unsafe {
                crate::map::zirk_rt_map_set_typed(
                    map,
                    (&key as *const *mut c_void).cast(),
                    word,
                    (&old_map_value as *const *mut c_void).cast(),
                    word,
                )
            },
            0
        );
        assert_eq!(
            unsafe {
                crate::set::zirk_rt_set_add_typed(
                    set,
                    (&removed_set_element as *const *mut c_void).cast(),
                    word,
                )
            },
            1
        );
        let mut roots = [map, set];
        let mut root_slots: Vec<*mut c_void> = roots
            .iter_mut()
            .map(|root| (root as *mut *mut c_void).cast())
            .collect();
        unsafe { zirk_rt_push_frame(root_slots.as_mut_ptr(), root_slots.len() as i64) };
        test_support::collect_for_tests();
        assert!(test_support::is_live_for_tests(key));
        assert!(test_support::is_live_for_tests(old_map_value));
        assert!(test_support::is_live_for_tests(removed_set_element));

        let new_map_value = crate::string::alloc_owned("gc-map-new-value");
        assert_eq!(
            unsafe {
                crate::map::zirk_rt_map_set_typed(
                    map,
                    (&key as *const *mut c_void).cast(),
                    word,
                    (&new_map_value as *const *mut c_void).cast(),
                    word,
                )
            },
            0
        );
        assert_eq!(
            unsafe {
                crate::set::zirk_rt_set_remove_typed(
                    set,
                    (&removed_set_element as *const *mut c_void).cast(),
                    word,
                )
            },
            1
        );
        let mut current_map_value = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                crate::map::zirk_rt_map_get_keyed(
                    map,
                    (&key as *const *mut c_void).cast(),
                    word,
                    (&mut current_map_value as *mut *mut c_void).cast(),
                    word,
                )
            },
            1
        );
        assert_eq!(current_map_value, new_map_value);
        test_support::collect_for_tests();
        assert!(test_support::is_live_for_tests(key));
        assert!(test_support::is_live_for_tests(new_map_value));
        assert!(!test_support::is_live_for_tests(old_map_value));
        assert!(!test_support::is_live_for_tests(removed_set_element));

        assert_eq!(
            unsafe {
                crate::map::zirk_rt_map_remove_typed(map, (&key as *const *mut c_void).cast(), word)
            },
            1
        );
        test_support::collect_for_tests();
        assert!(!test_support::is_live_for_tests(key));
        assert!(!test_support::is_live_for_tests(new_map_value));
        assert_eq!(crate::map::zirk_rt_map_length(map), 0);
        assert_eq!(crate::set::zirk_rt_set_length(set), 0);

        zirk_rt_pop_frame();
        test_support::collect_for_tests();
        assert!(!test_support::is_live_for_tests(map));
        assert!(!test_support::is_live_for_tests(set));
        reset_state_for_tests();
    }

    #[test]
    fn adversarial_mixed_managed_graph_survives_churn_and_sweeps_unreachable_graphs() {
        let _guard = reset_state();
        const WORD: usize = std::mem::size_of::<usize>();
        // Avoid an incidental collection while assembling deliberately
        // unrooted test objects. Once the shadow frame is installed, explicit
        // collections exercise precisely the graph under test.
        test_support::set_threshold_for_tests(usize::MAX / 2);

        let key = crate::string::alloc_owned("mixed-map-key");
        let mapped = crate::string::alloc_owned("mixed-map-value");
        let set_value = crate::string::alloc_owned("mixed-set-value");
        let array_value = crate::string::alloc_owned("mixed-array-value");
        let list_value = crate::string::alloc_owned("mixed-list-value");
        let callable_descriptor = descriptor_with_fields(&[HEADER_BYTES]);
        let callable = unsafe {
            crate::zirk_rt_alloc_callable(callable_descriptor.as_ptr().cast(), WORD as u64)
        };
        unsafe {
            *((callable as *mut u8).add(HEADER_BYTES) as *mut usize) = array_value as usize;
        }
        // The cached trace is reachable only through the exception side table
        // while this owner remains reachable through the Set.
        let exception =
            unsafe { synthetic_object(crate::array::zirk_rt_array_descriptor.as_ptr().cast(), 0) };
        let exception_trace = unsafe { crate::exceptions::zirk_rt_stack_trace(exception) };
        let key_offsets = [0usize];
        let map_value_offsets = [WORD];
        let map = unsafe {
            crate::map::zirk_rt_map_new_with_layout(
                key_offsets.as_ptr(),
                key_offsets.len(),
                WORD,
                std::ptr::null(),
                0,
                map_value_offsets.as_ptr(),
                map_value_offsets.len(),
                std::ptr::null(),
                0,
                false,
                2 * WORD,
            )
        };
        let map_value = [0usize, mapped as usize];
        unsafe {
            crate::map::zirk_rt_map_set_typed(
                map,
                (&key as *const *mut std::ffi::c_void).cast(),
                WORD,
                map_value.as_ptr().cast(),
                std::mem::size_of_val(&map_value),
            )
        };
        let set = unsafe {
            crate::set::zirk_rt_set_new_with_layout(key_offsets.as_ptr(), 1, WORD, false)
        };
        crate::set::zirk_rt_set_add(set, set_value as i64);

        // A two-word element models a flattened aggregate/enum payload whose
        // second field is a managed reference. Arrays and lists must expand
        // that relative offset for every stored element.
        let element_size = 2 * WORD;
        let flat_offsets = [WORD];
        let array = unsafe {
            crate::array::zirk_rt_array_new_with_layout(
                2,
                element_size,
                WORD,
                flat_offsets.as_ptr(),
                flat_offsets.len(),
            )
        };
        let list = unsafe {
            crate::list::zirk_rt_list_new_with_layout(
                element_size,
                WORD,
                flat_offsets.as_ptr(),
                flat_offsets.len(),
            )
        };
        for (index, value) in [callable, map].into_iter().enumerate() {
            let slot =
                unsafe { crate::array::zirk_rt_array_element(array, index as i64, element_size) };
            unsafe {
                (slot as *mut usize).write(index + 100);
                (slot as *mut usize).add(1).write(value as usize);
                crate::list::zirk_rt_list_add(list, slot, element_size, WORD, false);
            }
        }

        // Enum-like flattened payload: descriptor offsets point to the
        // reference-bearing variant field after its scalar tag.
        let enum_descriptor = descriptor_with_fields(&[HEADER_BYTES + WORD]);
        let enum_value = unsafe { synthetic_object(enum_descriptor.as_ptr().cast(), 2 * WORD) };
        unsafe {
            *((enum_value as *mut u8).add(HEADER_BYTES) as *mut usize) = 1;
            *((enum_value as *mut u8).add(HEADER_BYTES + WORD) as *mut usize) = list_value as usize;
        }
        // Close a real cross-container cycle through the flattened payload:
        // Map -> Array -> Map. The Map also reaches the enum-like object,
        // which reaches a String; Set and List add independent edge layouts.
        let map_value = [0usize, array as usize];
        unsafe {
            crate::map::zirk_rt_map_set_typed(
                map,
                (&enum_value as *const *mut std::ffi::c_void).cast(),
                WORD,
                map_value.as_ptr().cast(),
                std::mem::size_of_val(&map_value),
            )
        };
        crate::set::zirk_rt_set_add(set, enum_value as i64);
        crate::set::zirk_rt_set_add(set, exception as i64);

        let mut roots_values = [map, set, list];
        let mut roots: Vec<*mut c_void> = roots_values
            .iter_mut()
            .map(|root| (root as *mut *mut c_void).cast())
            .collect();
        unsafe { zirk_rt_push_frame(roots.as_mut_ptr(), roots.len() as i64) };

        for round in 0..8 {
            test_support::collect_for_tests();
            for object in [
                key,
                mapped,
                set_value,
                array_value,
                callable,
                list_value,
                exception,
                exception_trace,
                map,
                set,
                array,
                list,
                enum_value,
            ] {
                assert!(
                    test_support::is_live_for_tests(object),
                    "reachable allocation {object:p} was reclaimed on collection {round}"
                );
            }
            // Allocation churn between collections pressures the threshold
            // and ensures dead objects do not accumulate as false survivors.
            let mut dead = Vec::with_capacity(64);
            for i in 0..64 {
                dead.push(crate::string::alloc_owned(&format!("churn-{round}-{i}")));
            }
            test_support::collect_for_tests();
            assert!(
                dead.iter()
                    .all(|object| !test_support::is_live_for_tests(*object)),
                "unreachable churn allocations survived collection {round}"
            );
        }

        // Build a second, disconnected mixed subgraph while the reachable
        // graph remains rooted, then prove every node in it is swept.
        let dead_text = crate::string::alloc_owned("unreachable-leaf");
        let dead_array = unsafe {
            crate::array::zirk_rt_array_new_with_layout(
                1,
                element_size,
                WORD,
                flat_offsets.as_ptr(),
                flat_offsets.len(),
            )
        };
        let dead_slot = unsafe { crate::array::zirk_rt_array_element(dead_array, 0, element_size) };
        unsafe {
            (dead_slot as *mut usize).write(0);
            (dead_slot as *mut usize).add(1).write(dead_text as usize);
        }
        let dead_list = unsafe {
            crate::list::zirk_rt_list_new_with_layout(
                element_size,
                WORD,
                flat_offsets.as_ptr(),
                flat_offsets.len(),
            )
        };
        unsafe {
            crate::list::zirk_rt_list_add(dead_list, dead_slot, element_size, WORD, false);
        }
        let dead_map = crate::map::zirk_rt_map_new();
        crate::map::zirk_rt_map_set(dead_map, dead_array as i64, dead_list as i64);
        let dead_set = crate::set::zirk_rt_set_new();
        crate::set::zirk_rt_set_add(dead_set, dead_map as i64);
        let dead_exception =
            unsafe { synthetic_object(crate::array::zirk_rt_array_descriptor.as_ptr().cast(), 0) };
        let dead_exception_trace =
            unsafe { crate::exceptions::zirk_rt_stack_trace(dead_exception) };
        let dead_enum = unsafe { synthetic_object(enum_descriptor.as_ptr().cast(), 2 * WORD) };
        unsafe {
            *((dead_enum as *mut u8).add(HEADER_BYTES + WORD) as *mut usize) = dead_set as usize;
        }
        test_support::collect_for_tests();
        for object in [
            dead_text,
            dead_array,
            dead_list,
            dead_map,
            dead_set,
            dead_enum,
            dead_exception,
            dead_exception_trace,
        ] {
            assert!(
                !test_support::is_live_for_tests(object),
                "unreachable node {object:p} survived"
            );
        }
        for object in [
            key,
            mapped,
            set_value,
            array_value,
            callable,
            list_value,
            exception,
            exception_trace,
            map,
            set,
            array,
            list,
            enum_value,
        ] {
            assert!(
                test_support::is_live_for_tests(object),
                "rooted graph lost {object:p}"
            );
        }

        zirk_rt_pop_frame();
        test_support::collect_for_tests();
        assert!(
            [
                map,
                set,
                array,
                list,
                enum_value,
                key,
                mapped,
                set_value,
                array_value,
                list_value,
                callable,
                exception,
                exception_trace
            ]
            .iter()
            .all(|object| !test_support::is_live_for_tests(*object)),
            "the mixed graph should be reclaimable after removing its roots"
        );
    }

    /// Builds a synthetic object with a caller-chosen descriptor and no
    /// fields beyond the header — enough to exercise the collector without
    /// going through codegen at all.
    unsafe fn synthetic_object(descriptor: *const c_void, extra_bytes: usize) -> *mut c_void {
        let object = allocate(HEADER_BYTES + extra_bytes);
        unsafe { set_descriptor(object, descriptor as *mut c_void) };
        object
    }

    /// The bytes the heap charges for `object`: its whole slot.
    unsafe fn charged(object: *mut c_void) -> usize {
        let size = unsafe { object_size(object) };
        blocks::class_of(size).map_or(size, |class| blocks::CLASS_SIZES[class])
    }

    /// A descriptor whose only content this test cares about is the
    /// GC-field-offset table plus empty field and union descriptor tables.
    fn descriptor_with_fields(field_offsets: &[usize]) -> Vec<usize> {
        let mut words = vec![0usize, 0, 0, field_offsets.len()];
        words.extend_from_slice(field_offsets);
        words.extend_from_slice(&[0, 0]);
        words
    }

    thread_local! {
        /// How many times [`clear_dead_weak_cells`] actually ran its walk
        /// (not skipped by the "ever allocated" check) — `fase-4e-weak`
        /// task 4.3's own instrumentation hook, confirming the skip is real
        /// rather than assumed.
        static CLEAR_DEAD_WEAK_CELLS_RUNS: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn note_clear_dead_weak_cells_ran() {
        CLEAR_DEAD_WEAK_CELLS_RUNS.with(|c| c.set(c.get() + 1));
    }

    /// Serializes every collector test (`fase-4e-weak`): unlike every other
    /// piece of state this module resets between tests, the WeakCell "ever
    /// allocated" flag ([`zirk_rt_weak_cell_ever_allocated`]) is a real
    /// process-global, not `thread_local!` — correctly so, since it must
    /// reflect one running *program's* history, not one test worker
    /// thread's. Libtest runs `#[test]`s across several worker threads by
    /// default, so without this, one thread's [`reset_state`] clearing the
    /// flag to `0` could race a different thread's in-flight `collect()`
    /// that still needed it `true`. [`reset_state`]'s returned guard must be
    /// held for the whole test body, not just its own call.
    #[must_use = "the guard must stay bound for the whole test body, not just this call"]
    fn reset_state() -> std::sync::MutexGuard<'static, ()> {
        let guard = test_support::test_guard();
        BOOTSTRAP_FRAMES.with(|f| f.borrow_mut().clear());
        ACTIVE_FRAMES.set(std::ptr::null_mut());
        // Frees anything a previous test left behind (the heap list is
        // process-global now — `TEST_GUARD` serializes collector tests so this
        // is safe) and zeroes the totals.
        heap_hard_reset();
        unsafe { zirk_rt_weak_cell_ever_allocated = 0 };
        CLEAR_DEAD_WEAK_CELLS_RUNS.with(|c| c.set(0));
        guard
    }

    #[test]
    fn an_unreachable_cycle_is_fully_reclaimed() {
        let _guard = reset_state();
        // Two objects, each holding the other right after the header — a cycle with no root pointing
        // into it at all.
        let descriptor = descriptor_with_fields(&[crate::collector::HEADER_BYTES]);
        unsafe {
            let a = synthetic_object(descriptor.as_ptr() as *const c_void, 8);
            let b = synthetic_object(descriptor.as_ptr() as *const c_void, 8);
            *((a as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void) = b;
            *((b as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void) = a;
        }

        assert!(live_bytes_total() > 0);
        collect();
        assert_eq!(
            live_bytes_total(),
            0,
            "a cycle with no root must be fully collected"
        );
        assert_eq!(live_bytes_total(), 0);
    }

    #[test]
    fn a_frame_with_a_negative_count_holds_the_references_itself() {
        let mut cells = [0x1000 as *mut c_void, std::ptr::null_mut()];
        let frame = Frame {
            roots: cells.as_mut_ptr(),
            count: -2,
            // Generated code leaves these unwritten.
            union_roots: std::ptr::dangling_mut(),
            union_count: usize::MAX,
        };
        let mut visited = Vec::new();
        mark_frame_roots(&frame, &mut |candidate| visited.push(candidate as usize));
        assert_eq!(visited, [0x1000, 0]);
        let places = frame.slots().collect::<Vec<_>>();
        assert_eq!(places[1], (&raw mut cells[1]).cast());
    }

    #[test]
    fn an_object_reachable_only_through_a_pushed_frame_survives() {
        let _guard = reset_state();
        let descriptor = descriptor_with_fields(&[]);
        let object = unsafe { synthetic_object(descriptor.as_ptr() as *const c_void, 0) };

        let mut root_slot: *mut c_void = object;
        let mut roots: [*mut c_void; 1] = [(&mut root_slot as *mut *mut c_void) as *mut c_void];

        unsafe { zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        collect();
        assert_eq!(
            live_bytes_total(),
            unsafe { charged(object) },
            "a rooted object must survive collection"
        );
        zirk_rt_pop_frame();

        collect();
        assert_eq!(
            live_bytes_total(),
            0,
            "once its frame pops, an unrooted object is reclaimed on the next collection"
        );
    }

    #[test]
    fn a_suspended_tasks_roots_survive_a_collection_from_another_task() {
        // The highest-severity case for `fase-5-executor-core` group 7: a
        // reference held only by a *suspended* task, in a frame pushed while it
        // ran, must not be swept by a collection another task triggers.
        let _guard = reset_state();
        use crate::executor;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let checked = Arc::new(AtomicUsize::new(0));
        let done = Arc::clone(&checked);

        let object_size = executor::Executor::new().run_with_root(move || {
            // A sibling that forces a collection while the root is parked.
            executor::spawn(|| {
                collect();
                0
            });

            let descriptor = descriptor_with_fields(&[]);
            let object = unsafe { synthetic_object(descriptor.as_ptr() as *const c_void, 0) };
            let size = unsafe { charged(object) };

            // Root the object through a pushed frame — routed to *this task's*
            // chain by the executor.
            let mut root_slot: *mut c_void = object;
            let mut roots: [*mut c_void; 1] = [(&mut root_slot as *mut *mut c_void) as *mut c_void];
            unsafe { zirk_rt_push_frame(roots.as_mut_ptr(), 1) };

            executor::yield_now(); // the sibling runs `collect()` here

            assert_eq!(
                live_bytes_total(),
                size,
                "the suspended task's rooted object was swept"
            );
            // Header word 0 (the descriptor) is intact -> not overwritten by a
            // reuse of freed memory.
            assert_eq!(
                unsafe { *(root_slot as *const *const c_void) },
                descriptor.as_ptr() as *const c_void,
                "the object header was clobbered"
            );
            zirk_rt_pop_frame();
            done.store(1, Ordering::SeqCst);
            size
        });

        let object_size = match object_size {
            crate::task::TaskOutcome::Value(v) => v,
            crate::task::TaskOutcome::Panicked(p) => std::panic::resume_unwind(p),
        };
        assert!(object_size > 0);
        assert_eq!(checked.load(Ordering::SeqCst), 1);

        // Frame popped, object now unrooted: the next collection reclaims it.
        collect();
        assert_eq!(live_bytes_total(), 0);
    }

    #[test]
    fn a_field_reached_transitively_through_a_root_survives() {
        let _guard = reset_state();
        let leaf_descriptor = descriptor_with_fields(&[]);
        let parent_descriptor = descriptor_with_fields(&[crate::collector::HEADER_BYTES]);

        unsafe {
            let leaf = synthetic_object(leaf_descriptor.as_ptr() as *const c_void, 0);
            let parent = synthetic_object(parent_descriptor.as_ptr() as *const c_void, 8);
            *((parent as usize + crate::collector::HEADER_BYTES) as *mut *mut c_void) = leaf;

            let mut root_slot: *mut c_void = parent;
            let mut roots: [*mut c_void; 1] = [(&mut root_slot as *mut *mut c_void) as *mut c_void];
            zirk_rt_push_frame(roots.as_mut_ptr(), 1);

            collect();
            assert_eq!(
                live_bytes_total(),
                charged(parent) + charged(leaf),
                "a field reached transitively through a root must survive too"
            );
            zirk_rt_pop_frame();
        }
    }

    #[test]
    fn the_threshold_follows_the_memory_that_survived() {
        let _guard = reset_state();
        with_heap(|heap| {
            heap.min_threshold = 16;
            heap.threshold = 16;
            heap.fixed_threshold = false;
        });
        let descriptor = descriptor_with_fields(&[]);
        let object = unsafe { synthetic_object(descriptor.as_ptr() as *const c_void, 64) };
        let mut root_slot: *mut c_void = object;
        let mut roots: [*mut c_void; 1] = [(&mut root_slot as *mut *mut c_void) as *mut c_void];
        unsafe { zirk_rt_push_frame(roots.as_mut_ptr(), 1) };

        collect();
        let live = live_bytes_total();
        // A small heap gets as much again on top of twice its survivors.
        assert_eq!(with_heap(|heap| heap.threshold), 4 * live);
        // A large one gets no more than the cap, whatever its size.
        let large = 1 << 30;
        assert_eq!(
            next_threshold(16, large, 0, None),
            2 * large + MAX_EXTRA_HEADROOM
        );
        assert_eq!(next_threshold(16, usize::MAX, 1, None), usize::MAX);
        // In a container it stays under a quarter of the memory, while it can.
        assert_eq!(next_threshold(16, 1000, 0, Some(100_000)), 4000);
        assert_eq!(next_threshold(16, 10_000, 0, Some(100_000)), 25_000);
        assert_eq!(next_threshold(16, 60_000, 0, Some(100_000)), 75_000);
        // Tasks add to it, up to the same quarter.
        assert_eq!(
            next_threshold(16, 1000, 10, None),
            4000 + 10 * HEADROOM_PER_TASK
        );
        assert_eq!(next_threshold(16, 1000, 10, Some(100_000)), 25_000);

        // Once nothing survives, the threshold returns to the minimum.
        zirk_rt_pop_frame();
        collect();
        assert_eq!(with_heap(|heap| heap.threshold), 16);
        reset_threshold();
    }

    #[test]
    fn the_threshold_trigger_fires_at_the_configured_point_and_not_before() {
        let _guard = reset_state();
        set_threshold_bytes(16);

        // Below the threshold: no collection, nothing to reclaim yet since
        // nothing is unreachable.
        maybe_collect(8);
        assert_eq!(live_bytes_total(), 0);

        let descriptor = descriptor_with_fields(&[]);
        unsafe { synthetic_object(descriptor.as_ptr() as *const c_void, 0) };
        let live_before = live_bytes_total();
        assert!(live_before > 0);

        // An allocation request that would cross the threshold triggers a
        // collection first — the unrooted object above is unreachable, so
        // it is reclaimed before the (never actually performed, this test
        // only checks the trigger) allocation would be served.
        maybe_collect(1024);
        assert_eq!(
            live_bytes_total(),
            0,
            "crossing the threshold must trigger a collection"
        );

        reset_threshold();
    }

    // --- Weak<T> (`fase-4e-weak`) -------------------------------------------

    /// Builds a synthetic WeakCell: the sentinel descriptor, one extra
    /// field's worth of storage, its target field set to `target` — the
    /// exact shape `InstKind::WeakFrom`'s own lowering builds, without going
    /// through codegen at all. Sets [`zirk_rt_weak_cell_ever_allocated`]
    /// itself, the same thing real codegen does right after allocating —
    /// callers of this helper never need to set it separately.
    unsafe fn synthetic_weak_cell(target: *mut c_void) -> *mut c_void {
        unsafe {
            let cell = synthetic_object(weak_cell_descriptor() as *const c_void, 8);
            set_weak_target(cell, target);
            zirk_rt_weak_cell_ever_allocated = 1;
            cell
        }
    }

    #[test]
    fn a_weak_cells_target_that_survives_collection_keeps_being_observed() {
        let _guard = reset_state();
        let leaf_descriptor = descriptor_with_fields(&[]);
        unsafe {
            let leaf = synthetic_object(leaf_descriptor.as_ptr() as *const c_void, 0);
            let cell = synthetic_weak_cell(leaf);

            let mut leaf_slot: *mut c_void = leaf;
            let mut cell_slot: *mut c_void = cell;
            let mut roots: [*mut c_void; 2] = [
                (&mut leaf_slot as *mut *mut c_void) as *mut c_void,
                (&mut cell_slot as *mut *mut c_void) as *mut c_void,
            ];
            zirk_rt_push_frame(roots.as_mut_ptr(), 2);

            collect();
            assert_eq!(
                get_weak_target(cell),
                leaf,
                "a referent kept alive by its own root must not have its weak target cleared"
            );
            zirk_rt_pop_frame();
        }
    }

    #[test]
    fn a_weak_cells_target_that_is_collected_has_its_field_nulled_not_dangling() {
        let _guard = reset_state();
        let leaf_descriptor = descriptor_with_fields(&[]);
        unsafe {
            // `leaf` has no root of its own — the WeakCell is the only
            // thing that ever points at it, and a WeakCell's own field is
            // never a strong edge (design D2), so `leaf` must not survive.
            let leaf = synthetic_object(leaf_descriptor.as_ptr() as *const c_void, 0);
            let cell = synthetic_weak_cell(leaf);

            let mut cell_slot: *mut c_void = cell;
            let mut roots: [*mut c_void; 1] = [(&mut cell_slot as *mut *mut c_void) as *mut c_void];
            zirk_rt_push_frame(roots.as_mut_ptr(), 1);

            collect();
            assert!(
                get_weak_target(cell).is_null(),
                "an unreachable referent's weak target must be cleared before its storage is \
                 reclaimed, never left dangling"
            );
            assert_eq!(
                live_bytes_total(),
                charged(cell),
                "only the WeakCell itself should remain live; its collected referent's bytes \
                 must be gone from the live total"
            );
            zirk_rt_pop_frame();
        }
    }

    #[test]
    fn an_unreachable_weak_cell_is_collected_like_any_other_object() {
        let _guard = reset_state();
        unsafe {
            let _cell = synthetic_weak_cell(std::ptr::null_mut());

            assert!(live_bytes_total() > 0);
            collect();
            assert_eq!(
                live_bytes_total(),
                0,
                "an unrooted WeakCell is an ordinary allocation once nothing reaches it"
            );
            assert_eq!(live_bytes_total(), 0);
        }
    }

    #[test]
    fn a_weak_cells_target_field_is_never_traced_as_a_strong_root() {
        let _guard = reset_state();
        let leaf_descriptor = descriptor_with_fields(&[]);
        unsafe {
            // The *only* path to `leaf` is through the WeakCell's own
            // field — no other root reaches it at all.
            let leaf = synthetic_object(leaf_descriptor.as_ptr() as *const c_void, 0);
            let cell = synthetic_weak_cell(leaf);

            let mut cell_slot: *mut c_void = cell;
            let mut roots: [*mut c_void; 1] = [(&mut cell_slot as *mut *mut c_void) as *mut c_void];
            zirk_rt_push_frame(roots.as_mut_ptr(), 1);

            collect();
            assert!(
                get_weak_target(cell).is_null(),
                "a WeakCell must not keep its referent alive merely by pointing at it"
            );
            zirk_rt_pop_frame();
        }
    }

    #[test]
    fn only_the_first_byte_of_a_slot_is_an_object() {
        let _guard = reset_state();
        let object = allocate(64);
        let large = allocate(100_000);
        for base in [object, large] {
            assert!(is_managed_allocation(base));
            assert!(!is_managed_allocation(unsafe { base.byte_add(8) }));
        }
        let literal = [0usize; 4];
        assert!(!is_managed_allocation(literal.as_ptr().cast_mut().cast()));
        reset_state_for_tests();
    }

    /// The lookup without the lock agrees with the one under it, also after
    /// empty blocks change class.
    #[test]
    fn an_object_is_found_without_the_lock() {
        let mut space = AllocationSet::default();
        let mut kept = Vec::new();
        let agree = |space: &AllocationSet, address: usize, expected: bool| {
            assert_eq!(space.contains(&address), expected);
            // SAFETY: nothing sweeps `space` during the call.
            assert_eq!(
                unsafe { blocks::holds_small(space.id(), address) },
                expected
            );
            // SAFETY: as above.
            assert!(!unsafe { blocks::holds_small(space.id() + 1_000_000, address) });
        };
        for round in 0..3 {
            for turn in 0..blocks::CLASS_COUNT {
                let class = (turn + round) % blocks::CLASS_COUNT;
                let size = blocks::CLASS_SIZES[class];
                let (start, count) = space.take_run(class, 5);
                for slot in 0..count {
                    agree(&space, start + slot * size, true);
                    agree(&space, start + slot * size + 8, false);
                }
                kept.push(start);
            }
            agree(&space, 0, false);
            agree(&space, blocks::BLOCK_BYTES * 3, false);
            space.sweep(false, |_| {}, |_| {});
            for start in kept.drain(..) {
                agree(&space, start, false);
            }
        }
        let large = space.allocate_large(100_000) as usize;
        assert!(space.contains(&large));
        // SAFETY: as above.
        assert!(!unsafe { blocks::holds_small(space.id(), large) });
        space.sweep(false, |_| {}, |_| {});
        space.release_blocks();
    }

    /// What a class field refers to is marked without searching for it, so
    /// every kind of thing such a field can hold has to be told apart.
    #[test]
    fn a_field_keeps_objects_of_every_kind_and_tolerates_literals() {
        let _guard = reset_state();
        set_threshold_bytes(usize::MAX / 2);
        let descriptor =
            descriptor_with_fields(&[HEADER_BYTES, HEADER_BYTES + 8, HEADER_BYTES + 16]);
        let holder = unsafe { synthetic_object(descriptor.as_ptr().cast(), 32) };
        let small = allocate(64);
        let large = allocate(100_000);
        let literal = [0usize; 4];
        let fields = unsafe { holder.byte_add(HEADER_BYTES) }.cast::<*const c_void>();
        unsafe {
            fields.write(small);
            fields.add(1).write(large);
            fields.add(2).write(literal.as_ptr().cast());
        }
        let mut root = holder;
        let mut roots = [(&raw mut root).cast::<c_void>()];
        unsafe { zirk_rt_push_frame(roots.as_mut_ptr().cast(), 1) };
        collect();
        assert!(is_managed_allocation(small));
        assert!(is_managed_allocation(large));
        zirk_rt_pop_frame();
        reset_state_for_tests();
    }

    #[test]
    fn setting_memory_aside_again_does_not_collect_again() {
        let _guard = reset_state();
        with_heap(|heap| {
            heap.fixed_threshold = false;
            heap.survivors = 100 << 20;
            heap.live_bytes = 110 << 20;
            heap.threshold = 300 << 20;
        });
        for _ in 0..3 {
            make_room_in(1 << 20);
            let (live, threshold) = with_heap(|heap| (heap.live_bytes, heap.threshold));
            assert!(live < threshold, "{live} {threshold}");
        }
        with_heap(|heap| heap.live_bytes = 0);
        reset_state_for_tests();
    }

    #[test]
    fn what_is_set_aside_leaves_less_for_garbage() {
        let mib = 1 << 20;
        let all = next_threshold(mib, 16 * mib, 0, Some(256 * mib));
        let busy = next_threshold(mib, 16 * mib, 0, Some(24 * mib));
        assert_eq!(all, 64 * mib);
        assert_eq!(busy, 20 * mib, "what it keeps, and a quarter more");
    }

    #[test]
    fn any_thread_releases_a_global_root_once() {
        let _guard = reset_state();
        let handles: Vec<u64> = (0..4)
            .map(|_| {
                // Never followed: no collection runs while it is kept.
                std::thread::spawn(|| unsafe {
                    zirk_rt_global_root_add(std::ptr::dangling_mut::<u128>().cast())
                })
                .join()
                .unwrap()
            })
            .collect();
        let different: std::collections::HashSet<_> = handles.iter().collect();
        assert_eq!(different.len(), handles.len());
        for handle in handles {
            assert_ne!(handle, 0);
            assert!(zirk_rt_global_root_remove(handle));
            assert!(!zirk_rt_global_root_remove(handle));
        }
        assert!(!zirk_rt_global_root_remove(0));
    }

    #[test]
    fn threads_that_allocate_together_collect_less_often() {
        assert_eq!(minimum_for(100, 0), 100);
        assert_eq!(minimum_for(100, 1), 200);
        assert_eq!(minimum_for(100, 6), 1200);
        assert_eq!(minimum_for(100, 64), 1600);
        assert_eq!(minimum_for(usize::MAX, 2), usize::MAX);
    }

    #[test]
    fn a_large_object_is_charged_what_it_asked_for_and_freed_when_it_dies() {
        let _guard = reset_state();
        set_threshold_bytes(usize::MAX / 2);
        let large = allocate(100_001);
        assert_eq!(live_bytes_total(), 100_001);
        collect();
        assert_eq!(live_bytes_total(), 0);
        assert!(!is_managed_allocation(large));
    }

    #[test]
    fn a_reused_slot_does_not_inherit_a_teardown() {
        let _guard = reset_state();
        set_threshold_bytes(usize::MAX / 2);
        let descriptor = descriptor_with_fields(&[]);
        let size = 256;
        let first = allocate(size);
        with_heap(|heap| heap.space.set_teardown(first as usize));
        collect();
        // The same slot comes back, without the teardown of its first owner.
        let again = unsafe { synthetic_object(descriptor.as_ptr().cast(), size - HEADER_BYTES) };
        assert_eq!(again, first);
        with_heap(|heap| assert!(!heap.space.owes_teardown(again as usize)));
        reset_state_for_tests();
    }

    /// A thread that ends leaves the rest of its run allocated and unused. Its
    /// slots may have held objects, and the next sweep must not take them for
    /// those.
    #[test]
    fn an_unused_slot_is_not_taken_for_the_object_it_held() {
        let _guard = reset_state();
        set_threshold_bytes(usize::MAX / 2);
        let list = || unsafe {
            let object = allocate(256);
            set_descriptor(object, crate::list::list_descriptor());
            // An empty body: nothing to release but the object.
            object
        };
        let old = [list(), list()];
        with_heap(|heap| {
            for object in old {
                assert!(heap.space.owes_teardown(object as usize));
            }
        });
        collect();
        // Takes the first slot of a run over both, and leaves the second.
        assert_eq!(allocate(256), old[0]);
        blocks::forget_runs();
        with_heap(|heap| assert!(heap.space.contains(&(old[1] as usize))));
        collect();
        assert!(!is_managed_allocation(old[1]));
        reset_state_for_tests();
    }

    /// Generated code allocates from a run without calling the runtime, so
    /// under the lowest threshold none may be left with a free slot, or
    /// collections would not happen where stress runs expect them.
    #[test]
    fn under_the_lowest_threshold_no_run_keeps_a_free_slot() {
        let _guard = reset_state();
        set_threshold_bytes(1);
        for size in [24, 40, 640, 8192] {
            let class = blocks::class_of(size).expect("a small size");
            for _ in 0..3 {
                allocate(size);
                assert_eq!(blocks::bump(class), None, "a run of size {size}");
            }
        }
        reset_state_for_tests();
    }

    #[test]
    fn every_allocation_is_counted_once_whatever_run_it_came_from() {
        let _guard = reset_state();
        set_threshold_bytes(4096);
        reset_registered_object_count();
        for _ in 0..1_000 {
            allocate(40);
        }
        allocate(100_000);
        assert_eq!(registered_object_count(), 1_001);
        collect();
        assert_eq!(registered_object_count(), 1_001);
        reset_state_for_tests();
    }

    #[test]
    fn a_collection_takes_back_the_run_of_a_parked_mutator() {
        let _guard = reset_state();
        let _gc_world = crate::executor::lock_gc_world_for_test();
        let mut heap = PublishedHeap::new();
        publish_executor_heap(&mut *heap as *mut _);
        let world = enter_executor_world();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            // Allocating before registering must not leave a run behind that a
            // collection would take for a running thread's.
            let world = enter_executor_world();
            allocate(40);
            let mutator = register_managed_mutator();
            let mut kept = allocate(40);
            let mut roots = [(&raw mut kept).cast::<c_void>()];
            unsafe { zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
            let native = mutator.enter_blocking_native();
            ready_tx.send(kept as usize).unwrap();
            resume_rx.recv().unwrap();
            drop(native);
            // The run was taken back, so this comes from a new one.
            let next = allocate(40);
            assert_ne!(next, kept);
            assert!(is_managed_allocation(kept));
            zirk_rt_pop_frame();
            drop(mutator);
            drop(world);
        });
        let kept = ready_rx.recv().unwrap();
        stw::request_collection();
        stw::coordinate(collect_stw);
        with_heap(|heap| {
            assert!(heap.space.contains(&kept));
            assert!(
                !heap.space.contains(&(kept + 48)),
                "an unused slot of the run"
            );
        });
        resume_tx.send(()).unwrap();
        worker.join().unwrap();
        unpublish_executor_heap();
        free_all(&mut heap);
        drop(world);
    }

    #[test]
    fn a_new_mutator_starts_over_with_a_short_run() {
        let _guard = reset_state();
        let _gc_world = crate::executor::lock_gc_world_for_test();
        let mut heap = PublishedHeap::new();
        publish_executor_heap(&mut *heap as *mut _);
        let world = enter_executor_world();
        set_threshold_bytes(usize::MAX / 2);
        for _ in 0..20 {
            let mutator = register_managed_mutator();
            let before = live_bytes_total();
            allocate(40);
            assert!(live_bytes_total() - before <= blocks::FIRST_RUN_BYTES);
            drop(mutator);
        }
        unpublish_executor_heap();
        free_all(&mut heap);
        drop(world);
    }

    #[test]
    fn a_collection_keeps_the_length_a_thread_reached() {
        let _guard = reset_state();
        set_threshold_bytes(usize::MAX / 2);
        for _ in 0..100 {
            allocate(40);
        }
        collect();
        let before = live_bytes_total();
        allocate(40);
        assert!(live_bytes_total() - before > blocks::FIRST_RUN_BYTES);
        reset_state_for_tests();
    }

    #[test]
    fn empty_blocks_beyond_the_cache_go_back_after_a_collection() {
        let _guard = reset_state();
        set_threshold_bytes(usize::MAX / 2);
        let objects: Vec<_> = (0..1_000).map(|_| allocate(8192)).collect();
        let kept_blocks = MIN_CACHED_BLOCKS;
        with_heap(|heap| assert!(heap.space.block_counts().0 > kept_blocks * 4));
        // A fixed threshold this low leaves only the minimum cached.
        set_threshold_bytes(1);
        collect();
        with_heap(|heap| {
            assert_eq!(heap.space.block_counts(), (kept_blocks, kept_blocks));
        });
        for object in objects {
            assert!(!is_managed_allocation(object));
        }
        // What is left serves again.
        let again = allocate(8192);
        assert!(is_managed_allocation(again));
        reset_state_for_tests();
    }

    #[test]
    fn clear_dead_weak_cells_runs_only_once_a_weak_cell_has_been_allocated() {
        let _guard = reset_state();
        // An ordinary object graph — no `Weak<T>` anywhere.
        let descriptor = descriptor_with_fields(&[]);
        unsafe { synthetic_object(descriptor.as_ptr() as *const c_void, 0) };

        collect();
        assert_eq!(
            CLEAR_DEAD_WEAK_CELLS_RUNS.with(Cell::get),
            0,
            "the weak-clearing pass must be skipped entirely when no Weak<T> was ever allocated"
        );

        unsafe { zirk_rt_weak_cell_ever_allocated = 1 };
        collect();
        assert_eq!(
            CLEAR_DEAD_WEAK_CELLS_RUNS.with(Cell::get),
            1,
            "the weak-clearing pass must run once a Weak<T> has been allocated"
        );
    }
}
