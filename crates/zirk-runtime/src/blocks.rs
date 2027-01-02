//! Where collector objects live: blocks of one size class each, the runs of
//! free slots that threads allocate from, and the large objects.
//!
//! # Blocks
//!
//! A block is [`BLOCK_BYTES`] long and aligned to its length. It starts with a
//! [`BlockHeader`] and holds equal slots from [`FIRST_SLOT`] on. Whether a slot
//! is allocated, reached by the current collection, or owes a teardown is a bit
//! in the header, so a sweep reads no dead object.
//!
//! # Runs
//!
//! A thread never allocates from a block directly. It takes a run of adjacent
//! free slots, whose allocation bits are set when it is taken, and then only
//! advances a cursor and zeroes each slot it uses: see [`ThreadHeap`]. Several
//! threads can hold runs of one block.
//!
//! Every function that reads or writes a header needs the heap's lock or a
//! stopped world, except [`holds_small`], which reads what is atomic in it.

use crate::collector::AddressHasher;
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::cell::{Cell, UnsafeCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
pub(crate) use zirk_runtime_core::heap_abi::CLASS_GRANULE;
pub(crate) use zirk_runtime_core::heap_abi::{
    CLASS_COUNT, CLASS_SIZES, OBJECT_SIZE, RUN_CURSOR, RUN_LIMIT, RUN_STRIDE,
};
use zirk_runtime_core::heap_abi::{CLASS_OF, LARGEST_SLOT};

pub(crate) const BLOCK_BYTES: usize = 1 << 16;
/// What a dead object is overwritten with under `ZIRK_GC_POISON`.
const POISON: u8 = 0xDB;
/// Offset of the first slot, past the header.
const FIRST_SLOT: usize = 1024;

/// The class that serves `size` bytes, or `None` for a large object.
#[inline]
pub(crate) fn class_of(size: usize) -> Option<usize> {
    (size <= LARGEST_SLOT).then(|| usize::from(CLASS_OF[size.div_ceil(CLASS_GRANULE)]))
}

const MAX_SLOTS: usize = (BLOCK_BYTES - FIRST_SLOT) / CLASS_SIZES[0];
const WORDS: usize = MAX_SLOTS.div_ceil(64);
/// The longest run a thread takes, in bytes. A thread's first run of a class is
/// [`FIRST_RUN_BYTES`] long, and each refill doubles it up to this. Shorter
/// ones make the threads that allocate much meet more often; a whole block is
/// slower when there is only one.
const LARGEST_RUN_BYTES: usize = BLOCK_BYTES / 2;
pub(crate) const FIRST_RUN_BYTES: usize = 512;

#[repr(C)]
struct BlockHeader {
    slot_size: AtomicUsize,
    slots: AtomicUsize,
    class: Cell<usize>,
    /// `ceil(2^32 / slot_size)`, to divide an offset by the slot size.
    reciprocal: AtomicU64,
    /// The first bitmap word that may still hold a free slot.
    search: Cell<usize>,
    /// Only written with the heap's lock held or the world stopped. Bits are
    /// set with release ordering, for [`holds_small`].
    allocated: [AtomicU64; WORDS],
    marked: [Cell<u64>; WORDS],
    /// Slots whose object must be torn down when it dies. Running threads set
    /// these without the heap's lock.
    teardown: [AtomicU64; WORDS],
}

impl BlockHeader {
    #[inline(always)]
    fn slot_size(&self) -> usize {
        self.slot_size.load(Ordering::Relaxed)
    }

    #[inline(always)]
    fn slots(&self) -> usize {
        self.slots.load(Ordering::Relaxed)
    }

    /// The slot that starts at `offset`, if one does. For any other offset the
    /// answer is some slot, below [`MAX_SLOTS`].
    #[inline(always)]
    fn index_at(&self, offset: usize) -> usize {
        ((offset as u64 * self.reciprocal.load(Ordering::Relaxed)) >> 32) as usize
    }

    #[inline(always)]
    fn allocated(&self, word: usize) -> u64 {
        self.allocated[word].load(Ordering::Relaxed)
    }
}

const _: () = assert!(size_of::<BlockHeader>() <= FIRST_SLOT && FIRST_SLOT.is_multiple_of(16));

/// The page map: which heap, if any, has a block in each [`BLOCK_BYTES`]
/// stretch of the address space. Two loads answer whether a pointer can be a
/// small object, on any platform and without reserving address space.
const LEAF_BITS: u32 = 16;
/// Owning heap ids; zero where there is no block.
type Leaf = [AtomicU64; 1 << LEAF_BITS];
static PAGE_MAP: [AtomicPtr<Leaf>; 1 << LEAF_BITS] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; 1 << LEAF_BITS];

