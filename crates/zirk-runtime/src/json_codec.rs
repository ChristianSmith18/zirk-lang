//! The indexed JSON documents that generated codecs decode from, and the
//! writers they encode with. A `Dynamic`
//! with a private tag holds one; see [`zirk_runtime_core::json_tape`].

use std::ffi::c_void;

use zirk_runtime_core::json_tape::{self, Tape};
use zirk_runtime_core::json_text::Writer;

use crate::object::{
    dynamic_json_text, dynamic_payload, dynamic_to_json, json_writer, new_json_writer,
    zirk_rt_dynamic_value_new,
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
    let block = usize::from_ne_bytes(bytes.try_into().ok()?) as *mut c_void;
    Tape::new(unsafe { crate::string::raw_bytes(block) })
}

fn hold(block: Option<Vec<u8>>) -> *mut c_void {
    let Some(block) = block else {
        return std::ptr::null_mut();
    };
    // The collector paces itself by the size of its own objects, so the block
    // is one of them and the Dynamic refers to it.
    let block = crate::string::alloc_raw(&block);
    let offsets = [0_usize];
    unsafe {
        zirk_rt_dynamic_value_new(
            JSON_TAPE_TAG,
            (&raw const block).cast(),
            size_of::<*mut c_void>(),
            offsets.as_ptr(),
            1,
        )
    }
}

/// Indexes a JSON document. Null when `JSON.parse` would refuse it.
///
/// # Safety
/// `document` must be null or a live Zirk String.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_read(document: *mut c_void) -> *mut c_void {
    if document.is_null() {
        return std::ptr::null_mut();
    }
    let text = unsafe { (*crate::string::payload_ptr(document)).as_str() };
    crate::stack_limit::on_deep_stack(|| hold(json_tape::read(text)))
}

/// Indexes an ordinary value. Null when it cannot be represented as JSON.
///
/// # Safety
/// `value` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_index(value: *mut c_void) -> *mut c_void {
    crate::stack_limit::on_deep_stack(|| {
        let value = unsafe { dynamic_to_json(value) };
        hold(value.and_then(|value| json_tape::from_value(&value)))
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
    // This may be the last use of the document, and the text is copied from it
    // after the allocation.
    let _document = TemporaryRoots::keeping(document);
    let tape = unsafe { tape(document) };
    crate::string::alloc_owned(tape.and_then(|tape| tape.text(node)).unwrap_or_default())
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
