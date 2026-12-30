//! `throw`/`try`/`catch`/`finally` propagation (roadmap Phase 4b).
//!
//! There is no real stack unwinding here — no landing pads, no personality
//! function, no DWARF tables. The checker's own "catch or declare" analysis
//! (`zirk-sema/src/checker.rs`'s `pending_throws`/`current_throws`) already
//! proves, at compile time, that every exception a function's body can
//! produce is either caught locally or named in that function's own
//! `throws`, transitively, all the way up to wherever it is finally caught.
//! That proof is what makes a much simpler mechanism sound: one pending
//! exception slot per thread, set by `throw` and checked by codegen right
//! after every call to a function that can throw — the same shape `errno`
//! or Swift's own `swifterror` convention uses, chosen here because it needs
//! no new calling convention or multi-value return, only an ordinary
//! extern "C" call at each of the small number of points that need one
//! (`zirk-ir/src/lower.rs`'s own doc comment on the mechanism has the full
//! picture, design decision D1 of `fase-4b-excepciones`).

use std::cell::Cell;
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

static STACK_TRACES: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
static SUPPRESSED: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();

fn stack_traces() -> &'static Mutex<HashMap<usize, usize>> {
    STACK_TRACES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn suppressed_entries() -> &'static Mutex<HashMap<usize, usize>> {
    SUPPRESSED.get_or_init(|| Mutex::new(HashMap::new()))
}

thread_local! {
    /// The exception in flight, if any — an object pointer this compiler
    /// allocated, or null. One slot is enough: a second `throw` can only
    /// happen after the first has been taken by a `catch` or has already
    /// unwound out of the thread entirely (an uncaught exception terminates
    /// the thread's own Zirk code before anything else on it runs again).
    static PENDING: Cell<*const c_void> = const { Cell::new(std::ptr::null()) };

}

/// Visits cached references with their owning exception. The collector only
/// traces an edge when the owner is a marked allocation, so these caches do
/// not become roots on their own.
pub(crate) fn visit_owned_edges(mut visit: impl FnMut(*mut c_void, *mut c_void)) {
    let traces: Vec<_> = stack_traces()
        .lock()
        .unwrap()
        .iter()
        .map(|(&owner, &edge)| (owner, edge))
        .collect();
    let suppressed: Vec<_> = suppressed_entries()
        .lock()
        .unwrap()
        .iter()
        .map(|(&owner, &edge)| (owner, edge))
        .collect();
    for (owner, edge) in traces.into_iter().chain(suppressed) {
        visit(owner as *mut c_void, edge as *mut c_void);
    }
}

/// Drops the side-table metadata of every owner the collector is about to
/// reclaim. Called once per sweep, before any of them is freed.
pub(crate) fn drop_dead_owners(is_dead: impl Fn(usize) -> bool) {
    stack_traces()
        .lock()
        .unwrap()
        .retain(|&owner, _| !is_dead(owner));
    suppressed_entries()
        .lock()
        .unwrap()
        .retain(|&owner, _| !is_dead(owner));
}

/// How many threads have an exception pending. Generated code reads it before
/// asking about its own thread: a thread always sees its own update, so zero
/// means that this thread has none. 32 bits, which every target reads
/// atomically without a library call.
#[unsafe(no_mangle)]
pub static ZIRK_RT_PENDING_THREADS: AtomicU32 = AtomicU32::new(0);

/// Every pending exception, keyed by the address of its thread's slot. No
/// shadow-stack slot holds an exception while it unwinds, so this is what
/// keeps it alive; the lock is never held across an allocation.
fn pending_roots() -> std::sync::MutexGuard<'static, BTreeMap<usize, usize>> {
    static ROOTS: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());
    ROOTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Visits the exceptions in flight on any thread.
pub(crate) fn visit_pending(visit: &mut dyn FnMut(*mut c_void)) {
    for &exception in pending_roots().values() {
        visit(exception as *mut c_void);
    }
}