/// The page map entry for `address`, or `None` where no block ever was.
#[inline]
fn map_entry(address: usize) -> Option<&'static AtomicU64> {
    let key = address / BLOCK_BYTES;
    let leaf = PAGE_MAP.get(key >> LEAF_BITS)?.load(Ordering::Acquire);
    // SAFETY: a leaf, once published, is never freed.
    unsafe { leaf.as_ref() }.map(|leaf| &leaf[key & ((1 << LEAF_BITS) - 1)])
}

fn publish_block(block: *mut BlockHeader, heap: u64) {
    let key = block as usize / BLOCK_BYTES;
    let Some(root) = PAGE_MAP.get(key >> LEAF_BITS) else {
        crate::failure::fatal("internal error: the heap lies outside the collector's address map")
    };
    if root.load(Ordering::Acquire).is_null() {
        let layout = Layout::new::<Leaf>();
        // SAFETY: an all-zero leaf says there is no block anywhere in it.
        let leaf = unsafe { alloc_zeroed(layout) }.cast::<Leaf>();
        if leaf.is_null() {
            crate::failure::zirk_rt_allocation_failed();
        }
        if root
            .compare_exchange(
                std::ptr::null_mut(),
                leaf,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            // SAFETY: nobody else saw this leaf.
            unsafe { dealloc(leaf.cast(), layout) };
        }
    }
    if let Some(entry) = map_entry(block as usize) {
        entry.store(heap, Ordering::Release);
    }
}

fn unpublish_block(block: *mut BlockHeader) {
    if let Some(entry) = map_entry(block as usize) {
        entry.store(0, Ordering::Release);
    }
}

/// Whether `address` is the base of a small object of the heap `heap`, asked
/// without its lock. Where [`Space::contains`] says yes, this can only say no
/// for a large object.
///
/// # Safety
///
/// No sweep of that heap may run during the call: the caller is a mutator of it
/// that is neither parked nor in a blocked section.
#[inline]
pub(crate) unsafe fn holds_small(heap: u64, address: usize) -> bool {
    if map_entry(address).is_none_or(|entry| entry.load(Ordering::Acquire) != heap) {
        return false;
    }
    // SAFETY: the heap has a block there, which it releases only in a sweep. No
    // exclusive reference to a header exists outside one either.
    let block = unsafe { &*((address / BLOCK_BYTES * BLOCK_BYTES) as *const BlockHeader) };
    let Some(offset) = (address % BLOCK_BYTES).checked_sub(FIRST_SLOT) else {
        return false;
    };
    let index = block.index_at(offset);
    let Some(word) = block.allocated.get(index / 64) else {
        return false;
    };
    // An empty block may be given to another class meanwhile. A bit set after
    // that was stored later than the new sizes, so once it is seen, the sizes
    // read next are the ones it goes with.
    word.load(Ordering::Acquire) >> (index % 64) & 1 != 0
        && index * block.slot_size() == offset
        && index < block.slots()
}

/// [`Space::set_teardown`] without the lock of the heap `heap`. Says no, having
/// done nothing, for what [`holds_small`] does not find.
///
/// # Safety
///
/// As for [`holds_small`].
#[inline]
pub(crate) unsafe fn set_small_teardown(heap: u64, address: usize) -> bool {
    // SAFETY: passed on from the caller.
    if !unsafe { holds_small(heap, address) } {
        return false;
    }
    // SAFETY: the address is a slot of this block, which stays until a sweep.
    let block = unsafe { &*((address / BLOCK_BYTES * BLOCK_BYTES) as *const BlockHeader) };
    let index = block.index_at(address % BLOCK_BYTES - FIRST_SLOT);
    // The collection that reads this stops the thread first, which orders it.
    block.teardown[index / 64].fetch_or(1 << (index % 64), Ordering::Relaxed);
    true
}

/// A new block's memory, [`BLOCK_BYTES`] long and aligned to its length.
///
/// It comes straight from the system, and not from the C allocator, so that
/// giving a block back lowers what the process holds.
#[cfg(unix)]
fn map_block() -> *mut BlockHeader {
    // SAFETY: a new anonymous mapping overlaps nothing.
    let raw = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            2 * BLOCK_BYTES,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if raw == libc::MAP_FAILED {
        crate::failure::zirk_rt_allocation_failed();
    }
    // Twice the length holds an aligned block; what is around it goes back.
    let before = (raw as usize).next_multiple_of(BLOCK_BYTES) - raw as usize;
    // SAFETY: all of these lie inside the mapping, and only the block is used.
    unsafe {
        let block = raw.byte_add(before);
        if before != 0 {
            libc::munmap(raw, before);
        }
        libc::munmap(block.byte_add(BLOCK_BYTES), BLOCK_BYTES - before);
        block.cast()
    }
}

