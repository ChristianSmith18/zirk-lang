//! Reading a tagged value, an `Object` or a class instance as JSON. One walk
//! serves the text a program asks for, written straight into a buffer, and the
//! tree the other JSON operations work on. It allocates nothing on the managed
//! heap, so what it borrows from the values stays where it is.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;

use serde_json::{Map, Number, Value};
use zirk_runtime_core::display::{
    CONCEALED_FIELD_TAG, DYNAMIC_FIELD_TAG, LIST_ELEMENT_BOXED, REDACTED,
};
use zirk_runtime_core::json::JsonLimits;
use zirk_runtime_core::json_tape::Builder;
use zirk_runtime_core::json_text::{Digits, MAX_DEPTH, Text};

use super::{
    DECIMAL_SIZE, DescriptorField, JSON_NUMBER_TAG, WORD, array_element, declared_fields,
    dynamic_body, f16_to_f32, list_element, managed_descriptor, may_have_properties,
    object_descriptor, present, read_payload_pointer, with_body,
};

/// Where a walk leaves what it finds, in document order.
trait Sink {
    fn null(&mut self);
    fn boolean(&mut self, value: bool);
    /// `token` is a JSON number.
    fn number(&mut self, token: &str);
    fn signed(&mut self, value: i64) {
        self.number(Digits::signed(value.into()).as_str());
    }
    fn string(&mut self, text: &str);
    fn open(&mut self, is_object: bool);
    fn key(&mut self, name: &str);
    /// The key `name`, whose text `quoted` is already quoted and has its colon.
    fn known_key(&mut self, name: &str, _quoted: &str) {
        self.key(name);
    }
    fn close(&mut self, is_object: bool);
    /// Whether nothing more may be written.
    fn is_full(&self) -> bool;
}

/// The text of `value`.
///
/// # Safety
///
/// `value` must be null or a live Zirk Dynamic.
pub(super) unsafe fn text(
    value: *mut c_void,
    budget: usize,
    limits: Option<JsonLimits>,
) -> Result<String, ()> {
    let mut walk = Walk::new(
        Compact {
            text: Text::reusing(),
            most: limits.map_or(usize::MAX, |limits| limits.max_document_bytes),
        },
        budget,
        limits,
    );
    unsafe { walk.dynamic(value, 0) }?;
    if walk.sink.is_full() {
        return Err(());
    }
    Ok(walk.sink.text.finish())
}

/// The tree of `value`.
///
/// # Safety
///
/// `value` must be null or a live Zirk Dynamic.
pub(super) unsafe fn tree(
    value: *mut c_void,
    budget: usize,
    limits: Option<JsonLimits>,
) -> Result<Value, ()> {
    let mut walk = Walk::new(Tree::default(), budget, limits);
    unsafe { walk.dynamic(value, 0) }?;
    walk.sink.whole.ok_or(())
}

/// The tree of the value `bytes` holds, laid out as `tag` says.
///
/// # Safety
///
/// `bytes` must hold a live value of the type `tag` stands for.
pub(super) unsafe fn tagged_tree(tag: u32, bytes: &[u8], budget: usize) -> Result<Value, ()> {
    let mut walk = Walk::new(Tree::default(), budget, None);
    unsafe { walk.tagged(tag, bytes, 0) }?;
    walk.sink.whole.ok_or(())
}

/// Indexes `value` in `builder`, which must be empty. `Ok(false)` when an
/// object may have one name twice, which only a tree settles.
///
/// # Safety
///
/// `value` must be null or a live Zirk Dynamic.
pub(super) unsafe fn index(
    value: *mut c_void,
    budget: usize,
    limits: Option<JsonLimits>,
    builder: &mut Builder,
) -> Result<bool, ()> {
    let sink = Index {
        builder,
        repeats: false,
    };
    let mut walk = Walk::new(sink, budget, limits);
    match unsafe { walk.dynamic(value, 0) } {
        _ if walk.sink.repeats => Ok(false),
        result => result.map(|()| true),
    }
}

struct Index<'a> {
    builder: &'a mut Builder,
    repeats: bool,
}

