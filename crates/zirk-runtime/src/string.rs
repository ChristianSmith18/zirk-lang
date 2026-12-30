//! Representation of `String` in the runtime.
//!
//! The layout is **private to this crate**: the compiler treats a `String` as an
//! opaque handle and never inspects it
//! (`docs/decisions/ADR-005-representacion-string.md`). That is what allows
//! adding the grapheme indexing of `ZIRK_LANGUAGE_SPEC.md` section 3 in Phase 7
//! without touching the lexer, the parser, the IR or codegen.
//!
//! # Memory
//!
//! `String`/`Char` objects are allocated through `zirk_rt_alloc` and reclaimed
//! by the non-moving mark-sweep collector (`docs/decisions/ADR-003-memoria.md`).
//! A string handle is the object pointer itself, with a `ZirkString` payload
//! starting after the standard GC header.

use crate::short_copy::{copy_bytes, same_bytes};
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU8, AtomicUsize, Ordering};

use crate::collector::{HEADER_BYTES, string_descriptor};
use zirk_runtime_core::text as core_text;

use std::borrow::Cow;

/// The states of `ZirkString::one_byte_graphemes` and `ZirkString::nfc`.
const UNKNOWN: u8 = 0;
const YES: u8 = 1;
const NO: u8 = 2;

/// A Zirk string.
///
/// Today it is a pointer plus a length over UTF-8 bytes, with the flags
/// equality needs. Tomorrow it may carry the adaptive grapheme index, and
/// nothing outside this crate will notice.
///
/// The handle itself is the **observable identity** of the string: `is`
/// compares handles ([ADR-005](../../../docs/decisions/ADR-005-representacion-string.md)).
#[repr(C)]
pub struct ZirkString {
    /// The size of the object, which the allocator writes.
    size: u32,
    /// Zero, as in the header of every object.
    reserved: u8,
    /// [`ASCII`] and [`CONCATENATED`], fixed when the text is written.
    kind: u8,
    /// Whether the contents are known to be in NFC, so that comparing and
    /// looking them up need not normalize. ASCII always is; otherwise it is
    /// found on first use. A modification installs another object, which
    /// starts unknown.
    nfc: AtomicU8,
    /// Whether every byte of ASCII text is a grapheme of its own, which holds
    /// unless it contains `\r\n`. Found on the first indexed access, so that
    /// creating a String costs nothing more.
    one_byte_graphemes: AtomicU8,
    bytes: *const u8,
    len: usize,
    /// The one object this String keeps alive, traced through
    /// `zirk_rt_string_descriptor`, or null. It is either:
    ///
    /// - a replacement String, installed by indexed mutation so that the
    ///   handle keeps its observable identity when the byte length changes; or
    /// - the [`Buffer`] that holds `bytes`, which has no descriptor.
    ///
    /// A replacement may be installed while another thread reads this String,
    /// so a reader loads it once and works with what it loaded.
    backing: AtomicPtr<c_void>,
}

/// The payload of an append buffer, followed by its bytes.
///
/// Several strings may view one buffer, each a prefix of what has been
/// written. Bytes are never rewritten: an append claims the unused tail by
/// advancing `used`, which only the string that ends there can do.
#[repr(C)]
struct Buffer {
    used: AtomicUsize,
    capacity: usize,
}

/// The smallest concatenation result worth keeping in a [`Buffer`].
const BUFFERED_LENGTH: usize = 32;

unsafe fn buffer_payload(buffer: *mut c_void) -> (*mut Buffer, *mut u8) {
    unsafe {
        let payload = (buffer as *mut u8).add(HEADER_BYTES);
        (payload.cast(), payload.add(std::mem::size_of::<Buffer>()))
    }
}

/// Generated code lays out the objects of read-only literals itself.
const _: () = {
    use zirk_runtime_core::heap_abi::{OBJECT_SIZE, STRING_OBJECT_BYTES};
    const fn at(field: usize) -> usize {
        ZirkString::OFFSET + field
    }
    assert!(at(std::mem::offset_of!(ZirkString, size)) as u64 == OBJECT_SIZE);
    assert!(at(std::mem::offset_of!(ZirkString, reserved)) == 12);
    assert!(at(std::mem::offset_of!(ZirkString, kind)) == 13 && ASCII == 1);
    assert!(at(std::mem::offset_of!(ZirkString, nfc)) == 14);
    assert!(at(std::mem::offset_of!(ZirkString, one_byte_graphemes)) == 15);
    assert!(at(std::mem::offset_of!(ZirkString, bytes)) == HEADER_BYTES);
    assert!(at(std::mem::offset_of!(ZirkString, len)) == 24);
    assert!(at(std::mem::offset_of!(ZirkString, backing)) == 32);
    assert!(OBJECT_BYTES as u64 == STRING_OBJECT_BYTES);
};

/// Set in [`ZirkString::kind`] when the text is ASCII. It has no canonically
/// equivalent alternative spelling, so byte comparison decides equality
/// outright.
const ASCII: u8 = 1;
/// Set in [`ZirkString::kind`] of the result of a concatenation. Appending to
/// one puts the next result in a buffer with spare room.
const CONCATENATED: u8 = 2;

fn kind_of(is_ascii: bool, concatenated: bool) -> u8 {
    (u8::from(is_ascii) * ASCII) | (u8::from(concatenated) * CONCATENATED)
}

/// What a String object takes before the text it holds itself.
const OBJECT_BYTES: usize = ZirkString::OFFSET + std::mem::size_of::<ZirkString>();

impl ZirkString {
    /// Where it starts in its object: after the descriptor.
    pub(crate) const OFFSET: usize = std::mem::size_of::<*mut c_void>();

    fn ascii(&self) -> bool {
        self.kind & ASCII != 0
    }

    fn concatenated(&self) -> bool {
        self.kind & CONCATENATED != 0
    }

    pub(crate) const BACKING_OFFSET: usize = std::mem::offset_of!(ZirkString, backing);

    /// The object whose own text currently represents this String.
    ///
    /// The redirection is one level deep: an indexed write installs a new
    /// String, and a clone points at the object that held the text when it was
    /// made. The own text of an object never changes, so the target's backing
    /// is not followed, even if a later write gave it one, and reads never turn
    /// into a growing traversal.
    unsafe fn active(&self) -> &ZirkString {
        let backing = self.backing.load(Ordering::Acquire);
        if backing.is_null() || unsafe { *(backing as *const *mut c_void) } != string_descriptor() {
            self
        } else {
            unsafe { &*payload_ptr(backing) }
        }
    }

    /// The contents of an object that [`ZirkString::active`] returned.
    fn own_str(&self) -> &str {
        if self.bytes.is_null() || self.len == 0 {
            return "";
        }
        // Every constructor writes UTF-8, and `alloc_literal` checks the
        // bytes it does not write.
        unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(self.bytes, self.len)) }
    }

    /// The contents in NFC, borrowed when they already are.
    ///
    /// # Safety
    ///
    /// As [`ZirkString::as_str`].
    pub(crate) unsafe fn as_nfc(&self) -> Cow<'_, str> {
        let active = unsafe { self.active() };
        let text = active.own_str();
        if active.ascii() || active.nfc.load(Ordering::Relaxed) == YES {
            return Cow::Borrowed(text);
        }
        let normalized = core_text::nfc(text);
        let state = match normalized {
            Cow::Borrowed(_) => YES,
            Cow::Owned(_) => NO,
        };
        active.nfc.store(state, Ordering::Relaxed);
        normalized
    }

    /// The contents, when they are already known to be in NFC.
    ///
    /// # Safety
    ///
    /// As [`ZirkString::as_str`].
    #[inline]
    pub(crate) unsafe fn known_nfc(&self) -> Option<&str> {
        let active = unsafe { self.active() };
        (active.ascii() || active.nfc.load(Ordering::Relaxed) == YES).then(|| active.own_str())
    }

    /// The contents as a string slice.
    ///
    /// # Safety
    ///
    /// The caller guarantees the handle came from this runtime and that its
    /// bytes are still alive.
    pub(crate) unsafe fn as_str(&self) -> &str {
        unsafe { self.active() }.own_str()
    }

    unsafe fn is_ascii(&self) -> bool {
        unsafe { self.active() }.ascii()
    }

    /// The contents, when byte positions and grapheme positions are the same,
    /// so that length and indexing need not walk the text.
    ///
    /// # Safety
    ///
    /// As [`ZirkString::as_str`].
    unsafe fn flat_bytes(&self) -> Option<&[u8]> {
        let active = unsafe { self.active() };
        if !active.ascii() {
            return None;
        }
        let bytes: &[u8] = if active.bytes.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(active.bytes, active.len) }
        };
        let flat = match active.one_byte_graphemes.load(Ordering::Relaxed) {
            UNKNOWN => {
                let flat = !bytes.windows(2).any(|pair| pair == b"\r\n");
                let state = if flat { YES } else { NO };
                active.one_byte_graphemes.store(state, Ordering::Relaxed);
                flat
            }
            state => state == YES,
        };
        flat.then_some(bytes)
    }
}