/// Replaces this thread's pending exception.
fn set_pending(exception: *const c_void) -> *const c_void {
    let (previous, thread) =
        PENDING.with(|cell| (cell.replace(exception), std::ptr::from_ref(cell) as usize));
    if previous == exception {
        return previous;
    }
    let mut roots = pending_roots();
    if exception.is_null() {
        roots.remove(&thread);
    } else {
        roots.insert(thread, exception as usize);
    }
    ZIRK_RT_PENDING_THREADS.store(roots.len() as u32, Ordering::Relaxed);
    previous
}

/// The error of a parallel region: the one its lowest failing iteration
/// raised, which is the error the sequential loop would have ended with.
pub(crate) struct RegionFailure {
    /// The iteration that raised it, or `usize::MAX`. Written only while the
    /// lock of [`pending_roots`] is held.
    index: AtomicUsize,
    stack_overflow: AtomicBool,
}

impl RegionFailure {
    pub(crate) fn new() -> Self {
        Self {
            index: AtomicUsize::new(usize::MAX),
            stack_overflow: AtomicBool::new(false),
        }
    }

    /// Whether iteration `index` comes after one that already failed, so it
    /// no longer has to run.
    pub(crate) fn precedes(&self, index: usize) -> bool {
        self.index.load(Ordering::Relaxed) < index
    }

    /// Takes the exception iteration `index` left pending on this thread, if
    /// any, and keeps it when no earlier iteration has failed.
    pub(crate) fn record(&self, index: usize) {
        let exception = PENDING.with(|cell| cell.get());
        if exception.is_null() {
            return;
        }
        {
            let mut roots = pending_roots();
            if index < self.index.load(Ordering::Relaxed) {
                self.index.store(index, Ordering::Relaxed);
                self.stack_overflow.store(
                    crate::stack_limit::is_stack_overflow(exception),
                    Ordering::Relaxed,
                );
                roots.insert(self.root_key(), exception as usize);
            }
        }
        set_pending(std::ptr::null());
    }

    /// Leaves the recorded exception pending on this thread. Called once every
    /// iteration has finished.
    pub(crate) fn rethrow(&self) {
        let recorded = pending_roots().get(&self.root_key()).copied();
        let Some(exception) = recorded else { return };
        let exception = exception as *const c_void;
        if self.stack_overflow.load(Ordering::Relaxed) {
            crate::stack_limit::adopt_stack_overflow(exception);
        }
        // Rooted by this thread's slot before the region's own root goes.
        set_pending(exception);
        self.release();
    }

    /// The region's key among the pending roots: its address, which no thread
    /// slot can share while it is alive.
    fn root_key(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }

    fn release(&self) {
        let mut roots = pending_roots();
        if roots.remove(&self.root_key()).is_some() {
            ZIRK_RT_PENDING_THREADS.store(roots.len() as u32, Ordering::Relaxed);
        }
    }
}

impl Drop for RegionFailure {
    fn drop(&mut self) {
        self.release();
    }
}

/// Records `exception` as the pending one (roadmap Phase 4b) — `throw`'s own
/// lowering calls this and then returns from the current function
/// immediately, the same way a diverging `fatalError` does, except this
/// returns normally instead of aborting the process.
///
/// # Safety
///
/// `exception` must be an object pointer this compiler allocated, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_throw(exception: *const c_void) {
    // Capture the Throwable before publishing it as pending. The executor
    // records it only for an opted-in task throwing inside cancellation
    // cleanup (cancel requested + cancellation shield active).
    crate::executor::capture_cancel_cleanup_throw(exception);
    crate::stack_limit::note_throw(exception);
    set_pending(exception);
}

/// Whether an exception is pending (roadmap Phase 4b) — every call site to a
/// function that can throw checks this immediately after the call.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_has_pending_exception() -> bool {
    PENDING.with(|cell| !cell.get().is_null())
}

/// The pending exception, left in place.
pub(crate) fn pending_exception() -> *const c_void {
    PENDING.with(std::cell::Cell::get)
}

/// Takes the pending exception, clearing the slot (roadmap Phase 4b) — a
/// `catch` that matches calls this to bind the value it caught; clearing it
/// is what keeps the same exception from being seen as still-propagating
/// once a handler has it.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_take_pending_exception() -> *const c_void {
    set_pending(std::ptr::null())
}

