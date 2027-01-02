//! The indexed JSON documents that generated codecs decode from, and the
//! writers they encode with. A `Dynamic`
//! with a private tag holds one; see [`zirk_runtime_core::json_tape`].

use std::ffi::c_void;

use zirk_runtime_core::json::JsonLimits;
use zirk_runtime_core::json_tape::{self, Block, Rows, Tape};
use zirk_runtime_core::json_text::{BLOCK, Blocks, Plain, RecordPart, RecordValue, Writer};

use crate::object::{
    JSON_ROWS_TAG, JSON_TAPE_TAG, dynamic_from_tape, dynamic_json_text, dynamic_payload,
    dynamic_to_tape, json_writer, new_json_writer, zirk_rt_dynamic_value_new,
};
use crate::ordered::TemporaryRoots;

/// What a private Dynamic holds.
enum View<'a> {
    Tape(Tape<'a>),
    Rows(Rows<'a>),
}

/// # Safety
/// `document` must be null or a live Zirk Dynamic, and stay live for `'a`.
#[inline]
unsafe fn view<'a>(document: *mut c_void) -> Option<View<'a>> {
    let (tag, bytes) = unsafe { dynamic_payload(document) }?;
    if !matches!(tag, JSON_TAPE_TAG | JSON_ROWS_TAG) {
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
    let block = unsafe { crate::string::raw_bytes(block) };
    if tag == JSON_ROWS_TAG {
        Rows::new(block, text).map(View::Rows)
    } else {
        Tape::new(block, text).map(View::Tape)
    }
}

/// # Safety
/// As [`view`].
unsafe fn tape<'a>(document: *mut c_void) -> Option<Tape<'a>> {
    match unsafe { view(document) }? {
        View::Tape(tape) => Some(tape),
        View::Rows(_) => None,
    }
}

/// A Dynamic for the block of a document, which is null for a block that has
/// all its text.
///
/// The collector paces itself by the size of its own objects, so the block is
/// one of them and the Dynamic refers to it. `block` makes it.
fn hold(tag: u32, block: impl FnOnce() -> *mut c_void, document: *mut c_void) -> *mut c_void {
    let _document = TemporaryRoots::keeping(document);
    let held = [block(), document];
    let offsets = [0, size_of::<*mut c_void>()];
    unsafe {
        zirk_rt_dynamic_value_new(
            tag,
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

fn limits(document: u64, depth: u64, string: u64, items: u64, number: u64) -> JsonLimits {
    // A limit beyond the address range is refused with the other large ones.
    let limit = |value| usize::try_from(value).unwrap_or(usize::MAX);
    JsonLimits {
        max_document_bytes: limit(document),
        max_nesting_depth: limit(depth),
        max_string_bytes: limit(string),
        max_container_items: limit(items),
        max_number_bytes: limit(number),
    }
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
    let limits = limits(
        max_document_bytes,
        max_nesting_depth,
        max_string_bytes,
        max_container_items,
        max_number_bytes,
    );
    unsafe { read(document, |text| json_tape::read_with_limits(text, limits)) }
}

/// # Safety
/// `document` must be null or a live Zirk String.
unsafe fn read(document: *mut c_void, index: impl FnOnce(&str) -> Option<Block>) -> *mut c_void {
    if document.is_null() {
        return std::ptr::null_mut();
    }
    let text = unsafe { (*crate::string::payload_ptr(document)).as_str() };
    crate::stack_limit::on_deep_stack(|| match index(text) {
        Some(block) => hold(
            JSON_TAPE_TAG,
            || crate::string::alloc_raw_parts(block.len(), |write| block.write(write)),
            document,
        ),
        None => std::ptr::null_mut(),
    })
}

/// Reads a document that is an array of objects of the class with the given
/// shape. The limits are the default ones unless `options` has 1, and the
/// document is only one object if it has 2. The result has no rows when the
/// document is anything else, valid or not.
///
/// # Safety
/// `document` must be null or a live Zirk String, and `shape` a live one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_read_rows(
    document: *mut c_void,
    shape: *mut c_void,
    options: u64,
    max_document_bytes: u64,
    max_nesting_depth: u64,
    max_string_bytes: u64,
    max_container_items: u64,
    max_number_bytes: u64,
) -> *mut c_void {
    let limits = (options & 1 != 0).then(|| {
        limits(
            max_document_bytes,
            max_nesting_depth,
            max_string_bytes,
            max_container_items,
            max_number_bytes,
        )
    });
    let block = if document.is_null() {
        None
    } else {
        let text = unsafe { (*crate::string::payload_ptr(document)).as_str() };
        let shape = unsafe { (*crate::string::payload_ptr(shape)).as_str() };
        crate::stack_limit::on_deep_stack(|| {
            json_tape::read_rows(text, shape, options & 2 != 0, limits)
        })
    };
    match block {
        Some(block) => hold(
            JSON_ROWS_TAG,
            || crate::string::alloc_raw_parts(block.len(), |write| block.write(write)),
            document,
        ),
        None => null(),
    }
}

fn null() -> *mut c_void {
    unsafe { zirk_rt_dynamic_value_new(0x0f_0000, [0_u8].as_ptr(), 1, std::ptr::null(), 0) }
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
            .unwrap_or_else(null)
    })
}

/// Indexes an ordinary value. Null when it cannot be represented as JSON.
///
/// # Safety
/// `value` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_index(value: *mut c_void) -> *mut c_void {
    crate::stack_limit::on_deep_stack(|| {
        unsafe {
            dynamic_to_tape(value, |block| {
                hold(
                    JSON_TAPE_TAG,
                    || crate::string::alloc_raw(block),
                    std::ptr::null_mut(),
                )
            })
        }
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

/// What of the node does not have the shape, as three lines for each
/// difference. Empty for none.
///
/// # Safety
/// `document` must be null or a live Zirk Dynamic and `shape` a live String.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_explain(
    document: *mut c_void,
    node: u64,
    shape: *mut c_void,
) -> *mut c_void {
    let shape = unsafe { (*crate::string::payload_ptr(shape)).as_str() };
    let text =
        unsafe { tape(document) }.map_or_else(String::new, |tape| tape.explanation(node, shape));
    crate::string::alloc_owned(&text)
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
    match unsafe { view(document) } {
        Some(View::Tape(tape)) => tape.next(node),
        Some(View::Rows(rows)) => rows.next(node),
        None => 0,
    }
}

/// # Safety
/// `document` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_length(document: *mut c_void, node: u64) -> u64 {
    match unsafe { view(document) } {
        Some(View::Tape(tape)) => tape.length(node),
        Some(View::Rows(rows)) => rows.len(),
        None => 0,
    }
}

/// The number of the node's [`json_tape::Kind`], or -1.
///
/// # Safety
/// `document` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_kind(document: *mut c_void, node: u64) -> i32 {
    match unsafe { view(document) } {
        Some(View::Tape(tape)) => tape.kind(node),
        Some(View::Rows(_)) | None => None,
    }
    .map_or(-1, |kind| kind as i32)
}

/// The text of a string or number; empty for anything else.
///
/// # Safety
/// `document` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_text(document: *mut c_void, node: u64) -> *mut c_void {
    let text = match unsafe { view(document) } {
        Some(View::Tape(tape)) => tape.text(node),
        Some(View::Rows(rows)) => rows.text(node),
        None => None,
    }
    .unwrap_or_default();
    crate::string::alloc_owned_in_run(text).unwrap_or_else(|| {
        // This may be the last use of the document, and the text is copied
        // from it after the allocation.
        let _document = TemporaryRoots::keeping(document);
        crate::string::alloc_owned(text)
    })
}

