//! Runtime helpers for `Set<T>`.

use std::ffi::c_void;

use crate::ordered::{CollectionTextField, IncomingRoots, TemporaryRoots, UnionField};
use crate::table::{Key, KeyKind, Probe, Table};

const WORD: usize = std::mem::size_of::<usize>();
const BODY_OFFSET: usize = crate::collector::HEADER_BYTES;

#[repr(C)]
struct SetBody {
    elements: Table,
    reference_offsets: Box<[usize]>,
    union_roots: Box<[CollectionUnionRoot]>,
    text_fields: Box<[CollectionTextField]>,
    element_size: usize,
    /// Changes when membership changes, so live iterators can tell.
    structural_version: u64,
}

#[derive(Clone)]
struct CollectionUnionRoot {
    offset: usize,
    descriptor: *const usize,
    present_offset: Option<usize>,
    enum_guards: Box<[(usize, u32)]>,
}

fn encode_text_element(size: usize, text: Option<&str>) -> Vec<u8> {
    // Copied: the native text does not live as long as the String.
    let handle = text.map_or(std::ptr::null_mut(), crate::string::alloc_owned);
    if size == WORD {
        return (handle as usize as i64).to_ne_bytes().to_vec();
    }
    let mut bytes = vec![0; size];
    if text.is_some() {
        assert!(
            size >= WORD * 2,
            "nullable text element layout is too small"
        );
        bytes[0] = 1;
        bytes[WORD..WORD * 2].copy_from_slice(&(handle as usize).to_ne_bytes());
    }
    bytes
}

#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
static zirk_rt_set_descriptor: [usize; 4] = [0, 0, 0, 0];

pub(crate) fn set_descriptor() -> *mut c_void {
    (&raw const zirk_rt_set_descriptor) as *mut c_void
}

unsafe fn body(set: *mut c_void) -> *mut SetBody {
    unsafe { (set as *mut u8).add(BODY_OFFSET).cast() }
}

unsafe fn reference_offsets(pointer: *const usize, count: usize, size: usize) -> Box<[usize]> {
    if count == 0 {
        return Box::new([]);
    }
    assert!(!pointer.is_null(), "set reference offsets are null");
    let offsets = unsafe { std::slice::from_raw_parts(pointer, count) };
    for &offset in offsets {
        assert!(
            offset.checked_add(WORD).is_some_and(|end| end <= size),
            "set reference offset is outside its element"
        );
    }
    offsets.to_vec().into_boxed_slice()
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_set_new() -> *mut c_void {
    unsafe { zirk_rt_set_new_with_layout(std::ptr::null(), 0, WORD, false) }
}

/// Creates a set and records managed-reference offsets in its typed
/// elements. The metadata is owned by the GC handle and released on sweep.
///
/// # Safety
/// A non-empty offset list must point to readable `usize` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_set_new_with_layout(
    offsets: *const usize,
    offset_count: usize,
    element_size: usize,
    string_content: bool,
) -> *mut c_void {
    assert!(
        !string_content || offset_count == 0,
        "snapshotted text elements cannot carry managed-reference offsets"
    );
    let object = unsafe {
        crate::memory::zirk_rt_alloc(
            BODY_OFFSET + std::mem::size_of::<SetBody>(),
            std::mem::align_of::<SetBody>(),
        )
    };
    let reference_offsets = unsafe { reference_offsets(offsets, offset_count, element_size) };
    unsafe {
        crate::collector::set_descriptor(object, set_descriptor());
        body(object).write(SetBody {
            elements: Table::new(
                if string_content {
                    KeyKind::Text
                } else {
                    KeyKind::Raw { size: element_size }
                },
                0,
            ),
            reference_offsets,
            union_roots: Box::new([]),
            text_fields: Box::new([]),
            element_size,
            structural_version: 0,
        });
    }
    object
}

/// Creates a typed Set whose elements may contain tagged unions. The root
/// records use the same layout descriptor format as typed Map entries.
///
/// # Safety
/// The reference-offset and union-root metadata must be readable for their
/// declared lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_set_new_with_union_roots(
    offsets: *const usize,
    offset_count: usize,
    element_size: usize,
    string_content: bool,
    union_roots: *const usize,
    union_root_word_count: usize,
) -> *mut c_void {
    let set =
        unsafe { zirk_rt_set_new_with_layout(offsets, offset_count, element_size, string_content) };
    unsafe { &mut *body(set) }.union_roots =
        unsafe { collection_union_roots(union_roots, union_root_word_count, element_size) };
    set
}