impl Sink for Index<'_> {
    fn null(&mut self) {
        self.builder.null();
    }

    fn boolean(&mut self, value: bool) {
        self.builder.boolean(value);
    }

    fn number(&mut self, token: &str) {
        self.builder.number(token);
    }

    fn string(&mut self, text: &str) {
        self.builder.string(text);
    }

    fn open(&mut self, is_object: bool) {
        self.builder.open(is_object);
    }

    fn key(&mut self, name: &str) {
        self.repeats |= self.builder.has_key(name) != Some(false);
        self.builder.key(name);
    }

    fn close(&mut self, _is_object: bool) {
        self.builder.close();
    }

    fn is_full(&self) -> bool {
        self.repeats
    }
}

struct Compact {
    text: Text,
    most: usize,
}

impl Sink for Compact {
    fn null(&mut self) {
        self.text.null();
    }

    fn boolean(&mut self, value: bool) {
        self.text.boolean(value);
    }

    fn number(&mut self, token: &str) {
        self.text.json(token);
    }

    fn signed(&mut self, value: i64) {
        self.text.signed(value);
    }

    fn string(&mut self, text: &str) {
        self.text.string(text);
    }

    fn open(&mut self, is_object: bool) {
        self.text.open(is_object);
    }

    fn key(&mut self, name: &str) {
        self.text.key(name);
    }

    fn known_key(&mut self, _name: &str, quoted: &str) {
        self.text.quoted_key(quoted);
    }

    fn close(&mut self, is_object: bool) {
        self.text.close(is_object);
    }

    fn is_full(&self) -> bool {
        self.text.length() > self.most
    }
}

#[derive(Default)]
struct Tree {
    /// The containers that are open, and the key each object is waiting on.
    open: Vec<(Value, String)>,
    whole: Option<Value>,
}

impl Tree {
    fn put(&mut self, value: Value) {
        match self.open.last_mut() {
            Some((Value::Object(map), key)) => {
                map.insert(std::mem::take(key), value);
            }
            Some((Value::Array(items), _)) => items.push(value),
            _ => self.whole = Some(value),
        }
    }
}

impl Sink for Tree {
    fn null(&mut self) {
        self.put(Value::Null);
    }

    fn boolean(&mut self, value: bool) {
        self.put(Value::Bool(value));
    }

    fn number(&mut self, token: &str) {
        let number = serde_json::from_str::<Number>(token).expect("the walk checked the number");
        self.put(Value::Number(number));
    }

    fn string(&mut self, text: &str) {
        self.put(Value::String(text.to_owned()));
    }

    fn open(&mut self, is_object: bool) {
        let container = if is_object {
            Value::Object(Map::new())
        } else {
            Value::Array(Vec::new())
        };
        self.open.push((container, String::new()));
    }

    fn key(&mut self, name: &str) {
        if let Some((_, key)) = self.open.last_mut() {
            *key = name.to_owned();
        }
    }

    fn close(&mut self, _is_object: bool) {
        if let Some((container, _)) = self.open.pop() {
            self.put(container);
        }
    }

    fn is_full(&self) -> bool {
        false
    }
}

/// What a class writes of each of its instances.
struct Shape {
    descriptor: *mut c_void,
    /// Whether it has a field that keeps the whole instance from being shown.
    concealed: bool,
    declared: usize,
    longest_name: usize,
    fields: Vec<ShapeField>,
}

struct ShapeField {
    name: &'static str,
    quoted: String,
    field: DescriptorField,
}

thread_local! {
    /// A descriptor lives as long as the program, so there is one shape for
    /// each class that was ever written.
    static SHAPES: RefCell<HashMap<usize, Rc<Shape>>> = RefCell::default();
}

impl Shape {
    fn known(descriptor: *mut c_void) -> Rc<Self> {
        SHAPES.with_borrow_mut(|shapes| {
            let shape = shapes
                .entry(descriptor as usize)
                .or_insert_with(|| Rc::new(Self::of(descriptor)));
            Rc::clone(shape)
        })
    }

