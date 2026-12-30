//! Writing JSON text straight into one buffer, without a tree of values.

use crate::json_tape::plain_length;

/// The values one document may be written from.
pub const MAX_VALUES: usize = 100_000;
/// The nesting a document may have when the program sets no limit.
pub const MAX_DEPTH: usize = 256;

thread_local! {
    static SPARE: std::cell::Cell<Vec<u8>> = const { std::cell::Cell::new(Vec::new()) };
}

/// Keeps the buffer of a small document for the next one of this thread.
pub fn recycle(document: String) {
    const MOST: usize = 64 * 1024;
    if document.capacity() <= MOST {
        let mut buffer = document.into_bytes();
        buffer.clear();
        SPARE.set(buffer);
    }
}

/// JSON text under construction. Commas are placed by looking at the last byte.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Text {
    out: Vec<u8>,
}

impl Text {
    pub fn with_capacity(bytes: usize) -> Self {
        Self {
            out: Vec::with_capacity(bytes),
        }
    }

    /// In the buffer of the last document that this thread gave to [`recycle`].
    pub fn reusing() -> Self {
        let mut out = SPARE.take();
        out.reserve(256);
        Self { out }
    }

    pub fn length(&self) -> usize {
        self.out.len()
    }

    pub fn finish(self) -> String {
        String::from_utf8(self.out).expect("only text was written")
    }

    /// A value follows another one unless it opens a container or has a key.
    fn separate(&mut self) {
        if !matches!(self.out.last(), None | Some(b'[' | b'{' | b':')) {
            self.out.push(b',');
        }
    }

    fn quoted(&mut self, text: &str) {
        let bytes = text.as_bytes();
        if plain_length(bytes) == bytes.len() {
            self.out.reserve(bytes.len() + 3);
            self.out.push(b'"');
            self.out.extend_from_slice(bytes);
            self.out.push(b'"');
        } else {
            serde_json::to_writer(&mut self.out, text).expect("a Vec takes every write");
        }
    }

    pub fn null(&mut self) {
        self.json("null");
    }

    pub fn boolean(&mut self, value: bool) {
        self.json(if value { "true" } else { "false" });
    }

    pub fn signed(&mut self, value: i64) {
        self.separate();
        serde_json::to_writer(&mut self.out, &value).expect("a Vec takes every write");
    }

    pub fn string(&mut self, text: &str) {
        self.separate();
        self.quoted(text);
    }

    pub fn open(&mut self, is_object: bool) {
        self.separate();
        self.out.push(if is_object { b'{' } else { b'[' });
    }

    pub fn key(&mut self, name: &str) {
        self.separate();
        self.quoted(name);
        self.out.push(b':');
    }

    /// A key that [`Text::key`] already wrote somewhere else.
    pub fn quoted_key(&mut self, quoted: &str) {
        self.separate();
        self.out.extend_from_slice(quoted.as_bytes());
    }

    pub fn close(&mut self, is_object: bool) {
        self.out.push(if is_object { b'}' } else { b']' });
    }

    /// Writes a whole value that is JSON already.
    pub fn json(&mut self, text: &str) {
        self.separate();
        self.out.extend_from_slice(text.as_bytes());
    }
}

/// The digits of a number, in a buffer of their own.
pub struct Digits {
    buffer: [u8; 40],
    length: usize,
}

impl Digits {
    fn of(number: &impl serde::Serialize) -> Self {
        let mut buffer = [0; 40];
        let mut rest = &mut buffer[..];
        serde_json::to_writer(&mut rest, number).expect("no number has more than 40 bytes");
        let length = 40 - rest.len();
        Self { buffer, length }
    }

    // The usual sizes are written without 128-bit division.
    pub fn signed(number: i128) -> Self {
        match i64::try_from(number) {
            Ok(number) => Self::of(&number),
            Err(_) => Self::of(&number),
        }
    }

    pub fn unsigned(number: u128) -> Self {
        match u64::try_from(number) {
            Ok(number) => Self::of(&number),
            Err(_) => Self::of(&number),
        }
    }

    /// None for infinities and NaN, which JSON does not have.
    pub fn float(number: f64) -> Option<Self> {
        number.is_finite().then(|| Self::of(&number))
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buffer[..self.length]).expect("digits are ASCII")
    }
}

/// What a generated codec writes a document with. A value that JSON cannot
/// hold spoils the document, and the codec learns of it when it finishes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Writer {
    text: Text,
    most: usize,
    depth: usize,
    left: usize,
    failed: bool,
}

impl Writer {
    /// `most` bounds the bytes of the document.
    pub fn new(most: usize) -> Self {
        Self {
            text: Text::reusing(),
            most,
            depth: 0,
            left: MAX_VALUES,
            failed: false,
        }
    }

    pub fn is_good(&self) -> bool {
        !self.failed
    }

    /// Counts a value, and tells whether it may be written.
    fn admit(&mut self) -> bool {
        if self.left == 0 || self.depth > MAX_DEPTH || self.text.length() > self.most {
            self.failed = true;
        }
        self.left = self.left.saturating_sub(1);
        !self.failed
    }