/// Creates a typed set whose element layout contains nested String/Char
/// fields. Each record is `[pointer offset, guard count, guard offsets...]`.
///
/// # Safety
/// Both metadata arrays must be readable for their declared lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_set_new_with_text_fields(
    offsets: *const usize,
    offset_count: usize,
    element_size: usize,
    text_fields: *const usize,
    text_field_word_count: usize,
) -> *mut c_void {
    let set = unsafe { zirk_rt_set_new_with_layout(offsets, offset_count, element_size, false) };
    let set_body = unsafe { &mut *body(set) };
    set_body.elements = Table::new(KeyKind::Composite, 0);
    set_body.text_fields = unsafe {
        crate::ordered::collection_text_fields(text_fields, text_field_word_count, element_size)
    };
    set
}

/// Creates a typed Set with nested text snapshots and tagged-union GC roots.
///
/// # Safety
/// All non-empty metadata arrays must be readable for their declared lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_set_new_with_text_fields_and_union_roots(
    offsets: *const usize,
    offset_count: usize,
    element_size: usize,
    text_fields: *const usize,
    text_field_word_count: usize,
    union_roots: *const usize,
    union_root_word_count: usize,
) -> *mut c_void {
    let set = unsafe {
        zirk_rt_set_new_with_union_roots(
            offsets,
            offset_count,
            element_size,
            false,
            union_roots,
            union_root_word_count,
        )
    };
    let set_body = unsafe { &mut *body(set) };
    set_body.elements = Table::new(KeyKind::Composite, 0);
    set_body.text_fields = unsafe {
        crate::ordered::collection_text_fields(text_fields, text_field_word_count, element_size)
    };
    set
}

/// A new set holding the same elements: an element matched by identity stays
/// the same object, and text is already held by copy.
///
/// # Safety
/// `set` must be a live set.
pub(crate) unsafe fn duplicate(set: *mut c_void) -> *mut c_void {
    let source = unsafe { &*body(set) };
    let Ok(elements) = source.elements.duplicate() else {
        crate::failure::zirk_rt_allocation_failed();
    };
    let copy = unsafe {
        crate::memory::zirk_rt_alloc(
            BODY_OFFSET + std::mem::size_of::<SetBody>(),
            std::mem::align_of::<SetBody>(),
        )
    };
    unsafe {
        crate::collector::set_descriptor(copy, set_descriptor());
        body(copy).write(SetBody {
            elements,
            reference_offsets: source.reference_offsets.clone(),
            union_roots: source.union_roots.clone(),
            text_fields: source.text_fields.clone(),
            element_size: source.element_size,
            structural_version: 0,
        });
    }
    copy
}

impl CollectionUnionRoot {
    fn field(&self) -> UnionField<'_> {
        UnionField {
            offset: self.offset,
            descriptor: self.descriptor,
            present_offset: self.present_offset,
            enum_guards: &self.enum_guards,
        }
    }
}

/// A snapshot array whose elements the collector traces as the set's own,
/// tagged unions included.
unsafe fn snapshot_array(
    body: &SetBody,
    length: usize,
    element_align: usize,
    reference_offsets: &[usize],
) -> *mut c_void {
    let mut unions = Vec::new();
    for root in &body.union_roots {
        root.field().encode(0, &mut unions);
    }
    unsafe {
        crate::array::zirk_rt_array_new_with_union_layout(
            length,
            body.element_size,
            element_align,
            reference_offsets.as_ptr(),
            reference_offsets.len(),
            unions.as_ptr(),
            unions.len(),
        )
    }
}

