//! Managed storage for open, string-keyed Zirk objects and tagged values.
//!
//! Values are copied using their compiler-provided layout. Their tag keeps
//! their Zirk type identity and their reference offsets let the collector
//! trace nested objects, closures, and aggregates without scanning scalar
//! bytes that merely resemble addresses. Properties and keys retain insertion
//! order; replacing a property leaves it in place.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use zirk_runtime_core::display::{
    CONCEALED_FIELD_TAG, DYNAMIC_FIELD_TAG, JSON_NAME_SHIFT, LIST_ELEMENT_BOXED,
    LIST_ELEMENT_UNKNOWN, NULLABLE_POINTER_FIELD_BIT, REDACTED, UNLISTED_FIELD_BIT,
};

use zirk_runtime_core::heap_abi;
use zirk_runtime_core::json_text::MAX_VALUES as JSON_VALUES;

use crate::ordered::TemporaryRoots;

// Named by path because a benchmark includes this file from another folder.
#[path = "object_json_read.rs"]
mod json_read;
#[path = "object_json.rs"]
mod json_write;

const BODY_OFFSET: usize = crate::collector::HEADER_BYTES;
const WORD: usize = std::mem::size_of::<usize>();
const DECIMAL_SIZE: usize = std::mem::size_of::<crate::decimal::Decimal>();
/// The tag of a parsed number, kept as its source token. No type has it.
const JSON_NUMBER_TAG: u32 = 0xffff_fff0;
/// The tags of the two forms of an indexed document. See `json_codec`.
pub(crate) const JSON_TAPE_TAG: u32 = 0xffff_fff1;
pub(crate) const JSON_ROWS_TAG: u32 = 0xffff_fff3;

#[derive(Clone)]
struct Property {
    /// Shared by the objects of a document that have the same field.
    key: Arc<str>,
    value: usize,
}

/// Property names seen lately, so that objects with the same ones share them.
struct PropertyNames([Option<Arc<str>>; 64]);

impl PropertyNames {
    const fn new() -> Self {
        Self([const { None }; 64])
    }

    fn get(&mut self, name: &str) -> Arc<str> {
        let bytes = name.as_bytes();
        let ends = bytes.first().zip(bytes.last());
        let slot = ends.map_or(0, |(first, last)| {
            usize::from(*first) ^ usize::from(*last) << 2 ^ bytes.len() << 1
        }) % self.0.len();
        match &self.0[slot] {
            Some(kept) if **kept == *name => Arc::clone(kept),
            _ => Arc::clone(self.0[slot].insert(name.into())),
        }
    }
}

thread_local! {
    /// The names given to [`zirk_rt_object_set`].
    static PROPERTY_NAMES: std::cell::RefCell<PropertyNames> =
        const { std::cell::RefCell::new(PropertyNames::new()) };
}

/// A longer name is not kept: this memory stays with the thread.
const LONGEST_KEPT_NAME: usize = 64;

fn property_name(name: &str) -> Arc<str> {
    if name.len() > LONGEST_KEPT_NAME {
        return name.into();
    }
    PROPERTY_NAMES
        .try_with(|names| names.borrow_mut().get(name))
        .unwrap_or_else(|_| name.into())
}

struct ObjectBody {
    properties: Vec<Property>,
    sealed: bool,
}

// Class instances keep their declared fields in the compiler's fixed layout.
// Open properties therefore live in a sidecar keyed by the instance address;
// this preserves class layout and reference identity while allowing an
// `Object` view to carry additional properties safely.
//
// Each object has its entry in one of 64 parts, so that threads that view
// different objects seldom meet at a lock.
static CLASS_PROPERTIES: [PropertyPart; 64] =
    [const { PropertyPart(Mutex::new(BTreeMap::new())) }; 64];
/// A bit for each part of [`CLASS_PROPERTIES`] with some entry, so that marking
/// takes a lock only for an object that may be there. Written under that lock.
static CLASS_PROPERTY_OWNERS: AtomicU64 = AtomicU64::new(0);

type PropertiesByOwner = BTreeMap<usize, ObjectBody>;

/// On cache lines that no other part has.
#[repr(align(128))]
struct PropertyPart(Mutex<PropertiesByOwner>);

/// The part of [`CLASS_PROPERTIES`] for the object with this address.
fn property_part(object: usize) -> usize {
    ((object as u64 >> 4).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58) as usize
}

/// The bit of [`CLASS_PROPERTY_OWNERS`] for the object with this address.
fn owner_bit(object: usize) -> u64 {
    1 << property_part(object)
}

/// Whether a class instance may have an entry in [`CLASS_PROPERTIES`].
fn may_have_properties(object: *mut c_void) -> bool {
    CLASS_PROPERTY_OWNERS.load(Ordering::Relaxed) & owner_bit(object as usize) != 0
}

fn lock_properties(part: usize) -> std::sync::MutexGuard<'static, PropertiesByOwner> {
    (CLASS_PROPERTIES[part].0.lock()).unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The part that has the added properties of `object`, if it has any.
fn lock_properties_of(object: *mut c_void) -> std::sync::MutexGuard<'static, PropertiesByOwner> {
    lock_properties(property_part(object as usize))
}

fn managed_descriptor(object: *mut c_void) -> Option<*mut c_void> {
    // SAFETY: generated code asks, or the runtime on its behalf, and what it
    // gets is read without the lock: this thread is running.
    if !unsafe { crate::collector::is_managed_while_running(object) } {
        return None;
    }
    Some(unsafe { crate::collector::object_descriptor(object) })
}

fn with_body<R>(
    object: *mut c_void,
    create: bool,
    f: impl FnOnce(&mut ObjectBody) -> R,
) -> Option<R> {
    with_body_of(managed_descriptor(object)?, object, create, f)
}

/// As [`with_body`], for an object whose descriptor is known.
fn with_body_of<R>(
    descriptor: *mut c_void,
    object: *mut c_void,
    create: bool,
    f: impl FnOnce(&mut ObjectBody) -> R,
) -> Option<R> {
    if descriptor == object_descriptor() {
        return Some(f(unsafe { &mut *object_body(object) }));
    }
    let empty = |sealed| ObjectBody {
        properties: Vec::new(),
        sealed,
    };
    let mut sidecars = lock_properties_of(object);
    if !create {
        return match sidecars.get_mut(&(object as usize)) {
            Some(body) => Some(f(body)),
            // Sealed before anything was added: what it has is known.
            None => is_sealed_alone(descriptor, object).then(|| f(&mut empty(true))),
        };
    }
    // Every object of a part has the same bit, written once for all of them. It
    // goes before the read of the seal, and both under the lock of the part:
    // `seal` counts on it. Once its mark is written, it either sees the bit and
    // waits here for the entry, or the entry made here sees the mark.
    if !may_have_properties(object) {
        CLASS_PROPERTY_OWNERS.fetch_or(owner_bit(object as usize), Ordering::SeqCst);
    }
    Some(f(sidecars.entry(object as usize).or_insert_with(|| {
        empty(is_sealed_alone(descriptor, object))
    })))
}

/// The byte of a class instance's header that says it is sealed. A `String`
/// has something else there, and is not an instance.
///
/// # Safety
///
/// `object` is a live allocation of the collector.
unsafe fn seal_mark<'a>(object: *mut c_void) -> &'a AtomicU8 {
    // SAFETY: inside the header, and every access to it is atomic.
    unsafe { AtomicU8::from_ptr(object.cast::<u8>().add(heap_abi::OBJECT_SEALED as usize)) }
}

/// Whether `object` was sealed with no entry in [`CLASS_PROPERTIES`] for it.
fn is_sealed_alone(descriptor: *mut c_void, object: *mut c_void) -> bool {
    descriptor != crate::collector::string_descriptor()
        && unsafe { seal_mark(object) }.load(Ordering::SeqCst) != 0
}

/// Closes the key set of `object`. An instance without added properties, which
/// is nearly every one, takes no entry of [`CLASS_PROPERTIES`] for it: a server
/// seals what each of its handlers returns.
fn seal(descriptor: *mut c_void, object: *mut c_void) {
    if descriptor == object_descriptor() || descriptor == crate::collector::string_descriptor() {
        with_body_of(descriptor, object, true, |body| body.sealed = true);
        return;
    }
    unsafe { seal_mark(object) }.store(1, Ordering::SeqCst);
    // A thread that adds the first property sets the bit and then reads the
    // mark, with the lock of the part, so one of the two sees what the other
    // wrote. If it is this one, the lock waits until the entry is there.
    if CLASS_PROPERTY_OWNERS.load(Ordering::SeqCst) & owner_bit(object as usize) != 0
        && let Some(body) = lock_properties_of(object).get_mut(&(object as usize))
    {
        body.sealed = true;
    }
}

struct DynamicValueBody {
    tag: u32,
    /// Whether the first word of the payload is a reference.
    first_reference: bool,
    /// Where the references are, when it is not that one alone.
    other_references: Option<Box<Box<[usize]>>>,
    payload: Payload,
}

/// The bytes of a Dynamic. Nearly every value is small enough to need no
/// memory of its own.
enum Payload {
    Inline {
        length: u8,
        bytes: [u8; INLINE_PAYLOAD],
    },
    Boxed(Box<[u8]>),
}

const INLINE_PAYLOAD: usize = 22;

impl Payload {
    fn new(value: &[u8]) -> Self {
        if value.len() > INLINE_PAYLOAD {
            return Self::Boxed(value.into());
        }
        let mut bytes = [0; INLINE_PAYLOAD];
        bytes[..value.len()].copy_from_slice(value);
        Self::Inline {
            length: value.len() as u8,
            bytes,
        }
    }
}

/// The tag of a Dynamic whose bytes point to a `Writer` that it owns. Only a
/// generated JSON codec holds one, while it encodes a document.
const JSON_WRITER_TAG: u32 = 0xffff_fff2;

impl Drop for DynamicValueBody {
    fn drop(&mut self) {
        if let Some(writer) = self.json_writer() {
            // SAFETY: `new_json_writer` made it, and this body is its owner.
            drop(unsafe { Box::from_raw(writer) });
        }
    }
}

impl DynamicValueBody {
    fn new(tag: u32, value: &[u8], references: &[usize]) -> Self {
        Self {
            tag,
            first_reference: references == [0],
            other_references: (!matches!(references, [] | [0]))
                .then(|| Box::new(references.into())),
            payload: Payload::new(value),
        }
    }

    fn bytes(&self) -> &[u8] {
        match &self.payload {
            Payload::Inline { length, bytes } => &bytes[..usize::from(*length)],
            Payload::Boxed(bytes) => bytes,
        }
    }

    /// The byte offsets of the references in the payload.
    fn references(&self) -> &[usize] {
        match &self.other_references {
            Some(offsets) => offsets,
            None if self.first_reference => &[0],
            None => &[],
        }
    }

    fn json_writer(&self) -> Option<*mut zirk_runtime_core::json_text::Writer> {
        if self.tag != JSON_WRITER_TAG {
            return None;
        }
        let pointer = usize::from_ne_bytes(self.bytes().try_into().ok()?);
        Some(std::ptr::with_exposed_provenance_mut(pointer))
    }
}

pub(crate) fn new_json_writer() -> *mut c_void {
    let writer = Box::new(zirk_runtime_core::json_text::Writer::new(usize::MAX));
    let pointer = Box::into_raw(writer).expose_provenance();
    unsafe {
        zirk_rt_dynamic_value_new(
            JSON_WRITER_TAG,
            (&raw const pointer).cast(),
            WORD,
            std::ptr::null(),
            0,
        )
    }
}

/// The writer that `value` holds.
///
/// # Safety
/// `value` must be null or a live Zirk Dynamic, and stay live for `'a`, with no
/// other reference to its writer.
pub(crate) unsafe fn json_writer<'a>(
    value: *mut c_void,
) -> Option<&'a mut zirk_runtime_core::json_text::Writer> {
    if value.is_null() {
        return None;
    }
    unsafe {
        (*dynamic_body(value))
            .json_writer()
            .map(|writer| &mut *writer)
    }
}

/// The JSON text of a Dynamic.
///
/// # Safety
/// `value` must be null or a live Zirk Dynamic.
pub(crate) unsafe fn dynamic_json_text(value: *mut c_void) -> Option<String> {
    unsafe { json_write::text(value, JSON_VALUES, None) }.ok()
}

/// One statically known property requirement passed by generated contract
/// validation. Operation signatures use the same tag slot as callable values.
#[repr(C)]
pub struct ObjectRequirement {
    pub key: *const u8,
    pub key_len: usize,
    pub tag: u32,
}

#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
static zirk_rt_object_descriptor: [usize; 4] = [0, 0, 0, 0];

#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
static zirk_rt_dynamic_value_descriptor: [usize; 4] = [0, 0, 0, 0];

pub(crate) fn object_descriptor() -> *mut c_void {
    (&raw const zirk_rt_object_descriptor) as *mut c_void
}

pub(crate) fn dynamic_value_descriptor() -> *mut c_void {
    (&raw const zirk_rt_dynamic_value_descriptor) as *mut c_void
}

unsafe fn object_body(object: *mut c_void) -> *mut ObjectBody {
    unsafe { (object as *mut u8).add(BODY_OFFSET).cast() }
}

unsafe fn dynamic_body(value: *mut c_void) -> *mut DynamicValueBody {
    unsafe { (value as *mut u8).add(BODY_OFFSET).cast() }
}