    fn of(descriptor: *mut c_void) -> Self {
        let mut shape = Self {
            descriptor,
            concealed: false,
            declared: 0,
            longest_name: 0,
            fields: Vec::new(),
        };
        let fields = declared_fields(descriptor);
        for (index, (_, field)) in fields.clone().enumerate() {
            let name = field.json_name;
            shape.concealed |= field.tag == CONCEALED_FIELD_TAG;
            shape.declared += 1;
            shape.longest_name = shape.longest_name.max(name.len());
            // A name has one value: that of the first field that bears it.
            if field.listed
                && !fields
                    .clone()
                    .take(index)
                    .any(|(_, other)| other.json_name == name)
            {
                let mut quoted = Text::default();
                quoted.key(name);
                shape.fields.push(ShapeField {
                    name,
                    quoted: quoted.finish(),
                    field,
                });
            }
        }
        shape
    }
}

struct Walk<S> {
    sink: S,
    /// The class met last, which the next instance usually shares.
    shape: Option<Rc<Shape>>,
    /// The containers being read, to refuse one that holds itself.
    active: Vec<usize>,
    /// How many more values may be read.
    budget: usize,
    limits: Option<JsonLimits>,
}

impl<S: Sink> Walk<S> {
    fn new(sink: S, budget: usize, limits: Option<JsonLimits>) -> Self {
        Self {
            sink,
            shape: None,
            active: Vec::new(),
            budget,
            limits,
        }
    }

    fn check(&self, length: usize, most: impl Fn(JsonLimits) -> usize) -> Result<(), ()> {
        match self.limits {
            Some(limits) if length > most(limits) => Err(()),
            _ => Ok(()),
        }
    }

    fn enter(&mut self, container: *mut c_void, length: usize) -> Result<(), ()> {
        if self.active.contains(&(container as usize)) || length > self.budget {
            return Err(());
        }
        self.check(length, |limits| limits.max_container_items)?;
        self.active.push(container as usize);
        Ok(())
    }

    unsafe fn dynamic(&mut self, value: *mut c_void, depth: usize) -> Result<(), ()> {
        // SAFETY: generated code asked for the text, so this thread is running.
        if !unsafe { crate::collector::is_managed_while_running(value) } {
            return Err(());
        }
        let body = unsafe { &*dynamic_body(value) };
        unsafe { self.tagged(body.tag, body.bytes(), depth) }
    }

    unsafe fn tagged(&mut self, tag: u32, bytes: &[u8], depth: usize) -> Result<(), ()> {
        let deepest = self
            .limits
            .map_or(MAX_DEPTH, |limits| limits.max_nesting_depth);
        if depth > deepest || self.budget == 0 || self.sink.is_full() {
            return Err(());
        }
        self.budget -= 1;
        let Some((tag, bytes)) = present(tag, bytes)? else {
            self.sink.null();
            return Ok(());
        };
        match tag {
            // `IntWidth`'s stable IR discriminants: I8..I128, U8..U128.
            0x100..=0x109 => self.integer(tag - 0x100, bytes),
            0x200..=0x203 => self.float(tag, bytes),
            0x300 => {
                if bytes.len() != DECIMAL_SIZE {
                    return Err(());
                }
                let token = crate::decimal::format_decimal(crate::decimal::Decimal {
                    coef: i128::from_ne_bytes(bytes[..16].try_into().map_err(|_| ())?),
                    scale: bytes[16],
                });
                self.token(&token)
            }
            0x301 => {
                self.sink.boolean(*bytes.first().ok_or(())? != 0);
                Ok(())
            }
            JSON_NUMBER_TAG => self.token(std::str::from_utf8(bytes).map_err(|_| ())?),
            0x302 | 0x303 => {
                let handle = read_payload_pointer(bytes)?;
                if handle.is_null() {
                    return Err(());
                }
                let text = unsafe { (*crate::string::payload_ptr(handle)).as_str() };
                self.check(text.len(), |limits| limits.max_string_bytes)?;
                self.sink.string(text);
                Ok(())
            }
            0x1_0000..=0x3_ffff => unsafe { self.object(read_payload_pointer(bytes)?, depth) },
            0x8_0000..=0x9_ffff => unsafe {
                self.collection(tag, read_payload_pointer(bytes)?, depth)
            },
            _ => Err(()),
        }
    }