unsafe fn collection_union_roots(
    pointer: *const usize,
    word_count: usize,
    element_size: usize,
) -> Box<[CollectionUnionRoot]> {
    if word_count == 0 {
        return Box::new([]);
    }
    assert!(!pointer.is_null(), "set union-root metadata is null");
    let words = unsafe { std::slice::from_raw_parts(pointer, word_count) };
    let mut roots = Vec::new();
    let mut cursor = 0;
    while cursor < words.len() {
        assert!(
            words.len() - cursor >= 4,
            "truncated set union-root metadata"
        );
        let offset = words[cursor];
        let descriptor = words[cursor + 1] as *const usize;
        let present = words[cursor + 2];
        let guard_count = words[cursor + 3];
        cursor += 4;
        assert!(!descriptor.is_null(), "set union-root descriptor is null");
        assert!(
            offset.checked_add(4).is_some_and(|end| end <= element_size),
            "set union tag is outside its element"
        );
        let present_offset = (present != usize::MAX).then_some(present);
        if let Some(present_offset) = present_offset {
            assert!(
                present_offset < element_size,
                "set union presence is outside its element"
            );
        }
        assert!(guard_count <= 64, "set union-root has too many enum guards");
        assert!(
            guard_count
                .checked_mul(2)
                .is_some_and(|count| count <= words.len() - cursor),
            "truncated set union-root enum guards"
        );
        let mut enum_guards = Vec::with_capacity(guard_count);
        for _ in 0..guard_count {
            let tag_offset = words[cursor];
            let expected_tag =
                u32::try_from(words[cursor + 1]).expect("set enum guard tag exceeds u32");
            cursor += 2;
            assert!(
                tag_offset
                    .checked_add(4)
                    .is_some_and(|end| end <= element_size),
                "set enum guard is outside its element"
            );
            enum_guards.push((tag_offset, expected_tag));
        }
        roots.push(CollectionUnionRoot {
            offset,
            descriptor,
            present_offset,
            enum_guards: enum_guards.into_boxed_slice(),
        });
    }
    roots.into_boxed_slice()
}

pub(crate) unsafe fn mark_entries(
    set: *mut c_void,
    allocations: &crate::collector::AllocationSet,
    mark: &mut dyn FnMut(*mut c_void),
) {
    let body = unsafe { &*body(set) };
    if body.reference_offsets.is_empty() && body.union_roots.is_empty() {
        return;
    }
    let mut visit = |element: &[u8]| {
        for &offset in &body.reference_offsets {
            let candidate = unsafe {
                element
                    .as_ptr()
                    .add(offset)
                    .cast::<*mut c_void>()
                    .read_unaligned()
            };
            if allocations.contains(&(candidate as usize)) {
                mark(candidate);
            }
        }
        for root in &body.union_roots {
            let active = root.enum_guards.iter().all(|(offset, expected)| {
                let actual =
                    unsafe { element.as_ptr().add(*offset).cast::<u32>().read_unaligned() };
                actual == *expected
            });
            if !active {
                continue;
            }
            crate::collector::mark_union_root(
                &crate::collector::UnionRoot {
                    base: unsafe { element.as_ptr().add(root.offset) },
                    descriptor: root.descriptor,
                    present: root
                        .present_offset
                        .map_or(std::ptr::null(), |offset| unsafe {
                            element.as_ptr().add(offset)
                        }),
                },
                mark,
            );
        }
    };
    for (element, _) in body.elements.iter() {
        match element {
            Key::Raw(bytes) => visit(bytes),
            Key::Text(_) => {}
            Key::Composite(key) => visit(&key.raw),
        }
    }
}