/// The normalized text of a key.
///
/// The result borrows from `key`, which the caller must keep live and
/// unchanged for `'a`.
fn key_text<'a>(key: *mut c_void) -> Option<Cow<'a, str>> {
    if key.is_null() {
        return None;
    }
    let text = unsafe { (*crate::string::payload_ptr(key)).as_str() };
    Some(zirk_runtime_core::text::nfc(text))
}

/// As [`key_text`], for a key that the compiler wrote, already normalized.
/// Programs that only print carry no Unicode tables because of this.
fn key_text_bytes<'a>(key: *const u8, key_len: usize) -> Option<&'a str> {
    if key_len != 0 && key.is_null() {
        return None;
    }
    let bytes = if key_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(key, key_len) }
    };
    std::str::from_utf8(bytes).ok()
}

fn descriptor_implements_contract(descriptor: *mut c_void, contract: u32) -> bool {
    if descriptor.is_null() || descriptor == object_descriptor() {
        return false;
    }
    let words = descriptor.cast::<usize>();
    unsafe {
        let ancestor_count = *words.add(1);
        let contract_count_slot = 2 + ancestor_count;
        let contract_count = *words.add(contract_count_slot);
        (0..contract_count).any(|index| {
            let entry = contract_count_slot + 1 + index * 2;
            *words.add(entry) == contract as usize
        })
    }
}

#[derive(Clone, Copy)]
struct DescriptorField {
    offset: usize,
    size: usize,
    tag: u32,
    reference_offsets: *const usize,
    reference_count: usize,
    /// Whether the JSON of the object writes it, and its name there.
    listed: bool,
    json_name: &'static str,
    /// Whether the object keeps it as [`NULLABLE_POINTER_FIELD_BIT`] says.
    nullable_pointer: bool,
}

impl DescriptorField {
    /// Calls `read` with the bytes of the field's value.
    ///
    /// # Safety
    /// `object` must be a live instance of the class that lists the field.
    unsafe fn with_value<R>(self, object: *mut c_void, read: impl FnOnce(&[u8]) -> R) -> R {
        let held = unsafe { object.cast::<u8>().add(self.offset) };
        if !self.nullable_pointer {
            return read(unsafe { std::slice::from_raw_parts(held, self.size) });
        }
        debug_assert_eq!(self.size, 2 * WORD);
        let reference = unsafe { held.cast::<usize>().read() };
        let mut value = [0u8; 2 * WORD];
        value[0] = (reference != 0).into();
        value[WORD..].copy_from_slice(&reference.to_ne_bytes());
        read(&value)
    }

    /// Replaces the field's value with `value`, which has its type.
    ///
    /// # Safety
    /// As in [`Self::with_value`].
    unsafe fn set_value(self, object: *mut c_void, value: &[u8]) {
        assert_eq!(value.len(), self.size);
        let held = unsafe { object.cast::<u8>().add(self.offset) };
        if self.nullable_pointer {
            let reference = if value[0] == 0 {
                0
            } else {
                unsafe { value[WORD..].as_ptr().cast::<usize>().read_unaligned() }
            };
            unsafe { held.cast::<usize>().write(reference) };
        } else {
            unsafe { std::ptr::copy_nonoverlapping(value.as_ptr(), held, self.size) };
        }
    }
}

/// The fields a class descriptor lists, with their normalized UTF-8 source
/// names. Class descriptors include field layout metadata emitted by LLVM
/// codegen; an open object has none.
#[derive(Clone)]
struct DeclaredFields {
    entry: *const usize,
    left: usize,
}

impl Iterator for DeclaredFields {
    type Item = (&'static str, DescriptorField);

    fn next(&mut self) -> Option<Self::Item> {
        self.left = self.left.checked_sub(1)?;
        let entry = self.entry;
        // SAFETY: `declared_fields` counted `left` entries from here, and a
        // descriptor lives as long as the program.
        unsafe {
            let lengths = *entry.add(1) as u64;
            let length = lengths as u32 as usize;
            let text = |from: usize, length: usize| match length {
                0 => "",
                _ => std::str::from_utf8(std::slice::from_raw_parts(
                    (*entry as *const u8).add(from),
                    length,
                ))
                .unwrap_or_default(),
            };
            let name = text(0, length);
            let word = *entry.add(4) as u64;
            let reference_count = *entry.add(5);
            self.entry = entry.add(6 + reference_count);
            Some((
                name,
                DescriptorField {
                    json_name: match (lengths >> JSON_NAME_SHIFT) as usize {
                        0 => name,
                        renamed => text(length, renamed),
                    },
                    offset: *entry.add(2),
                    size: *entry.add(3),
                    tag: word as u32,
                    reference_offsets: entry.add(6),
                    reference_count,
                    listed: word & UNLISTED_FIELD_BIT == 0,
                    nullable_pointer: word & NULLABLE_POINTER_FIELD_BIT != 0,
                },
            ))
        }
    }
}

fn declared_fields(descriptor: *mut c_void) -> DeclaredFields {
    if descriptor == object_descriptor() {
        return DeclaredFields {
            entry: std::ptr::null(),
            left: 0,
        };
    }
    let words = descriptor.cast_const().cast::<usize>();
    unsafe {
        let ancestor_count = *words.add(1);
        let contract_count_slot = 2 + ancestor_count;
        let contract_count = *words.add(contract_count_slot);
        let gc_count_slot = contract_count_slot + 1 + contract_count * 2;
        let gc_count = *words.add(gc_count_slot);
        let field_count_slot = gc_count_slot + 1 + gc_count;
        DeclaredFields {
            entry: words.add(field_count_slot + 1),
            left: *words.add(field_count_slot),
        }
    }
}

fn descriptor_field(object: *mut c_void, key: &str) -> Option<DescriptorField> {
    field_of(managed_descriptor(object)?, key)
}

fn field_of(descriptor: *mut c_void, key: &str) -> Option<DescriptorField> {
    declared_fields(descriptor)
        .find(|(name, field)| field.tag != CONCEALED_FIELD_TAG && *name == key)
        .map(|(_, field)| field)
}

/// The declared fields a program may list, which leaves out secret payloads.
fn descriptor_fields(object: *mut c_void) -> impl Iterator<Item = (&'static str, DescriptorField)> {
    managed_descriptor(object)
        .map(declared_fields)
        .into_iter()
        .flatten()
        .filter(|(_, field)| field.tag != CONCEALED_FIELD_TAG)
}

fn holds_secret(object: *mut c_void) -> bool {
    managed_descriptor(object).is_some_and(|descriptor| {
        declared_fields(descriptor).any(|(_, field)| field.tag == CONCEALED_FIELD_TAG)
    })
}

unsafe fn checked_offsets<'a>(
    offsets: *const usize,
    count: usize,
    size: usize,
) -> Option<&'a [usize]> {
    if count == 0 {
        return Some(&[]);
    }
    if offsets.is_null() {
        return None;
    }
    let offsets = unsafe { std::slice::from_raw_parts(offsets, count) };
    offsets
        .iter()
        .all(|offset| offset.checked_add(WORD).is_some_and(|end| end <= size))
        .then_some(offsets)
}

/// Allocate an empty open object in the managed heap.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_object_new() -> *mut c_void {
    let object = unsafe {
        crate::memory::zirk_rt_alloc(
            BODY_OFFSET + std::mem::size_of::<ObjectBody>(),
            std::mem::align_of::<ObjectBody>(),
        )
    };
    unsafe {
        crate::collector::set_descriptor(object, object_descriptor());
        object_body(object).write(ObjectBody {
            properties: Vec::new(),
            sealed: false,
        });
    }
    object
}

/// Copy a value with its runtime type tag into a managed box.
///
/// `reference_offsets` contains byte offsets of managed pointers within the
/// copied `bytes`. The caller must keep those source references rooted for
/// the duration of this call.
///
/// # Safety
/// `bytes` must point to `size` readable bytes, and the offset slice must be
/// readable and describe only complete pointer-sized words inside that data.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_dynamic_value_new(
    tag: u32,
    bytes: *const u8,
    size: usize,
    reference_offsets: *const usize,
    reference_count: usize,
) -> *mut c_void {
    if size != 0 && bytes.is_null() {
        return std::ptr::null_mut();
    }
    let Some(reference_offsets) =
        (unsafe { checked_offsets(reference_offsets, reference_count, size) })
    else {
        return std::ptr::null_mut();
    };
    let payload = if size == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(bytes, size) }
    };
    // The box is allocated before it holds the references copied into it.
    let mut references = TemporaryRoots::new();
    for &offset in reference_offsets {
        let word = payload[offset..].as_ptr().cast::<*mut c_void>();
        references.keep(unsafe { word.read_unaligned() });
    }
    unsafe { new_dynamic(tag, payload, reference_offsets) }
}

/// Copies a value into a managed box.
///
/// # Safety
/// `reference_offsets` must lie inside `payload`, and the caller must keep the
/// references there rooted.
unsafe fn new_dynamic(tag: u32, payload: &[u8], reference_offsets: &[usize]) -> *mut c_void {
    unsafe {
        let value = crate::memory::zirk_rt_alloc(
            BODY_OFFSET + std::mem::size_of::<DynamicValueBody>(),
            std::mem::align_of::<DynamicValueBody>(),
        );
        crate::collector::set_descriptor(value, dynamic_value_descriptor());
        dynamic_body(value).write(DynamicValueBody::new(tag, payload, reference_offsets));
        value
    }
}

/// Return the static runtime type tag for a dynamic value, or zero for an
/// invalid handle.
///
/// # Safety
/// `value` must be null or point to a live dynamic value allocated by this
/// runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_dynamic_value_tag(value: *mut c_void) -> u32 {
    if value.is_null() {
        return 0;
    }
    unsafe { (*dynamic_body(value)).tag }
}

/// Copy a dynamic payload to a typed destination after checking its tag.
/// Returns 0 on success, 1 on a tag mismatch, and -1 for an invalid handle,
/// output pointer, or size.
///
/// # Safety
/// `output` must be writable for `size` bytes when `size > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_dynamic_value_copy_to(
    value: *mut c_void,
    expected_tag: u32,
    output: *mut u8,
    size: usize,
) -> i32 {
    if value.is_null() || (size != 0 && output.is_null()) {
        return -1;
    }
    let body = unsafe { &*dynamic_body(value) };
    if body.tag != expected_tag {
        return 1;
    }
    if body.bytes().len() != size {
        return -1;
    }
    if size != 0 {
        unsafe { std::ptr::copy_nonoverlapping(body.bytes().as_ptr(), output, size) };
    }
    0
}

/// Converts a tagged Zirk value to JSON text. Object properties and arrays of
/// Dynamic values are traversed recursively; unsupported values and cycles
/// return status 1 without writing a partial result.
///
/// # Safety
/// `output` must be a valid writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_stringify_dynamic(
    value: *mut c_void,
    output: *mut *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if value.is_null() || output.is_null() {
            return -1;
        }
        let Ok(document) = (unsafe { json_write::text(value, JSON_VALUES, None) }) else {
            return 1;
        };
        let string = crate::string::alloc_owned(&document);
        zirk_runtime_core::json_text::recycle(document);
        if string.is_null() {
            return -1;
        }
        unsafe { output.write(string) };
        0
    })
}

/// Pretty-serializes a tagged Dynamic JSON tree using the shared bounded JSON
/// defaults. Unsupported values and cycles fail without publishing a partial
/// result.
///
/// # Safety
/// `value` must be a live Zirk Dynamic and `output` a writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_stringify_dynamic_pretty(
    value: *mut c_void,
    output: *mut *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if value.is_null() || output.is_null() {
            return -1;
        }
        let limits = zirk_runtime_core::json::JsonLimits::default();
        let Ok(value) = (unsafe { json_write::tree(value, JSON_VALUES, Some(limits)) }) else {
            return 1;
        };
        let Ok(document) =
            zirk_runtime_core::json::serialize_pretty_value_with_limits(&value, limits)
        else {
            return 1;
        };
        let string = crate::string::alloc_owned(&document);
        if string.is_null() {
            return -1;
        }
        unsafe { output.write(string) };
        0
    })
}

/// Canonicalizes a tagged Dynamic JSON tree using RFC 8785 JCS and the shared
/// bounded JSON defaults. Values outside the I-JSON number domain fail
/// without publishing a partial result.
///
/// # Safety
/// `value` must be a live Zirk Dynamic and `output` a writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_canonicalize_dynamic(
    value: *mut c_void,
    output: *mut *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if value.is_null() || output.is_null() {
            return -1;
        }
        let limits = zirk_runtime_core::json::JsonLimits::default();
        let Ok(value) = (unsafe { json_write::tree(value, JSON_VALUES, Some(limits)) }) else {
            return 1;
        };
        let Ok(document) = zirk_runtime_core::json::canonicalize_value_with_limits(&value, limits)
        else {
            return 1;
        };
        let string = crate::string::alloc_owned(&document);
        if string.is_null() {
            return -1;
        }
        unsafe { output.write(string) };
        0
    })
}