/// # Safety
///
/// `block` must come from [`map_block`] and be used no more.
#[cfg(unix)]
unsafe fn unmap_block(block: *mut BlockHeader) {
    // A refusal, which a system short of room to record mappings can give,
    // leaves the block mapped and unused.
    // SAFETY: the caller's promise; the block is a mapping of this length.
    unsafe { libc::munmap(block.cast(), BLOCK_BYTES) };
}

/// A new block's memory. The system places every allocation on a
/// [`BLOCK_BYTES`] boundary.
#[cfg(windows)]
fn map_block() -> *mut BlockHeader {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
    };
    // SAFETY: a new allocation overlaps nothing.
    let block = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            BLOCK_BYTES,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if block.is_null() {
        crate::failure::zirk_rt_allocation_failed();
    }
    assert!(
        (block as usize).is_multiple_of(BLOCK_BYTES),
        "a block is not aligned"
    );
    block.cast()
}

/// # Safety
///
/// `block` must come from [`map_block`] and be used no more.
#[cfg(windows)]
unsafe fn unmap_block(block: *mut BlockHeader) {
    use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
    // SAFETY: the caller's promise; releasing takes the base and no length.
    unsafe { VirtualFree(block.cast(), 0, MEM_RELEASE) };
}

/// A large object's own record.
struct Large {
    size: usize,
    marked: Cell<bool>,
    teardown: Cell<bool>,
}

fn large_layout(size: usize) -> Layout {
    Layout::from_size_align(crate::memory::large_capacity(size), 16)
        .unwrap_or_else(|_| crate::failure::zirk_rt_allocation_failed())
}