#[inline]
pub(crate) unsafe fn payload_ptr(handle: *mut c_void) -> *mut ZirkString {
    unsafe { handle.byte_add(ZirkString::OFFSET) }.cast()
}

#[inline]
unsafe fn data_ptr(handle: *mut c_void) -> *mut u8 {
    unsafe { handle.cast::<u8>().add(OBJECT_BYTES) }
}

/// Allocates an owned string object with room for `len` inline bytes.
///
/// The returned object has the GC descriptor set and `bytes`/`len` initialized.
/// The caller must copy the UTF-8 contents into `data_ptr(handle)` and set
/// `kind` before returning it to generated code.
unsafe fn alloc_string(len: usize) -> *mut c_void {
    unsafe {
        let size = OBJECT_BYTES + len;
        let object = crate::collector::allocate_unset(size);
        init_string(object, len);
        object
    }
}

/// Writes all of an owned string object but its text and `kind`.
///
/// # Safety
///
/// `object` must be a fresh allocation with room for `len` inline bytes.
#[inline]
unsafe fn init_string(object: *mut c_void, len: usize) {
    unsafe {
        let payload = payload_ptr(object);
        *(object as *mut *mut c_void) = string_descriptor();
        (*payload).len = len;
        (*payload).bytes = if len == 0 {
            std::ptr::null()
        } else {
            data_ptr(object) as *const u8
        };
        (*payload).backing = AtomicPtr::new(std::ptr::null_mut());
        (*payload).one_byte_graphemes = AtomicU8::new(UNKNOWN);
        (*payload).nfc = AtomicU8::new(UNKNOWN);
        (*payload).kind = 0;
        // The caller sets `kind` after writing the bytes.
    }
}

/// Writes a String of `len` ASCII bytes over `buffer`, which generated code
/// keeps in its frame for a String that never leaves the function. Returns the
/// handle; the caller writes the bytes.
///
/// The collector looks a root up by address and ignores one outside the heap,
/// and nothing that receives such a String keeps it.
///
/// # Safety
///
/// `buffer` must be aligned to 8 and hold `HEADER_BYTES`, a `ZirkString` and
/// `len` more bytes.
#[inline]
unsafe fn init_in_frame(buffer: *mut c_void, len: usize) -> *mut c_void {
    unsafe {
        buffer.cast::<u8>().write_bytes(0, HEADER_BYTES);
        let size = OBJECT_BYTES + len;
        crate::collector::write_size(buffer, size);
        init_string(buffer, len);
        (*payload_ptr(buffer)).kind = kind_of(true, false);
    }
    buffer
}

/// # Safety
///
/// As [`init_in_frame`].
unsafe fn decimal_in_frame(buffer: *mut c_void, negative: bool, magnitude: u64) -> *mut c_void {
    let mut bytes = [0u8; DECIMAL_BYTES];
    let at = write_decimal(negative, magnitude, &mut bytes);
    unsafe {
        let object = init_in_frame(buffer, DECIMAL_BYTES - at);
        copy_bytes(bytes.as_ptr().add(at), data_ptr(object), DECIMAL_BYTES - at);
        object
    }
}

/// [`zirk_str_from_i64`] into a buffer of the caller's frame, for every signed
/// width up to 64 bits.
///
/// # Safety
///
/// `buffer` must be aligned to 8 and hold a String object of the number's text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_frame_from_i64(buffer: *mut c_void, value: i64) -> *mut c_void {
    unsafe { decimal_in_frame(buffer, value < 0, value.unsigned_abs()) }
}

/// [`zirk_str_frame_from_i64`] for the unsigned widths.
///
/// # Safety
///
/// As [`zirk_str_frame_from_i64`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_frame_from_u64(buffer: *mut c_void, value: u64) -> *mut c_void {
    unsafe { decimal_in_frame(buffer, false, value) }
}

/// [`zirk_str_concat`] into a buffer of the caller's frame.
///
/// # Safety
///
/// Both operands must be handles of this runtime holding ASCII text, and
/// `buffer` must be aligned to 8, distinct from both, and hold a String object
/// of their joined text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_frame_concat(
    buffer: *mut c_void,
    left: *const c_void,
    right: *const c_void,
) -> *mut c_void {
    unsafe {
        let parts = [Part::of(left.cast_mut()), Part::of(right.cast_mut())];
        let object = init_in_frame(buffer, parts[0].len + parts[1].len);
        copy_parts(&parts, data_ptr(object));
        object
    }
}

/// [`zirk_str_concat_many`] into a buffer of the caller's frame.
///
/// # Safety
///
/// `parts` must point at `count` handles, each as [`zirk_str_frame_concat`]
/// requires of its operands.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_frame_concat_many(
    buffer: *mut c_void,
    parts: *const *mut c_void,
    count: usize,
) -> *mut c_void {
    unsafe {
        let parts = std::slice::from_raw_parts(parts, count);
        let len = parts.iter().map(|&part| Part::of(part).len).sum();
        let object = init_in_frame(buffer, len);
        let mut destination = data_ptr(object);
        for &part in parts {
            let part = Part::of(part);
            copy_bytes(part.bytes, destination, part.len);
            destination = destination.add(part.len);
        }
        object
    }
}

/// Whether `object` is one of the objects `path` says are being printed.
///
/// # Safety
///
/// `path` must be a runtime string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_render_path_contains(
    path: *mut c_void,
    object: *mut c_void,
) -> bool {
    let path = unsafe { (*payload_ptr(path)).as_str() };
    let entry = format!("{:x}", object as usize);
    path.split(';').any(|open| open == entry)
}

/// `path` with `object` added to it.
///
/// # Safety
///
/// `path` must be a runtime string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_render_path_extend(
    path: *mut c_void,
    object: *mut c_void,
) -> *mut c_void {
    let path = unsafe { (*payload_ptr(path)).as_str() };
    alloc_owned(&format!("{path}{:x};", object as usize))
}

/// Builds an owned string from `text`.
pub(crate) fn alloc_owned(text: &str) -> *mut c_void {
    let len = text.len();
    let object = unsafe { alloc_string(len) };
    unsafe {
        let payload = payload_ptr(object);
        if len > 0 {
            copy_bytes(text.as_ptr(), data_ptr(object), len);
        }
        (*payload).kind = kind_of(text.is_ascii(), false);
    }
    object
}

/// [`alloc_owned`] when it takes no collection, so that `text` may belong to an
/// object that nothing keeps.
pub(crate) fn alloc_owned_in_run(text: &str) -> Option<*mut c_void> {
    let size = OBJECT_BYTES.checked_add(text.len())?;
    let object = crate::collector::allocate_unset_from_run(size)?;
    unsafe {
        init_string(object, text.len());
        copy_bytes(text.as_ptr(), data_ptr(object), text.len());
        (*payload_ptr(object)).kind = kind_of(text.is_ascii(), false);
    }
    Some(object)
}

/// Keeps bytes that need not be text in a string object, so the collector
/// counts them. Only [`raw_bytes`] may read the result: it is not a String.
pub(crate) fn alloc_raw(bytes: &[u8]) -> *mut c_void {
    alloc_raw_parts(bytes.len(), |write| write(bytes))
}

/// [`alloc_raw`] for `length` bytes that `fill` hands over in parts.
pub(crate) fn alloc_raw_parts(
    length: usize,
    fill: impl FnOnce(&mut dyn FnMut(&[u8])),
) -> *mut c_void {
    let object = unsafe { alloc_string(length) };
    let mut written = 0;
    fill(&mut |part| {
        assert!(part.len() <= length - written);
        if !part.is_empty() {
            unsafe { copy_bytes(part.as_ptr(), data_ptr(object).add(written), part.len()) };
        }
        written += part.len();
    });
    assert_eq!(written, length);
    unsafe { (*payload_ptr(object)).kind = 0 };
    object
}

/// The bytes of an object made by [`alloc_raw`].
///
/// # Safety
///
/// `handle` must come from [`alloc_raw`] and stay live for `'a`.
pub(crate) unsafe fn raw_bytes<'a>(handle: *mut c_void) -> &'a [u8] {
    unsafe { std::slice::from_raw_parts(data_ptr(handle), (*payload_ptr(handle)).len) }
}

/// Builds a string object whose bytes are not owned by the runtime.
///
/// # Safety
///
/// `bytes` must point at `len` readable bytes that outlive the returned handle.
unsafe fn alloc_literal(bytes: *const u8, len: usize) -> *mut c_void {
    unsafe {
        let size = OBJECT_BYTES;
        let object = crate::zirk_rt_alloc(size, std::mem::align_of::<ZirkString>());
        let payload = payload_ptr(object);
        let text = if bytes.is_null() || len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(bytes, len)
        };
        let is_ascii = text.is_ascii();
        // Bytes that are not text read as the empty string.
        let len = if is_ascii || std::str::from_utf8(text).is_ok() {
            len
        } else {
            0
        };
        *(object as *mut *mut c_void) = string_descriptor();
        (*payload).len = len;
        (*payload).bytes = if len == 0 { std::ptr::null() } else { bytes };
        (*payload).kind = kind_of(is_ascii, false);
        (*payload).one_byte_graphemes = AtomicU8::new(UNKNOWN);
        (*payload).nfc = AtomicU8::new(UNKNOWN);
        (*payload).backing = AtomicPtr::new(std::ptr::null_mut());
        object
    }
}

