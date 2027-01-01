//! Stack exhaustion detection.
//!
//! Every function the compiler lowers from source asks on entry whether the
//! running stack is nearly spent, and raises `StackOverflowError` through the
//! ordinary pending-exception path when it is. The check leaves headroom below
//! the reported limit so the runtime, the collector and cleanup code can still
//! run while the error propagates.
//!
//! The limit of the current stack is a thread-local. A task context installs
//! its own stack's limit for the duration of each resume ([`enter`]); any other
//! thread (parallel workers, `Thread.run`) asks the operating system the first
//! time a check reaches it.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use corosensei::stack::DefaultStack;

/// Not yet computed: every stack address is below it, so the first check takes
/// the slow path.
const UNKNOWN: usize = usize::MAX;

/// Largest reserve kept at the bottom of a stack.
const MAX_HEADROOM: usize = 256 * 1024;

thread_local! {
    static LIMIT: Cell<usize> = const { Cell::new(UNKNOWN) };
    /// The copies of `LIMIT` this thread's generated code compares against,
    /// one for each compiled module that has run on it.
    static CELLS: RefCell<Vec<*mut usize>> = const { RefCell::new(Vec::new()) };
    /// The copy that code loaded into a running process compares against: it
    /// has no thread-local storage of its own.
    static LOADED: Cell<usize> = const { Cell::new(UNKNOWN) };
    /// Set by a failed check until the error it leads to is thrown.
    static RAISING: Cell<bool> = const { Cell::new(false) };
    /// The last `StackOverflowError` thrown on this thread.
    static RAISED: Cell<*const c_void> = const { Cell::new(std::ptr::null()) };
}

/// The lowest address a Zirk frame may reach on a stack of `size` bytes whose
/// lowest usable address is `low`.
pub(crate) fn floor(low: usize, size: usize) -> usize {
    low + (size / 4).min(MAX_HEADROOM)
}

/// Installs `limit` until the returned guard is dropped.
pub(crate) fn enter(limit: usize) -> Restore {
    Restore(install(limit))
}

fn install(limit: usize) -> usize {
    CELLS.with_borrow(|cells| {
        for &cell in cells {
            // SAFETY: a registered cell is thread-local storage of this
            // thread's generated code, which lives as long as the thread.
            unsafe { cell.write(limit) };
        }
    });
    LIMIT.replace(limit)
}

pub(crate) struct Restore(usize);

impl Drop for Restore {
    fn drop(&mut self) {
        install(self.0);
    }
}

/// The slow path of the check generated code makes on entry to a function:
/// it compares the address of its own frame with `cell`, this thread's copy of
/// the limit, and asks only when the frame is below it. A cell starts above
/// every address, so its first use registers it here.
///
/// # Safety
///
/// `cell` must be writable thread-local storage of the calling thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_stack_check(cell: *mut usize) -> bool {
    let exhausted = exhausted();
    CELLS.with_borrow_mut(|cells| {
        if !cells.contains(&cell) {
            cells.push(cell);
        }
    });
    // SAFETY: the caller's contract.
    unsafe { cell.write(LIMIT.get()) };
    exhausted
}

/// This thread's copy of the limit, for code loaded into a running process.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_stack_limit_cell() -> *mut usize {
    LOADED.with(Cell::as_ptr)
}

/// Whether the running stack is too deep for another Zirk frame.
#[inline(never)]
fn exhausted() -> bool {
    let probe = 0u8;
    let address = std::hint::black_box(&probe) as *const u8 as usize;
    address < LIMIT.get() && exhausted_slow(address)
}

#[cold]
fn exhausted_slow(address: usize) -> bool {
    let mut limit = LIMIT.get();
    if limit == UNKNOWN {
        // Zero disables the check on a host that cannot report its stack.
        limit = thread_stack_bounds().map_or(0, |(low, size)| floor(low, size));
        LIMIT.set(limit);
    }
    let exhausted = address < limit;
    if exhausted {
        RAISING.set(true);
    }
    exhausted
}

/// Called by `zirk_rt_throw`: remembers the error raised for a failed check.
pub(crate) fn note_throw(exception: *const c_void) {
    if RAISING.replace(false) {
        RAISED.set(exception);
    }
}

/// Remembers here a stack exhaustion error raised on another thread.
pub(crate) fn adopt_stack_overflow(exception: *const c_void) {
    RAISED.set(exception);
}

/// Whether `exception` is the stack exhaustion error raised on this thread.
pub(crate) fn is_stack_overflow(exception: *const c_void) -> bool {
    !exception.is_null() && RAISED.get() == exception
}

/// Room the native code that recurses over input needs: the deepest accepted
/// document, with the frames of an unoptimized build.
const DEEP_STACK_BYTES: usize = 4 * 1024 * 1024;