/// Where a live pointer's bits are.
enum Slot<'a> {
    Small(&'a BlockHeader, usize),
    Large(&'a Large),
}

static NEXT_HEAP_ID: AtomicU64 = AtomicU64::new(1);

/// One heap's blocks and large objects.
pub(crate) struct Space {
    id: u64,
    blocks: Vec<*mut BlockHeader>,
    /// Blocks of each class that may have a free slot.
    partial: [Vec<*mut BlockHeader>; CLASS_COUNT],
    /// Blocks with no allocated slot, ready for any class.
    empty: Vec<*mut BlockHeader>,
    large: HashMap<usize, Large, std::hash::BuildHasherDefault<AddressHasher>>,
}

impl Default for Space {
    fn default() -> Self {
        Space {
            id: NEXT_HEAP_ID.fetch_add(1, Ordering::Relaxed),
            blocks: Vec::new(),
            partial: std::array::from_fn(|_| Vec::new()),
            empty: Vec::new(),
            large: HashMap::default(),
        }
    }
}

impl Space {
    /// What the page map calls this heap.
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// The block `address` is an allocated slot of, and which one. Only the
    /// first byte of a slot counts: a pointer into an object is not the object.
    #[inline]
    fn small(&self, address: usize) -> Option<(&BlockHeader, usize)> {
        // Relaxed is enough: a heap's own entries are written under its lock or
        // with the world stopped, which its readers have synchronized with.
        if map_entry(address)?.load(Ordering::Relaxed) != self.id {
            return None;
        }
        // SAFETY: this heap has a block there, which only it releases, after
        // removing it from the map.
        let block = unsafe { &*((address / BLOCK_BYTES * BLOCK_BYTES) as *const BlockHeader) };
        let offset = (address % BLOCK_BYTES).checked_sub(FIRST_SLOT)?;
        let index = block.index_at(offset);
        let exact = index * block.slot_size() == offset && index < block.slots();
        (exact && block.allocated(index / 64) >> (index % 64) & 1 != 0).then_some((block, index))
    }

    #[inline]
    fn slot(&self, address: usize) -> Option<Slot<'_>> {
        match self.small(address) {
            Some((block, index)) => Some(Slot::Small(block, index)),
            None if self.large.is_empty() => None,
            None => self.large.get(&address).map(Slot::Large),
        }
    }

    /// Whether `address` is the base of an object of this heap. A slot of a run
    /// that no allocation has used yet counts too: it is all zero.
    pub(crate) fn contains(&self, address: &usize) -> bool {
        self.slot(*address).is_some()
    }

    /// Marks the object at `address`. True if it is one and was not marked.
    #[inline]
    pub(crate) fn mark(&self, address: usize) -> bool {
        match self.slot(address) {
            Some(Slot::Small(block, index)) => set_mark(block, index),
            Some(Slot::Large(large)) => !large.marked.replace(true),
            None => false,
        }
    }

    /// [`Self::mark`] for what a typed reference field holds: null, or the
    /// address of an object. A small one therefore needs no search and no
    /// check of its slot, only its bit. Large objects, and objects that are not
    /// this heap's (literals), take the searched path.
    #[inline(always)]
    pub(crate) fn mark_field(&self, address: usize) -> bool {
        if address == 0 {
            return false;
        }
        if map_entry(address).is_none_or(|entry| entry.load(Ordering::Relaxed) != self.id) {
            return self.mark(address);
        }
        // SAFETY: this heap has a block there, as in `small`.
        let block = unsafe { &*((address / BLOCK_BYTES * BLOCK_BYTES) as *const BlockHeader) };
        let offset = (address % BLOCK_BYTES).wrapping_sub(FIRST_SLOT);
        let index = block.index_at(offset);
        debug_assert!(
            self.small(address).is_some_and(|(_, found)| found == index),
            "a reference field holds what is not an object"
        );
        set_mark(block, index)
    }

    pub(crate) fn is_marked(&self, address: usize) -> bool {
        match self.slot(address) {
            Some(Slot::Small(block, index)) => {
                block.marked[index / 64].get() >> (index % 64) & 1 != 0
            }
            Some(Slot::Large(large)) => large.marked.get(),
            None => false,
        }
    }

    /// Whether `address` is an object this collection did not reach.
    pub(crate) fn is_dead(&self, address: usize) -> bool {
        self.contains(&address) && !self.is_marked(address)
    }

    /// Records that the object at `address` must be torn down when it dies.
    pub(crate) fn set_teardown(&self, address: usize) {
        match self.slot(address) {
            Some(Slot::Small(block, index)) => {
                block.teardown[index / 64].fetch_or(1 << (index % 64), Ordering::Relaxed);
            }
            Some(Slot::Large(large)) => large.teardown.set(true),
            None => crate::failure::fatal(
                "internal error: a teardown was recorded for something the heap does not hold",
            ),
        }
    }

    #[cfg(test)]
    pub(crate) fn owes_teardown(&self, address: usize) -> bool {
        match self.slot(address) {
            Some(Slot::Small(block, index)) => {
                block.teardown[index / 64].load(Ordering::Relaxed) >> (index % 64) & 1 != 0
            }
            Some(Slot::Large(large)) => large.teardown.get(),
            None => false,
        }
    }

    /// The size of the large object at `address`, if it is one.
    pub(crate) fn large_size(&self, address: usize) -> Option<usize> {
        self.large.get(&address).map(|large| large.size)
    }

    /// Allocates `size` zeroed bytes on their own.
    pub(crate) fn allocate_large(&mut self, size: usize) -> *mut c_void {
        // SAFETY: `size` is larger than a slot, so it is not zero.
        let object = unsafe { alloc_zeroed(large_layout(size)) };
        if object.is_null() {
            crate::failure::zirk_rt_allocation_failed();
        }
        self.large.insert(
            object as usize,
            Large {
                size,
                marked: Cell::new(false),
                teardown: Cell::new(false),
            },
        );
        object.cast()
    }

    /// Takes up to `want` adjacent free slots of `class`, sets their allocation
    /// bits and returns the first one's address and how many they are. The
    /// memory still holds what was there.
    pub(crate) fn take_run(&mut self, class: usize, want: usize) -> (usize, usize) {
        loop {
            let Some(&block) = self.partial[class].last() else {
                let block = self.empty.pop().unwrap_or_else(|| self.new_block());
                // SAFETY: the block is this heap's and has no allocated slot.
                unsafe { self.format(block, class) };
                self.partial[class].push(block);
                continue;
            };
            // SAFETY: the heap's lock is held, so nothing else writes this header.
            let header = unsafe { &*block };
            match free_run(header, want) {
                Some((first, count)) => {
                    for_each_word(first, count, |word, bits| {
                        let set = header.allocated(word) | bits;
                        header.allocated[word].store(set, Ordering::Release);
                    });
                    let start = block as usize + FIRST_SLOT + first * header.slot_size();
                    return (start, count);
                }
                None => {
                    self.partial[class].pop();
                }
            }
        }
    }

    fn new_block(&mut self) -> *mut BlockHeader {
        let block = map_block();
        self.blocks.push(block);
        block
    }

    /// Writes the header of a block that is about to serve `class`.
    ///
    /// # Safety
    /// `block` must belong to this heap and hold no allocated slot.
    unsafe fn format(&mut self, block: *mut BlockHeader, class: usize) {
        let slot_size = CLASS_SIZES[class];
        // SAFETY: the header fits before the first slot. It is all zero in a new
        // block, which is valid for each of its fields.
        let header = unsafe { &*block };
        // A new block's bits are zero, and so are those a sweep left empty.
        debug_assert!((0..WORDS).all(|word| {
            header.allocated(word)
                | header.marked[word].get()
                | header.teardown[word].load(Ordering::Relaxed)
                == 0
        }));
        let slots = (BLOCK_BYTES - FIRST_SLOT) / slot_size;
        let reciprocal = (1u64 << 32).div_ceil(slot_size as u64);
        header.slot_size.store(slot_size, Ordering::Relaxed);
        header.slots.store(slots, Ordering::Relaxed);
        header.reciprocal.store(reciprocal, Ordering::Relaxed);
        header.class.set(class);
        header.search.set(0);
        publish_block(block, self.id);
    }

    /// Returns a run's unused slots, from `from` up to `limit`.
    pub(crate) fn free_tail(&mut self, from: usize, limit: usize) {
        if from == limit {
            return;
        }
        let block = (from / BLOCK_BYTES * BLOCK_BYTES) as *mut BlockHeader;
        // SAFETY: a run lies inside one block of this heap, and the world is
        // stopped.
        let header = unsafe { &mut *block };
        let first = (from - block as usize - FIRST_SLOT) / header.slot_size();
        let count = (limit - from) / header.slot_size();
        for_each_word(first, count, |word, bits| {
            *header.allocated[word].get_mut() &= !bits;
        });
    }

    /// Frees every object that is not marked, calling `teardown` first for
    /// those that owe one, and clears the marks. Returns the bytes that stay
    /// allocated. A dead object that owes no teardown is not read; in debug
    /// builds `inspect` sees each of them. With `poison`, every dead object is
    /// overwritten with [`POISON`], so that a reference the collector missed
    /// reads as garbage from then on.
    pub(crate) fn sweep(
        &mut self,
        poison: bool,
        mut teardown: impl FnMut(*mut c_void),
        inspect: impl Fn(*mut c_void),
    ) -> usize {
        let mut live_bytes = 0;
        for list in &mut self.partial {
            list.clear();
        }
        self.empty.clear();
        for &block in &self.blocks {
            // SAFETY: the world is stopped, and teardowns only reach the object
            // they are given.
            let header = unsafe { &mut *block };
            let slot_size = header.slot_size();
            let mut live = 0;
            for word in 0..WORDS {
                let allocated = header.allocated(word);
                let marked = header.marked[word].replace(0);
                let owed = header.teardown[word].load(Ordering::Relaxed);
                let base = block as usize + FIRST_SLOT + word * 64 * slot_size;
                if cfg!(debug_assertions) {
                    for bit in bits(allocated & !marked & !owed) {
                        let object = (base + bit * slot_size) as *mut c_void;
                        inspect(object);
                        // A later run may leave this slot unused, and nothing
                        // else tells that slot from an object: see
                        // [`forget_runs`]. Without a descriptor it owes nothing.
                        // SAFETY: a dead slot, which holds at least a header.
                        unsafe { object.cast::<usize>().write(0) };
                    }
                }
                for bit in bits(owed & !marked) {
                    let object = (base + bit * slot_size) as *mut c_void;
                    teardown(object);
                    if cfg!(debug_assertions) {
                        // SAFETY: as above.
                        unsafe { object.cast::<usize>().write(0) };
                    }
                }
                if poison {
                    for bit in bits(allocated & !marked) {
                        let slot = (base + bit * slot_size) as *mut u8;
                        // SAFETY: a dead slot, not reused before it is zeroed.
                        unsafe { slot.write_bytes(POISON, slot_size) };
                    }
                }
                *header.allocated[word].get_mut() = allocated & marked;
                header.teardown[word].store(owed & marked, Ordering::Relaxed);
                live += (allocated & marked).count_ones() as usize;
            }
            header.search.set(0);
            live_bytes += live * slot_size;
            if live == 0 {
                self.empty.push(block);
            } else if live < header.slots() {
                self.partial[header.class.get()].push(block);
            }
        }
        self.large.retain(|&address, large| {
            let object = address as *mut c_void;
            if large.marked.replace(false) {
                live_bytes += large.size;
                return true;
            }
            if large.teardown.get() {
                teardown(object);
            } else if cfg!(debug_assertions) {
                inspect(object);
            }
            if poison {
                // SAFETY: the object is dead and its memory still allocated.
                unsafe { (address as *mut u8).write_bytes(POISON, large.size) };
            }
            // SAFETY: the layout `allocate_large` used.
            unsafe { dealloc(address as *mut u8, large_layout(large.size)) };
            false
        });
        live_bytes
    }

    /// Gives back the empty blocks beyond `keep`. Call after a sweep, while the
    /// heap is still locked.
    pub(crate) fn release_empty(&mut self, keep: usize) {
        if self.empty.len() <= keep {
            return;
        }
        let excess = self.empty.split_off(keep);
        // The map entry goes first. Once freed, the address can be anyone's: an
        // entry left behind would have a lookup read it as a header of this
        // heap, and one cleared later could be another heap's new block.
        for &block in &excess {
            unpublish_block(block);
        }
        self.blocks.retain(|&block| {
            map_entry(block as usize).is_some_and(|entry| entry.load(Ordering::Relaxed) != 0)
        });
        for block in excess {
            // SAFETY: nothing refers to the block any more.
            unsafe { unmap_block(block) };
        }
    }

    #[cfg(test)]
    pub(crate) fn block_counts(&self) -> (usize, usize) {
        (self.blocks.len(), self.empty.len())
    }

    /// Gives every block back. Call only after a sweep that left nothing.
    pub(crate) fn release_blocks(&mut self) {
        for list in &mut self.partial {
            list.clear();
        }
        self.empty.clear();
        for block in self.blocks.drain(..) {
            unpublish_block(block);
            // SAFETY: nothing refers to the block any more.
            unsafe { unmap_block(block) };
        }
    }
}