/// Builds a `String` from UTF-8 bytes and a length.
///
/// This is how the generated code materializes a literal: the compiler never
/// builds a `String` itself.
///
/// # Safety
///
/// `bytes` must point at `len` readable bytes that outlive the returned handle.
/// Codegen satisfies this by passing global constants of the module.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_from_utf8(bytes: *const u8, len: usize) -> *mut c_void {
    unsafe { alloc_literal(bytes, len) }
}

/// Room for the longest integer: a sign and the 39 digits of `Int128`.
struct Digits {
    bytes: [u8; 40],
    len: usize,
}

impl std::fmt::Write for Digits {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let end = self.len + text.len();
        let room = self.bytes.get_mut(self.len..end).ok_or(std::fmt::Error)?;
        room.copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// The two digits of every number below one hundred, in order.
const DIGIT_PAIRS: &[u8; 200] = b"\
00010203040506070809101112131415161718192021222324\
25262728293031323334353637383940414243444546474849\
50515253545556575859606162636465666768697071727374\
75767778798081828384858687888990919293949596979899";

/// Renders an integer straight into its String, without a temporary one.
///
/// This is the conversion of every width up to 64 bits, so it writes the
/// digits itself instead of going through the formatting machinery.
fn alloc_decimal(negative: bool, magnitude: u64) -> *mut c_void {
    let mut bytes = [0u8; DECIMAL_BYTES];
    let at = write_decimal(negative, magnitude, &mut bytes);
    alloc_ascii(&bytes[at..])
}

/// A sign and the 20 digits of `UInt64`.
const DECIMAL_BYTES: usize = 21;

/// Writes the number at the end of `bytes` and returns where it starts.
#[inline]
fn write_decimal(negative: bool, mut magnitude: u64, bytes: &mut [u8; DECIMAL_BYTES]) -> usize {
    let mut at = bytes.len();
    while magnitude >= 10 {
        let pair = (magnitude % 100) as usize * 2;
        magnitude /= 100;
        at -= 2;
        bytes[at..at + 2].copy_from_slice(&DIGIT_PAIRS[pair..pair + 2]);
    }
    // What is left is a single digit, unless the pairs took them all.
    if magnitude > 0 || at == bytes.len() {
        at -= 1;
        bytes[at] = b'0' + magnitude as u8;
    }
    if negative {
        at -= 1;
        bytes[at] = b'-';
    }
    at
}

/// Builds a string from bytes that are all ASCII.
fn alloc_ascii(bytes: &[u8]) -> *mut c_void {
    debug_assert!(bytes.is_ascii());
    let object = unsafe { alloc_string(bytes.len()) };
    unsafe {
        if !bytes.is_empty() {
            copy_bytes(bytes.as_ptr(), data_ptr(object), bytes.len());
        }
        (*payload_ptr(object)).kind = kind_of(true, false);
    }
    object
}

fn alloc_signed(value: i64) -> *mut c_void {
    alloc_decimal(value < 0, value.unsigned_abs())
}

/// The 128-bit widths: most of their values fit in 64 bits.
fn alloc_wide(negative: bool, magnitude: u128) -> *mut c_void {
    use std::fmt::Write;

    if let Ok(narrow) = u64::try_from(magnitude) {
        return alloc_decimal(negative, narrow);
    }
    let mut digits = Digits {
        bytes: [0; 40],
        len: 0,
    };
    let sign = if negative { "-" } else { "" };
    write!(digits, "{sign}{magnitude}").expect("an integer fits in its digits");
    alloc_ascii(&digits.bytes[..digits.len])
}

/// Converts an `Int8` into a `String`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_str_from_i8(value: i8) -> *mut c_void {
    alloc_signed(value.into())
}

/// Converts an `Int16` into a `String`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_str_from_i16(value: i16) -> *mut c_void {
    alloc_signed(value.into())
}

/// Converts an `Int32` into a `String`.
///
/// `ZIRK_STDLIB_SPEC.md` section 3 states that every printable value goes
/// through `to_string(): String`. The compiler dispatches directly to one of
/// these per-width conversions (roadmap Phase 3b, task 8) rather than through
/// a real trait call, since native scalars have no method table to call
/// through — codegen picks the right one from the value's own recorded width.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_str_from_i32(value: i32) -> *mut c_void {
    alloc_signed(value.into())
}

/// Converts an `Int64` into a `String`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_str_from_i64(value: i64) -> *mut c_void {
    alloc_signed(value)
}

/// Converts an `Int128` into a `String`.
///
/// Taken by pointer rather than by value: an `i128` has no stable, uniform
/// extern "C" calling convention across targets (MSVC does not even have a
/// native 128-bit integer type), while a pointer's ABI is never in question.
/// Codegen stores the value to a stack slot and passes its address.
///
/// # Safety
///
/// `value` must point at a readable, initialized `i128`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_from_i128(value: *const i128) -> *mut c_void {
    let value = unsafe { value.read_unaligned() };
    alloc_wide(value < 0, value.unsigned_abs())
}

/// Converts a `UInt8` into a `String`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_str_from_u8(value: u8) -> *mut c_void {
    alloc_decimal(false, value.into())
}

/// Converts a `UInt16` into a `String`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_str_from_u16(value: u16) -> *mut c_void {
    alloc_decimal(false, value.into())
}

/// Converts a `UInt32` into a `String`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_str_from_u32(value: u32) -> *mut c_void {
    alloc_decimal(false, value.into())
}

/// Converts a `UInt64` into a `String`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_str_from_u64(value: u64) -> *mut c_void {
    alloc_decimal(false, value)
}

/// Converts a `UInt128` into a `String`. See [`zirk_str_from_i128`] for why
/// it is taken by pointer.
///
/// # Safety
///
/// `value` must point at a readable, initialized `u128`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_from_u128(value: *const u128) -> *mut c_void {
    alloc_wide(false, unsafe { value.read_unaligned() })
}

/// Converts a `Float32` (surface name) into a `String`.
///
/// `Float16` has no stable Rust primitive type or `Display` implementation
/// in the pinned toolchain. `Float128` is formatted by the dedicated
/// `zirk_float128_to_string` runtime path so it retains binary128 precision.
/// The exact base-ten `Float` has its own formatter,
/// `zirk_str_from_decimal`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_str_from_f32(value: f32) -> *mut c_void {
    let text = value.to_string();
    alloc_owned(&text)
}

/// Converts a `Float64` (surface name) into a `String`.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_str_from_f64(value: f64) -> *mut c_void {
    let text = value.to_string();
    alloc_owned(&text)
}

/// Converts a `Boolean` into a `String`.
///
/// The rendering is `true` / `false`, the same spelling as the literals of
/// `ZIRK_LANGUAGE_SPEC.md` section 3.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_str_from_bool(value: bool) -> *mut c_void {
    alloc_owned(if value { "true" } else { "false" })
}

/// Roots handles held by a runtime frame across an allocation, until dropped.
struct Rooted;

impl Rooted {
    /// # Safety
    ///
    /// Each of `slots` holds the address of a handle, and both the slots and
    /// the handles outlive the guard.
    unsafe fn new(slots: &mut [*mut c_void]) -> Self {
        unsafe { crate::zirk_rt_push_frame(slots.as_mut_ptr(), slots.len() as i64) };
        Self
    }
}

impl Drop for Rooted {
    fn drop(&mut self) {
        crate::zirk_rt_pop_frame();
    }
}

/// A String whose bytes are the first `len` of `buffer`, which the caller keeps
/// alive until this returns.
unsafe fn alloc_view(buffer: *mut c_void, len: usize, is_ascii: bool) -> *mut c_void {
    unsafe {
        let bytes = buffer_payload(buffer).1;
        let object = alloc_string(0);
        let payload = payload_ptr(object);
        (*payload).len = len;
        (*payload).bytes = bytes;
        (*payload).kind = kind_of(is_ascii, true);
        (*payload).backing = AtomicPtr::new(buffer);
        object
    }
}

/// What concatenation reads of one operand, taken at a single moment.
///
/// Another thread may modify a String between two looks at it, so the length
/// that room is made for and the bytes that are copied come from one snapshot.
/// Its pointers stay valid until the next safepoint.
#[derive(Clone, Copy)]
struct Part {
    bytes: *const u8,
    len: usize,
    is_ascii: bool,
    concatenated: bool,
    /// The [`Buffer`] that holds `bytes`, or null.
    buffer: *mut c_void,
}