/// Serializes a tagged Dynamic JSON tree under caller-selected hard-bounded
/// JSON limits.
///
/// # Safety
/// `value` must be a live Zirk Dynamic and `output` a writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_stringify_dynamic_with_limits(
    value: *mut c_void,
    max_document_bytes: u64,
    max_nesting_depth: u64,
    max_string_bytes: u64,
    max_container_items: u64,
    max_number_bytes: u64,
    output: *mut *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if value.is_null() || output.is_null() {
            return -1;
        }
        let Ok(limits) = (|| {
            Ok::<_, ()>(zirk_runtime_core::json::JsonLimits {
                max_document_bytes: usize::try_from(max_document_bytes).map_err(|_| ())?,
                max_nesting_depth: usize::try_from(max_nesting_depth).map_err(|_| ())?,
                max_string_bytes: usize::try_from(max_string_bytes).map_err(|_| ())?,
                max_container_items: usize::try_from(max_container_items).map_err(|_| ())?,
                max_number_bytes: usize::try_from(max_number_bytes).map_err(|_| ())?,
            })
        })() else {
            return 1;
        };
        if zirk_runtime_core::json::validate_limits(limits).is_err() {
            return 1;
        }
        let Ok(document) = (unsafe { json_write::text(value, limits.most_values(), Some(limits)) })
        else {
            return 1;
        };
        let string = crate::string::alloc_owned(&document);
        zirk_runtime_core::json_text::recycle(document);
        if string.is_null() {
            return -1;
        }
        unsafe { output.write(string) };
        0
    })
}

/// Parses a JSON document into managed `Object` values and `List<Dynamic>`
/// arrays. Numbers outside the ordinary integer range retain their exact JSON
/// token in a private Dynamic tag and stringify back without rounding.
///
/// # Safety
/// `document` must be a live Zirk String and `output` a writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_parse_dynamic(
    document: *mut c_void,
    list_dynamic_id: u32,
    output: *mut *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if document.is_null() || output.is_null() {
            return -1;
        }
        let text = unsafe { (*crate::string::payload_ptr(document)).as_str() };
        let limits = zirk_runtime_core::json::JsonLimits::default();
        let read = unsafe { json_read::read(text, limits, JSON_VALUES, list_dynamic_id) };
        let Some(value) = read else {
            return 1;
        };
        if value.is_null() {
            return -1;
        }
        unsafe { output.write(value) };
        0
    })
}

/// Parses a JSON5 document into ordinary managed Dynamic/Object/List values.
/// JSON5 numbers are represented as binary64 Dynamic scalars, including the
/// permitted infinities and NaN.
///
/// # Safety
/// `document` must be a live Zirk String and `output` a writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json5_parse_dynamic(
    document: *mut c_void,
    list_dynamic_id: u32,
    output: *mut *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if document.is_null() || output.is_null() {
            return -1;
        }
        let text = unsafe { (*crate::string::payload_ptr(document)).as_str() };
        let Ok(value) = zirk_runtime_core::json::parse_json5(text) else {
            return 1;
        };
        let mut budget = 100_000usize;
        let Ok(value) = (unsafe {
            json5_value_to_dynamic(
                value,
                list_dynamic_id,
                zirk_runtime_core::json::MAX_NESTING_DEPTH,
                0,
                &mut budget,
            )
        }) else {
            return 1;
        };
        if value.is_null() {
            return -1;
        }
        unsafe { output.write(value) };
        0
    })
}

unsafe fn json5_value_to_dynamic(
    value: zirk_runtime_core::json::Json5Value,
    list_dynamic_id: u32,
    max_depth: usize,
    depth: usize,
    budget: &mut usize,
) -> Result<*mut c_void, ()> {
    if depth > max_depth || *budget == 0 {
        return Err(());
    }
    *budget -= 1;
    match value {
        zirk_runtime_core::json::Json5Value::Null => Ok(unsafe {
            zirk_rt_dynamic_value_new(0x0f_0000, [0u8].as_ptr(), 1, std::ptr::null(), 0)
        }),
        zirk_runtime_core::json::Json5Value::Boolean(value) => {
            let payload = [u8::from(value)];
            Ok(unsafe {
                zirk_rt_dynamic_value_new(0x301, payload.as_ptr(), 1, std::ptr::null(), 0)
            })
        }
        zirk_runtime_core::json::Json5Value::String(value) => {
            let handle = crate::string::alloc_owned(&value);
            let offsets = [0usize];
            Ok(unsafe {
                zirk_rt_dynamic_value_new(
                    0x302,
                    (&handle as *const *mut c_void).cast(),
                    WORD,
                    offsets.as_ptr(),
                    1,
                )
            })
        }
        zirk_runtime_core::json::Json5Value::Number(value) => {
            let payload = value.to_bits().to_ne_bytes();
            Ok(unsafe {
                zirk_rt_dynamic_value_new(
                    0x202,
                    payload.as_ptr(),
                    payload.len(),
                    std::ptr::null(),
                    0,
                )
            })
        }
        zirk_runtime_core::json::Json5Value::Array(values) => {
            let offsets = [0usize];
            let list = unsafe {
                crate::list::zirk_rt_list_new_with_layout(WORD, WORD, offsets.as_ptr(), 1)
            };
            let _list = TemporaryRoots::keeping(list);
            for value in values {
                let item = unsafe {
                    json5_value_to_dynamic(value, list_dynamic_id, max_depth, depth + 1, budget)
                }?;
                unsafe {
                    crate::list::zirk_rt_list_add(
                        list,
                        (&item as *const *mut c_void).cast(),
                        WORD,
                        WORD,
                        true,
                    )
                };
            }
            let tag = 0x9_0000u32.checked_add(list_dynamic_id).ok_or(())?;
            PARSED_LIST.store(list_dynamic_id as usize + 1, Ordering::Release);
            let offsets = [0usize];
            Ok(unsafe {
                zirk_rt_dynamic_value_new(
                    tag,
                    (&list as *const *mut c_void).cast(),
                    WORD,
                    offsets.as_ptr(),
                    1,
                )
            })
        }
        zirk_runtime_core::json::Json5Value::Object(values) => {
            let object = zirk_rt_object_new();
            let _object = TemporaryRoots::keeping(object);
            for (key_text, value) in values {
                let key = crate::string::alloc_owned(&key_text);
                let _key = TemporaryRoots::keeping(key);
                let item = unsafe {
                    json5_value_to_dynamic(value, list_dynamic_id, max_depth, depth + 1, budget)
                }?;
                if unsafe { zirk_rt_object_set(object, key, item) } != 0 {
                    return Err(());
                }
            }
            let offsets = [0usize];
            Ok(unsafe {
                zirk_rt_dynamic_value_new(
                    0x3_0000,
                    (&object as *const *mut c_void).cast(),
                    WORD,
                    offsets.as_ptr(),
                    1,
                )
            })
        }
    }
}

/// Parses strict JSON using caller-selected limits bounded by runtime-core.
///
/// # Safety
/// `document` must be a live Zirk String and `output` a writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_parse_dynamic_with_limits(
    document: *mut c_void,
    list_dynamic_id: u32,
    max_document_bytes: u64,
    max_nesting_depth: u64,
    max_string_bytes: u64,
    max_container_items: u64,
    max_number_bytes: u64,
    output: *mut *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if document.is_null() || output.is_null() {
            return -1;
        }
        let Ok(limits) = (|| {
            Ok::<_, ()>(zirk_runtime_core::json::JsonLimits {
                max_document_bytes: usize::try_from(max_document_bytes).map_err(|_| ())?,
                max_nesting_depth: usize::try_from(max_nesting_depth).map_err(|_| ())?,
                max_string_bytes: usize::try_from(max_string_bytes).map_err(|_| ())?,
                max_container_items: usize::try_from(max_container_items).map_err(|_| ())?,
                max_number_bytes: usize::try_from(max_number_bytes).map_err(|_| ())?,
            })
        })() else {
            return 1;
        };
        let text = unsafe { (*crate::string::payload_ptr(document)).as_str() };
        // The size of the document bounds how many values it has.
        let read = unsafe { json_read::read(text, limits, usize::MAX, list_dynamic_id) };
        let Some(value) = read else {
            return 1;
        };
        if value.is_null() {
            return -1;
        }
        unsafe { output.write(value) };
        0
    })
}

/// Creates a bounded incremental JSON reader and returns its opaque handle;
/// zero denotes invalid limits or allocation failure.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_json_stream_reader_create(
    max_document_bytes: u64,
    max_nesting_depth: u64,
    max_string_bytes: u64,
    max_container_items: u64,
    max_number_bytes: u64,
) -> u64 {
    let Ok(limits) = (|| {
        Ok::<_, ()>(zirk_runtime_core::json::JsonLimits {
            max_document_bytes: usize::try_from(max_document_bytes).map_err(|_| ())?,
            max_nesting_depth: usize::try_from(max_nesting_depth).map_err(|_| ())?,
            max_string_bytes: usize::try_from(max_string_bytes).map_err(|_| ())?,
            max_container_items: usize::try_from(max_container_items).map_err(|_| ())?,
            max_number_bytes: usize::try_from(max_number_bytes).map_err(|_| ())?,
        })
    })() else {
        return 0;
    };
    if zirk_runtime_core::json::validate_limits(limits).is_err() {
        return 0;
    }
    zirk_runtime_core::json::stream_reader_create(limits).unwrap_or(0)
}

/// Pushes one UTF-8 Zirk string chunk into the reader's bounded parser channel.
/// Returns zero on success and nonzero for an invalid/failed handle or limit.
///
/// # Safety
/// `chunk` must be a live Zirk String.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_stream_reader_push(handle: u64, chunk: *mut c_void) -> i32 {
    if chunk.is_null() {
        return 1;
    }
    let text = unsafe { (*crate::string::payload_ptr(chunk)).as_str() };
    zirk_runtime_core::json::stream_reader_push(handle, text.as_bytes()).map_or(1, |_| 0)
}

/// Pushes one bounded raw `Array<Byte>` chunk into the incremental parser.
///
/// # Safety
/// `chunk` must be a live Zirk `Array<Byte>`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_stream_reader_push_bytes(
    handle: u64,
    chunk: *mut c_void,
) -> i32 {
    let Some(bytes) = (unsafe {
        crate::array::copy_byte_array(chunk, zirk_runtime_core::json::JSON_STREAM_CHUNK_BYTES)
    }) else {
        return 1;
    };
    zirk_runtime_core::json::stream_reader_push(handle, &bytes).map_or(1, |_| 0)
}

/// Finishes parsing a stream and converts the complete JSON tree to ordinary
/// managed Dynamic/Object/List values.
///
/// # Safety
/// `output` must be a writable pointer to a Dynamic slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_stream_reader_finish(
    handle: u64,
    list_dynamic_id: u32,
    output: *mut *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if output.is_null() {
            return 1;
        }
        let Ok(value) = zirk_runtime_core::json::stream_reader_finish(handle) else {
            return 1;
        };
        // The size of the document bounded how many values it has.
        let mut budget = usize::MAX;
        let Ok(value) = (unsafe {
            json_value_to_dynamic(
                value,
                list_dynamic_id,
                zirk_runtime_core::json::MAX_NESTING_DEPTH,
                0,
                &mut budget,
            )
        }) else {
            return 1;
        };
        unsafe { output.write(value) };
        0
    })
}

/// Cancels and releases a streaming reader handle.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_json_stream_reader_cancel(handle: u64) {
    let _ = zirk_runtime_core::json::stream_reader_cancel(handle);
}

/// Starts a bounded, pull-based serializer for one tagged Dynamic JSON value.
/// A zero result denotes invalid input/limits or allocation failure.
///
/// # Safety
/// `value` must be a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_stream_writer_create(
    value: *mut c_void,
    max_chunk_bytes: u64,
    max_document_bytes: u64,
    max_nesting_depth: u64,
    max_string_bytes: u64,
    max_container_items: u64,
    max_number_bytes: u64,
    _list_dynamic_id: u32,
) -> u64 {
    crate::stack_limit::on_deep_stack(|| {
        if value.is_null() {
            return 0;
        }
        let Ok(max_chunk_bytes) = usize::try_from(max_chunk_bytes) else {
            return 0;
        };
        let Ok(limits) = (|| {
            Ok::<_, ()>(zirk_runtime_core::json::JsonLimits {
                max_document_bytes: usize::try_from(max_document_bytes).map_err(|_| ())?,
                max_nesting_depth: usize::try_from(max_nesting_depth).map_err(|_| ())?,
                max_string_bytes: usize::try_from(max_string_bytes).map_err(|_| ())?,
                max_container_items: usize::try_from(max_container_items).map_err(|_| ())?,
                max_number_bytes: usize::try_from(max_number_bytes).map_err(|_| ())?,
            })
        })() else {
            return 0;
        };
        if zirk_runtime_core::json::validate_limits(limits).is_err() {
            return 0;
        }
        let Ok(value) = (unsafe { json_write::tree(value, limits.most_values(), Some(limits)) })
        else {
            return u64::MAX;
        };
        if max_chunk_bytes == 0
            || max_chunk_bytes > zirk_runtime_core::json::JSON_STREAM_CHUNK_BYTES
        {
            return 0;
        }
        zirk_runtime_core::json::stream_writer_create(
            value,
            limits,
            zirk_runtime_core::json::JsonStreamFormat::Compact,
        )
        .unwrap_or_else(|error| match error {
            zirk_runtime_core::json::JsonStreamError::Validation(
                zirk_runtime_core::json::JsonValidationError::InvalidLimits,
            ) => 0,
            zirk_runtime_core::json::JsonStreamError::Io
            | zirk_runtime_core::json::JsonStreamError::Allocation => u64::MAX - 1,
            _ => u64::MAX,
        })
    })
}

/// Produces status 0=data, 1=end, 2=serialization error, 3=invalid handle.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_json_stream_writer_next_status(handle: u64, max_chunk_bytes: u64) -> u32 {
    let Ok(max_chunk_bytes) = usize::try_from(max_chunk_bytes) else {
        return 3;
    };
    zirk_runtime_core::json::stream_writer_next_status(handle, max_chunk_bytes)
}