    pub fn null(&mut self) {
        if self.admit() {
            self.text.null();
        }
    }

    pub fn boolean(&mut self, value: bool) {
        if self.admit() {
            self.text.boolean(value);
        }
    }

    pub fn signed(&mut self, value: i64) {
        if self.admit() {
            self.text.signed(value);
        }
    }

    pub fn unsigned(&mut self, value: u64) {
        self.number(Some(Digits::unsigned(value.into())));
    }

    pub fn float(&mut self, value: f64) {
        self.number(Digits::float(value));
    }

    fn number(&mut self, digits: Option<Digits>) {
        match digits {
            Some(digits) => self.json(Some(digits.as_str())),
            None => self.failed = true,
        }
    }

    pub fn string(&mut self, text: &str) {
        if self.admit() {
            self.text.string(text);
        }
    }

    /// A value written elsewhere, absent if it is not JSON.
    pub fn json(&mut self, text: Option<&str>) {
        match text {
            Some(text) if self.admit() => self.text.json(text),
            _ => self.failed = true,
        }
    }

    pub fn open(&mut self, is_object: bool) {
        if self.admit() {
            self.text.open(is_object);
        }
        self.depth += 1;
    }

    pub fn key(&mut self, name: &str) {
        if !self.failed {
            self.text.key(name);
        }
    }

    pub fn close(&mut self, is_object: bool) {
        self.depth = self.depth.saturating_sub(1);
        if !self.failed {
            self.text.close(is_object);
        }
    }

    /// Takes the document, which leaves the writer without one.
    pub fn finish(&mut self) -> Option<String> {
        let text = std::mem::take(&mut self.text);
        let whole = !self.failed && self.depth == 0 && self.left < MAX_VALUES;
        self.failed = true;
        (whole && text.length() <= self.most).then(|| text.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_keep_their_sign_and_every_digit() {
        for number in [
            0,
            u128::from(u64::MAX),
            u128::from(u64::MAX) + 1,
            1 << 127,
            u128::MAX - (1 << 63) + 1,
            u128::MAX,
        ] {
            assert_eq!(Digits::unsigned(number).as_str(), number.to_string());
        }
        for number in [i128::MIN, i128::from(i64::MIN) - 1, -1, 0, i128::MAX] {
            assert_eq!(Digits::signed(number).as_str(), number.to_string());
        }
    }

    #[test]
    fn text_is_escaped_as_serde_json_escapes_it() {
        for text in [
            "",
            "plain",
            "1234567\"",
            "12345678\\",
            "\u{0}\u{1f}\u{7f}\n\t雪🙂\u{2028}",
        ] {
            let mut written = Text::default();
            written.string(text);
            assert_eq!(written.finish(), serde_json::to_string(text).unwrap());
        }
    }

    #[test]
    fn a_document_has_its_commas_where_they_belong() {
        let mut writer = Writer::new(1000);
        writer.open(true);
        writer.key("a");
        writer.open(false);
        writer.signed(-1);
        writer.open(false);
        writer.close(false);
        writer.string("[");
        writer.null();
        writer.close(false);
        writer.key("b:");
        writer.open(true);
        writer.close(true);
        writer.key("c");
        writer.boolean(true);
        writer.close(true);
        assert_eq!(
            writer.finish().as_deref(),
            Some(r#"{"a":[-1,[],"[",null],"b:":{},"c":true}"#)
        );
        assert_eq!(writer.finish(), None);
    }

    #[test]
    fn a_value_json_cannot_hold_spoils_the_document() {
        for spoil in [
            (|writer: &mut Writer| writer.float(f64::NAN)) as fn(&mut Writer),
            |writer| writer.float(f64::INFINITY),
            |writer| writer.json(None),
            |writer| (0..=MAX_VALUES).for_each(|_| writer.null()),
            |writer| {
                (0..=MAX_DEPTH).for_each(|_| writer.open(false));
                (0..=MAX_DEPTH).for_each(|_| writer.close(false));
            },
            |writer| writer.string(&"x".repeat(1_000_000)),
        ] {
            let mut writer = Writer::new(900_000);
            writer.open(false);
            spoil(&mut writer);
            writer.close(false);
            assert_eq!(writer.finish(), None);
        }
    }

    #[test]
    fn a_document_starts_empty_in_the_buffer_of_another() {
        let mut text = Text::reusing();
        text.string("the first document");
        recycle(text.finish());
        let mut text = Text::reusing();
        text.open(false);
        for value in [0, -7, i64::MIN, i64::MAX] {
            text.signed(value);
        }
        text.close(false);
        let expected = "[0,-7,-9223372036854775808,9223372036854775807]";
        assert_eq!(text.finish(), expected);
        // A long one is not kept.
        recycle("x".repeat(1 << 20));
        assert!(Text::reusing().out.capacity() < 1 << 20);
    }
}