impl Part {
    const EMPTY: Self = Self {
        bytes: std::ptr::NonNull::<u8>::dangling().as_ptr(),
        len: 0,
        is_ascii: true,
        concatenated: false,
        buffer: std::ptr::null_mut(),
    };

    /// # Safety
    ///
    /// `handle` must be null or a live handle of this runtime.
    #[inline]
    unsafe fn of(handle: *mut c_void) -> Self {
        let Some(string) = (unsafe { borrow(handle) }) else {
            return Self::EMPTY;
        };
        // One load says both which object holds the text and whether it is a
        // buffer: a second one could find a replacement just installed. The
        // backing of the target String is not followed.
        let backing = string.backing.load(Ordering::Acquire);
        let (active, buffer) = if backing.is_null() {
            (string, std::ptr::null_mut())
        } else if unsafe { *(backing as *const *mut c_void) } == string_descriptor() {
            let replacement: &ZirkString = unsafe { &*payload_ptr(backing) };
            (replacement, std::ptr::null_mut())
        } else {
            (string, backing)
        };
        let text = active.own_str();
        Self {
            bytes: text.as_ptr(),
            len: text.len(),
            is_ascii: active.ascii(),
            concatenated: active.concatenated(),
            buffer,
        }
    }
}

/// The length of the text of `handles` now.
///
/// # Safety
///
/// As [`Part::of`] for every handle.
unsafe fn length_of(handles: &[*mut c_void]) -> usize {
    handles.iter().fold(0_usize, |len, &handle| {
        len.checked_add(unsafe { Part::of(handle) }.len)
            .unwrap_or_else(|| crate::failure::zirk_rt_allocation_failed())
    })
}

/// Snapshots `handles` into `parts` and returns the length of their text.
///
/// # Safety
///
/// As [`Part::of`] for every handle.
unsafe fn snapshot(handles: &[*mut c_void], parts: &mut [Part]) -> usize {
    let mut len = 0_usize;
    for (part, &handle) in parts.iter_mut().zip(handles) {
        *part = unsafe { Part::of(handle) };
        let Some(total) = len.checked_add(part.len) else {
            crate::failure::zirk_rt_allocation_failed()
        };
        len = total;
    }
    len
}

/// Copies the snapshotted text of `parts` one after another to `destination`.
///
/// # Safety
///
/// `parts` must have been taken since the last safepoint, and `destination`
/// must have room for the length [`snapshot`] returned.
unsafe fn copy_parts(parts: &[Part], mut destination: *mut u8) {
    for part in parts {
        unsafe {
            copy_bytes(part.bytes, destination, part.len);
            destination = destination.add(part.len);
        }
    }
}

/// Appends the rest of `parts` to the buffer that the first ends, when nobody
/// has appended to it yet and it has the room, and returns that buffer.
///
/// # Safety
///
/// `parts` must have been taken since the last safepoint, and `total` be their
/// length.
unsafe fn append_in_place(parts: &[Part], total: usize) -> Option<*mut c_void> {
    let (first, rest) = parts.split_first()?;
    if first.buffer.is_null() {
        return None;
    }
    unsafe {
        let (buffer, bytes) = buffer_payload(first.buffer);
        if total > (*buffer).capacity {
            return None;
        }
        // Claiming the tail is what allows writing it: every other view of this
        // buffer ends at or before `first.len`.
        (*buffer)
            .used
            .compare_exchange(first.len, total, Ordering::AcqRel, Ordering::Relaxed)
            .ok()?;
        copy_parts(rest, bytes.add(first.len));
    }
    Some(first.buffer)
}

/// Builds the String that holds the text of `handles` in order.
///
/// Appending repeatedly to a result, as `s = s + x` does, grows a [`Buffer`]
/// instead of copying the left operand every time.
///
/// An operand can change while this allocates. Room is made for what the
/// operands hold before the allocation, what they hold after it is what gets
/// copied, and when that no longer fits this starts over.
///
/// # Safety
///
/// As [`Part::of`] for every handle, which the caller keeps rooted. `parts`
/// is scratch room for one snapshot per handle, so that the usual two operands
/// do not pay for preparing more.
unsafe fn concat_all(handles: &[*mut c_void], parts: &mut [Part]) -> *mut c_void {
    debug_assert_eq!(handles.len(), parts.len());
    let first = handles.first().copied().unwrap_or(std::ptr::null_mut());
    loop {
        let start = unsafe { Part::of(first) };
        // Appending in place allocates nothing before it copies, so what it
        // measures is what it copies.
        let len = if start.buffer.is_null() {
            unsafe { length_of(handles) }
        } else {
            let len = unsafe { snapshot(handles, parts) };
            if let Some(mut buffer) = unsafe { append_in_place(parts, len) } {
                let is_ascii = parts.iter().all(|part| part.is_ascii);
                let mut slots = [std::ptr::from_mut(&mut buffer).cast::<c_void>()];
                let _rooted = unsafe { Rooted::new(&mut slots) };
                return unsafe { alloc_view(buffer, len, is_ascii) };
            }
            len
        };

        if start.concatenated && len >= BUFFERED_LENGTH {
            let capacity = len.saturating_mul(2);
            let size = HEADER_BYTES + std::mem::size_of::<Buffer>() + capacity;
            let mut buffer = unsafe { crate::zirk_rt_alloc(size, std::mem::align_of::<Buffer>()) };
            #[cfg(test)]
            tests::after_allocating();
            let len = unsafe { snapshot(handles, parts) };
            if len > capacity {
                continue;
            }
            unsafe {
                let (header, bytes) = buffer_payload(buffer);
                (*header).used = AtomicUsize::new(len);
                (*header).capacity = capacity;
                copy_parts(parts, bytes);
            }
            let is_ascii = parts.iter().all(|part| part.is_ascii);
            let mut slots = [std::ptr::from_mut(&mut buffer).cast::<c_void>()];
            let _rooted = unsafe { Rooted::new(&mut slots) };
            return unsafe { alloc_view(buffer, len, is_ascii) };
        }

        let object = unsafe { alloc_string(len) };
        #[cfg(test)]
        tests::after_allocating();
        let room = len;
        let len = unsafe { snapshot(handles, parts) };
        if len > room {
            continue;
        }
        unsafe {
            copy_parts(parts, data_ptr(object));
            let payload = payload_ptr(object);
            (*payload).len = len;
            (*payload).kind = kind_of(parts.iter().all(|part| part.is_ascii), true);
        }
        return object;
    }
}

/// The usual concatenation of two: the result has room in this thread's run,
/// so that nothing can collect or change between reading the operands and
/// copying them, and nothing needs rooting or a second look.
///
/// Appending to a result that is, or is due to become, a [`Buffer`] is not for
/// here.
///
/// # Safety
///
/// As [`Part::of`] for both handles.
unsafe fn concat_in_run(left: *mut c_void, right: *mut c_void) -> Option<*mut c_void> {
    #[cfg(test)]
    if tests::a_test_waits_for_the_allocation() {
        return None;
    }
    let parts = unsafe { [Part::of(left), Part::of(right)] };
    let len = parts[0].len.checked_add(parts[1].len)?;
    if !parts[0].buffer.is_null() || (parts[0].concatenated && len >= BUFFERED_LENGTH) {
        return None;
    }
    let size = OBJECT_BYTES.checked_add(len)?;
    let object = crate::collector::allocate_unset_from_run(size)?;
    unsafe {
        init_string(object, len);
        copy_parts(&parts, data_ptr(object));
        let payload = payload_ptr(object);
        (*payload).kind = kind_of(parts[0].is_ascii && parts[1].is_ascii, true);
    }
    Some(object)
}

/// Concatenates two strings.
///
/// `ZIRK_LANGUAGE_SPEC.md` section 4: `String + String` concatenates. The
/// result is a fresh string; neither operand is touched, which is what makes
/// `+` an expression rather than a mutation.
///
/// # Safety
///
/// Both handles must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_concat(left: *const c_void, right: *const c_void) -> *mut c_void {
    if let Some(joined) = unsafe { concat_in_run(left.cast_mut(), right.cast_mut()) } {
        return joined;
    }
    let mut handles = [left.cast_mut(), right.cast_mut()];
    // The operands are read after allocating, so they stay rooted.
    let mut slots = handles
        .each_mut()
        .map(|handle| std::ptr::from_mut(handle).cast::<c_void>());
    let _rooted = unsafe { Rooted::new(&mut slots) };
    unsafe { concat_all(&handles, &mut [Part::EMPTY; 2]) }
}