/// Sets a slot's mark bit. True if it was not set.
#[inline(always)]
fn set_mark(block: &BlockHeader, index: usize) -> bool {
    let word = &block.marked[index / 64];
    let bit = 1u64 << (index % 64);
    let before = word.get();
    word.set(before | bit);
    before & bit == 0
}

/// Calls `apply` with each bitmap word that `count` slots from `first` on have
/// a bit in, and those bits.
#[inline]
fn for_each_word(first: usize, count: usize, mut apply: impl FnMut(usize, u64)) {
    // A run in a fragmented block is often one slot.
    if count == 1 {
        return apply(first / 64, 1 << (first % 64));
    }
    let end = first + count;
    let mut from = first;
    while from < end {
        let word = from / 64;
        let until = end.min((word + 1) * 64);
        apply(word, u64::MAX >> (64 - (until - from)) << (from % 64));
        from = until;
    }
}

/// The positions of the set bits of `word`.
fn bits(mut word: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        (word != 0).then(|| {
            let bit = word.trailing_zeros() as usize;
            word &= word - 1;
            bit
        })
    })
}

/// The first run of at most `want` free slots at or after the block's search
/// position, which moves up to it.
fn free_run(header: &BlockHeader, want: usize) -> Option<(usize, usize)> {
    let slots = header.slots();
    let mut word = header.search.get();
    let first = loop {
        if word * 64 >= slots {
            header.search.set(word);
            return None;
        }
        let free = !header.allocated(word);
        if free != 0 {
            break word * 64 + free.trailing_zeros() as usize;
        }
        word += 1;
    };
    header.search.set(word);
    if first >= slots {
        return None;
    }
    let end = slots.min(first + want);
    let mut index = first;
    while index < end {
        let used = header.allocated(index / 64) >> (index % 64);
        let room = (used.trailing_zeros() as usize).min(64 - index % 64);
        index += room;
        if room == 0 || !index.is_multiple_of(64) {
            break;
        }
    }
    Some((first, index.min(end) - first))
}