/// Takes the chunk produced by the immediately preceding status call.
///
/// # Safety
/// `output` must be a writable pointer to a Zirk String slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_stream_writer_take(
    handle: u64,
    output: *mut *mut c_void,
) -> i32 {
    if output.is_null() {
        return 1;
    }
    let Ok(chunk) = zirk_runtime_core::json::stream_writer_take(handle) else {
        return 1;
    };
    let string = crate::string::alloc_owned(&chunk);
    if string.is_null() {
        return 1;
    }
    unsafe { output.write(string) };
    0
}

/// Cancels and releases a streaming writer handle.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_json_stream_writer_cancel(handle: u64) {
    let _ = zirk_runtime_core::json::stream_writer_cancel(handle);
}

/// Selects a value from a tagged Dynamic JSON tree using RFC 6901.
///
/// # Safety
/// `value` and `pointer` must be live Zirk managed values and `output` a
/// writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_pointer_dynamic(
    value: *mut c_void,
    pointer: *mut c_void,
    list_dynamic_id: u32,
    output: *mut *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if value.is_null() || pointer.is_null() || output.is_null() {
            return -1;
        }
        let pointer = unsafe { (*crate::string::payload_ptr(pointer)).as_str() };
        let Ok(document) = (unsafe { json_write::tree(value, JSON_VALUES, None) }) else {
            return 1;
        };
        let Ok(selected) = zirk_runtime_core::json::lookup_pointer(&document, pointer) else {
            return 1;
        };
        let mut budget = 100_000usize;
        let Ok(selected) = (unsafe {
            json_value_to_dynamic(
                selected.clone(),
                list_dynamic_id,
                zirk_runtime_core::json::MAX_NESTING_DEPTH,
                0,
                &mut budget,
            )
        }) else {
            return 1;
        };
        if selected.is_null() {
            return -1;
        }
        unsafe { output.write(selected) };
        0
    })
}

/// Classifies an RFC 6901 lookup failure for the compiler's typed exceptions.
/// Returns 0 for a successful lookup, then syntax/index/not-found/wrong-container
/// as 1–4; unrepresentable Dynamic values return 5.
///
/// # Safety
/// `value` and `pointer` must be live Zirk managed values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_pointer_error_kind_dynamic(
    value: *mut c_void,
    pointer: *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if value.is_null() || pointer.is_null() {
            return 5;
        }
        let pointer = unsafe { (*crate::string::payload_ptr(pointer)).as_str() };
        let Ok(document) = (unsafe { json_write::tree(value, JSON_VALUES, None) }) else {
            return 5;
        };
        match zirk_runtime_core::json::lookup_pointer(&document, pointer) {
            Ok(_) => 0,
            Err(zirk_runtime_core::json::JsonPointerError::Syntax) => 1,
            Err(zirk_runtime_core::json::JsonPointerError::Index) => 2,
            Err(zirk_runtime_core::json::JsonPointerError::NotFound) => 3,
            Err(zirk_runtime_core::json::JsonPointerError::WrongContainer) => 4,
        }
    })
}

/// Evaluates RFC 9535 JSONPath over a Dynamic JSON value and returns a managed
/// `List<Dynamic>` with the selected nodes in document order.
///
/// # Safety
/// `value` and `query` must be live Zirk values and `output` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_jsonpath_dynamic(
    value: *mut c_void,
    query: *mut c_void,
    list_dynamic_id: u32,
    output: *mut *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if value.is_null() || query.is_null() || output.is_null() {
            return -1;
        }
        let query = unsafe { (*crate::string::payload_ptr(query)).as_str() };
        let most = zirk_runtime_core::json::MAX_CONTAINER_ITEMS;
        let Ok(document) = (unsafe { json_write::tree(value, most, None) }) else {
            return 4;
        };
        let selected = match zirk_runtime_core::json::query_jsonpath(&document, query) {
            Ok(selected) => selected,
            Err(error) => return jsonpath_error_code(error),
        };
        let offsets = [0usize];
        let list = unsafe {
            crate::list::zirk_rt_list_new_with_layout(WORD, WORD, offsets.as_ptr(), offsets.len())
        };
        if list.is_null() {
            return -1;
        }
        let _list = TemporaryRoots::keeping(list);
        let mut conversion_budget = 100_000usize;
        for value in selected {
            let Ok(item) = (unsafe {
                json_value_to_dynamic(
                    value,
                    list_dynamic_id,
                    zirk_runtime_core::json::MAX_NESTING_DEPTH,
                    0,
                    &mut conversion_budget,
                )
            }) else {
                return 4;
            };
            if item.is_null() {
                return -1;
            }
            unsafe {
                crate::list::zirk_rt_list_add(
                    list,
                    (&item as *const *mut c_void).cast(),
                    WORD,
                    WORD,
                    true,
                )
            };
        }
        unsafe { output.write(list) };
        0
    })
}

/// Validates a Dynamic JSON value against a Draft 2020-12 schema and returns
/// all issues in a managed `List<Dynamic>`. Each issue is an ordinary object
/// with `instance_pointer` and `message` properties.
///
/// # Safety
/// `value` and `schema` must be live Zirk values and `output` writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_schema_validate_dynamic(
    value: *mut c_void,
    schema: *mut c_void,
    list_dynamic_id: u32,
    resolver: *mut c_void,
    output: *mut *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if value.is_null() || schema.is_null() || output.is_null() {
            return -1;
        }
        let schema = unsafe { (*crate::string::payload_ptr(schema)).as_str() };
        let most = zirk_runtime_core::json::MAX_CONTAINER_ITEMS;
        let limits = zirk_runtime_core::json::JsonLimits::default();
        let Ok(instance_document) = (unsafe { json_write::text(value, most, Some(limits)) }) else {
            return 1;
        };
        let issues = match if resolver.is_null() {
            zirk_runtime_core::json::validate_json_schema(schema, &instance_document, limits)
        } else {
            let Ok(resolver_value) = (unsafe { json_write::tree(resolver, most, Some(limits)) })
            else {
                return 1;
            };
            let serde_json::Value::Object(resources) = resolver_value else {
                return 1;
            };
            let mut documents = Vec::with_capacity(resources.len());
            for (uri, resource) in resources {
                let Ok(document) =
                    zirk_runtime_core::json::serialize_value_with_limits(&resource, limits)
                else {
                    return 1;
                };
                documents.push((uri, document));
            }
            zirk_runtime_core::json::validate_json_schema_with_resolver(
                schema,
                &instance_document,
                limits,
                &documents,
            )
        } {
            Ok(issues) => issues,
            Err(_) => return 1,
        };

        let offsets = [0usize];
        let list = unsafe {
            crate::list::zirk_rt_list_new_with_layout(WORD, WORD, offsets.as_ptr(), offsets.len())
        };
        if list.is_null() {
            return -1;
        }
        let _list = TemporaryRoots::keeping(list);
        let mut conversion_budget = 100_000usize;
        for issue in issues {
            let value = serde_json::json!({
                "instance_pointer": issue.instance_pointer,
                "message": issue.message,
            });
            let Ok(item) = (unsafe {
                json_value_to_dynamic(
                    value,
                    list_dynamic_id,
                    zirk_runtime_core::json::MAX_NESTING_DEPTH,
                    0,
                    &mut conversion_budget,
                )
            }) else {
                return 1;
            };
            if item.is_null() {
                return -1;
            }
            unsafe {
                crate::list::zirk_rt_list_add(
                    list,
                    (&item as *const *mut c_void).cast(),
                    WORD,
                    WORD,
                    true,
                )
            };
        }
        unsafe { output.write(list) };
        0
    })
}

/// Classifies JSONPath failure codes: syntax, function, limit, then an
/// unrepresentable Dynamic input. Returns zero when evaluation succeeds.
///
/// # Safety
/// `value` and `query` must be live Zirk values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_jsonpath_error_kind_dynamic(
    value: *mut c_void,
    query: *mut c_void,
) -> i32 {
    crate::stack_limit::on_deep_stack(|| {
        if value.is_null() || query.is_null() {
            return 4;
        }
        let query = unsafe { (*crate::string::payload_ptr(query)).as_str() };
        let most = zirk_runtime_core::json::MAX_CONTAINER_ITEMS;
        let Ok(document) = (unsafe { json_write::tree(value, most, None) }) else {
            return 4;
        };
        match zirk_runtime_core::json::query_jsonpath(&document, query) {
            Ok(_) => 0,
            Err(error) => jsonpath_error_code(error),
        }
    })
}

fn jsonpath_error_code(error: zirk_runtime_core::json::JsonPathError) -> i32 {
    match error {
        zirk_runtime_core::json::JsonPathError::Syntax => 1,
        zirk_runtime_core::json::JsonPathError::Function => 2,
        zirk_runtime_core::json::JsonPathError::Limit => 3,
        zirk_runtime_core::json::JsonPathError::Input => 4,
    }
}

unsafe fn json_value_to_dynamic(
    value: serde_json::Value,
    list_dynamic_id: u32,
    max_depth: usize,
    depth: usize,
    budget: &mut usize,
) -> Result<*mut c_void, ()> {
    if depth > max_depth || *budget == 0 {
        return Err(());
    }
    *budget -= 1;
    match value {
        serde_json::Value::Null => Ok(unsafe {
            zirk_rt_dynamic_value_new(0x0f_0000, [0u8].as_ptr(), 1, std::ptr::null(), 0)
        }),
        serde_json::Value::Bool(value) => {
            let payload = [u8::from(value)];
            Ok(unsafe {
                zirk_rt_dynamic_value_new(0x301, payload.as_ptr(), 1, std::ptr::null(), 0)
            })
        }
        serde_json::Value::String(value) => {
            let handle = crate::string::alloc_owned(&value);
            let offsets = [0usize];
            Ok(unsafe {
                zirk_rt_dynamic_value_new(
                    0x302,
                    (&handle as *const *mut c_void).cast(),
                    WORD,
                    offsets.as_ptr(),
                    1,
                )
            })
        }
        serde_json::Value::Number(number) => {
            let token = number.to_string();
            let bytes = token.as_bytes();
            Ok(unsafe {
                zirk_rt_dynamic_value_new(
                    JSON_NUMBER_TAG,
                    bytes.as_ptr(),
                    bytes.len(),
                    std::ptr::null(),
                    0,
                )
            })
        }
        serde_json::Value::Array(values) => {
            let offsets = [0usize];
            let list = unsafe {
                crate::list::zirk_rt_list_new_with_layout(WORD, WORD, offsets.as_ptr(), 1)
            };
            let _list = TemporaryRoots::keeping(list);
            for value in values {
                let item = unsafe {
                    json_value_to_dynamic(value, list_dynamic_id, max_depth, depth + 1, budget)
                }?;
                unsafe {
                    crate::list::zirk_rt_list_add(
                        list,
                        (&item as *const *mut c_void).cast(),
                        WORD,
                        WORD,
                        true,
                    )
                };
            }
            let tag = 0x9_0000u32.checked_add(list_dynamic_id).ok_or(())?;
            PARSED_LIST.store(list_dynamic_id as usize + 1, Ordering::Release);
            let offsets = [0usize];
            Ok(unsafe {
                zirk_rt_dynamic_value_new(
                    tag,
                    (&list as *const *mut c_void).cast(),
                    WORD,
                    offsets.as_ptr(),
                    1,
                )
            })
        }
        serde_json::Value::Object(values) => {
            let object = zirk_rt_object_new();
            let _object = TemporaryRoots::keeping(object);
            for (key_text, value) in values {
                let key = crate::string::alloc_owned(&key_text);
                let _key = TemporaryRoots::keeping(key);
                let item = unsafe {
                    json_value_to_dynamic(value, list_dynamic_id, max_depth, depth + 1, budget)
                }?;
                if unsafe { zirk_rt_object_set(object, key, item) } != 0 {
                    return Err(());
                }
            }
            let offsets = [0usize];
            Ok(unsafe {
                zirk_rt_dynamic_value_new(
                    0x3_0000,
                    (&object as *const *mut c_void).cast(),
                    WORD,
                    offsets.as_ptr(),
                    1,
                )
            })
        }
    }
}

/// The `[tag, size]` of each list type's element, one pair per list id.
static LIST_ELEMENTS: AtomicPtr<[usize; 2]> = AtomicPtr::new(std::ptr::null_mut());
static LIST_ELEMENT_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Records what the program's list types hold.
///
/// # Safety
///
/// `elements` must point to `count` pairs that live as long as the program.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_register_list_elements(elements: *const [usize; 2], count: usize) {
    LIST_ELEMENTS.store(elements.cast_mut(), Ordering::Release);
    LIST_ELEMENT_COUNT.store(count, Ordering::Release);
}

static ARRAY_ELEMENTS: AtomicPtr<[usize; 2]> = AtomicPtr::new(std::ptr::null_mut());
static ARRAY_ELEMENT_COUNT: AtomicUsize = AtomicUsize::new(0);

/// The `[tag, size]` of the elements of each array type.
///
/// # Safety
///
/// `elements` must point to `count` pairs that live as long as the program.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_register_array_elements(
    elements: *const [usize; 2],
    count: usize,
) {
    ARRAY_ELEMENTS.store(elements.cast_mut(), Ordering::Release);
    ARRAY_ELEMENT_COUNT.store(count, Ordering::Release);
}

