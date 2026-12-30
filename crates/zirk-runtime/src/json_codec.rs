//! The indexed JSON documents that generated codecs decode from, and the
//! writers they encode with. A `Dynamic`
//! with a private tag holds one; see [`zirk_runtime_core::json_tape`].

use std::ffi::c_void;

use zirk_runtime_core::json::JsonLimits;
use zirk_runtime_core::json_tape::{self, Tape};
use zirk_runtime_core::json_text::Writer;

use crate::object::{
    dynamic_from_tape, dynamic_json_text, dynamic_payload, dynamic_to_tape, json_writer,
    new_json_writer, zirk_rt_dynamic_value_new,
};
use crate::ordered::TemporaryRoots;

const JSON_TAPE_TAG: u32 = 0xffff_fff1;

/// # Safety
/// `document` must be null or a live Zirk Dynamic, and stay live for `'a`.
unsafe fn tape<'a>(document: *mut c_void) -> Option<Tape<'a>> {
    let (tag, bytes) = unsafe { dynamic_payload(document) }?;
    if tag != JSON_TAPE_TAG {
        return None;
    }
    let (block, text) = bytes.split_first_chunk()?;
    let block = usize::from_ne_bytes(*block) as *mut c_void;
    let text = usize::from_ne_bytes(text.try_into().ok()?) as *mut c_void;
    let text = if text.is_null() {
        ""
    } else {
        unsafe { (*crate::string::payload_ptr(text)).as_str() }
    };
    Tape::new(unsafe { crate::string::raw_bytes(block) }, text)
}

/// A Dynamic for the block of a document, which is null for a block that has
/// all its text.
fn hold(block: &[u8], document: *mut c_void) -> *mut c_void {
    let _document = TemporaryRoots::keeping(document);
    // The collector paces itself by the size of its own objects, so the block
    // is one of them and the Dynamic refers to it.
    let held = [crate::string::alloc_raw(block), document];
    let offsets = [0, size_of::<*mut c_void>()];
    unsafe {
        zirk_rt_dynamic_value_new(
            JSON_TAPE_TAG,
            held.as_ptr().cast(),
            size_of_val(&held),
            offsets.as_ptr(),
            offsets.len(),
        )
    }
}

/// Indexes a JSON document. Null when `JSON.parse` would refuse it.
///
/// # Safety
/// `document` must be null or a live Zirk String.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_read(document: *mut c_void) -> *mut c_void {
    unsafe { read(document, json_tape::read) }
}

/// Indexes a JSON document under the given limits. Null when
/// `JSON.parse_with_limits` would refuse it.
///
/// # Safety
/// `document` must be null or a live Zirk String.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_read_with_limits(
    document: *mut c_void,
    max_document_bytes: u64,
    max_nesting_depth: u64,
    max_string_bytes: u64,
    max_container_items: u64,
    max_number_bytes: u64,
) -> *mut c_void {
    // A limit beyond the address range is refused with the other large ones.
    let limit = |value| usize::try_from(value).unwrap_or(usize::MAX);
    let limits = JsonLimits {
        max_document_bytes: limit(max_document_bytes),
        max_nesting_depth: limit(max_nesting_depth),
        max_string_bytes: limit(max_string_bytes),
        max_container_items: limit(max_container_items),
        max_number_bytes: limit(max_number_bytes),
    };
    unsafe { read(document, |text| json_tape::read_with_limits(text, limits)) }
}

/// # Safety
/// `document` must be null or a live Zirk String.
unsafe fn read(document: *mut c_void, index: impl FnOnce(&str) -> Option<Vec<u8>>) -> *mut c_void {
    if document.is_null() {
        return std::ptr::null_mut();
    }
    let text = unsafe { (*crate::string::payload_ptr(document)).as_str() };
    crate::stack_limit::on_deep_stack(|| match index(text) {
        Some(block) => hold(&block, document),
        None => std::ptr::null_mut(),
    })
}

/// The ordinary value of a node.
///
/// # Safety
/// `document` must be null or a live Zirk Dynamic. `list_dynamic_id` must be
/// the id of `List<Dynamic>`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_value(
    document: *mut c_void,
    node: u64,
    list_dynamic_id: u32,
) -> *mut c_void {
    let _document = TemporaryRoots::keeping(document);
    crate::stack_limit::on_deep_stack(|| {
        unsafe { tape(document) }
            .and_then(|tape| unsafe { dynamic_from_tape(tape, node, list_dynamic_id) })
            .unwrap_or_else(|| unsafe {
                zirk_rt_dynamic_value_new(0x0f_0000, [0_u8].as_ptr(), 1, std::ptr::null(), 0)
            })
    })
}

/// Indexes an ordinary value. Null when it cannot be represented as JSON.
///
/// # Safety
/// `value` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_index(value: *mut c_void) -> *mut c_void {
    crate::stack_limit::on_deep_stack(|| {
        unsafe { dynamic_to_tape(value, |block| hold(block, std::ptr::null_mut())) }
            .unwrap_or(std::ptr::null_mut())
    })
}

/// # Safety
/// `document` must be null or a live Zirk Dynamic and `shape` a live String.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_matches(
    document: *mut c_void,
    node: u64,
    shape: *mut c_void,
) -> i32 {
    let shape = unsafe { (*crate::string::payload_ptr(shape)).as_str() };
    let matches = unsafe { tape(document) }.is_some_and(|tape| tape.matches(node, shape));
    i32::from(matches)
}