/// Concatenates `count` strings, copying each once into one of the final size:
/// `a + b + c` and interpolation.
///
/// # Safety
///
/// `parts` must point at `count` handles of this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_concat_many(
    parts: *mut *mut c_void,
    count: usize,
) -> *mut c_void {
    let mut few = [std::ptr::null_mut(); 8];
    let mut many = Vec::new();
    let slots: &mut [*mut c_void] = if count <= few.len() {
        &mut few[..count]
    } else {
        many.resize(count, std::ptr::null_mut());
        &mut many
    };
    for (index, slot) in slots.iter_mut().enumerate() {
        *slot = unsafe { parts.add(index) }.cast();
    }
    let _rooted = unsafe { Rooted::new(slots) };
    let mut few = [Part::EMPTY; 8];
    let mut many = Vec::new();
    let snapshots: &mut [Part] = if count <= few.len() {
        &mut few[..count]
    } else {
        many.resize(count, Part::EMPTY);
        &mut many
    };
    unsafe { concat_all(std::slice::from_raw_parts(parts, count), snapshots) }
}

/// Repeats a string a non-negative number of times.
///
/// `"ja" * 3 == "jajaja"`. The negative-count check moved to `zirk-ir`
/// (`fase-4d-runtimeerror`, design D10): `Lowering::guard_repeat` now throws
/// a catchable `InvalidRepeatError` *before* this function is ever called,
/// so `count` is always non-negative by the time it gets here — this
/// function no longer rejects it itself. What is still checked here is a
/// distinct invariant, out of this pass's scope (`OverflowError` territory):
/// a byte size that would overflow what can be addressed.
///
/// # Safety
///
/// The handle must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_repeat(handle: *const c_void, count: i32) -> *mut c_void {
    let Some(string) = (unsafe { borrow(handle) }) else {
        return alloc_owned("");
    };
    let active = unsafe { string.active() };
    let text = active.own_str();

    if text.is_empty() || count <= 0 {
        return alloc_owned("");
    }

    // The size is checked before asking for it: a count that overflows what
    // can be addressed is a controlled error, not an allocator surprise.
    let Some(content) = core_text::repeat(text, count as usize) else {
        crate::failure::zirk_rt_invalid_repeat()
    };
    let size = content.len();
    if size > isize::MAX as usize {
        crate::failure::zirk_rt_invalid_repeat()
    }

    let object = unsafe { alloc_string(size) };
    let payload = unsafe { payload_ptr(object) };
    unsafe {
        let data = data_ptr(object);
        std::ptr::copy_nonoverlapping(content.as_ptr(), data, size);
        (*payload).kind = kind_of(content.is_ascii(), false);
    }
    object
}

/// Content equality of two strings.
///
/// `ZIRK_LANGUAGE_SPEC.md` section 4: `==` compares content. Comparing the
/// handles would compare identity, which is what `is` means and is not what the
/// operator promises.
///
/// Equality is **indifferent to Unicode normalization**: `"hó"` written with
/// one code point equals `"hó"` written with two, because they are the same
/// text and a user cannot tell them apart
/// ([ADR-011](../../../docs/decisions/ADR-011-identidad-e-igualdad-de-string.md)).
///
/// The paths are ordered by how often they decide:
///
/// 1. the same handle — also the answer `is` gives;
/// 2. identical bytes, which is where ASCII always lands;
/// 3. canonical comparison, for text that is neither.
///
/// **Step 3 has no code yet, and that is not a gap.** Every string that can
/// exist in this phase is either a literal the compiler normalized or text
/// this runtime built, so both sides are always canonical and differing bytes
/// mean differing text. The phase that reads text the compiler never saw is
/// the one that makes step 3 reachable, and it will need to write it.
///
/// # Safety
///
/// Both handles must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_eq(left: *const c_void, right: *const c_void) -> bool {
    // Same referent: equal by construction, and one pointer comparison. It is
    // also exactly what `is` answers.
    if left == right {
        return true;
    }

    let left = unsafe { borrow(left) };
    let right = unsafe { borrow(right) };

    match (left, right) {
        (Some(a), Some(b)) => unsafe {
            same_bytes(a.as_str().as_bytes(), b.as_str().as_bytes()) || a.as_nfc() == b.as_nfc()
        },
        // Two absent strings are equal to each other and to nothing else.
        (None, None) => true,
        _ => false,
    }
}

/// The natural order of `String` and `Char`: by code point, which for the
/// canonical text every handle holds agrees with `zirk_str_eq`. Negative,
/// zero or positive.
///
/// # Safety
///
/// Both handles must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_compare(left: *const c_void, right: *const c_void) -> i32 {
    let text = |handle| unsafe { borrow(handle) }.map_or("", |value| unsafe { value.as_str() });
    text(left).cmp(text(right)) as i32
}

/// Whether a string's contents are pure ASCII.
///
/// Exposed so the phases that add grapheme indexing and canonical comparison
/// can take their own fast path over it, which is the whole reason the flag is
/// computed once at construction instead of scanned on demand.
///
/// # Safety
///
/// The handle must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_is_ascii(handle: *const c_void) -> bool {
    unsafe { borrow(handle) }.is_none_or(|string| unsafe { string.is_ascii() })
}

/// The byte offset of the `index`-th Unicode extended grapheme, or `-1`
/// when `index` is past the end or the handle is missing (roadmap Phase 4e,
/// `String[index]` read-only access).
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_grapheme_offset(handle: *const c_void, index: i64) -> i64 {
    let Some(string) = (unsafe { borrow(handle) }) else {
        return -1;
    };
    if let Some(bytes) = unsafe { string.flat_bytes() } {
        let len = bytes.len() as i64;
        let resolved = if index < 0 { len + index } else { index };
        return if (0..len).contains(&resolved) {
            resolved
        } else {
            -1
        };
    }
    let text = unsafe { string.as_str() };
    core_text::grapheme_offset(text, index)
        .and_then(|offset| i64::try_from(offset).ok())
        .unwrap_or(-1)
}

/// The byte length of the Unicode extended grapheme starting at `offset`, or
/// `-1` when `offset` is at or past the end (roadmap Phase 3b, task 6.3:
/// `for ... in` over `String`).
///
/// `for ... in` threads `offset` itself as an ordinary loop-private `Int64`,
/// the same shape `0..n` already loops with — this only ever answers "is
/// there a next grapheme, and how many bytes is it", never mutates anything,
/// so lowering needed no instruction beyond an ordinary runtime call.
///
/// # Safety
///
/// `handle` must come from this runtime, and `offset` must be a byte offset
/// this same function or `0` already produced for it — never an arbitrary
/// value, which could split a multi-byte code point.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_grapheme_len_at(handle: *const c_void, offset: i64) -> i64 {
    let Some(string) = (unsafe { borrow(handle) }) else {
        return -1;
    };
    if let Some(bytes) = unsafe { string.flat_bytes() } {
        return if (0..bytes.len() as i64).contains(&offset) {
            1
        } else {
            -1
        };
    }
    let text = unsafe { string.as_str() };
    usize::try_from(offset)
        .ok()
        .and_then(|start| core_text::grapheme_len_at(text, start))
        .and_then(|length| i64::try_from(length).ok())
        .unwrap_or(-1)
}

/// Builds a `Char` from the grapheme at byte range `[offset, offset + len)`
/// — the same opaque construction `zirk_str_from_utf8` uses, since `Char`
/// shares `String`'s representation bit for bit (ADR-014).
///
/// # Safety
///
/// `handle` must come from this runtime; `offset` and `len` must be a byte
/// range `zirk_str_grapheme_len_at` already confirmed is exactly one
/// grapheme of this string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_grapheme_slice(
    handle: *const c_void,
    offset: i64,
    len: i64,
) -> *mut c_void {
    let Some(string) = (unsafe { borrow(handle) }) else {
        return std::ptr::null_mut();
    };
    let start = offset as usize;
    let end = start + len as usize;
    if let Some(bytes) = unsafe { string.flat_bytes() } {
        return alloc_owned(std::str::from_utf8(&bytes[start..end]).unwrap_or(""));
    }
    let text = unsafe { string.as_str() };
    alloc_owned(&text[start..end])
}

/// Hash of a string's contents.
///
/// Derived from the same canonical form `zirk_str_eq` compares, so two strings
/// that are equal never produce different hashes — without which a
/// `Map<String, _>` would contradict the operator, keeping `a` and `b` in
/// separate entries while `a == b` is true.
///
/// # Safety
///
/// The handle must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_hash(handle: *const c_void) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    match unsafe { borrow(handle) } {
        Some(string) => core_text::normalize(unsafe { string.as_str() }, "NFC").hash(&mut hasher),
        None => "".hash(&mut hasher),
    }
    hasher.finish()
}

/// Removes leading and trailing whitespace.
///
/// # Safety
///
/// The handle must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_trim(handle: *const c_void) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    alloc_owned(text.trim())
}

/// Whether `handle` contains `pat` anywhere in its contents.
///
/// # Safety
///
/// Both handles must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_contains(handle: *const c_void, pat: *const c_void) -> bool {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    let pattern = unsafe { borrow(pat) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    core_text::contains(text, pattern)
}

/// Whether `handle` starts with `pat`.
///
/// # Safety
///
/// Both handles must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_starts_with(handle: *const c_void, pat: *const c_void) -> bool {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    let pattern = unsafe { borrow(pat) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    core_text::starts_with(text, pattern)
}