/// The key of a member of an object.
///
/// # Safety
/// `document` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_key(document: *mut c_void, node: u64) -> *mut c_void {
    let key = unsafe { tape(document) }
        .and_then(|tape| tape.key(node))
        .unwrap_or_default();
    crate::string::alloc_owned_in_run(key).unwrap_or_else(|| {
        // As in `zirk_rt_json_tape_text`.
        let _document = TemporaryRoots::keeping(document);
        crate::string::alloc_owned(key)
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
    i32::from(match unsafe { view(document) } {
        Some(View::Tape(tape)) => tape.fits_range(node, low, high),
        Some(View::Rows(_)) | None => false,
    })
}

/// The low 64 bits of an integer that was found to fit; zero otherwise. Of
/// rows, what the cell has.
///
/// # Safety
/// `document` must be null or a live Zirk Dynamic.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_tape_integer(document: *mut c_void, node: u64) -> u64 {
    match unsafe { view(document) } {
        Some(View::Tape(tape)) => tape.integer(node).map(|value| value as u64),
        Some(View::Rows(rows)) => rows.cell(node),
        None => None,
    }
    .unwrap_or(0)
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

/// A part of a record as the compiler lays it out.
#[repr(C)]
pub struct JsonPart {
    text: *const [u8; BLOCK],
    length: u32,
    fixed: RecordPart,
}

const _: () = assert!(std::mem::size_of::<JsonPart>() == 16);

/// Writes what the compiler joined: the texts of `parts`, and after each one
/// that has a value the next of `values`.
///
/// # Safety
/// `writer` must be null or a live Zirk Dynamic, and `parts` have `count` parts
/// with text, which is UTF-8 in whole blocks. `values` must have a word for each value of them, which is a live
/// String if the part says it is text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_json_write_record(
    writer: *mut c_void,
    parts: *const JsonPart,
    count: u64,
    values: *const u64,
) -> i32 {
    use RecordValue as Kind;
    let record = |writer: &mut Writer| {
        let mut values = values;
        for part in unsafe { std::slice::from_raw_parts(parts, count as usize) } {
            let length = part.length as usize;
            let blocks = unsafe { std::slice::from_raw_parts(part.text, length.div_ceil(BLOCK)) };
            let text = Blocks { blocks, length };
            let value = (part.fixed.value != 0).then(|| unsafe {
                let word = *values;
                values = values.add(1);
                match part.fixed.value {
                    kind if kind == Kind::Boolean as u8 => Plain::Boolean(word != 0),
                    kind if kind == Kind::Signed as u8 => Plain::Signed(word as i64),
                    kind if kind == Kind::Unsigned as u8 => Plain::Unsigned(word),
                    kind if kind == Kind::Float as u8 => Plain::Float(f64::from_bits(word)),
                    kind if kind == Kind::Text as u8 => {
                        let text = crate::string::payload_ptr(word as usize as *mut c_void);
                        Plain::Text((*text).as_str())
                    }
                    _ => Plain::Null,
                }
            });
            writer.part(text, part.fixed, value);
        }
    };
    unsafe { write(writer, record) }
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
            let string = crate::string::alloc_owned(&text);
            zirk_runtime_core::json_text::recycle(text);
            string
        })
}