/// # Safety
/// `document` must be null or a live Zirk Dynamic and `name` a live String.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_field(
    document: *mut c_void,
    node: u64,
    name: *mut c_void,
) -> u64 {
    let name = unsafe { (*crate::string::payload_ptr(name)).as_str() };
    unsafe { tape(document) }.map_or(0, |tape| tape.field(node, name))
}

/// # Safety
/// `document` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_child(document: *mut c_void, node: u64) -> u64 {
    unsafe { tape(document) }.map_or(0, |tape| tape.child(node))
}

/// # Safety
/// `document` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_next(document: *mut c_void, node: u64) -> u64 {
    unsafe { tape(document) }.map_or(0, |tape| tape.next(node))
}

/// # Safety
/// `document` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_length(document: *mut c_void, node: u64) -> u64 {
    unsafe { tape(document) }.map_or(0, |tape| tape.length(node))
}

/// The number of the node's [`json_tape::Kind`], or -1.
///
/// # Safety
/// `document` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_kind(document: *mut c_void, node: u64) -> i32 {
    unsafe { tape(document) }
        .and_then(|tape| tape.kind(node))
        .map_or(-1, |kind| kind as i32)
}

/// The text of a string or number; empty for anything else.
///
/// # Safety
/// `document` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_text(document: *mut c_void, node: u64) -> *mut c_void {
    let tape = unsafe { tape(document) };
    let text = tape.and_then(|tape| tape.text(node)).unwrap_or_default();
    crate::string::alloc_owned_in_run(text).unwrap_or_else(|| {
        // This may be the last use of the document, and the text is copied
        // from it after the allocation.
        let _document = TemporaryRoots::keeping(document);
        crate::string::alloc_owned(text)
    })
}

/// Whether the node is an integer between `low` and `high`.
///
/// # Safety
/// `document` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_fits(
    document: *mut c_void,
    node: u64,
    low: i64,
    high: u64,
) -> i32 {
    i32::from(unsafe { tape(document) }.is_some_and(|tape| tape.fits_range(node, low, high)))
}

/// The low 64 bits of an integer that was found to fit; zero otherwise.
///
/// # Safety
/// `document` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_integer(document: *mut c_void, node: u64) -> u64 {
    unsafe { tape(document) }
        .and_then(|tape| tape.integer(node))
        .map_or(0, |value| value as u64)
}

/// A writer for one document.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_json_write_new() -> *mut c_void {
    new_json_writer()
}

/// Lets `write` add to the document, and tells whether it is still good.
///
/// # Safety
/// `writer` must be null or a live Zirk Dynamic.
unsafe fn write(writer: *mut c_void, write: impl FnOnce(&mut Writer)) -> i32 {
    let Some(writer) = (unsafe { json_writer(writer) }) else {
        return 0;
    };
    write(writer);
    i32::from(writer.is_good())
}

/// # Safety
/// `writer` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_write_open(writer: *mut c_void, is_object: i32) -> i32 {
    unsafe { write(writer, |writer| writer.open(is_object != 0)) }
}

/// # Safety
/// `writer` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_write_close(writer: *mut c_void, is_object: i32) -> i32 {
    unsafe { write(writer, |writer| writer.close(is_object != 0)) }
}

/// # Safety
/// `writer` must be null or a live Zirk Dynamic and `name` a live String.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_write_key(writer: *mut c_void, name: *mut c_void) -> i32 {
    let name = unsafe { (*crate::string::payload_ptr(name)).as_str() };
    unsafe { write(writer, |writer| writer.key(name)) }
}

/// # Safety
/// `writer` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_write_null(writer: *mut c_void) -> i32 {
    unsafe { write(writer, Writer::null) }
}

/// # Safety
/// `writer` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_write_boolean(writer: *mut c_void, value: i32) -> i32 {
    unsafe { write(writer, |writer| writer.boolean(value != 0)) }
}

/// # Safety
/// `writer` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_write_signed(writer: *mut c_void, value: i64) -> i32 {
    unsafe { write(writer, |writer| writer.signed(value)) }
}

/// # Safety
/// `writer` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_write_unsigned(writer: *mut c_void, value: u64) -> i32 {
    unsafe { write(writer, |writer| writer.unsigned(value)) }
}

/// # Safety
/// `writer` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_write_float(writer: *mut c_void, value: f64) -> i32 {
    unsafe { write(writer, |writer| writer.float(value)) }
}

/// # Safety
/// `writer` must be null or a live Zirk Dynamic and `text` a live String.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_write_text(writer: *mut c_void, text: *mut c_void) -> i32 {
    let text = unsafe { (*crate::string::payload_ptr(text)).as_str() };
    unsafe { write(writer, |writer| writer.string(text)) }
}

/// Writes a value of any other type.
///
/// # Safety
/// `writer` and `value` must each be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_write_value(writer: *mut c_void, value: *mut c_void) -> i32 {
    let text = crate::stack_limit::on_deep_stack(|| unsafe { dynamic_json_text(value) });
    unsafe { write(writer, |writer| writer.json(text.as_deref())) }
}

/// The document, or null if a value in it cannot be represented as JSON.
///
/// # Safety
/// `writer` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_write_finish(writer: *mut c_void) -> *mut c_void {
    unsafe { json_writer(writer) }
        .and_then(Writer::finish)
        .map_or(std::ptr::null_mut(), |text| {
            crate::string::alloc_owned(&text)
        })
}