/// Adds the lists of a package: `[number, tag, size]` of each one, with the
/// number that its type has in the program.
///
/// # Safety
///
/// `elements` must point to `count` triples. Called before the first task.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_add_list_elements(elements: *const [usize; 3], count: usize) {
    unsafe { add_elements(&LIST_ELEMENTS, &LIST_ELEMENT_COUNT, elements, count) };
}

/// [`zirk_rt_add_list_elements`] for the arrays of a package.
///
/// # Safety
///
/// The same.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_add_array_elements(elements: *const [usize; 3], count: usize) {
    unsafe { add_elements(&ARRAY_ELEMENTS, &ARRAY_ELEMENT_COUNT, elements, count) };
}

unsafe fn add_elements(
    table: &AtomicPtr<[usize; 2]>,
    count: &AtomicUsize,
    added: *const [usize; 3],
    added_count: usize,
) {
    let known = table.load(Ordering::Acquire);
    let mut all = if known.is_null() {
        Vec::new()
    } else {
        // SAFETY: registration gave this many pairs.
        unsafe { std::slice::from_raw_parts(known, count.load(Ordering::Acquire)) }.to_vec()
    };
    // SAFETY: the caller gives this many triples.
    for &[number, tag, size] in unsafe { std::slice::from_raw_parts(added, added_count) } {
        if all.len() <= number {
            all.resize(number + 1, [LIST_ELEMENT_UNKNOWN as usize, 0]);
        }
        if all[number][0] == LIST_ELEMENT_UNKNOWN as usize {
            all[number] = [tag, size];
        }
    }
    let all = all.leak();
    // The longer table goes first: who reads the old count stays inside it.
    table.store(all.as_mut_ptr(), Ordering::Release);
    count.store(all.len(), Ordering::Release);
}

fn array_element(id: u32) -> Option<(u32, usize)> {
    registered_element(&ARRAY_ELEMENTS, &ARRAY_ELEMENT_COUNT, id)
}

fn registered_element(
    table: &AtomicPtr<[usize; 2]>,
    count: &AtomicUsize,
    id: u32,
) -> Option<(u32, usize)> {
    let elements = table.load(Ordering::Acquire);
    if elements.is_null() || id as usize >= count.load(Ordering::Acquire) {
        return None;
    }
    // SAFETY: registration gave this many pairs.
    let [tag, size] = unsafe { *elements.add(id as usize) };
    let tag = u32::try_from(tag).ok()?;
    (tag != LIST_ELEMENT_UNKNOWN).then_some((tag, size))
}

/// The id of `List<Dynamic>`, plus one, once a parser has built such a list.
static PARSED_LIST: AtomicUsize = AtomicUsize::new(0);

fn list_element(id: u32) -> Option<(u32, usize)> {
    if PARSED_LIST.load(Ordering::Acquire) == id as usize + 1 {
        return Some((LIST_ELEMENT_BOXED, WORD));
    }
    registered_element(&LIST_ELEMENTS, &LIST_ELEMENT_COUNT, id)
}

/// The tag and bytes of a Dynamic.
///
/// # Safety
/// `value` must be null or a live Zirk Dynamic, and stay live for `'a`.
pub(crate) unsafe fn dynamic_payload<'a>(value: *mut c_void) -> Option<(u32, &'a [u8])> {
    if value.is_null() {
        return None;
    }
    let body = unsafe { &*dynamic_body(value) };
    Some((body.tag, body.bytes()))
}

/// The Dynamic of a node of an indexed document.
///
/// # Safety
/// What `tape` views must stay live and unchanged. `list_dynamic_id` must be
/// the id of `List<Dynamic>`.
pub(crate) unsafe fn dynamic_from_tape(
    tape: zirk_runtime_core::json_tape::Tape<'_>,
    node: u64,
    list_dynamic_id: u32,
) -> Option<*mut c_void> {
    unsafe { json_read::replay(tape, node, list_dynamic_id) }
}

thread_local! {
    static INDEX: std::cell::RefCell<zirk_runtime_core::json_tape::Builder> =
        std::cell::RefCell::default();
}

/// Gives `take` the indexed form of a Dynamic, under the default limits.
/// `None` when it cannot be represented as JSON.
///
/// # Safety
/// `value` must be null or a live Zirk Dynamic. `take` must not index another.
pub(crate) unsafe fn dynamic_to_tape<R>(
    value: *mut c_void,
    take: impl FnOnce(&[u8]) -> R,
) -> Option<R> {
    let limits = zirk_runtime_core::json::JsonLimits::default();
    INDEX.with_borrow_mut(|builder| {
        match unsafe { json_write::index(value, JSON_VALUES, Some(limits), builder) } {
            Ok(true) => builder.finish(take),
            Ok(false) => {
                builder.clear();
                let tree = unsafe { json_write::tree(value, JSON_VALUES, Some(limits)) }.ok()?;
                zirk_runtime_core::json_tape::from_value(&tree).map(|block| take(&block))
            }
            Err(()) => {
                builder.clear();
                None
            }
        }
    })
}

/// The tag and bytes of the value behind a nullable, `None` if it is absent,
/// and the given ones for any other tag.
fn present(mut tag: u32, mut bytes: &[u8]) -> Result<Option<(u32, &[u8])>, ()> {
    // A nullable is a presence flag followed by its payload, which starts at
    // the payload's own alignment: half of the whole for a scalar or a handle.
    if matches!(tag, 0x0f_0000..=0x0f_03ff | 0x101_0000..=0x103_ffff | 0x108_0000..=0x109_ffff) {
        if bytes.first().copied() == Some(0) {
            return Ok(None);
        }
        // A `Decimal` is wider than its alignment, so half is not its start.
        let payload = if tag == 0x0f_0300 {
            DECIMAL_SIZE
        } else {
            bytes.len() / 2
        };
        tag = match tag {
            // A nullable `Object` keeps the tag of the plain `null`.
            0x0f_0000 => 0x3_0000,
            tag if tag < 0x100_0000 => tag & 0xffff,
            tag => tag & 0xff_ffff,
        };
        bytes = &bytes[bytes.len().checked_sub(payload).ok_or(())?..];
    }
    Ok(Some((tag, bytes)))
}

/// How deep, and how many values, the text of a dynamic value goes.
const TEXT_DEPTH: usize = 64;
const TEXT_VALUES: usize = 10_000;

/// The text of an `Object`: its properties in insertion order. An instance of
/// a class is not listed.
struct Text {
    out: String,
    open: Vec<usize>,
    values: usize,
}

impl Text {
    unsafe fn dynamic(&mut self, value: *mut c_void) {
        if value.is_null() || !crate::collector::is_managed_allocation(value) {
            self.out.push_str("<unsupported>");
            return;
        }
        let body = unsafe { &*dynamic_body(value) };
        unsafe { self.tagged(body.tag, body.bytes()) }
    }

    unsafe fn tagged(&mut self, tag: u32, bytes: &[u8]) {
        self.values += 1;
        if self.values > TEXT_VALUES || self.open.len() > TEXT_DEPTH {
            self.out.push_str("...");
            return;
        }
        let (tag, bytes) = match present(tag, bytes) {
            Ok(Some(held)) => held,
            Ok(None) => return self.out.push_str("<Null>"),
            Err(()) => return self.out.push_str("<unsupported>"),
        };
        match tag {
            0x1_0000..=0x3_ffff => match read_payload_pointer(bytes) {
                Ok(object) => unsafe { self.object(object) },
                Err(()) => self.out.push_str("<unsupported>"),
            },
            0x8_0000..=0x9_ffff => unsafe { self.collection(tag, bytes) },
            // Numbers, Booleans and strings read as they do in JSON.
            0x100..=0x109 | 0x200..=0x202 | 0x300..=0x303 | JSON_NUMBER_TAG => {
                let value = unsafe { json_write::tagged_tree(tag, bytes, 1) };
                match (tag, value) {
                    // Written by the conversion printing a float uses.
                    (0x200..=0x202, _) => self.float(tag, bytes),
                    (_, Ok(serde_json::Value::String(text))) => self.out.push_str(&text),
                    (_, Ok(value)) => self.out.push_str(&value.to_string()),
                    (_, Err(())) => self.out.push_str("<unsupported>"),
                }
            }
            _ => self.out.push_str("<unsupported>"),
        }
    }

    fn float(&mut self, tag: u32, bytes: &[u8]) {
        let text = match (tag, bytes.len()) {
            (0x200, 2) => f16_to_f32(u16::from_ne_bytes([bytes[0], bytes[1]])).to_string(),
            (0x201, 4) => f32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]).to_string(),
            (0x202, 8) => match bytes.try_into() {
                Ok(raw) => f64::from_ne_bytes(raw).to_string(),
                Err(_) => "<unsupported>".to_string(),
            },
            _ => "<unsupported>".to_string(),
        };
        self.out.push_str(&text);
    }

    unsafe fn object(&mut self, object: *mut c_void) {
        if object.is_null() {
            return self.out.push_str("<Null>");
        }
        if managed_descriptor(object) != Some(object_descriptor()) {
            let shown = if holds_secret(object) {
                REDACTED
            } else {
                "<object>"
            };
            return self.out.push_str(shown);
        }
        if self.open.contains(&(object as usize)) {
            return self.out.push_str("<cycle>");
        }
        let properties: Vec<(String, usize)> = with_body(object, false, |body| {
            body.properties
                .iter()
                .map(|property| (property.key.to_string(), property.value))
                .collect()
        })
        .unwrap_or_default();
        self.open.push(object as usize);
        self.out.push('{');
        for (index, (key, value)) in properties.into_iter().enumerate() {
            if index > 0 {
                self.out.push_str(", ");
            }
            self.out.push_str(&key);
            self.out.push_str(": ");
            unsafe { self.dynamic(value as *mut c_void) };
        }
        self.out.push('}');
        self.open.pop();
    }

    unsafe fn collection(&mut self, tag: u32, bytes: &[u8]) {
        let is_array = tag < 0x9_0000;
        let element = if is_array {
            array_element(tag - 0x8_0000)
        } else {
            list_element(tag - 0x9_0000)
        };
        let (Some((element, size)), Ok(list)) = (element, read_payload_pointer(bytes)) else {
            return self.out.push_str("<unsupported>");
        };
        if list.is_null() {
            return self.out.push_str("<unsupported>");
        }
        if self.open.contains(&(list as usize)) {
            return self.out.push_str("<cycle>");
        }
        let length = if is_array {
            unsafe { crate::array::zirk_rt_array_length(list) }
        } else {
            unsafe { crate::list::zirk_rt_list_length(list) }
        };
        self.open.push(list as usize);
        self.out.push('[');
        for index in 0..length {
            if index > 0 {
                self.out.push_str(", ");
            }
            if self.values > TEXT_VALUES {
                self.out.push_str("...");
                break;
            }
            let slot = if is_array {
                unsafe { crate::array::zirk_rt_array_element(list, index as i64, size) }
            } else {
                unsafe { crate::list::zirk_rt_list_element(list, index as i64, size) }
            };
            if element == LIST_ELEMENT_BOXED {
                let child = unsafe { (slot as *const *mut c_void).read_unaligned() };
                unsafe { self.dynamic(child) };
            } else {
                let held = unsafe { std::slice::from_raw_parts(slot.cast::<u8>(), size) }.to_vec();
                unsafe { self.tagged(element, &held) };
            }
        }
        self.out.push(']');
        self.open.pop();
    }
}

fn text_of(write: impl FnOnce(&mut Text)) -> *mut c_void {
    let mut text = Text {
        out: String::new(),
        open: Vec::new(),
        values: 0,
    };
    write(&mut text);
    // Nothing is allocated on the managed heap until the walk is over.
    crate::string::alloc_owned(&text.out)
}

/// The text `println` writes for an `Object`.
///
/// # Safety
///
/// `object` must be null or a live object handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_object_to_string(object: *mut c_void) -> *mut c_void {
    text_of(|text| unsafe { text.object(object) })
}

/// The text `println` writes for a `Dynamic` value.
///
/// # Safety
///
/// `value` must be null or a live dynamic-value handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_dynamic_to_string(value: *mut c_void) -> *mut c_void {
    text_of(|text| unsafe { text.dynamic(value) })
}

fn read_payload_pointer(bytes: &[u8]) -> Result<*mut c_void, ()> {
    if bytes.len() < WORD {
        return Err(());
    }
    Ok(unsafe { bytes.as_ptr().cast::<*mut c_void>().read_unaligned() })
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exponent = (bits >> 10) & 0x1f;
    let fraction = u32::from(bits & 0x03ff);
    let result = match exponent {
        0 if fraction == 0 => sign,
        0 => {
            let shift = fraction.leading_zeros() - 22;
            let normalized = (fraction << (shift + 1)) & 0x03ff;
            sign | ((127 - 15 - shift) << 23) | (normalized << 13)
        }
        0x1f => sign | 0x7f80_0000 | (fraction << 13),
        _ => sign | ((u32::from(exponent) + 112) << 23) | (fraction << 13),
    };
    f32::from_bits(result)
}

/// Return the number of own properties, or zero for a null handle.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_object_length(object: *mut c_void) -> usize {
    let declared = descriptor_fields(object).count();
    declared + with_body(object, false, |body| body.properties.len()).unwrap_or(0)
}