/// Returns a cached `String` describing the stack trace of `exception`,
/// building it on the first call. This keeps `throw` itself allocation-free
/// and makes `stack_trace()` idempotent for the same exception object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_stack_trace(exception: *const c_void) -> *mut c_void {
    let key = exception as usize;
    if let Some(handle) = stack_traces().lock().unwrap().get(&key).copied() {
        return handle as *mut c_void;
    }

    let message = format!("Throwable stack trace at {exception:p}");
    let handle = crate::string::alloc_owned(&message);
    stack_traces().lock().unwrap().insert(key, handle as usize);
    handle
}

/// Returns the exception suppressed by `exception`, or `null` if none was set.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_suppressed(exception: *const c_void) -> *mut c_void {
    let key = exception as usize;
    suppressed_entries()
        .lock()
        .unwrap()
        .get(&key)
        .copied()
        .unwrap_or(0) as *mut c_void
}

/// Appends `suppressed` to the end of the exception's suppressed chain.
/// Called before `zirk_rt_throw` when a `throw` statement occurs inside a
/// `catch`, and by concurrent failure aggregation. Existing suppressed
/// exceptions are preserved; duplicate edges and cycles are ignored.
///
/// # Safety
///
/// Both pointers must be non-null Throwable objects allocated by this
/// runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_set_suppressed(
    exception: *const c_void,
    suppressed: *const c_void,
) {
    if exception.is_null() || suppressed.is_null() {
        crate::failure::fatal("cannot link a null suppressed Throwable");
    }

    let owner = exception as usize;
    let child = suppressed as usize;
    if owner == child {
        return;
    }

    let mut entries = suppressed_entries().lock().unwrap();
    let mut owner_chain = Vec::new();
    let mut owner_nodes = HashSet::new();
    let mut cursor = owner;
    loop {
        if cursor == child || !owner_nodes.insert(cursor) {
            // The child is already present, or the existing chain is cyclic.
            return;
        }
        owner_chain.push(cursor);
        match entries.get(&cursor).copied() {
            Some(next) if next != 0 => cursor = next,
            _ => break,
        }
    }

    // Appending an existing chain is safe only if it does not point back into
    // the owner's chain. Bound the traversal by detecting malformed cycles.
    let mut child_nodes = HashSet::new();
    cursor = child;
    while cursor != 0 {
        if owner_nodes.contains(&cursor) || !child_nodes.insert(cursor) {
            return;
        }
        match entries.get(&cursor).copied() {
            Some(next) => cursor = next,
            None => break,
        }
    }

    let tail = *owner_chain.last().expect("the owner chain starts at owner");
    entries.insert(tail, child);
}

/// The line the generated root task built for the exception that escaped
/// `main`.
static REPORT: Mutex<Option<String>> = Mutex::new(None);

/// Keeps `line` for [`zirk_rt_uncaught_exception`]. It is built while the
/// exception object is alive and reported once every task has finished.
///
/// # Safety
///
/// `line` must be a live `String` of this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_hold_uncaught_report(line: *const c_void) {
    let line =
        unsafe { crate::string::borrow(line) }.map(|line| unsafe { line.as_str() }.to_string());
    *REPORT.lock().unwrap_or_else(PoisonError::into_inner) = line;
}