    fn integer(&mut self, kind: u32, bytes: &[u8]) -> Result<(), ()> {
        let width = 1usize << (kind % 5);
        if bytes.len() != width {
            return Err(());
        }
        let mut raw = [0u8; 16];
        raw[..width].copy_from_slice(bytes);
        let signed = kind < 5;
        if signed && bytes[width - 1] & 0x80 != 0 {
            raw[width..].fill(0xff);
        }
        if signed && width <= 8 && self.limits.is_none() {
            self.sink.signed(i128::from_ne_bytes(raw) as i64);
            return Ok(());
        }
        let digits = if signed {
            Digits::signed(i128::from_ne_bytes(raw))
        } else {
            Digits::unsigned(u128::from_ne_bytes(raw))
        };
        self.checked(digits.as_str())
    }

    fn float(&mut self, tag: u32, bytes: &[u8]) -> Result<(), ()> {
        let number = match (tag, bytes.len()) {
            (0x200, 2) => f64::from(f16_to_f32(u16::from_ne_bytes(
                bytes.try_into().map_err(|_| ())?,
            ))),
            (0x201, 4) => f64::from(f32::from_ne_bytes(bytes.try_into().map_err(|_| ())?)),
            (0x202, 8) => f64::from_ne_bytes(bytes.try_into().map_err(|_| ())?),
            // Float128 has no JSON number that keeps its value.
            _ => return Err(()),
        };
        self.checked(Digits::float(number).ok_or(())?.as_str())
    }

    /// A number that comes as text, in the form the JSON reader keeps it.
    fn token(&mut self, text: &str) -> Result<(), ()> {
        self.check(text.len(), |limits| limits.max_number_bytes)?;
        if is_plain_integer(text) {
            self.sink.number(text);
            return Ok(());
        }
        let number = serde_json::from_str::<Number>(text).map_err(|_| ())?;
        self.checked(number.as_str())
    }

    fn checked(&mut self, token: &str) -> Result<(), ()> {
        self.check(token.len(), |limits| limits.max_number_bytes)?;
        self.sink.number(token);
        Ok(())
    }

    unsafe fn collection(&mut self, tag: u32, list: *mut c_void, depth: usize) -> Result<(), ()> {
        let is_array = tag < 0x9_0000;
        let (element, size) = if is_array {
            array_element(tag - 0x8_0000)
        } else {
            list_element(tag - 0x9_0000)
        }
        .ok_or(())?;
        if list.is_null() {
            return Err(());
        }
        let length = if is_array {
            unsafe { crate::array::zirk_rt_array_length(list) }
        } else {
            unsafe { crate::list::zirk_rt_list_length(list) }
        };
        self.enter(list, length)?;
        self.sink.open(false);
        for index in 0..length {
            let slot = if is_array {
                unsafe { crate::array::zirk_rt_array_element(list, index as i64, size) }
            } else {
                unsafe { crate::list::zirk_rt_list_element(list, index as i64, size) }
            };
            if element == LIST_ELEMENT_BOXED {
                let child = unsafe { slot.cast::<*mut c_void>().read_unaligned() };
                unsafe { self.dynamic(child, depth + 1) }?;
            } else {
                let bytes = unsafe { std::slice::from_raw_parts(slot.cast::<u8>(), size) };
                unsafe { self.tagged(element, bytes, depth + 1) }?;
            }
        }
        self.sink.close(false);
        self.active.pop();
        Ok(())
    }

    fn shape(&mut self, descriptor: *mut c_void) -> Rc<Shape> {
        match &self.shape {
            Some(shape) if shape.descriptor == descriptor => Rc::clone(shape),
            _ => {
                let shape = Shape::known(descriptor);
                self.shape = Some(Rc::clone(&shape));
                shape
            }
        }
    }