/// Whether `handle` ends with `pat`.
///
/// # Safety
///
/// Both handles must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_ends_with(handle: *const c_void, pat: *const c_void) -> bool {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    let pattern = unsafe { borrow(pat) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    core_text::ends_with(text, pattern)
}

/// The slice of `handle` between byte offsets `start` and `end`.
///
/// The offsets are clamped to the string's length; a range that is inverted
/// or does not fall on UTF-8 code point boundaries produces the empty string
/// rather than a panic.
///
/// # Safety
///
/// The handle must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_substring(
    handle: *const c_void,
    start: i64,
    end: i64,
) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    alloc_owned(core_text::substring(text, start, end))
}

/// Builds the `String` that results from replacing the grapheme at byte
/// range `[offset, offset + len)` of `handle` with `ch` (roadmap Phase 7,
/// `s[i] = c` — "String write by index").
///
/// The stable handle is mutated in place even though its inline bytes cannot
/// grow: a fresh leaf String owns the replacement text and becomes the
/// handle's collector-traced backing object. Complete aliases therefore keep
/// their identity and observe the new contents. There is no grapheme cache
/// yet, so switching backing objects is the required invalidation.
///
/// A `ch` that is more than one grapheme replaces the single grapheme at
/// the range with the whole text; the result is still a valid `String`.
///
/// # Safety
///
/// `handle` must come from this runtime; `offset`/`len` must be a byte range
/// `zirk_str_grapheme_offset`/`zirk_str_grapheme_len_at` produced for this
/// same string. `ch` is a `Char`/`String` handle (they share representation,
/// ADR-014).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_set(
    handle: *const c_void,
    offset: i64,
    len: i64,
    ch: *const c_void,
) {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    let replacement = unsafe { borrow(ch) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");

    let Some(out) = core_text::replace_range(text, offset, len, replacement) else {
        return;
    };
    let replacement = alloc_owned(&out);
    let payload = unsafe { payload_ptr(handle.cast_mut()) };
    unsafe { (*payload).backing.store(replacement, Ordering::Release) };
}

/// `s[start:end:step]` over graphemes (roadmap Phase 7, `String` slicing).
///
/// `start`, `end` and `step` are grapheme indices; `i64::MIN` marks a part
/// the source left out. Bounds follow the Python convention: negative
/// indices count from the end, out-of-range values clamp, a positive `step`
/// walks `[start, end)` forward and a negative one walks `(end, start]`
/// backward (defaulting to the whole string reversed). A `step` of `0`
/// produces the empty string rather than a fault — the slice of a stride
/// that never advances is not an indexing error, it is nothing.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_slice(
    handle: *const c_void,
    start: i64,
    end: i64,
    step: i64,
) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    alloc_owned(&core_text::grapheme_slice(text, start, end, step))
}

/// Whether a bound written in `handle[start:end:step]` falls outside it, which
/// the program answers by raising before it takes the slice.
///
/// # Safety
///
/// The handle must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_slice_outside(
    handle: *const c_void,
    start: i64,
    end: i64,
    step: i64,
) -> bool {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    core_text::slice_outside(text, start, end, step)
}

/// The byte index of the first occurrence of `pat` in `handle`, or `-1`.
///
/// # Safety
///
/// Both handles must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_search(handle: *const c_void, pat: *const c_void) -> i64 {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    let pattern = unsafe { borrow(pat) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    text.find(pattern).map(|index| index as i64).unwrap_or(-1)
}

/// `text.split(separator)` — a `List<String>` of parts.
///
/// An empty separator splits into grapheme clusters.
///
/// # Safety
///
/// `handle` and `sep` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_split(handle: *const c_void, sep: *const c_void) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    let sep_str = unsafe { borrow(sep) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");

    let elem_size = std::mem::size_of::<*mut c_void>();
    let elem_align = std::mem::align_of::<*mut c_void>();
    let list = unsafe { crate::list::zirk_rt_list_new(elem_size, elem_align, true) };
    let _list = crate::ordered::TemporaryRoots::keeping(list);

    let push = |part: &str| {
        let part_handle = alloc_owned(part);
        unsafe {
            crate::list::zirk_rt_list_add(
                list,
                &part_handle as *const *mut c_void as *const c_void,
                elem_size,
                elem_align,
                true,
            )
        };
    };

    for part in core_text::split(text, sep_str) {
        push(part);
    }
    list
}

/// `s.length` — the grapheme count (`native-type-member-surface`).
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_length(handle: *const c_void) -> i32 {
    if let Some(bytes) = unsafe { borrow(handle) }.and_then(|string| unsafe { string.flat_bytes() })
    {
        return bytes.len() as i32;
    }
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    core_text::grapheme_count(text) as i32
}

/// `s.byte_length` — the UTF-8 byte count.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_byte_length(handle: *const c_void) -> i32 {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    text.len() as i32
}

/// `s.is_empty()` — whether the string has no characters.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_is_empty(handle: *const c_void) -> bool {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    text.is_empty()
}

/// `s.find(needle)` — the first grapheme index of `needle`, or `-1`.
///
/// # Safety
///
/// `handle` and `needle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_find(handle: *const c_void, needle: *const c_void) -> i64 {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    let needle_str = unsafe { borrow(needle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    let Some(index) = core_text::grapheme_find(text, needle_str) else {
        return -1;
    };
    index as i64
}

/// `s.replace(needle, replacement)` — a new string with every occurrence
/// of `needle` replaced.
///
/// # Safety
///
/// All handles must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_replace(
    handle: *const c_void,
    needle: *const c_void,
    replacement: *const c_void,
) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    let needle_str = unsafe { borrow(needle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    let repl = unsafe { borrow(replacement) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    alloc_owned(&core_text::replace(text, needle_str, repl))
}

/// `s.trim_start()` — leading whitespace removed.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_trim_start(handle: *const c_void) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    alloc_owned(text.trim_start())
}

/// `s.trim_end()` — trailing whitespace removed.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_trim_end(handle: *const c_void) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    alloc_owned(text.trim_end())
}

/// `s.to_lowercase()` — Unicode-aware lowercase.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_to_lowercase(handle: *const c_void) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    alloc_owned(&text.to_lowercase())
}

/// `s.to_uppercase()` — Unicode-aware uppercase.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_to_uppercase(handle: *const c_void) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    alloc_owned(&text.to_uppercase())
}

/// Applies the named normalization form, `NFC`/`NFD`/`NFKC`/`NFKD`; an
/// unknown form returns the text unchanged.
fn normalize_text(text: &str, form: &str) -> String {
    core_text::normalize(text, form)
}

/// `s.normalize(form)` — `form` spelled as text (`"NFC"`, `"NFD"`,
/// `"NFKC"`, `"NFKD"`); an unknown form returns the string unchanged.
///
/// # Safety
///
/// `handle` and `form` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_normalize(
    handle: *const c_void,
    form: *const c_void,
) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    let form_str = unsafe { borrow(form) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    alloc_owned(&normalize_text(text, form_str))
}

/// `s.clone()` — a new, independently modifiable string with the same
/// contents.
///
/// The bytes are not copied. An indexed write never changes the text of an
/// object, it points the written handle at another one, so the clone reads the
/// bytes where they are now and keeps their owner alive: the [`Buffer`] for a
/// view into one, and otherwise the String that holds them inline, or names
/// them as a literal.
///
/// # Safety
///
/// `handle` must be null or a live handle of this runtime, kept rooted by the
/// caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_clone(handle: *const c_void) -> *mut c_void {
    if handle.is_null() {
        return alloc_owned("");
    }
    let clone = unsafe { alloc_string(0) };
    unsafe {
        // Read after allocating, and once: what the clone points at and what
        // it describes must be the same object.
        let source = payload_ptr(handle.cast_mut());
        let backing = (*source).backing.load(Ordering::Acquire);
        // What holds the bytes, and the String whose fields describe them.
        let (owner, described) = if backing.is_null() {
            (handle.cast_mut(), handle.cast_mut())
        } else if *(backing as *const *mut c_void) == string_descriptor() {
            (backing, backing)
        } else {
            // The source may be written later and drop its own reference to
            // the buffer, so the clone holds the buffer itself.
            (backing, handle.cast_mut())
        };
        let text = payload_ptr(described);
        let payload = payload_ptr(clone);
        (*payload).len = (*text).len;
        (*payload).bytes = (*text).bytes;
        (*payload).kind = (*text).kind;
        (*payload).backing = AtomicPtr::new(owner);
    }
    clone
}

/// Builds a `List` of opaque handles (`String`, `Char` — same
/// representation) from the given parts.
unsafe fn handle_list<'a>(parts: impl Iterator<Item = &'a str>) -> *mut c_void {
    let elem_size = std::mem::size_of::<*mut c_void>();
    let elem_align = std::mem::align_of::<*mut c_void>();
    let list = unsafe { crate::list::zirk_rt_list_new(elem_size, elem_align, true) };
    let _list = crate::ordered::TemporaryRoots::keeping(list);
    for part in parts {
        let part_handle = alloc_owned(part);
        unsafe {
            crate::list::zirk_rt_list_add(
                list,
                &part_handle as *const *mut c_void as *const c_void,
                elem_size,
                elem_align,
                true,
            )
        };
    }
    list
}