/// Reports an exception that escaped `main` uncaught and terminates
/// (roadmap Phase 4b) — `docs/ERROR_RESOURCE_PERMISSION_SEMANTICS.md`
/// section 3: "an uncaught `main` exception emits a diagnostic/trace and
/// exits nonzero". A fixed message rather than the exception's own: reading
/// its `message()` dynamically would need a virtual call built by hand at
/// the one codegen site (`emit_c_entrypoint`) that runs outside the
/// ordinary IR-driven emission pipeline this pass's other work goes
/// through — the same narrowing `stack_trace()`'s own empty stub already
/// makes, for the same reason (rich diagnostics are a separate piece).
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_uncaught_exception() {
    if let Some(line) = REPORT.lock().unwrap_or_else(PoisonError::into_inner).take() {
        crate::failure::fatal(&line);
    }
    if !zirk_rt_has_pending_exception() {
        return;
    }
    if crate::stack_limit::is_stack_overflow(PENDING.with(|cell| cell.get())) {
        crate::failure::fatal("stack overflow: a `StackOverflowError` escaped `main` uncaught")
    }
    crate::failure::fatal("an exception escaped `main` uncaught")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_exception_edges_are_traced_only_while_the_owner_is_live() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();
        let owner = unsafe { crate::memory::zirk_rt_alloc(crate::collector::HEADER_BYTES, 8) };
        unsafe {
            *(owner as *mut *mut c_void) =
                crate::array::zirk_rt_array_descriptor.as_ptr() as *mut c_void
        };
        let trace = unsafe { zirk_rt_stack_trace(owner) };
        let mut root = owner;
        let mut roots = [&mut root as *mut *mut c_void as *mut c_void];
        unsafe { crate::zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        crate::collector::collect_for_tests();
        assert!(crate::collector::is_live_for_tests(trace));
        crate::zirk_rt_pop_frame();
        crate::collector::collect_for_tests();
        assert!(!crate::collector::is_live_for_tests(owner));
        assert!(!crate::collector::is_live_for_tests(trace));
        assert!(
            !stack_traces()
                .lock()
                .unwrap()
                .contains_key(&(owner as usize))
        );
        crate::collector::reset_state_for_tests();
    }

    #[test]
    fn suppressed_exception_cache_edge_is_traced_and_pruned_with_its_owner() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();
        let owner = unsafe { crate::memory::zirk_rt_alloc(crate::collector::HEADER_BYTES, 8) };
        let suppressed = unsafe { crate::memory::zirk_rt_alloc(crate::collector::HEADER_BYTES, 8) };
        unsafe {
            *(owner as *mut *mut c_void) =
                crate::array::zirk_rt_array_descriptor.as_ptr() as *mut c_void;
            *(suppressed as *mut *mut c_void) =
                crate::array::zirk_rt_array_descriptor.as_ptr() as *mut c_void;
            zirk_rt_set_suppressed(owner, suppressed);
        }
        let mut root = owner;
        let mut roots = [&mut root as *mut *mut c_void as *mut c_void];
        unsafe { crate::zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        crate::collector::collect_for_tests();
        assert!(crate::collector::is_live_for_tests(suppressed));
        crate::zirk_rt_pop_frame();
        crate::collector::collect_for_tests();
        assert!(!crate::collector::is_live_for_tests(owner));
        assert!(!crate::collector::is_live_for_tests(suppressed));
        assert!(
            !suppressed_entries()
                .lock()
                .unwrap()
                .contains_key(&(owner as usize))
        );
        crate::collector::reset_state_for_tests();
    }

    #[test]
    fn suppressed_exception_links_append_without_overwriting_or_creating_cycles() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();
        let make_throwable = || unsafe {
            let object = crate::memory::zirk_rt_alloc(crate::collector::HEADER_BYTES, 8);
            *(object as *mut *mut c_void) =
                crate::array::zirk_rt_array_descriptor.as_ptr() as *mut c_void;
            object
        };
        let primary = make_throwable();
        let existing = make_throwable();
        let later = make_throwable();

        unsafe {
            zirk_rt_set_suppressed(primary, existing);
            zirk_rt_set_suppressed(primary, later);
        }
        assert_eq!(zirk_rt_suppressed(primary), existing);
        assert_eq!(zirk_rt_suppressed(existing), later);
        assert!(zirk_rt_suppressed(later).is_null());

        // Repeating a cause or linking back into the chain must not replace
        // the original edge or introduce a cycle.
        unsafe {
            zirk_rt_set_suppressed(primary, existing);
            zirk_rt_set_suppressed(later, primary);
        }
        assert_eq!(zirk_rt_suppressed(primary), existing);
        assert_eq!(zirk_rt_suppressed(existing), later);
        assert!(zirk_rt_suppressed(later).is_null());

        let mut entries = suppressed_entries().lock().unwrap();
        for object in [primary, existing, later] {
            entries.remove(&(object as usize));
        }
        drop(entries);
        crate::collector::reset_state_for_tests();
    }
}