/// A run of free slots: the next one to use, and where the run ends.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Run {
    pub(crate) cursor: usize,
    pub(crate) limit: usize,
}

/// One OS thread's runs.
///
/// # What generated code may do with it
///
/// To allocate an object of at most 8192 bytes of class `c` (see
/// [`CLASS_SIZES`]), with `p` the address of this structure:
///
/// ```text
/// cursor = load(p + 16 * c)            ; RUN_CURSOR
/// if cursor == load(p + 16 * c + 8):   ; RUN_LIMIT
///     object = zirk_rt_alloc(size, 8)  ; refills
/// else:
///     store(p + 16 * c, cursor + CLASS_SIZES[c])
///     object = cursor
/// zero(object, size)
/// store(object + 8, size as u32)       ; OBJECT_SIZE
/// store(object, descriptor)
/// ```
///
/// A slot holds whatever its last object left. There is no safepoint between the load of the
/// cursor and the store of the descriptor. An object that needs a teardown must
/// not be allocated this way.
///
/// **The address belongs to the OS thread that asked for it** and must not be
/// kept across a point where the code can be suspended or resumed on another
/// thread: ask for it again after any such point.
#[repr(C)]
pub(crate) struct ThreadHeap {
    pub(crate) runs: [Run; CLASS_COUNT],
    /// Where generated code links its frames, or null until it first asks. It
    /// is here so that one look at the thread's storage serves both.
    pub(crate) frame_head: *mut *const super::LinkedFrame,
    /// Where each run started, to count what was allocated from it.
    starts: [usize; CLASS_COUNT],
    /// The length of the next run of each class, in bytes.
    lengths: [u32; CLASS_COUNT],
    /// The heap these runs are of, or zero for none.
    heap: u64,
}