/// `s.split_whitespace()` — a `List<String>` of whitespace-separated parts.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_split_whitespace(handle: *const c_void) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    unsafe { handle_list(text.split_whitespace()) }
}

/// `s.lines()` — a `List<String>` split on line terminators.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_lines(handle: *const c_void) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    unsafe { handle_list(text.lines()) }
}

/// `s.chars()` — a `List<Char>` of the string's graphemes.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_chars(handle: *const c_void) -> *mut c_void {
    use unicode_segmentation::UnicodeSegmentation;
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    unsafe { handle_list(text.graphemes(true)) }
}

/// `s.bytes()` — a `List<UInt8>` of the string's UTF-8 bytes.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_bytes(handle: *const c_void) -> *mut c_void {
    // Making the list can trigger a collection, which must not take the text.
    let _source = crate::ordered::TemporaryRoots::keeping(handle.cast_mut());
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    unsafe { crate::list::from_bytes(text.as_bytes()) }
}

/// The UTF-8 bytes of a string as an `Array<Byte>`, which the standard library
/// uses for message bodies.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_byte_array(handle: *const c_void) -> *mut c_void {
    // Making the array can trigger a collection, which must not take the text.
    let _source = crate::ordered::TemporaryRoots::keeping(handle.cast_mut());
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    crate::array::alloc_byte_array(text.as_bytes())
}

/// `s.codepoints()` — a `List<UInt32>` of the string's code points.
///
/// # Safety
///
/// `handle` must come from this runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_str_codepoints(handle: *const c_void) -> *mut c_void {
    let text = unsafe { borrow(handle) }
        .map(|string| unsafe { string.as_str() })
        .unwrap_or("");
    let elem_size = std::mem::size_of::<u32>();
    let elem_align = std::mem::align_of::<u32>();
    let list = unsafe { crate::list::zirk_rt_list_new(elem_size, elem_align, false) };
    let _list = crate::ordered::TemporaryRoots::keeping(list);
    for point in text.chars() {
        let value = point as u32;
        unsafe {
            crate::list::zirk_rt_list_add(
                list,
                &value as *const u32 as *const c_void,
                elem_size,
                elem_align,
                false,
            )
        };
    }
    list
}