/// Return the key at an insertion-order index as a managed Zirk `String`, or
/// null when the index is out of range. The caller must keep `object` rooted
/// while this function allocates the returned string.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_object_key_at(object: *mut c_void, index: usize) -> *mut c_void {
    if let Some((key, _)) = descriptor_fields(object).nth(index) {
        return crate::string::alloc_owned(key);
    }
    let dynamic_index = index.saturating_sub(descriptor_fields(object).count());
    let Some(Some(key)) = with_body(object, false, |body| {
        body.properties
            .get(dynamic_index)
            .map(|property| property.key.to_string())
    }) else {
        return std::ptr::null_mut();
    };
    crate::string::alloc_owned(&key)
}

/// Set a property to a tagged value handle. Returns 0 on success, 1 when
/// sealing prevents insertion, and -1 for a null/invalid handle. Existing
/// values can be replaced after sealing; language-level mutability is
/// enforced by the checker.
///
/// # Safety
/// `object` must be null or a live object handle, and non-null `key` and
/// `value` must point to live runtime string and dynamic-value handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_object_set(
    object: *mut c_void,
    key: *mut c_void,
    value: *mut c_void,
) -> i32 {
    let Some(key) = key_text(key) else {
        return -1;
    };
    if value.is_null() {
        return -1;
    }
    let Some(descriptor) = managed_descriptor(object) else {
        return -1;
    };
    if let Some(field) = field_of(descriptor, &key) {
        let dynamic = unsafe { &*dynamic_body(value) };
        if dynamic.tag != field.tag || dynamic.bytes().len() != field.size {
            return 2;
        }
        unsafe { field.set_value(object, dynamic.bytes()) };
        return 0;
    }
    with_body_of(descriptor, object, true, |body| {
        if let Some(property) = body.properties.iter_mut().find(|entry| *entry.key == *key) {
            property.value = value as usize;
            return 0;
        }
        if body.sealed {
            return 1;
        }
        body.properties.push(Property {
            key: property_name(&key),
            value: value as usize,
        });
        0
    })
    .unwrap_or(-1)
}

/// Read a property into an output handle. Returns 1 when present, 0 when
/// absent, and -1 for invalid pointers. Presence is separate from the value.
///
/// # Safety
/// `value_out` must be a valid writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_object_get(
    object: *mut c_void,
    key: *mut c_void,
    value_out: *mut *mut c_void,
) -> i32 {
    if value_out.is_null() {
        return -1;
    }
    let Some(key) = key_text(key) else {
        return -1;
    };
    if let Some(field) = descriptor_field(object, &key) {
        if field.tag == DYNAMIC_FIELD_TAG {
            let held = unsafe { (object as *const u8).add(field.offset) };
            let held = unsafe { held.cast::<*mut c_void>().read_unaligned() };
            if held.is_null() {
                return -1;
            }
            unsafe { value_out.write(held) };
            return 1;
        }
        let dynamic = unsafe {
            field.with_value(object, |value| {
                zirk_rt_dynamic_value_new(
                    field.tag,
                    value.as_ptr(),
                    value.len(),
                    field.reference_offsets,
                    field.reference_count,
                )
            })
        };
        if dynamic.is_null() {
            return -1;
        }
        unsafe { value_out.write(dynamic) };
        return 1;
    }
    with_body(object, false, |body| {
        let Some(property) = body.properties.iter().find(|entry| *entry.key == *key) else {
            return 0;
        };
        unsafe { value_out.write(property.value as *mut c_void) };
        1
    })
    .unwrap_or(0)
}

/// Reads an object property using a UTF-8 key known to generated code, in
/// Unicode canonical form (NFC).
/// Returns 1 when present, 0 when absent, and -1 for invalid pointers.
///
/// # Safety
/// `key` must reference `key_len` readable bytes and `value_out` a writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_object_get_bytes(
    object: *mut c_void,
    key: *const u8,
    key_len: usize,
    value_out: *mut *mut c_void,
) -> i32 {
    if value_out.is_null() {
        return -1;
    }
    let Some(key) = key_text_bytes(key, key_len) else {
        return -1;
    };
    if let Some(field) = descriptor_field(object, key) {
        if field.tag == DYNAMIC_FIELD_TAG {
            let held = unsafe { (object as *const u8).add(field.offset) };
            let held = unsafe { held.cast::<*mut c_void>().read_unaligned() };
            if held.is_null() {
                return -1;
            }
            unsafe { value_out.write(held) };
            return 1;
        }
        let dynamic = unsafe {
            field.with_value(object, |value| {
                zirk_rt_dynamic_value_new(
                    field.tag,
                    value.as_ptr(),
                    value.len(),
                    field.reference_offsets,
                    field.reference_count,
                )
            })
        };
        if dynamic.is_null() {
            return -1;
        }
        unsafe { value_out.write(dynamic) };
        return 1;
    }
    with_body(object, false, |body| {
        let Some(property) = body.properties.iter().find(|entry| *entry.key == *key) else {
            return 0;
        };
        unsafe { value_out.write(property.value as *mut c_void) };
        1
    })
    .unwrap_or(0)
}

/// Returns whether a managed value is an open dynamic Object allocation.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_is_open_object(object: *mut c_void) -> i32 {
    (managed_descriptor(object) == Some(object_descriptor())) as i32
}

/// Remove a property. Returns 1 if removed, 0 if absent, 2 if sealed, and -1
/// for a null object or key.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_object_remove(object: *mut c_void, key: *mut c_void) -> i32 {
    let Some(key) = key_text(key) else {
        return -1;
    };
    if descriptor_field(object, &key).is_some() {
        return 2;
    }
    with_body(object, false, |body| {
        if body.sealed {
            return 2;
        }
        let Some(index) = body.properties.iter().position(|entry| *entry.key == *key) else {
            return 0;
        };
        body.properties.remove(index);
        1
    })
    .unwrap_or(-1)
}

/// Seal the object's current key set. Repeated calls are idempotent.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_object_seal(object: *mut c_void) -> i32 {
    let Some(descriptor) = managed_descriptor(object) else {
        return -1;
    };
    seal(descriptor, object);
    0
}

/// Validate required property tags and seal the current key set atomically.
/// Returns 0 on success, 1 if a property is absent, 2 if its tag differs, and
/// -1 for invalid pointers. `failed_index` receives the first failing
/// requirement index when non-null. Extra properties are retained.
///
/// # Safety
/// `requirements` must point to `count` readable `ObjectRequirement`s and
/// `failed_index`, when non-null, must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_object_conform(
    object: *mut c_void,
    contract: u32,
    requirements: *const ObjectRequirement,
    count: usize,
    failed_index: *mut usize,
) -> i32 {
    if count != 0 && requirements.is_null() {
        return -1;
    }
    let descriptor = managed_descriptor(object);
    if let Some(descriptor) = descriptor
        && descriptor_implements_contract(descriptor, contract)
    {
        seal(descriptor, object);
        return 0;
    }
    with_body(object, true, |body| {
        for index in 0..count {
            let requirement = unsafe { &*requirements.add(index) };
            let Some(key) = key_text_bytes(requirement.key, requirement.key_len) else {
                return -1;
            };
            let dynamic = body.properties.iter().find(|entry| *entry.key == *key);
            let declared = descriptor_field(object, key);
            if dynamic.is_none() && declared.is_none() {
                if !failed_index.is_null() {
                    unsafe { failed_index.write(index) };
                }
                return 1;
            }
            let actual_tag = dynamic
                .map(|property| unsafe { zirk_rt_dynamic_value_tag(property.value as *mut c_void) })
                .or_else(|| declared.map(|field| field.tag));
            let tag_matches = match (requirement.tag, actual_tag) {
                (0, _) => true,
                (0x6_0000, Some(tag)) => tag & 0xffff_0000 == 0x6_0000,
                (expected, actual) => actual == Some(expected),
            };
            if !tag_matches {
                if !failed_index.is_null() {
                    unsafe { failed_index.write(index) };
                }
                return 2;
            }
        }
        body.sealed = true;
        0
    })
    .unwrap_or(-1)
}

/// Extract an object reference from a tagged Dynamic box. Returns zero and
/// writes the pointer on success, one for a non-object value, and minus one
/// for an invalid box or output pointer.
///
/// # Safety
/// `object_out` must be a valid writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_dynamic_object_unbox(
    value: *mut c_void,
    object_out: *mut *mut c_void,
) -> i32 {
    if value.is_null() || object_out.is_null() {
        return -1;
    }
    let body = unsafe { &*dynamic_body(value) };
    let object_tag = (0x1_0000..0x2_0000).contains(&body.tag) || body.tag == 0x3_0000;
    if !object_tag || body.bytes().len() != WORD {
        return 1;
    }
    let object = unsafe { body.bytes().as_ptr().cast::<*mut c_void>().read_unaligned() };
    if object.is_null() {
        return 1;
    }
    unsafe { object_out.write(object) };
    0
}

/// Called by the collector after validating the owner allocation.
/// Create a shallow copy preserving property order, tags, and nested identity.
/// The new object's key set is open even when the source had been sealed.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_object_spread(object: *mut c_void) -> *mut c_void {
    let Some(properties) = with_body(object, true, |body| body.properties.clone()) else {
        return std::ptr::null_mut();
    };
    let copied = zirk_rt_object_new();
    let destination = unsafe { &mut *object_body(copied) };
    destination.properties = properties;
    copied
}

/// Create a shallow object-rest copy, omitting the given own string keys.
///
/// # Safety
/// `excluded_keys` must point to `count` readable managed String handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_object_rest(
    object: *mut c_void,
    excluded_keys: *const *mut c_void,
    count: usize,
) -> *mut c_void {
    if count != 0 && excluded_keys.is_null() {
        return std::ptr::null_mut();
    }
    let Some(properties) = with_body(object, true, |body| body.properties.clone()) else {
        return std::ptr::null_mut();
    };
    let mut excluded = Vec::with_capacity(count);
    for index in 0..count {
        let key = unsafe { excluded_keys.add(index).read() };
        let Some(key) = key_text(key) else {
            return std::ptr::null_mut();
        };
        excluded.push(key);
    }
    let copied = zirk_rt_object_new();
    let destination = unsafe { &mut *object_body(copied) };
    destination.properties.extend(
        properties
            .iter()
            .filter(|property| !excluded.iter().any(|key| **key == *property.key))
            .map(|property| Property {
                key: property.key.clone(),
                value: property.value,
            }),
    );
    copied
}

/// Merge an object's own properties into another object using object-literal
/// source order. Existing destination keys retain their position while their
/// value is replaced; new source keys append in source order.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_object_merge(destination: *mut c_void, source: *mut c_void) -> i32 {
    let Some(source_properties) = with_body(source, false, |body| body.properties.clone()) else {
        return -1;
    };
    with_body(destination, true, |destination| {
        for property in source_properties {
            if let Some(existing) = destination
                .properties
                .iter_mut()
                .find(|existing| existing.key.as_ref() == property.key.as_ref())
            {
                existing.value = property.value;
            } else if destination.sealed {
                return 1;
            } else {
                destination.properties.push(property);
            }
        }
        0
    })
    .unwrap_or(-1)
}

/// Whether any class instance has properties added through an `Object` view.
pub(crate) fn any_class_properties() -> bool {
    CLASS_PROPERTY_OWNERS.load(Ordering::Relaxed) != 0
}

pub(crate) unsafe fn mark_properties(
    object: *mut c_void,
    allocations: &crate::collector::AllocationSet,
    mark: &mut dyn FnMut(*mut c_void),
) {
    let mut visit = |properties: &[Property]| {
        for property in properties {
            if allocations.contains(&property.value) {
                mark(property.value as *mut c_void);
            }
        }
    };
    let descriptor = unsafe { crate::collector::object_descriptor(object) };
    if descriptor == object_descriptor() {
        visit(&unsafe { &*object_body(object) }.properties);
    } else if may_have_properties(object)
        && let Some(body) = lock_properties_of(object).get(&(object as usize))
    {
        visit(&body.properties);
    }
}