    unsafe fn object(&mut self, object: *mut c_void, depth: usize) -> Result<(), ()> {
        if object.is_null() {
            return Err(());
        }
        let Some(descriptor) = managed_descriptor(object) else {
            self.sink.open(true);
            self.sink.close(true);
            return Ok(());
        };
        let shape = self.shape(descriptor);
        if shape.concealed {
            self.sink.string(REDACTED);
            return Ok(());
        }
        // An instance keeps the properties added to it apart, behind a lock
        // that reading a nested one takes again: they are copied out.
        let is_open = descriptor == object_descriptor();
        let mut added = Vec::new();
        if !is_open && may_have_properties(object) {
            with_body(object, false, |body| added.clone_from(&body.properties));
        }
        let properties = if is_open {
            unsafe { &(*super::object_body(object)).properties }
        } else {
            &added
        };
        self.enter(object, shape.declared + properties.len())?;
        self.check(shape.longest_name, |limits| limits.max_string_bytes)?;
        self.sink.open(true);
        for ShapeField {
            name,
            quoted,
            field,
        } in &shape.fields
        {
            self.sink.known_key(name, quoted);
            if field.tag == DYNAMIC_FIELD_TAG {
                debug_assert_eq!(field.size, WORD);
                let held = unsafe { object.cast::<u8>().add(field.offset) };
                let held = unsafe { held.cast::<*mut c_void>().read_unaligned() };
                unsafe { self.dynamic(held, depth + 1) }?;
            } else {
                unsafe {
                    field.with_value(object, |value| self.tagged(field.tag, value, depth + 1))
                }?;
            }
        }
        for property in properties {
            self.check(property.key.len(), |limits| limits.max_string_bytes)?;
            self.sink.key(&property.key);
            unsafe { self.dynamic(property.value as *mut c_void, depth + 1) }?;
        }
        self.sink.close(true);
        self.active.pop();
        Ok(())
    }
}

/// Whether `text` is a JSON number of digits alone, which has one spelling.
fn is_plain_integer(text: &str) -> bool {
    match text.as_bytes() {
        [] => false,
        [b'0', rest @ ..] => rest.is_empty(),
        digits => digits.iter().all(u8::is_ascii_digit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(tag: u32, bytes: &[u8]) -> Option<String> {
        let sink = Compact {
            text: Text::default(),
            most: usize::MAX,
        };
        let mut walk = Walk::new(sink, 10, None);
        unsafe { walk.tagged(tag, bytes, 0) }.ok()?;
        Some(walk.sink.text.finish())
    }

    #[test]
    fn integers_keep_their_sign_and_every_digit() {
        for number in [
            0,
            1,
            u128::from(u64::MAX),
            u128::from(u64::MAX) + 1,
            1 << 127,
            u128::MAX - (1 << 63) + 1,
            u128::MAX,
        ] {
            assert_eq!(
                written(0x109, &number.to_ne_bytes()),
                Some(number.to_string())
            );
        }
        for number in [i128::MIN, i128::from(i64::MIN) - 1, -1, 0, i128::MAX] {
            assert_eq!(
                written(0x104, &number.to_ne_bytes()),
                Some(number.to_string())
            );
        }
        assert_eq!(written(0x100, &[0x80]), Some("-128".into()));
        assert_eq!(written(0x105, &[0x80]), Some("128".into()));
        assert_eq!(written(0x106, &[1]), None);
    }

    #[test]
    fn numbers_json_cannot_hold_are_refused() {
        for number in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(written(0x202, &number.to_ne_bytes()), None);
        }
        assert_eq!(
            written(0x202, &1e300_f64.to_ne_bytes()),
            Some("1e+300".into())
        );
        assert_eq!(written(JSON_NUMBER_TAG, b"1E5"), Some("1e+5".into()));
        for wrong in ["1,2", "", "01", "00", "-"] {
            assert_eq!(written(JSON_NUMBER_TAG, wrong.as_bytes()), None, "{wrong}");
        }
        for number in ["0", "-0", "10", "0.50", "-7"] {
            assert_eq!(
                written(JSON_NUMBER_TAG, number.as_bytes()),
                Some(number.into())
            );
        }
    }
}