/// Reads a handle produced by this runtime.
///
/// # Safety
///
/// `handle` must come from this runtime and must not have been released.
pub(crate) unsafe fn borrow<'a>(handle: *const c_void) -> Option<&'a ZirkString> {
    unsafe {
        if handle.is_null() {
            return None;
        }
        let payload = payload_ptr(handle.cast_mut()).cast_const();
        Some(&*payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(text: &str) -> *mut c_void {
        unsafe { zirk_str_from_utf8(text.as_ptr(), text.len()) }
    }

    #[test]
    fn integers_of_every_width_render_as_their_decimal_text() {
        let mut values = vec![0_i128, 1, -1, i128::from(u64::MAX), i128::MAX, i128::MIN];
        // Both sides of every change in the number of digits, and of the
        // bounds of each width.
        let mut power = 1_i128;
        while let Some(next) = power.checked_mul(10) {
            values.extend([next - 1, next, 1 - next, -next]);
            power = next;
        }
        for bits in [8, 16, 32, 64] {
            let bound = 1_i128 << bits;
            values.extend([bound - 1, bound, bound / 2 - 1, -(bound / 2), bound / 2]);
        }
        for value in values {
            let text = |handle| read(handle).to_string();
            let same = value.to_string();
            assert_eq!(text(unsafe { zirk_str_from_i128(&value) }), same);
            if let Ok(value) = i64::try_from(value) {
                assert_eq!(text(zirk_str_from_i64(value)), same);
            }
            if let Ok(value) = u64::try_from(value) {
                assert_eq!(text(zirk_str_from_u64(value)), same);
            }
            if let Ok(value) = i8::try_from(value) {
                assert_eq!(text(zirk_str_from_i8(value)), same);
            }
            if let Ok(value) = u32::try_from(value) {
                assert_eq!(text(zirk_str_from_u32(value)), same);
            }
        }
        assert_eq!(
            read(unsafe { zirk_str_from_u128(&u128::MAX) }),
            u128::MAX.to_string()
        );
    }

    /// Short operands, joined from the thread's run or, when it is used up, by
    /// the general path: the same text either way, across many runs.
    #[test]
    fn short_concatenations_agree_across_the_runs_of_a_thread() {
        let mut handles = [build(""), build("user-"), build("ñandú"), build("\r")];
        let mut slots = handles
            .each_mut()
            .map(|handle| std::ptr::from_mut(handle).cast::<c_void>());
        let _rooted = unsafe { Rooted::new(&mut slots) };
        for turn in 0..2_000 {
            let [left, right] = [handles[turn % 4], handles[turn / 4 % 4]];
            let joined = unsafe { zirk_str_concat(left, right) };
            let expected = read(left) + &read(right);
            assert_eq!(read(joined), expected);
            let joined = unsafe { &*payload_ptr(joined) };
            assert_eq!(joined.ascii(), expected.is_ascii());
            assert!(joined.concatenated());
        }
    }

    #[test]
    fn appending_to_a_result_never_changes_another_string() {
        let text = build("0123456789abcdef0123456789abcdef");
        let dash = build("-");
        let joined = unsafe { zirk_str_concat(text, dash) };
        // The second append moves into a buffer, the third reuses it.
        let longer = unsafe { zirk_str_concat(joined, dash) };
        let grown = unsafe { zirk_str_concat(longer, dash) };
        let branched = unsafe { zirk_str_concat(longer, text) };
        let twice = unsafe { zirk_str_concat(grown, grown) };
        let base = read(text);

        assert_eq!(read(joined), format!("{base}-"));
        assert_eq!(read(longer), format!("{base}--"));
        assert_eq!(read(grown), format!("{base}---"));
        assert_eq!(read(branched), format!("{base}--{base}"));
        assert_eq!(read(twice), format!("{base}---{base}---"));
        assert_eq!(
            unsafe { (*payload_ptr(longer)).bytes },
            unsafe { (*payload_ptr(grown)).bytes },
            "the append reused the buffer"
        );
    }

    thread_local! {
        static AFTER_ALLOCATING: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// Whether a test is to run something after an allocation, which only the
    /// general concatenation does.
    pub(super) fn a_test_waits_for_the_allocation() -> bool {
        AFTER_ALLOCATING.with_borrow(Option::is_some)
    }

    /// Runs, once, what a test put between an allocation of `concat_all` and
    /// its copy.
    pub(super) fn after_allocating() {
        if let Some(run) = AFTER_ALLOCATING.with_borrow_mut(Option::take) {
            run();
        }
    }

    #[test]
    fn an_operand_changed_while_concatenating_is_copied_as_one_snapshot() {
        for (first, replacement) in [
            // Grown past the room made for it, inline and in a buffer.
            ("ab", "a much longer replacement than before"),
            ("0123456789abcdef0123456789abcdef", &"é".repeat(200)),
            // Shrunk, leaving room unused.
            ("0123456789abcdef0123456789abcdef", "z"),
        ] {
            for appended_to_a_result in [false, true] {
                let mut operand = build(first);
                if appended_to_a_result {
                    operand = unsafe { zirk_str_concat(operand, build("")) };
                }
                let other = build(replacement);
                let right = build("!");
                // What an index write does: it installs another object.
                AFTER_ALLOCATING.set(Some(Box::new(move || unsafe {
                    (*payload_ptr(operand))
                        .backing
                        .store(other, Ordering::Release);
                })));

                let joined = unsafe { zirk_str_concat(operand, right) };

                assert_eq!(read(joined), format!("{replacement}!"));
                let joined = unsafe { &*payload_ptr(joined) };
                assert_eq!(joined.ascii(), replacement.is_ascii());
            }
        }
    }

    fn read(handle: *const c_void) -> String {
        let string = unsafe { borrow(handle) }.expect("valid handle");
        unsafe { string.as_str() }.to_string()
    }

    /// Length, every index and each grapheme's text, as the runtime answers.
    fn indexed(mut handle: *const c_void) -> (i32, Vec<Option<String>>) {
        // Slicing allocates, and a collection frees what no frame holds.
        let mut roots = [(&raw mut handle).cast::<c_void>()];
        unsafe { crate::collector::zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        let length = unsafe { zirk_str_length(handle) };
        let items = (-i64::from(length) - 1..=i64::from(length))
            .map(|index| {
                let offset = unsafe { zirk_str_grapheme_offset(handle, index) };
                (offset >= 0).then(|| {
                    let len = unsafe { zirk_str_grapheme_len_at(handle, offset) };
                    read(unsafe { zirk_str_grapheme_slice(handle, offset, len) })
                })
            })
            .collect();
        crate::collector::zirk_rt_pop_frame();
        (length, items)
    }

    /// The same answers, obtained by segmenting the whole text.
    fn segmented(text: &str) -> (i32, Vec<Option<String>>) {
        let graphemes = core_text::graphemes(text);
        let length = graphemes.len() as i64;
        let items = (-length - 1..=length)
            .map(|index| {
                let index = if index < 0 { length + index } else { index };
                usize::try_from(index)
                    .ok()
                    .and_then(|index| graphemes.get(index))
                    .map(|grapheme| grapheme.to_string())
            })
            .collect();
        (length as i32, items)
    }

    #[test]
    fn indexed_access_agrees_with_grapheme_segmentation() {
        let mut texts: Vec<String> = [
            "",
            "plain",
            "a\r\nb",
            "\r\n\r\n",
            "\n\r",
            "café 👩‍💻 e\u{301}!",
            "a\r\né",
        ]
        .map(String::from)
        .to_vec();
        for first in 0..128u8 {
            for second in 0..128u8 {
                texts.push(format!("x{}{}y", char::from(first), char::from(second)));
            }
        }
        for text in &texts {
            assert_eq!(indexed(build(text)), segmented(text), "{text:?}");
        }
    }

    #[test]
    fn indexed_assignment_updates_what_length_and_indexing_see() {
        let handle = build("abc");
        assert_eq!(indexed(handle), segmented("abc"));
        for (index, replacement, expected) in
            [(1, "é", "aéc"), (0, "\r\n", "\r\néc"), (1, "b", "\r\nbc")]
        {
            unsafe {
                let offset = zirk_str_grapheme_offset(handle, index);
                let len = zirk_str_grapheme_len_at(handle, offset);
                zirk_str_set(handle, offset, len, build(replacement));
            }
            assert_eq!(indexed(handle), segmented(expected));
        }
    }

    #[test]
    fn indexing_ascii_text_scales_linearly() {
        // Visits every index; the best of three runs hides scheduling noise.
        let visit = |len: usize| {
            let text = "a".repeat(len);
            (0..3)
                .map(|_| {
                    let handle = build(&text);
                    let start = std::time::Instant::now();
                    for index in 0..len as i64 {
                        assert_eq!(unsafe { zirk_str_length(handle) }, len as i32);
                        assert_eq!(unsafe { zirk_str_grapheme_offset(handle, index) }, index);
                    }
                    start.elapsed()
                })
                .min()
                .unwrap()
        };
        let (small, large) = (visit(10_000), visit(80_000));
        // Linear is 8 times as long and quadratic 64 times.
        assert!(
            large < small * 32 + std::time::Duration::from_millis(20),
            "{small:?} for 10,000 letters, {large:?} for 80,000"
        );
    }

    #[test]
    fn a_handle_round_trips_its_contents() {
        assert_eq!(read(build("hola")), "hola");
    }

    #[test]
    fn non_ascii_contents_survive() {
        assert_eq!(read(build("café ñandú 日本")), "café ñandú 日本");
    }

    #[test]
    fn an_empty_string_is_valid() {
        assert_eq!(read(build("")), "");
    }

    #[test]
    fn a_null_handle_does_not_abort() {
        assert!(unsafe { borrow(std::ptr::null()) }.is_none());
    }

    #[test]
    fn an_integer_converts_to_its_decimal_form() {
        assert_eq!(read(zirk_str_from_i32(42)), "42");
        assert_eq!(read(zirk_str_from_i32(-7)), "-7");
        assert_eq!(read(zirk_str_from_i32(0)), "0");
    }

    #[test]
    fn the_edges_of_int32_convert() {
        assert_eq!(read(zirk_str_from_i32(i32::MAX)), "2147483647");
        assert_eq!(read(zirk_str_from_i32(i32::MIN)), "-2147483648");
    }

    #[test]
    fn a_boolean_converts_to_its_literal_spelling() {
        assert_eq!(read(zirk_str_from_bool(true)), "true");
        assert_eq!(read(zirk_str_from_bool(false)), "false");
    }

    #[test]
    fn extracted_text_operations_preserve_native_handle_results() {
        let empty_left = unsafe { zirk_str_concat(build(""), build("ñandú")) };
        let empty_right = unsafe { zirk_str_concat(build("ñandú"), build("")) };
        assert_eq!(read(empty_left), "ñandú");
        assert_eq!(read(empty_right), "ñandú");
        assert_eq!(unsafe { zirk_str_find(build("a👩‍💻b"), build("b")) }, 2);
        assert_eq!(unsafe { zirk_str_length(build("a👩‍💻b")) }, 3);
    }

    #[test]
    fn a_converted_string_survives_the_call_that_built_it() {
        // The bytes are owned by the runtime, not by the caller's stack.
        let handle = zirk_str_from_i32(12345);
        let mut noise = Vec::new();
        for i in 0..1000 {
            noise.push(i.to_string());
        }
        assert_eq!(read(handle), "12345");
        assert_eq!(noise.len(), 1000);
    }

    #[test]
    fn indexed_write_keeps_the_handle_and_updates_every_alias() {
        let text = build("Hello, World!");
        let alias = text;
        let replacement = build("😃");
        let offset = unsafe { zirk_str_grapheme_offset(text, 0) };
        let len = unsafe { zirk_str_grapheme_len_at(text, offset) };

        unsafe { zirk_str_set(text, offset, len, replacement) };

        assert_eq!(read(text), "😃ello, World!");
        assert_eq!(read(alias), "😃ello, World!");
        assert!(!unsafe { zirk_str_is_ascii(text) });
    }

    #[test]
    fn equality_is_structural_not_by_identity() {
        // Two different handles with the same contents are equal.
        let a = build("igual");
        let b = build("igual");
        assert_ne!(a, b, "they must be different handles");
        assert!(unsafe { zirk_str_eq(a, b) });
    }

    #[test]
    fn different_contents_are_not_equal() {
        assert!(!unsafe { zirk_str_eq(build("a"), build("b")) });
    }

    #[test]
    fn equality_compares_the_whole_content() {
        // A prefix is not equal to the whole.
        assert!(!unsafe { zirk_str_eq(build("hola"), build("holaa")) });
    }

    #[test]
    fn equality_handles_non_ascii() {
        assert!(unsafe { zirk_str_eq(build("ñandú"), build("ñandú")) });
        assert!(!unsafe { zirk_str_eq(build("ñandú"), build("nandu")) });
    }

    #[test]
    fn the_same_handle_is_equal_to_itself() {
        // The identity path, which is also what `is` answers.
        let handle = build("hola");
        assert!(unsafe { zirk_str_eq(handle, handle) });
    }

    #[test]
    fn canonically_equivalent_text_is_equal() {
        // "hó" composed (one code point) and decomposed (two). The compiler
        // normalizes literals, so both reach the runtime in the same form and
        // the byte path decides. See ADR-011.
        let composed = "h\u{f3}";
        let decomposed = "ho\u{301}";
        assert_ne!(
            composed.as_bytes(),
            decomposed.as_bytes(),
            "the two spellings must really differ in bytes"
        );

        assert!(unsafe { zirk_str_eq(build(composed), build(decomposed)) });
    }

    #[test]
    fn canonically_equivalent_text_has_the_same_hash() {
        let composed = build("h\u{f3}");
        let decomposed = build("ho\u{301}");
        assert!(unsafe { zirk_str_eq(composed, decomposed) });
        assert_eq!(unsafe { zirk_str_hash(composed) }, unsafe {
            zirk_str_hash(decomposed)
        });
    }

    #[test]
    fn ascii_content_is_flagged() {
        assert!(unsafe { zirk_str_is_ascii(build("plain")) });
        assert!(!unsafe { zirk_str_is_ascii(build("ñandú")) });
        // An empty string has nothing non-ASCII in it.
        assert!(unsafe { zirk_str_is_ascii(build("")) });
    }

    #[test]
    fn equal_strings_hash_the_same() {
        // Without this a `Map<String, _>` would contradict `==`.
        let a = build("clave");
        let b = build("clave");
        assert!(unsafe { zirk_str_eq(a, b) });
        assert_eq!(unsafe { zirk_str_hash(a) }, unsafe { zirk_str_hash(b) });
    }

    #[test]
    fn different_strings_hash_differently() {
        // Not a correctness requirement — collisions are allowed — but a
        // hash that ignored its input would pass every other test here.
        assert_ne!(unsafe { zirk_str_hash(build("a")) }, unsafe {
            zirk_str_hash(build("b"))
        });
    }

    #[test]
    fn a_converted_string_compares_with_a_literal() {
        assert!(unsafe { zirk_str_eq(zirk_str_from_i32(42), build("42")) });
        assert!(unsafe { zirk_str_eq(zirk_str_from_bool(true), build("true")) });
    }
}