pub(crate) unsafe fn drop_body(set: *mut c_void) {
    unsafe { std::ptr::drop_in_place(body(set)) };
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_set_is_empty(set: *mut c_void) -> i32 {
    if set.is_null() {
        return 1;
    }
    unsafe { (&*body(set)).elements.is_empty() as i32 }
}
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_set_length(set: *mut c_void) -> u64 {
    if set.is_null() {
        return 0;
    }
    unsafe { (&*body(set)).elements.len() as u64 }
}

/// Returns the elements in insertion order as a typed Array snapshot.
/// Text elements are materialized as fresh immutable String handles.
///
/// # Safety
/// The set must be live. The element layout and reference offsets must match
/// its declared `Set<T>` element type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_set_values(
    set: *mut c_void,
    element_size: usize,
    element_align: usize,
    reference_offsets: *const usize,
    reference_offset_count: usize,
) -> *mut c_void {
    if set.is_null() {
        return std::ptr::null_mut();
    }
    let set_body = unsafe { &*body(set) };
    assert_eq!(
        element_size, set_body.element_size,
        "Set.values layout differs from the stored element layout"
    );
    let elements = &set_body.elements;
    // Materializing text allocates while only this function holds the array.
    let _set = TemporaryRoots::keeping(set);
    let offsets = if reference_offset_count == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(reference_offsets, reference_offset_count) }
    };
    let result = unsafe { snapshot_array(set_body, elements.len(), element_align, offsets) };
    let _result = TemporaryRoots::keeping(result);
    for (index, (element, _)) in elements.iter().enumerate() {
        match element {
            Key::Raw(bytes) => unsafe {
                crate::array::write_bytes(result, index, element_size, bytes)
            },
            Key::Text(text) => {
                let bytes = encode_text_element(element_size, text);
                if element_size == WORD {
                    let word = i64::from_ne_bytes(
                        bytes
                            .as_slice()
                            .try_into()
                            .expect("word-sized text element"),
                    );
                    unsafe { crate::array::write_word_sized(result, index, element_size, word) };
                } else {
                    unsafe { crate::array::write_bytes(result, index, element_size, &bytes) };
                }
            }
            Key::Composite(key) => unsafe {
                key.write_into(&set_body.text_fields, result, index, element_size, 0)
            },
        }
    }
    result
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_set_add(set: *mut c_void, value: i64) -> i32 {
    let bytes = unsafe { std::slice::from_raw_parts((&value as *const i64).cast::<u8>(), WORD) };
    unsafe { zirk_rt_set_add_typed(set, bytes.as_ptr(), bytes.len()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_set_add_typed(
    set: *mut c_void,
    value: *const u8,
    size: usize,
) -> i32 {
    assert!(!value.is_null() || size == 0, "set element pointer is null");
    let value = unsafe { std::slice::from_raw_parts(value, size) };
    if !set.is_null() {
        let body = unsafe { &mut *body(set) };
        assert_eq!(
            size, body.element_size,
            "set element size differs from its declared layout"
        );
        let kind = body.elements.kind();
        let Ok(probe) = (unsafe { Probe::new(kind, value, &body.text_fields) }) else {
            return 2;
        };
        let inserted = match probe {
            Probe::Composite(mut composite) => {
                // Snapshotting allocates, and the element is not in the set yet.
                let mut incoming = IncomingRoots::new();
                unsafe {
                    incoming.add(
                        value.as_ptr(),
                        &body.reference_offsets,
                        body.union_roots.iter().map(CollectionUnionRoot::field),
                    )
                };
                let _incoming = incoming.enter();
                let Ok(_roots) = composite.snapshot_handles(&body.text_fields) else {
                    return 2;
                };
                body.elements.insert(Key::Composite(&composite), &[])
            }
            probe => body.elements.insert(probe.key(), &[]),
        };
        let status = match inserted {
            Ok(new) => new as i32,
            Err(()) => 2,
        };
        if status == 1 {
            body.structural_version = body.structural_version.wrapping_add(1);
        }
        return status;
    }
    0
}

/// `zirk_rt_set_add_typed` with the element, at most eight bytes widened with
/// zeros, in a register.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_set_add_word(set: *mut c_void, value: u64) -> i32 {
    if set.is_null() {
        return 0;
    }
    let body = unsafe { &mut *body(set) };
    if !body.elements.fast() {
        return unsafe { add_word_general(set, value) };
    }
    match body.elements.set_word(value, 0) {
        Ok(added) => {
            body.structural_version = body.structural_version.wrapping_add(added as u64);
            added as i32
        }
        Err(()) => 2,
    }
}

#[inline(never)]
unsafe fn add_word_general(set: *mut c_void, value: u64) -> i32 {
    let size = unsafe { (*body(set)).element_size };
    unsafe { zirk_rt_set_add_typed(set, value.to_le_bytes().as_ptr(), size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_set_contains_word(set: *mut c_void, value: u64) -> i32 {
    if set.is_null() {
        return 0;
    }
    let body = unsafe { &*body(set) };
    if !body.elements.fast() {
        return unsafe { contains_word_general(set, value) };
    }
    body.elements.find_word(value).is_some() as i32
}

#[inline(never)]
unsafe fn contains_word_general(set: *mut c_void, value: u64) -> i32 {
    let size = unsafe { (*body(set)).element_size };
    unsafe { zirk_rt_set_contains_typed(set, value.to_le_bytes().as_ptr(), size) }
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_set_version(set: *mut c_void) -> u64 {
    if set.is_null() {
        return 0;
    }
    unsafe { (*body(set)).structural_version }
}
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_set_contains(set: *mut c_void, value: i64) -> i32 {
    let bytes = unsafe { std::slice::from_raw_parts((&value as *const i64).cast::<u8>(), WORD) };
    unsafe { zirk_rt_set_contains_typed(set, bytes.as_ptr(), bytes.len()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_set_contains_typed(
    set: *mut c_void,
    value: *const u8,
    size: usize,
) -> i32 {
    if set.is_null() {
        return 0;
    }
    assert!(!value.is_null() || size == 0, "set element pointer is null");
    let value = unsafe { std::slice::from_raw_parts(value, size) };
    assert_eq!(
        size,
        unsafe { (*body(set)).element_size },
        "set element size differs from its declared layout"
    );
    let set_body = unsafe { &*body(set) };
    let kind = set_body.elements.kind();
    unsafe { Probe::new(kind, value, &set_body.text_fields) }
        .is_ok_and(|probe| set_body.elements.contains(probe.key())) as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_set_remove(set: *mut c_void, value: i64) -> i32 {
    let bytes = unsafe { std::slice::from_raw_parts((&value as *const i64).cast::<u8>(), WORD) };
    unsafe { zirk_rt_set_remove_typed(set, bytes.as_ptr(), bytes.len()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_set_remove_typed(
    set: *mut c_void,
    value: *const u8,
    size: usize,
) -> i32 {
    if set.is_null() {
        return 0;
    }
    assert!(!value.is_null() || size == 0, "set element pointer is null");
    let value = unsafe { std::slice::from_raw_parts(value, size) };
    assert_eq!(
        size,
        unsafe { (*body(set)).element_size },
        "set element size differs from its declared layout"
    );
    let set_body = unsafe { &mut *body(set) };
    let kind = set_body.elements.kind();
    let removed = unsafe { Probe::new(kind, value, &set_body.text_fields) }
        .is_ok_and(|probe| set_body.elements.remove(probe.key()));
    if removed {
        let body = unsafe { &mut *body(set) };
        body.structural_version = body.structural_version.wrapping_add(1);
    }
    removed as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_set_clear(set: *mut c_void) {
    if !set.is_null() {
        if zirk_rt_set_length(set) != 0 {
            let body = unsafe { &mut *body(set) };
            body.structural_version = body.structural_version.wrapping_add(1);
        }
        unsafe { &mut *body(set) }.elements.clear();
    }
}

fn new_like(set: *mut c_void) -> *mut c_void {
    let result = new_like_without_unions(set);
    if !set.is_null() {
        let unions = unsafe { &*body(set) }.union_roots.clone();
        unsafe { &mut *body(result) }.union_roots = unions;
    }
    result
}

fn new_like_without_unions(set: *mut c_void) -> *mut c_void {
    if set.is_null() {
        return zirk_rt_set_new();
    }
    let source_body = unsafe { &*body(set) };
    match source_body.elements.kind() {
        KeyKind::Raw { .. } => unsafe {
            zirk_rt_set_new_with_layout(
                source_body.reference_offsets.as_ptr(),
                source_body.reference_offsets.len(),
                source_body.element_size,
                false,
            )
        },
        KeyKind::Text => unsafe { zirk_rt_set_new_with_layout(std::ptr::null(), 0, WORD, true) },
        KeyKind::Composite => {
            let result = unsafe {
                zirk_rt_set_new_with_layout(
                    source_body.reference_offsets.as_ptr(),
                    source_body.reference_offsets.len(),
                    source_body.element_size,
                    false,
                )
            };
            let result_body = unsafe { &mut *body(result) };
            result_body.elements = Table::new(KeyKind::Composite, 0);
            result_body.text_fields = source_body.text_fields.clone();
            result
        }
    }
}

/// Applies one deterministic set operation: 0 union, 1 intersection,
/// 2 difference, 3 symmetric difference.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_set_algebra(
    left: *mut c_void,
    right: *mut c_void,
    operation: i32,
) -> *mut c_void {
    let result = new_like(left);
    if left.is_null() || right.is_null() {
        return result;
    }
    let left_elements = &unsafe { &*body(left) }.elements;
    let right_elements = &unsafe { &*body(right) }.elements;
    let result_elements = &mut unsafe { &mut *body(result) }.elements;
    if std::mem::discriminant(&left_elements.kind())
        != std::mem::discriminant(&right_elements.kind())
    {
        crate::failure::fatal("set algebra received incompatible layouts");
    }
    let mut add = |element: Key<'_>| {
        result_elements
            .insert(element, &[])
            .unwrap_or_else(|()| crate::failure::zirk_rt_allocation_failed());
    };
    for (element, _) in left_elements.iter() {
        let in_right = right_elements.contains(element);
        if operation == 0
            || (operation == 1 && in_right)
            || (matches!(operation, 2 | 3) && !in_right)
        {
            add(element);
        }
    }
    if matches!(operation, 0 | 3) {
        for (element, _) in right_elements.iter() {
            if !left_elements.contains(element) {
                add(element);
            }
        }
    }
    result
}

/// Compares two sets: 0 subset, 1 superset, 2 disjoint.
#[unsafe(no_mangle)]
pub extern "C" fn zirk_rt_set_relation(
    left: *mut c_void,
    right: *mut c_void,
    relation: i32,
) -> i32 {
    if left.is_null() || right.is_null() {
        return (relation == 2) as i32;
    }
    let left = &unsafe { &*body(left) }.elements;
    let right = &unsafe { &*body(right) }.elements;
    if std::mem::discriminant(&left.kind()) != std::mem::discriminant(&right.kind()) {
        return 0;
    }
    match relation {
        0 => left.iter().all(|(element, _)| right.contains(element)) as i32,
        1 => right.iter().all(|(element, _)| left.contains(element)) as i32,
        2 => left.iter().all(|(element, _)| !right.contains(element)) as i32,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn zirk_rt_set_sorted_elements(
    set: *mut c_void,
    string_content: i64,
) -> *mut c_void {
    unsafe { set_elements_snapshot(set, string_content, true) }
}

/// Returns elements in insertion order for collection iteration. Rendering
/// uses `zirk_rt_set_sorted_elements` to retain its canonical text form.
#[cfg(test)]
pub(crate) unsafe fn set_elements_in_insertion_order(
    set: *mut c_void,
    string_content: i64,
) -> *mut c_void {
    unsafe { set_elements_snapshot(set, string_content, false) }
}

unsafe fn set_elements_snapshot(
    set: *mut c_void,
    string_content: i64,
    sorted: bool,
) -> *mut c_void {
    if string_content != 0 {
        let mut elements: Vec<Option<Box<str>>> = if set.is_null() {
            Vec::new()
        } else {
            unsafe { &*body(set) }
                .elements
                .iter()
                .map(|(element, _)| match element {
                    Key::Text(text) => text.map(Box::from),
                    Key::Raw(_) | Key::Composite(_) => None,
                })
                .collect()
        };
        if sorted {
            elements.sort();
        }
        return crate::map::snapshots_array(&elements);
    }
    if set.is_null() {
        return unsafe {
            crate::array::zirk_rt_array_new_with_layout(0, WORD, WORD, std::ptr::null(), 0)
        };
    }
    let _set = TemporaryRoots::keeping(set);
    let set_body = unsafe { &*body(set) };
    let size = set_body.element_size;
    let align = size.max(1).next_power_of_two();
    let array = unsafe {
        snapshot_array(
            set_body,
            set_body.elements.len(),
            align,
            &set_body.reference_offsets,
        )
    };
    let _array = TemporaryRoots::keeping(array);
    let mut elements: Vec<Key<'_>> = set_body
        .elements
        .iter()
        .map(|(element, _)| element)
        .collect();
    if sorted {
        elements.sort_by(|left, right| left.order(right));
    }
    for (index, element) in elements.into_iter().enumerate() {
        match element {
            Key::Raw(bytes) => unsafe { crate::array::write_bytes(array, index, size, bytes) },
            // Text content is asked for with `string_content`; without it the
            // elements are left empty.
            Key::Text(_) => {}
            Key::Composite(key) => unsafe {
                key.write_into(&set_body.text_fields, array, index, size, 0)
            },
        }
    }
    array
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_entry_points_answer_with_and_without_removed_elements() {
        let set = zirk_rt_set_new();
        unsafe {
            assert_eq!(zirk_rt_set_add_word(set, 7), 1);
            assert_eq!(zirk_rt_set_add_word(set, 7), 0);
            assert_eq!(zirk_rt_set_add_word(set, 8), 1);
            assert_eq!(zirk_rt_set_contains_word(set, 7), 1);
            assert_eq!(zirk_rt_set_remove(set, 7), 1);
            assert_eq!(zirk_rt_set_contains_word(set, 7), 0);
            assert_eq!(zirk_rt_set_contains_word(set, 8), 1);
            assert_eq!(zirk_rt_set_add_word(set, 7), 1);
            assert_eq!(zirk_rt_set_contains_word(set, 7), 1);
        }
        assert_eq!(zirk_rt_set_length(set), 2);
    }

    #[test]
    fn set_operations_preserve_word_value_semantics() {
        let set = zirk_rt_set_new();
        assert_eq!(zirk_rt_set_add(set, 7), 1);
        assert_eq!(zirk_rt_set_add(set, 7), 0);
        assert_eq!(zirk_rt_set_length(set), 1);
        assert_eq!(zirk_rt_set_contains(set, 7), 1);
        assert_eq!(zirk_rt_set_remove(set, 7), 1);
        assert_eq!(zirk_rt_set_remove(set, 7), 0);
        assert_eq!(zirk_rt_set_is_empty(set), 1);
    }

    #[test]
    fn insertion_reservation_failure_leaves_set_unchanged() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();
        let set = zirk_rt_set_new();
        assert_eq!(zirk_rt_set_add(set, 7), 1);

        crate::ordered::fail_next_insert_reservation_for_tests();
        assert_eq!(zirk_rt_set_add(set, 9), 2);
        assert_eq!(zirk_rt_set_length(set), 1);
        assert_eq!(zirk_rt_set_contains(set, 7), 1);
        assert_eq!(zirk_rt_set_contains(set, 9), 0);
        assert_eq!(zirk_rt_set_add(set, 7), 0);
    }

    #[test]
    fn composite_text_elements_compare_by_content() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();
        let offsets = [0usize];
        let text_fields = [0usize, 0usize, 0usize];
        let set = unsafe {
            zirk_rt_set_new_with_text_fields(
                offsets.as_ptr(),
                offsets.len(),
                WORD * 2,
                text_fields.as_ptr(),
                text_fields.len(),
            )
        };
        let first = crate::string::alloc_owned("e\u{301}");
        let equivalent = crate::string::alloc_owned("é");
        let first_value = [first as usize, 11usize];
        let equal_value = [equivalent as usize, 11usize];
        let first_bytes =
            unsafe { std::slice::from_raw_parts(first_value.as_ptr().cast::<u8>(), WORD * 2) };
        let equal_bytes =
            unsafe { std::slice::from_raw_parts(equal_value.as_ptr().cast::<u8>(), WORD * 2) };
        assert_eq!(
            unsafe { zirk_rt_set_add_typed(set, first_bytes.as_ptr(), first_bytes.len()) },
            1
        );
        assert_eq!(
            unsafe { zirk_rt_set_contains_typed(set, equal_bytes.as_ptr(), equal_bytes.len()) },
            1
        );
        assert_eq!(
            unsafe { zirk_rt_set_add_typed(set, equal_bytes.as_ptr(), equal_bytes.len()) },
            0
        );
        assert_eq!(zirk_rt_set_length(set), 1);
        crate::collector::reset_state_for_tests();
    }

    #[test]
    fn element_snapshot_preserves_insertion_order() {
        let set = zirk_rt_set_new();
        zirk_rt_set_add(set, 9);
        zirk_rt_set_add(set, 3);
        zirk_rt_set_add(set, 7);
        let snapshot = unsafe { set_elements_in_insertion_order(set, 0) };
        let words = unsafe {
            (0..crate::array::zirk_rt_array_length(snapshot))
                .map(|i| {
                    *(crate::array::zirk_rt_array_element(snapshot, i as i64, WORD) as *const i64)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(words, [9, 3, 7]);
    }

    #[test]
    fn sorted_element_snapshot_uses_natural_order_for_rendering() {
        let set = zirk_rt_set_new();
        zirk_rt_set_add(set, 9);
        zirk_rt_set_add(set, 3);
        zirk_rt_set_add(set, 7);
        let snapshot = unsafe { zirk_rt_set_sorted_elements(set, 0) };
        let words = unsafe {
            (0..crate::array::zirk_rt_array_length(snapshot))
                .map(|i| {
                    *(crate::array::zirk_rt_array_element(snapshot, i as i64, WORD) as *const i64)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(words, [3, 7, 9]);
    }

    #[test]
    fn set_algebra_preserves_contract_order_and_does_not_mutate_inputs() {
        let left = zirk_rt_set_new();
        let right = zirk_rt_set_new();
        for value in [3, 1, 4] {
            zirk_rt_set_add(left, value);
        }
        for value in [1, 2, 4] {
            zirk_rt_set_add(right, value);
        }
        let values = |set| unsafe {
            let snapshot = set_elements_in_insertion_order(set, 0);
            (0..crate::array::zirk_rt_array_length(snapshot))
                .map(|index| {
                    *(crate::array::zirk_rt_array_element(snapshot, index as i64, WORD)
                        as *const i64)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(values(zirk_rt_set_algebra(left, right, 0)), [3, 1, 4, 2]);
        assert_eq!(values(zirk_rt_set_algebra(left, right, 1)), [1, 4]);
        assert_eq!(values(zirk_rt_set_algebra(left, right, 2)), [3]);
        assert_eq!(values(zirk_rt_set_algebra(left, right, 3)), [3, 2]);
        assert_eq!(zirk_rt_set_relation(left, right, 0), 0);
        assert_eq!(zirk_rt_set_relation(left, right, 1), 0);
        assert_eq!(zirk_rt_set_relation(left, right, 2), 0);
        assert_eq!(values(left), [3, 1, 4]);
        assert_eq!(values(right), [1, 2, 4]);
    }

    #[test]
    fn string_content_elements_use_language_equality_and_hashing() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();
        let set = unsafe { zirk_rt_set_new_with_layout(std::ptr::null(), 0, WORD, true) };
        let first = crate::string::alloc_owned("same-element");
        let second = crate::string::alloc_owned("same-element");
        assert_ne!(first, second);
        zirk_rt_set_add(set, first as i64);
        zirk_rt_set_add(set, second as i64);
        assert_eq!(zirk_rt_set_length(set), 1);
        assert_eq!(zirk_rt_set_contains(set, second as i64), 1);
        assert_eq!(zirk_rt_set_remove(set, first as i64), 1);
        crate::collector::reset_state_for_tests();
    }

    #[test]
    fn canonically_equivalent_text_elements_share_one_hash_entry() {
        let _guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();
        let set = unsafe { zirk_rt_set_new_with_layout(std::ptr::null(), 0, WORD, true) };
        let composed = crate::string::alloc_owned("é");
        let decomposed = crate::string::alloc_owned("e\u{301}");
        assert_ne!(composed, decomposed);
        zirk_rt_set_add(set, composed as i64);
        assert_eq!(zirk_rt_set_contains(set, decomposed as i64), 1);
        assert_eq!(zirk_rt_set_add(set, decomposed as i64), 0);
        assert_eq!(zirk_rt_set_length(set), 1);
        crate::collector::reset_state_for_tests();
    }

    #[test]
    fn mutable_string_element_keeps_its_inserted_value_and_survives_source_mutation() {
        let guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();
        let set = unsafe { zirk_rt_set_new_with_layout(std::ptr::null(), 0, WORD, true) };
        let original = crate::string::alloc_owned("before");
        let replacement = crate::string::alloc_owned("after");
        let equivalent = crate::string::alloc_owned("before");
        zirk_rt_set_add(set, original as i64);

        let mut set_root = set;
        let mut original_root = original;
        let mut replacement_root = replacement;
        let mut equivalent_root = equivalent;
        let mut roots = [
            (&mut set_root as *mut *mut c_void).cast(),
            (&mut original_root as *mut *mut c_void).cast(),
            (&mut replacement_root as *mut *mut c_void).cast(),
            (&mut equivalent_root as *mut *mut c_void).cast(),
        ];
        unsafe { crate::zirk_rt_push_frame(roots.as_mut_ptr(), roots.len() as i64) };
        unsafe { crate::string::zirk_str_set(original_root, 0, 6, replacement_root) };

        assert_eq!(zirk_rt_set_contains(set_root, equivalent_root as i64), 1);
        assert_eq!(zirk_rt_set_contains(set_root, original_root as i64), 0);
        let elements = unsafe { zirk_rt_set_sorted_elements(set_root, 1) };
        let element = unsafe {
            *(crate::array::zirk_rt_array_element(elements, 0, WORD) as *const *mut c_void)
        };
        assert_eq!(
            unsafe { (*crate::string::payload_ptr(element)).as_str() },
            "before"
        );
        crate::zirk_rt_pop_frame();

        let mut set_root = set;
        let mut equivalent_root = equivalent;
        let mut roots = [
            (&mut set_root as *mut *mut c_void).cast(),
            (&mut equivalent_root as *mut *mut c_void).cast(),
        ];
        unsafe { crate::zirk_rt_push_frame(roots.as_mut_ptr(), roots.len() as i64) };
        crate::collector::collect_for_tests();
        assert!(!crate::collector::is_live_for_tests(original));
        assert_eq!(zirk_rt_set_contains(set_root, equivalent_root as i64), 1);
        crate::zirk_rt_pop_frame();

        crate::collector::reset_state_for_tests();
        drop(guard);
    }

    #[test]
    fn set_traces_declared_reference_elements() {
        let guard = crate::collector::test_support::test_guard();
        crate::collector::reset_state_for_tests();
        let offsets = [0usize];
        let set = unsafe { zirk_rt_set_new_with_layout(offsets.as_ptr(), 1, WORD, false) };
        let value = crate::string::alloc_owned("set-root");
        zirk_rt_set_add(set, value as i64);
        let mut handle = set;
        let mut roots = [&mut handle as *mut *mut c_void as *mut c_void];
        unsafe { crate::zirk_rt_push_frame(roots.as_mut_ptr(), 1) };
        crate::collector::collect_for_tests();
        assert!(crate::collector::is_live_for_tests(value));
        crate::zirk_rt_pop_frame();
        crate::collector::reset_state_for_tests();
        drop(guard);
    }
}