// Generated code takes these offsets from `heap_abi`.
const _: () = {
    assert!(std::mem::offset_of!(ThreadHeap, runs) == 0);
    assert!(
        std::mem::offset_of!(ThreadHeap, frame_head)
            == zirk_runtime_core::heap_abi::FRAME_HEAD_SLOT as usize
    );
    assert!(size_of::<Run>() == RUN_STRIDE as usize);
    assert!(std::mem::offset_of!(Run, cursor) == RUN_CURSOR as usize);
    assert!(std::mem::offset_of!(Run, limit) == RUN_LIMIT as usize);
};

thread_local! {
    static THREAD_HEAP: UnsafeCell<ThreadHeap> = const {
        UnsafeCell::new(ThreadHeap {
            runs: [Run { cursor: 0, limit: 0 }; CLASS_COUNT],
            starts: [0; CLASS_COUNT],
            lengths: [0; CLASS_COUNT],
            heap: 0,
            frame_head: std::ptr::null_mut(),
        })
    };
    static THREAD_EXIT: ForgetAtExit = const { ForgetAtExit };
}

struct ForgetAtExit;
impl Drop for ForgetAtExit {
    fn drop(&mut self) {
        forget_runs();
    }
}

/// A thread holding runs, so that a collection can take them back.
struct Holder {
    heap: u64,
    thread: usize,
    /// The id of the registered mutator, or `None` for any other thread.
    mutator: Option<u64>,
}

static HOLDERS: Mutex<Vec<Holder>> = Mutex::new(Vec::new());

fn holders() -> MutexGuard<'static, Vec<Holder>> {
    HOLDERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// This thread's [`ThreadHeap`].
#[inline]
pub(crate) fn thread_heap() -> *mut ThreadHeap {
    THREAD_HEAP.with(UnsafeCell::get)
}

/// The next free slot of this thread's run of `class`, if it has one.
#[inline]
pub(crate) fn bump(class: usize) -> Option<usize> {
    // SAFETY: only this thread writes its runs, except a collection while this
    // thread is stopped.
    let run = unsafe { &mut (*thread_heap()).runs[class] };
    let slot = run.cursor;
    (slot != run.limit).then(|| {
        run.cursor = slot + CLASS_SIZES[class];
        slot
    })
}

/// How many slots this thread has used of the runs it holds.
pub(crate) fn used_slots() -> u64 {
    // SAFETY: as in `bump`.
    let thread = unsafe { &*thread_heap() };
    (0..CLASS_COUNT)
        .map(|class| {
            ((thread.runs[class].cursor - thread.starts[class]) / CLASS_SIZES[class]) as u64
        })
        .sum()
}

/// Drops this thread's runs without returning their unused slots, which the
/// next sweep finds free. Every change of the heap a thread allocates in, and
/// the end of the thread, goes through here.
///
/// The run lengths start over too, so that a short-lived mutator takes short
/// runs. A collection, which [`retire_all`] serves, keeps them.
pub(crate) fn forget_runs() {
    let thread = thread_heap();
    let used = used_slots();
    let mut holders = holders();
    holders.retain(|holder| holder.thread != thread as usize);
    // SAFETY: as in `bump`.
    let thread = unsafe { &mut *thread };
    thread.runs = [Run {
        cursor: 0,
        limit: 0,
    }; CLASS_COUNT];
    thread.starts = [0; CLASS_COUNT];
    thread.lengths = [0; CLASS_COUNT];
    thread.heap = 0;
    drop(holders);
    crate::collector::count_objects(used);
}