thread_local! {
    /// The spare stack of this thread, kept between calls.
    static DEEP_STACK: Cell<Option<DefaultStack>> = const { Cell::new(None) };
}

/// Runs `recurse` where its recursion fits, so the depth limits of operations
/// over input do not depend on the stack of the calling task or on the build
/// profile. `recurse` must not run Zirk code or suspend.
pub(crate) fn on_deep_stack<T>(recurse: impl FnOnce() -> T) -> T {
    let probe = 0u8;
    let address = std::hint::black_box(&probe) as *const u8 as usize;
    let mut limit = LIMIT.get();
    if limit == UNKNOWN {
        limit = thread_stack_bounds().map_or(0, |(low, size)| floor(low, size));
        LIMIT.set(limit);
    }
    if limit != 0 && address.saturating_sub(limit) >= DEEP_STACK_BYTES {
        return recurse();
    }
    let mut stack = DEEP_STACK.take().unwrap_or_else(|| {
        DefaultStack::new(DEEP_STACK_BYTES).expect("allocate a stack for input recursion")
    });
    let result = corosensei::on_stack(&mut stack, recurse);
    DEEP_STACK.set(Some(stack));
    result
}

/// Lowest usable address and size of the calling operating-system thread.
#[cfg(target_os = "macos")]
fn thread_stack_bounds() -> Option<(usize, usize)> {
    // SAFETY: both calls only read the calling thread's own attributes.
    let (top, size) = unsafe {
        let thread = libc::pthread_self();
        (
            libc::pthread_get_stackaddr_np(thread) as usize,
            libc::pthread_get_stacksize_np(thread),
        )
    };
    Some((top.checked_sub(size)?, size))
}

#[cfg(target_os = "linux")]
fn thread_stack_bounds() -> Option<(usize, usize)> {
    // SAFETY: `attr` is initialized by `pthread_getattr_np` before it is read
    // and destroyed exactly once.
    unsafe {
        let mut attr: libc::pthread_attr_t = std::mem::zeroed();
        if libc::pthread_getattr_np(libc::pthread_self(), &mut attr) != 0 {
            return None;
        }
        let mut low: *mut c_void = std::ptr::null_mut();
        let mut size: usize = 0;
        let status = libc::pthread_attr_getstack(&attr, &mut low, &mut size);
        libc::pthread_attr_destroy(&mut attr);
        (status == 0).then_some((low as usize, size))
    }
}

#[cfg(windows)]
fn thread_stack_bounds() -> Option<(usize, usize)> {
    let mut low: usize = 0;
    let mut high: usize = 0;
    // SAFETY: both pointers refer to live locals.
    unsafe {
        windows_sys::Win32::System::Threading::GetCurrentThreadStackLimits(&mut low, &mut high)
    };
    Some((low, high.checked_sub(low)?))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn thread_stack_bounds() -> Option<(usize, usize)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[inline(never)]
    fn descend(depth: usize) -> usize {
        let frame = std::hint::black_box([0u8; 1024]);
        if exhausted() {
            return depth;
        }
        descend(depth + 1) + usize::from(std::hint::black_box(frame)[0])
    }

    #[test]
    fn input_recursion_fits_when_the_calling_stack_is_small() {
        #[inline(never)]
        fn frames(depth: usize) -> usize {
            let frame = std::hint::black_box([0u8; 4096]);
            if depth == 0 {
                return usize::from(frame[0]);
            }
            frames(depth - 1) + 1
        }
        let mut context = crate::context::spawn_default(|_| on_deep_stack(|| frames(256)));
        assert!(matches!(
            context.resume(),
            crate::context::Run::Finished(256)
        ));
    }

    #[test]
    fn a_plain_thread_reports_exhaustion_before_its_stack_ends() {
        let depth = std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(|| descend(0))
            .unwrap()
            .join()
            .unwrap();
        assert!(depth > 100, "only {depth} frames fitted");
    }

    #[test]
    fn a_registered_cell_follows_the_stack_that_is_running() {
        std::thread::spawn(|| {
            let mut cell = UNKNOWN;
            // SAFETY: the cell outlives this thread's last use of it.
            assert!(!unsafe { zirk_rt_stack_check(&mut cell) });
            let own = cell;
            assert_ne!(own, UNKNOWN);
            let inside = enter(own + 1);
            assert_eq!(unsafe { std::ptr::read_volatile(&cell) }, own + 1);
            drop(inside);
            assert_eq!(unsafe { std::ptr::read_volatile(&cell) }, own);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_task_context_reports_exhaustion_before_its_stack_ends() {
        let mut context = crate::context::spawn_default(|_| descend(0));
        let crate::context::Run::Finished(depth) = context.resume() else {
            panic!("the task does not suspend");
        };
        assert!(depth > 20, "only {depth} frames fitted");
    }
}
