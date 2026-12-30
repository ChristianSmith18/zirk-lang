//! Reading a JSON document straight into managed values.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use zirk_runtime_core::json::JsonLimits;
use zirk_runtime_core::json_tape::{Events, Tape, events};

use super::{JSON_NUMBER_TAG, PARSED_LIST, Property, WORD, new_dynamic, object_body};
use crate::list;
use crate::ordered::TemporaryRoots;

/// The Dynamic of a document with at most `most_values` values. `None` when it
/// is refused.
///
/// # Safety
/// `document` must stay live and unchanged. `list_dynamic_id` must be the id
/// of `List<Dynamic>`.
pub(super) unsafe fn read(
    document: &str,
    limits: JsonLimits,
    most_values: usize,
    list_dynamic_id: u32,
) -> Option<*mut c_void> {
    build(list_dynamic_id, |values| {
        events(document, limits, most_values, values)
    })
}

/// The Dynamic of a node of an indexed document.
///
/// # Safety
/// As for [`read`], about what `tape` views.
pub(super) unsafe fn replay(
    tape: Tape<'_>,
    node: u64,
    list_dynamic_id: u32,
) -> Option<*mut c_void> {
    build(list_dynamic_id, |values| tape.replay(node, values))
}

/// The value that `parts` reports the parts of.
fn build(
    list_dynamic_id: u32,
    parts: impl FnOnce(&mut Values) -> Option<()>,
) -> Option<*mut c_void> {
    let list_tag = 0x9_0000u32.checked_add(list_dynamic_id)?;
    PARSED_LIST.store(list_dynamic_id as usize + 1, Ordering::Release);
    let pending = unsafe { list::zirk_rt_list_new(WORD, WORD, true) };
    let _pending = TemporaryRoots::keeping(pending);
    let mut values = Values {
        pending,
        list_tag,
        keys: Vec::new(),
        repeats: false,
        names: [const { None }; NAMES],
    };
    parts(&mut values)?;
    unsafe { list::references(pending) }.first().copied()
}

/// How many field names are kept to be used again.
const NAMES: usize = 64;

struct Values {
    /// A managed list of the values whose container has not ended. It is
    /// rooted, so they all are.
    pending: *mut c_void,
    list_tag: u32,
    /// The names of the members in `pending`.
    keys: Vec<Arc<str>>,
    /// Whether two names may have become the same one.
    repeats: bool,
    names: [Option<Arc<str>>; NAMES],
}

impl Values {
    fn push(&mut self, value: *mut c_void) {
        unsafe {
            list::zirk_rt_list_add(self.pending, (&raw const value).cast(), WORD, WORD, true)
        };
    }

    fn scalar(&mut self, tag: u32, payload: &[u8]) {
        self.push(unsafe { new_dynamic(tag, payload, &[]) });
    }

    /// Adds a Dynamic that holds `object`.
    fn reference(&mut self, tag: u32, object: *mut c_void) {
        // Making the Dynamic may collect, so `object` waits in the list.
        self.push(object);
        let value = unsafe { new_dynamic(tag, &(object as usize).to_ne_bytes(), &[0]) };
        unsafe {
            let last = list::references(self.pending).len() - 1;
            list::truncate(self.pending, last);
        }
        self.push(value);
    }

    /// The last `length` values.
    fn last(&self, length: usize) -> (usize, &'static [*mut c_void]) {
        // SAFETY: `pending` is live, and changes only after the slice is used.
        let values = unsafe { list::references(self.pending) };
        let first = values.len() - length;
        (first, &values[first..])
    }
}

impl Events for Values {
    fn null(&mut self) {
        self.scalar(0x0f_0000, &[0]);
    }

    fn boolean(&mut self, value: bool) {
        self.scalar(0x301, &[u8::from(value)]);
    }

    fn number(&mut self, token: &str) {
        if !token.bytes().any(|byte| matches!(byte, b'e' | b'E')) {
            return self.scalar(JSON_NUMBER_TAG, token.as_bytes());
        }
        // An exponent has one spelling, whichever the document used.
        let number: serde_json::Number =
            serde_json::from_str(token).expect("the reader checked the number");
        self.scalar(JSON_NUMBER_TAG, number.to_string().as_bytes());
    }

    fn string(&mut self, text: &str) {
        self.reference(0x302, crate::string::alloc_owned(text));
    }

    fn key(&mut self, name: &str) {
        let normal = zirk_runtime_core::text::nfc(name);
        self.repeats |= matches!(normal, std::borrow::Cow::Owned(_));
        let bytes = normal.as_bytes();
        let ends = bytes.first().zip(bytes.last());
        let slot = ends.map_or(0, |(first, last)| {
            usize::from(*first) ^ usize::from(*last) << 2 ^ bytes.len() << 1
        }) % NAMES;
        let key = match &self.names[slot] {
            Some(kept) if **kept == *normal => Arc::clone(kept),
            _ => Arc::clone(self.names[slot].insert(normal.into())),
        };
        self.keys.push(key);
    }

    fn array(&mut self, length: usize) {
        let (first, items) = self.last(length);
        let array = unsafe { list::from_references(items) };
        unsafe { list::truncate(self.pending, first) };
        self.reference(self.list_tag, array);
    }

    fn object(&mut self, length: usize) {
        let object = super::zirk_rt_object_new();
        let (first, values) = self.last(length);
        let keys = self.keys.drain(self.keys.len() - length..);
        let members = keys.zip(values).map(|(key, &value)| Property {
            key,
            value: value as usize,
        });
        // SAFETY: the object was just made, and nothing collects before it is
        // in the list.
        let properties = unsafe { &mut (*object_body(object)).properties };
        if self.repeats {
            // A key set again replaces the value of the first one.
            let mut places = HashMap::with_capacity(length);
            for member in members {
                let place = *places
                    .entry(Arc::clone(&member.key))
                    .or_insert(properties.len());
                match properties.get_mut(place) {
                    Some(kept) => kept.value = member.value,
                    None => properties.push(member),
                }
            }
        } else {
            properties.reserve_exact(length);
            properties.extend(members);
        }
        unsafe { list::truncate(self.pending, first) };
        self.reference(0x3_0000, object);
    }
}

#[cfg(test)]
#[path = "object_json_read_tests.rs"]
mod tests;