/// Gives this thread a new run of `class` from `space`, of at most `budget`
/// bytes and at least one slot, and returns how many bytes it charges. Call
/// with the heap's lock held. Its slots hold whatever their last objects left:
/// whoever takes one zeroes it.
pub(crate) fn take_run(
    space: &mut Space,
    class: usize,
    budget: usize,
    mutator: Option<u64>,
) -> usize {
    let thread = thread_heap();
    // SAFETY: as in `bump`.
    let held = unsafe { (*thread).heap };
    if held != space.id {
        // Zero means no runs, as at first and after a collection.
        if held != 0 {
            forget_runs();
        }
        THREAD_EXIT.with(|_| {});
        // SAFETY: as in `bump`.
        unsafe { (*thread).heap = space.id };
        holders().push(Holder {
            heap: space.id,
            thread: thread as usize,
            mutator,
        });
    }
    // SAFETY: as in `bump`.
    let thread = unsafe { &mut *thread };
    let size = CLASS_SIZES[class];
    let run = thread.runs[class];
    crate::collector::count_objects(((run.cursor - thread.starts[class]) / size) as u64);
    let length = (thread.lengths[class] as usize).max(FIRST_RUN_BYTES);
    thread.lengths[class] = (length * 2).min(LARGEST_RUN_BYTES) as u32;
    let want = (length.min(budget) / size).max(1);
    let (start, count) = space.take_run(class, want);
    thread.starts[class] = start;
    thread.runs[class] = Run {
        cursor: start,
        limit: start + count * size,
    };
    count * size
}

/// Empties the runs of mutators that are stopped, when their heap ends. Nobody
/// else may have them running meanwhile.
pub(crate) fn empty_runs_of(mutators: &[u64]) {
    let mut used = 0;
    holders().retain(|holder| {
        if !holder.mutator.is_some_and(|id| mutators.contains(&id)) {
            return true;
        }
        // SAFETY: as in `retire_all`.
        let thread = unsafe { &mut *(holder.thread as *mut ThreadHeap) };
        let runs = thread.runs.iter_mut().zip(&mut thread.starts);
        for ((run, start), size) in runs.zip(CLASS_SIZES) {
            used += ((run.cursor - *start) / size) as u64;
            *run = Run {
                cursor: 0,
                limit: 0,
            };
            *start = 0;
        }
        thread.heap = 0;
        false
    });
    crate::collector::count_objects(used);
}

/// Takes back the runs of every thread that holds some of `space`, so that its
/// allocation bits are exact and the sweep may free what was not used.
///
/// Call with the world stopped. `is_quiescent` says whether a mutator is parked
/// at a safepoint or in a blocked section it cannot leave before the collection
/// ends, which is what makes writing its runs sound.
pub(crate) fn retire_all(space: &mut Space, is_quiescent: impl Fn(u64) -> bool) {
    let current = thread_heap() as usize;
    let mut used = 0;
    holders().retain(|holder| {
        if holder.heap != space.id {
            return true;
        }
        assert!(
            holder.thread == current || holder.mutator.is_some_and(&is_quiescent),
            "a collection reached the runs of a thread that is still running"
        );
        // SAFETY: the thread is this one or is stopped, and it removes itself
        // from the holders, under this lock, before it goes away.
        let thread = unsafe { &mut *(holder.thread as *mut ThreadHeap) };
        let runs = thread.runs.iter_mut().zip(&mut thread.starts);
        for ((run, start), size) in runs.zip(CLASS_SIZES) {
            used += ((run.cursor - *start) / size) as u64;
            space.free_tail(run.cursor, run.limit);
            *run = Run {
                cursor: 0,
                limit: 0,
            };
            *start = 0;
        }
        thread.heap = 0;
        false
    });
    crate::collector::count_objects(used);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_sets_the_same_bits_as_its_slots_one_by_one() {
        for first in 0..130 {
            for count in 0..=260 {
                let mut one_by_one = [0u64; 7];
                for index in first..first + count {
                    one_by_one[index / 64] |= 1 << (index % 64);
                }
                let mut by_word = [0u64; 7];
                for_each_word(first, count, |word, bits| {
                    assert_eq!(by_word[word], 0, "each word comes once");
                    by_word[word] = bits;
                });
                assert_eq!(by_word, one_by_one, "{first} + {count}");
            }
        }
    }
}