/// Releases the sidecar of every class instance the collector is about to
/// reclaim. Called once per sweep, before any of them is freed.
pub(crate) fn drop_dead_owners(is_dead: impl Fn(usize) -> bool) {
    let owners = CLASS_PROPERTY_OWNERS.load(Ordering::Relaxed);
    for part in (0..CLASS_PROPERTIES.len()).filter(|part| owners & (1 << part) != 0) {
        let mut sidecars = lock_properties(part);
        sidecars.retain(|&owner, _| !is_dead(owner));
        if sidecars.is_empty() {
            CLASS_PROPERTY_OWNERS.fetch_and(!(1 << part), Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
pub(crate) fn reset_class_properties_for_tests() {
    for part in 0..CLASS_PROPERTIES.len() {
        lock_properties(part).clear();
    }
    CLASS_PROPERTY_OWNERS.store(0, Ordering::Relaxed);
}

/// Called by the collector after validating a dynamic-value allocation.
pub(crate) unsafe fn mark_dynamic_value(
    value: *mut c_void,
    allocations: &crate::collector::AllocationSet,
    mark: &mut dyn FnMut(*mut c_void),
) {
    let body = unsafe { &*dynamic_body(value) };
    for &offset in body.references() {
        let candidate = unsafe {
            body.bytes()
                .as_ptr()
                .add(offset)
                .cast::<*mut c_void>()
                .read_unaligned()
        };
        if allocations.contains(&(candidate as usize)) {
            mark(candidate);
        }
    }
}

pub(crate) unsafe fn drop_object_body(object: *mut c_void) {
    unsafe { std::ptr::drop_in_place(object_body(object)) };
}

pub(crate) unsafe fn drop_dynamic_value_body(value: *mut c_void) {
    unsafe { std::ptr::drop_in_place(dynamic_body(value)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    // Test handles come from this module's constructors; localize the FFI
    // safety contract instead of repeating unchecked calls in each test.
    fn zirk_rt_object_set(object: *mut c_void, key: *mut c_void, value: *mut c_void) -> i32 {
        unsafe { super::zirk_rt_object_set(object, key, value) }
    }

    fn zirk_rt_dynamic_value_tag(value: *mut c_void) -> u32 {
        unsafe { super::zirk_rt_dynamic_value_tag(value) }
    }

    fn key(text: &str) -> *mut c_void {
        crate::string::alloc_owned(text)
    }

    fn boxed_i64(tag: u32, value: i64) -> *mut c_void {
        unsafe {
            zirk_rt_dynamic_value_new(
                tag,
                (&value as *const i64).cast(),
                std::mem::size_of::<i64>(),
                std::ptr::null(),
                0,
            )
        }
    }

    fn boxed_pointer(tag: u32, value: *mut c_void) -> *mut c_void {
        unsafe {
            zirk_rt_dynamic_value_new(
                tag,
                (&value as *const *mut c_void).cast(),
                WORD,
                [0usize].as_ptr(),
                1,
            )
        }
    }

    #[test]
    fn dynamic_json_rejects_unmanaged_misaligned_handles_before_dereferencing() {
        let _guard = crate::collector::test_support::test_guard();
        let invalid = 0x1004usize as *mut c_void;
        let mut output = std::ptr::null_mut();
        assert_eq!(
            unsafe { zirk_rt_json_stringify_dynamic(invalid, &mut output) },
            1
        );
        assert!(output.is_null());
    }

    #[test]
    fn json_stringification_serializes_dynamic_object_properties() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let object = zirk_rt_object_new();
        let key = key("status");
        let string = crate::string::alloc_owned("ok");
        let boxed = boxed_pointer(0x302, string);
        assert_eq!(zirk_rt_object_set(object, key, boxed), 0);
        let dynamic_object = boxed_pointer(0x3_0000, object);
        let mut output = std::ptr::null_mut();
        assert_eq!(
            unsafe { zirk_rt_json_stringify_dynamic(dynamic_object, &mut output) },
            0
        );
        assert_eq!(
            unsafe { (*crate::string::payload_ptr(output)).as_str() },
            r#"{"status":"ok"}"#
        );
    }

    #[test]
    fn json_stringification_rejects_cycles_without_returning_partial_text() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let object = zirk_rt_object_new();
        let key = key("self");
        let boxed = boxed_pointer(0x3_0000, object);
        assert_eq!(zirk_rt_object_set(object, key, boxed), 0);
        let dynamic_object = boxed_pointer(0x3_0000, object);
        let mut output = std::ptr::null_mut();
        assert_eq!(
            unsafe { zirk_rt_json_stringify_dynamic(dynamic_object, &mut output) },
            1
        );
        assert!(output.is_null());
    }

    #[test]
    fn json_parse_dynamic_round_trips_nested_values_and_exact_numbers() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let document = crate::string::alloc_owned(
            r#"{"z":null,"name":"雪🙂","items":[true,-0.0,123456789012345678901234567890123456789]}"#,
        );
        let mut parsed = std::ptr::null_mut();
        assert_eq!(
            unsafe { zirk_rt_json_parse_dynamic(document, 0, &mut parsed) },
            0
        );
        assert!(!parsed.is_null());

        let mut output = std::ptr::null_mut();
        assert_eq!(
            unsafe { zirk_rt_json_stringify_dynamic(parsed, &mut output) },
            0
        );
        assert_eq!(
            unsafe { (*crate::string::payload_ptr(output)).as_str() },
            r#"{"z":null,"name":"雪🙂","items":[true,-0.0,123456789012345678901234567890123456789]}"#
        );
    }

    #[test]
    fn json_parse_dynamic_rejects_invalid_documents_without_partial_output() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let document = crate::string::alloc_owned(r#"{"status": }"#);
        let mut parsed = std::ptr::null_mut();
        assert_eq!(
            unsafe { zirk_rt_json_parse_dynamic(document, 0, &mut parsed) },
            1
        );
        assert!(parsed.is_null());
    }

    #[test]
    fn json_parse_dynamic_rejects_duplicate_keys_and_excessive_depth() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let documents = [
            r#"{"key":1,"key":2}"#.to_owned(),
            r#"{"outer":{"key":1,"\u006bey":2}}"#.to_owned(),
            format!(
                "{}0{}",
                "[".repeat(zirk_runtime_core::json::MAX_NESTING_DEPTH + 1),
                "]".repeat(zirk_runtime_core::json::MAX_NESTING_DEPTH + 1)
            ),
        ];
        for text in documents {
            let document = crate::string::alloc_owned(&text);
            let mut parsed = std::ptr::null_mut();
            assert_eq!(
                unsafe { zirk_rt_json_parse_dynamic(document, 0, &mut parsed) },
                1
            );
            assert!(parsed.is_null());
        }
    }

    fn requirement(key: &'static str, tag: u32) -> ObjectRequirement {
        ObjectRequirement {
            key: key.as_ptr(),
            key_len: key.len(),
            tag,
        }
    }

    #[test]
    fn class_instances_keep_dynamic_properties_in_a_traced_sidecar() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let descriptor = crate::collector::descriptor_with_fields_for_tests(&[]);
        let instance =
            unsafe { crate::memory::zirk_rt_alloc(crate::collector::HEADER_BYTES, WORD) };
        unsafe { (instance as *mut *mut c_void).write(descriptor.as_ptr() as *mut c_void) };

        let property_key = key("dynamic");
        let property = boxed_i64(7, 42);
        assert_eq!(zirk_rt_object_set(instance, property_key, property), 0);
        assert_eq!(zirk_rt_object_length(instance), 1);
        let mut found = std::ptr::null_mut();
        assert_eq!(
            unsafe { zirk_rt_object_get(instance, property_key, &mut found) },
            1
        );
        assert_eq!(found, property);

        let mut marked = Vec::new();
        crate::collector::with_space_for_tests(|space| unsafe {
            mark_properties(instance, space, &mut |value| marked.push(value));
        });
        assert_eq!(marked, [property]);
        drop_dead_owners(|owner| owner == instance as usize);
        assert_eq!(zirk_rt_object_length(instance), 0);
    }

    #[test]
    fn a_collection_drops_the_sidecars_of_dead_instances_only() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let descriptor = crate::collector::descriptor_with_fields_for_tests(&[]);
        let instance = || unsafe {
            let owner = crate::memory::zirk_rt_alloc(crate::collector::HEADER_BYTES, WORD);
            (owner as *mut *mut c_void).write(descriptor.as_ptr() as *mut c_void);
            owner
        };
        let mut kept = instance();
        let dropped = instance();
        for owner in [kept, dropped] {
            let value = crate::string::alloc_owned("value");
            assert_eq!(zirk_rt_object_set(owner, key("name"), value), 0);
        }
        let mut roots = [(&raw mut kept).cast::<c_void>()];
        unsafe { crate::collector::zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        crate::collector::test_support::collect_for_tests();
        crate::collector::zirk_rt_pop_frame();
        let entries = (0..CLASS_PROPERTIES.len()).map(|part| lock_properties(part).len());
        assert_eq!(entries.sum::<usize>(), 1);
        assert_eq!(
            CLASS_PROPERTY_OWNERS.load(Ordering::Relaxed),
            owner_bit(kept as usize)
        );
        assert_eq!(zirk_rt_object_length(kept), 1);
        crate::collector::test_support::reset_state_for_tests();
    }

    #[test]
    fn a_sealed_instance_without_properties_takes_no_sidecar() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let descriptor = crate::collector::descriptor_with_fields_for_tests(&[]);
        let instance = || unsafe {
            let owner = crate::memory::zirk_rt_alloc(crate::collector::HEADER_BYTES, WORD);
            (owner as *mut *mut c_void).write(descriptor.as_ptr() as *mut c_void);
            owner
        };
        let size = crate::collector::HEADER_BYTES;
        let (sealed, filled) = (instance(), instance());
        assert_eq!(zirk_rt_object_seal(sealed), 0);
        assert_eq!(zirk_rt_object_seal(sealed), 0);
        assert_eq!(CLASS_PROPERTY_OWNERS.load(Ordering::Relaxed), 0);
        assert_eq!(unsafe { crate::collector::object_size(sealed) }, size);
        // It answers as one with an entry.
        assert_eq!(zirk_rt_object_remove(sealed, key("name")), 2);
        assert_eq!(zirk_rt_object_length(sealed), 0);
        assert_eq!(zirk_rt_object_set(sealed, key("name"), boxed_i64(7, 1)), 1);
        assert_eq!(zirk_rt_object_length(sealed), 0);
        // One that already had properties keeps them and takes no more.
        assert_eq!(zirk_rt_object_set(filled, key("name"), boxed_i64(7, 1)), 0);
        assert_eq!(zirk_rt_object_seal(filled), 0);
        assert_eq!(zirk_rt_object_set(filled, key("other"), boxed_i64(7, 1)), 1);
        assert_eq!(zirk_rt_object_set(filled, key("name"), boxed_i64(7, 2)), 0);
        assert_eq!(zirk_rt_object_length(filled), 1);
        crate::collector::test_support::reset_state_for_tests();
    }

    /// A new instance of a class without fields, with `descriptor`.
    fn plain_instance(descriptor: &[usize]) -> *mut c_void {
        unsafe {
            let owner = crate::memory::zirk_rt_alloc(crate::collector::HEADER_BYTES, WORD);
            (owner as *mut *mut c_void).write(descriptor.as_ptr() as *mut c_void);
            owner
        }
    }

    #[test]
    fn neither_a_clone_nor_a_reused_slot_is_sealed() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let descriptor = crate::collector::descriptor_with_fields_for_tests(&[]);
        let sealed = plain_instance(&descriptor);
        assert_eq!(zirk_rt_object_seal(sealed), 0);
        let copy = unsafe { crate::clone::zirk_rt_clone(sealed) };
        assert_ne!(copy, sealed);
        assert_eq!(zirk_rt_object_set(copy, key("name"), boxed_i64(7, 1)), 0);
        assert_eq!(zirk_rt_object_set(sealed, key("name"), boxed_i64(7, 1)), 1);

        // One that stays keeps its block in the heap. Nothing holds the sealed
        // ones, so their slots are given out again.
        let mut kept = plain_instance(&descriptor);
        let old = (0..100)
            .map(|_| {
                let object = plain_instance(&descriptor);
                assert_eq!(zirk_rt_object_seal(object), 0);
                object as usize
            })
            .collect::<std::collections::HashSet<_>>();
        let mut roots = [(&raw mut kept).cast::<c_void>()];
        unsafe { crate::collector::zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        crate::collector::test_support::collect_for_tests();
        crate::collector::zirk_rt_pop_frame();
        let reused = (0..4_000)
            .map(|_| plain_instance(&descriptor))
            .filter(|object| old.contains(&(*object as usize)))
            .inspect(|object| assert_eq!(unsafe { seal_mark(*object) }.load(Ordering::SeqCst), 0))
            .count();
        assert!(reused > 0);
        crate::collector::test_support::reset_state_for_tests();
    }

    #[test]
    fn a_seal_holds_against_a_first_property_added_at_the_same_time() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let descriptor = crate::collector::descriptor_with_fields_for_tests(&[]);
        let (name, other) = (key("name"), key("other"));
        let value = boxed_i64(7, 1);
        for _ in 0..2_000 {
            let object = plain_instance(&descriptor);
            let start = std::sync::Barrier::new(2);
            let (object_at, name_at, value_at) = (object as usize, name as usize, value as usize);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    start.wait();
                    let descriptor = unsafe { crate::collector::object_descriptor(object_at as _) };
                    seal(descriptor, object_at as *mut c_void);
                });
                start.wait();
                let added = zirk_rt_object_set(object, name_at as _, value_at as _);
                assert!(added == 0 || added == 1);
            });
            assert_eq!(zirk_rt_object_set(object, other, value), 1);
            // The next one starts with no part marked.
            reset_class_properties_for_tests();
        }
        crate::collector::test_support::reset_state_for_tests();
    }

    #[test]
    fn class_sidecar_keeps_nested_managed_values_alive_only_with_its_owner() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let descriptor = crate::collector::descriptor_with_fields_for_tests(&[]);
        let owner = unsafe { crate::memory::zirk_rt_alloc(crate::collector::HEADER_BYTES, WORD) };
        unsafe { (owner as *mut *mut c_void).write(descriptor.as_ptr() as *mut c_void) };
        let child = crate::string::alloc_owned("nested sidecar value");
        let boxed = unsafe {
            zirk_rt_dynamic_value_new(
                7,
                (&child as *const *mut c_void).cast(),
                WORD,
                [0usize].as_ptr(),
                1,
            )
        };
        assert_eq!(zirk_rt_object_set(owner, key("child"), boxed), 0);

        let mut rooted_owner = owner;
        let mut roots = [(&mut rooted_owner as *mut *mut c_void).cast()];
        unsafe { crate::collector::zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        crate::collector::test_support::collect_for_tests();
        assert!(crate::collector::test_support::is_live_for_tests(boxed));
        assert!(crate::collector::test_support::is_live_for_tests(child));
        crate::collector::zirk_rt_pop_frame();

        crate::collector::test_support::collect_for_tests();
        assert!(!crate::collector::test_support::is_live_for_tests(owner));
        assert!(!crate::collector::test_support::is_live_for_tests(boxed));
        assert!(!crate::collector::test_support::is_live_for_tests(child));
        crate::collector::test_support::reset_state_for_tests();
    }

    #[test]
    fn class_sidecar_contract_validation_seals_keys_for_every_alias() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let descriptor = crate::collector::descriptor_with_fields_for_tests(&[]);
        let instance =
            unsafe { crate::memory::zirk_rt_alloc(crate::collector::HEADER_BYTES, WORD) };
        unsafe { (instance as *mut *mut c_void).write(descriptor.as_ptr() as *mut c_void) };
        let alias = instance;
        let name = key("name");
        assert_eq!(zirk_rt_object_set(instance, name, boxed_i64(7, 42)), 0);
        let requirements = [requirement("name", 7)];
        let mut failed_index = usize::MAX;
        assert_eq!(
            unsafe {
                zirk_rt_object_conform(
                    alias,
                    0,
                    requirements.as_ptr(),
                    requirements.len(),
                    &mut failed_index,
                )
            },
            0
        );
        assert_eq!(
            zirk_rt_object_set(instance, key("extra"), boxed_i64(7, 1)),
            1
        );
        assert_eq!(zirk_rt_object_length(alias), 1);
        crate::collector::test_support::reset_state_for_tests();
    }

    fn i64_payload(value: *mut c_void, tag: u32) -> i64 {
        let mut result = 0_i64;
        assert_eq!(
            unsafe {
                zirk_rt_dynamic_value_copy_to(
                    value,
                    tag,
                    (&mut result as *mut i64).cast(),
                    std::mem::size_of::<i64>(),
                )
            },
            0
        );
        result
    }

    #[test]
    fn preserves_insertion_order_and_replacement_position() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let object = zirk_rt_object_new();
        let a = key("a");
        let b = key("b");
        assert_eq!(zirk_rt_object_set(object, a, boxed_i64(1, 10)), 0);
        assert_eq!(zirk_rt_object_set(object, b, boxed_i64(2, 20)), 0);
        assert_eq!(zirk_rt_object_set(object, a, boxed_i64(3, 30)), 0);
        assert_eq!(zirk_rt_object_length(object), 2);
        let body = unsafe { &*object_body(object) };
        assert_eq!(
            body.properties
                .iter()
                .map(|p| p.key.as_ref())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        let first_value = body.properties[0].value as *mut c_void;
        assert_eq!(zirk_rt_dynamic_value_tag(first_value), 3);
        assert_eq!(i64_payload(first_value, 3), 30);
        let first_key = zirk_rt_object_key_at(object, 0);
        assert_eq!(
            unsafe { (*crate::string::payload_ptr(first_key)).as_str() },
            "a"
        );
        assert!(zirk_rt_object_key_at(object, 2).is_null());
        crate::collector::test_support::reset_state_for_tests();
    }

    #[test]
    fn lookup_distinguishes_missing_from_zero_and_sealing_blocks_shape_changes() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let object = zirk_rt_object_new();
        let a = key("a");
        let missing = key("missing");
        assert_eq!(zirk_rt_object_set(object, a, boxed_i64(7, 0)), 0);
        let mut value = std::ptr::null_mut();
        assert_eq!(unsafe { zirk_rt_object_get(object, a, &mut value) }, 1);
        assert_eq!(zirk_rt_dynamic_value_tag(value), 7);
        assert_eq!(i64_payload(value, 7), 0);
        assert_eq!(
            unsafe { zirk_rt_object_get(object, missing, &mut value) },
            0
        );
        assert_eq!(zirk_rt_object_remove(object, missing), 0);
        assert_eq!(zirk_rt_object_seal(object), 0);
        assert_eq!(zirk_rt_object_set(object, missing, boxed_i64(1, 1)), 1);
        assert_eq!(zirk_rt_object_set(object, a, boxed_i64(8, 9)), 0);
        assert_eq!(zirk_rt_object_remove(object, a), 2);
        crate::collector::test_support::reset_state_for_tests();
    }

    #[test]
    fn a_union_tag_is_never_read_as_a_number_token() {
        let written = unsafe { json_write::tagged_tree(0x10_0000, b"7", 10) };
        assert!(written.is_err());
    }

    #[test]
    fn dynamic_values_preserve_wide_payload_bits_and_require_checked_tags() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let number = 0x1234_5678_9abc_def0_1357_9bdf_2468_ace0_u128;
        let value = unsafe {
            zirk_rt_dynamic_value_new(
                900,
                (&number as *const u128).cast(),
                std::mem::size_of::<u128>(),
                std::ptr::null(),
                0,
            )
        };
        let mut decoded = 0_u128;
        assert_eq!(
            unsafe {
                zirk_rt_dynamic_value_copy_to(
                    value,
                    900,
                    (&mut decoded as *mut u128).cast(),
                    std::mem::size_of::<u128>(),
                )
            },
            0
        );
        assert_eq!(decoded, number);
        assert_eq!(
            unsafe {
                zirk_rt_dynamic_value_copy_to(
                    value,
                    901,
                    (&mut decoded as *mut u128).cast(),
                    std::mem::size_of::<u128>(),
                )
            },
            1
        );
        crate::collector::test_support::reset_state_for_tests();
    }

    #[test]
    fn dynamic_object_unbox_checks_reference_tags_and_preserves_identity() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let object = zirk_rt_object_new();
        let boxed = unsafe {
            zirk_rt_dynamic_value_new(
                0x3_0000,
                (&object as *const *mut c_void).cast(),
                WORD,
                std::ptr::null(),
                0,
            )
        };
        let mut unboxed = std::ptr::null_mut();
        assert_eq!(
            unsafe { zirk_rt_dynamic_object_unbox(boxed, &mut unboxed) },
            0
        );
        assert_eq!(unboxed, object);

        let scalar = boxed_i64(0x107, 4);
        assert_eq!(
            unsafe { zirk_rt_dynamic_object_unbox(scalar, &mut unboxed) },
            1
        );
        crate::collector::test_support::reset_state_for_tests();
    }

    #[test]
    fn object_spread_and_rest_are_shallow_ordered_copies() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let source = zirk_rt_object_new();
        let nested = zirk_rt_object_new();
        let shared = unsafe {
            zirk_rt_dynamic_value_new(
                7,
                (&nested as *const *mut c_void).cast(),
                WORD,
                [0usize].as_ptr(),
                1,
            )
        };
        let first = boxed_i64(1, 10);
        assert_eq!(zirk_rt_object_set(source, key("first"), first), 0);
        assert_eq!(zirk_rt_object_set(source, key("nested"), shared), 0);
        assert_eq!(zirk_rt_object_set(source, key("last"), boxed_i64(2, 30)), 0);
        let self_reference = unsafe {
            zirk_rt_dynamic_value_new(
                7,
                (&source as *const *mut c_void).cast(),
                WORD,
                [0usize].as_ptr(),
                1,
            )
        };
        assert_eq!(zirk_rt_object_set(source, key("self"), self_reference), 0);

        let spread = zirk_rt_object_spread(source);
        assert_ne!(spread, source);
        assert_eq!(zirk_rt_object_length(spread), 4);
        assert_eq!(
            unsafe { &*object_body(spread) }.properties[0].value,
            first as usize
        );
        assert_eq!(
            unsafe { &*object_body(spread) }.properties[1].value,
            shared as usize
        );
        assert_eq!(
            unsafe { &*object_body(spread) }.properties[3].value,
            self_reference as usize
        );
        assert_eq!(
            unsafe { &*object_body(spread) }
                .properties
                .iter()
                .map(|property| property.key.as_ref())
                .collect::<Vec<_>>(),
            ["first", "nested", "last", "self"]
        );
        assert_eq!(
            zirk_rt_object_set(spread, key("first"), boxed_i64(1, 99)),
            0
        );
        assert_eq!(
            unsafe { &*object_body(spread) }.properties[0].key.as_ref(),
            "first"
        );
        assert_eq!(zirk_rt_object_length(source), 4);

        let excluded = [key("first"), key("last")];
        let rest = unsafe { zirk_rt_object_rest(source, excluded.as_ptr(), excluded.len()) };
        assert_eq!(zirk_rt_object_length(rest), 2);
        assert_eq!(
            unsafe { &*object_body(rest) }.properties[0].key.as_ref(),
            "nested"
        );
        assert_eq!(
            unsafe { &*object_body(rest) }.properties[0].value,
            shared as usize
        );
        assert_eq!(
            unsafe { &*object_body(rest) }.properties[1].key.as_ref(),
            "self"
        );
        assert_eq!(
            unsafe { &*object_body(rest) }.properties[1].value,
            self_reference as usize
        );

        assert_eq!(zirk_rt_object_set(spread, key("new"), boxed_i64(3, 1)), 0);
        assert_eq!(zirk_rt_object_length(source), 4);
        crate::collector::test_support::reset_state_for_tests();
    }

    #[test]
    fn collector_traces_nested_values_and_closures_in_properties() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let object = zirk_rt_object_new();
        let nested = zirk_rt_object_new();
        let leaf = crate::string::alloc_owned("only reachable through nested properties");
        let leaf_value = unsafe {
            zirk_rt_dynamic_value_new(
                43,
                (&leaf as *const *mut c_void).cast(),
                WORD,
                [0usize].as_ptr(),
                1,
            )
        };
        let nested_key = key("leaf");
        assert_eq!(zirk_rt_object_set(nested, nested_key, leaf_value), 0);

        let closure_descriptor = crate::collector::descriptor_with_fields_for_tests(&[]);
        let closure = unsafe {
            crate::collector::synthetic_object_for_tests(closure_descriptor.as_ptr().cast(), 0)
        };
        let closure_value = unsafe {
            zirk_rt_dynamic_value_new(
                44,
                (&closure as *const *mut c_void).cast(),
                WORD,
                [0usize].as_ptr(),
                1,
            )
        };
        assert_eq!(
            zirk_rt_object_set(object, key("child"), unsafe {
                zirk_rt_dynamic_value_new(
                    42,
                    (&nested as *const *mut c_void).cast(),
                    WORD,
                    [0usize].as_ptr(),
                    1,
                )
            }),
            0
        );
        assert_eq!(zirk_rt_object_set(object, key("handler"), closure_value), 0);

        let mut root = object;
        let mut roots = [&mut root as *mut *mut c_void as *mut c_void];
        unsafe { crate::collector::zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        crate::collector::test_support::collect_for_tests();
        for child in [object, nested, leaf, leaf_value, closure, closure_value] {
            assert!(crate::collector::test_support::is_live_for_tests(child));
        }
        crate::collector::zirk_rt_pop_frame();
        crate::collector::test_support::collect_for_tests();
        for child in [object, nested, leaf, leaf_value, closure, closure_value] {
            assert!(!crate::collector::test_support::is_live_for_tests(child));
        }
        crate::collector::test_support::reset_state_for_tests();
    }

    #[test]
    fn collector_does_not_trace_scalar_payloads_that_resemble_pointers() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let object = zirk_rt_object_new();
        let child = crate::string::alloc_owned("not a managed edge");
        let scalar = child as usize as i64;
        assert_eq!(
            zirk_rt_object_set(object, key("integer"), boxed_i64(3, scalar)),
            0
        );

        let mut root = object;
        let mut roots = [&mut root as *mut *mut c_void as *mut c_void];
        unsafe { crate::collector::zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        crate::collector::test_support::collect_for_tests();
        assert!(crate::collector::test_support::is_live_for_tests(object));
        assert!(!crate::collector::test_support::is_live_for_tests(child));
        crate::collector::zirk_rt_pop_frame();
        crate::collector::test_support::reset_state_for_tests();
    }

    #[test]
    fn contract_validation_is_atomic_and_seals_shared_object() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::test_support::reset_state_for_tests();
        crate::collector::test_support::set_threshold_for_tests(usize::MAX / 2);
        let object = zirk_rt_object_new();
        let alias = object;
        assert_eq!(zirk_rt_object_set(object, key("name"), boxed_i64(7, 11)), 0);
        let requirements = [requirement("name", 7), requirement("active", 8)];
        let mut failed_index = usize::MAX;
        assert_eq!(
            unsafe {
                zirk_rt_object_conform(
                    alias,
                    0,
                    requirements.as_ptr(),
                    requirements.len(),
                    &mut failed_index,
                )
            },
            1
        );
        assert_eq!(failed_index, 1);
        assert_eq!(
            zirk_rt_object_set(object, key("active"), boxed_i64(9, 0)),
            0
        );
        assert_eq!(
            unsafe {
                zirk_rt_object_conform(
                    object,
                    0,
                    requirements.as_ptr(),
                    requirements.len(),
                    &mut failed_index,
                )
            },
            2
        );
        assert_eq!(failed_index, 1);
        assert_eq!(
            zirk_rt_object_set(object, key("active"), boxed_i64(8, 1)),
            0
        );
        assert_eq!(
            unsafe {
                zirk_rt_object_conform(
                    object,
                    0,
                    requirements.as_ptr(),
                    requirements.len(),
                    &mut failed_index,
                )
            },
            0
        );
        assert_eq!(zirk_rt_object_length(alias), 2);
        assert_eq!(zirk_rt_object_set(object, key("extra"), boxed_i64(1, 1)), 1);
        assert_eq!(zirk_rt_object_length(alias), 2);
        assert_eq!(
            unsafe {
                zirk_rt_object_conform(
                    alias,
                    0,
                    requirements.as_ptr(),
                    requirements.len(),
                    &mut failed_index,
                )
            },
            0
        );
        crate::collector::test_support::reset_state_for_tests();
    }
}
