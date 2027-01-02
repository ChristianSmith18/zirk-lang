//! The layout of the collector's allocation runs.
//!
//! The native runtime owns these and compiled code allocates from them inline,
//! so both take them from here.

/// Bytes of the header every collector object starts with: the descriptor, the
/// size as a `u32`, and four bytes that belong to the object's kind. No object
/// is smaller.
///
/// Of those four, the first is zero in every kind. A `String` keeps what it
/// knows about its text in the others. A class instance has [`OBJECT_SEALED`] in
/// the second, and everything else leaves them zero.
pub const HEADER_BYTES: u64 = 16;
/// Offset of the byte that is one in a class instance that takes no more
/// properties, and zero in a new one.
pub const OBJECT_SEALED: u64 = 13;
/// Offset of the `u32` of the header that holds the size, or `u32::MAX` for a
/// larger one, which only the collector's record of large objects then has.
/// It is never read or written as part of a wider word: the bytes after it can
/// change while other threads use the object.
pub const OBJECT_SIZE: u64 = 8;

/// Number of size classes of small objects.
pub const CLASS_COUNT: usize = 31;
/// The slot size of each class: steps of 16 bytes up to 128, then four per
/// doubling.
pub const CLASS_SIZES: [usize; CLASS_COUNT] = [
    32, 48, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 640, 768, 896, 1024,
    1280, 1536, 1792, 2048, 2560, 3072, 3584, 4096, 5120, 6144, 7168, 8192,
];
/// The largest slot. Anything larger is allocated on its own.
pub const LARGEST_SLOT: usize = CLASS_SIZES[CLASS_COUNT - 1];
/// Sizes are rounded up to this to look their class up in [`CLASS_OF`].
pub const CLASS_GRANULE: usize = 16;
/// The class of each size, indexed by `size.div_ceil(CLASS_GRANULE)`.
pub const CLASS_OF: [u8; LARGEST_SLOT / CLASS_GRANULE + 1] = {
    let mut table = [0u8; LARGEST_SLOT / CLASS_GRANULE + 1];
    let mut units = 0;
    let mut class = 0;
    while units < table.len() {
        if units * CLASS_GRANULE > CLASS_SIZES[class] {
            class += 1;
        }
        table[units] = class as u8;
        units += 1;
    }
    table
};

/// A thread's runs start at offset zero of what `zirk_rt_thread_heap` returns,
/// one per class, this far apart.
pub const RUN_STRIDE: u64 = 16;
/// Offset in a run of the address of its next free slot.
pub const RUN_CURSOR: u64 = 0;
/// Offset in a run of the address the cursor stops at.
pub const RUN_LIMIT: u64 = 8;

/// Offset, in what `zirk_rt_thread_heap` returns, of the address of the head of
/// the frame chain that code running on the thread pushes onto.
pub const FRAME_HEAD_SLOT: u64 = CLASS_COUNT as u64 * RUN_STRIDE;

/// A frame that generated code links into the chain itself: the previous head,
/// then what `zirk_rt_push_frame` and `zirk_rt_push_union_roots` are given.
/// Each field takes one word, in this order.
///
/// A negative count says that the roots are the references themselves, one after
/// the other, instead of the addresses of the places that hold them. Such a
/// frame has no unions, and nothing is written in its last two words.
pub const LINKED_PREV: u64 = 0;
pub const LINKED_ROOTS: u64 = 1;
pub const LINKED_COUNT: u64 = 2;
pub const LINKED_UNION_ROOTS: u64 = 3;
pub const LINKED_UNION_COUNT: u64 = 4;
pub const LINKED_WORDS: u64 = 5;

/// The bytes a `String` object takes before its text: the header and the
/// runtime's own fields. Generated code sizes the frame buffers of the Strings
/// it keeps out of the heap with it; the runtime asserts that it is right.
pub const STRING_OBJECT_BYTES: u64 = 40;
