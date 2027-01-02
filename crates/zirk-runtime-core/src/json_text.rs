//! Writing JSON text straight into one buffer, without a tree of values.

use crate::json_tape::{is_plain, plain_length};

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

    /// Writes up to 24 bytes, the last ones of `bytes` being of no use. Copying
    /// always as many takes no call.
    #[inline]
    fn first_of(&mut self, bytes: [u8; 24], length: usize) {
        let end = self.out.len() + length;
        self.out.extend_from_slice(&bytes);
        self.out.truncate(end);
    }

    fn quoted(&mut self, text: &str) {
        let bytes = text.as_bytes();
        if let Some(short) = Short::plain(bytes) {
            return self.first_of(short.quoted(), bytes.len() + 2);
        }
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
        self.digits(value);
    }

    fn digits(&mut self, value: i64) {
        match Short::number(value) {
            Some((digits, length)) => self.first_of(digits, length),
            None => {
                serde_json::to_writer(&mut self.out, &value).expect("a Vec takes every write");
            }
        }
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
        let bytes = name.as_bytes();
        if let Some(short) = Short::plain(bytes) {
            let mut quoted = short.quoted();
            quoted[bytes.len() + 2] = b':';
            return self.first_of(quoted, bytes.len() + 3);
        }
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

/// A text of up to 16 bytes in one number, with its first byte the lowest. Nearly
/// every key and many values are this short, and as a number they are looked at
/// and copied whole.
struct Short {
    bytes: u128,
    length: usize,
}

impl Short {
    /// None for a longer text, or one with something to escape.
    #[inline]
    fn plain(text: &[u8]) -> Option<Self> {
        const SPACES: u128 = u128::from_le_bytes([b' '; 16]);
        let length = text.len();
        // The first bytes and the last ones, which may be some of the same.
        let bytes = if let Some((first, last)) = text.first_chunk().zip(text.last_chunk()) {
            if length > 16 {
                return None;
            }
            let (first, last) = (u64::from_le_bytes(*first), u64::from_le_bytes(*last));
            u128::from(first) | u128::from(last) << (8 * (length - 8))
        } else if let Some((first, last)) = text.first_chunk().zip(text.last_chunk()) {
            let (first, last) = (u32::from_le_bytes(*first), u32::from_le_bytes(*last));
            u128::from(first) | u128::from(last) << (8 * (length - 4))
        } else {
            (text.iter().rev()).fold(0, |bytes, &byte| bytes << 8 | u128::from(byte))
        };
        // Spaces after it, which need no escape.
        let padding = SPACES.checked_shl(8 * length as u32).unwrap_or(0);
        let padded = bytes | padding;
        let plain = is_plain(padded as u64) && is_plain((padded >> 64) as u64);
        plain.then_some(Self { bytes, length })
    }

    #[inline]
    fn quoted(&self) -> [u8; 24] {
        let mut quoted = [0; 24];
        quoted[0] = b'"';
        quoted[1..17].copy_from_slice(&self.bytes.to_le_bytes());
        quoted[self.length + 1] = b'"';
        quoted
    }

    /// The digits of a number of up to 15, and how many bytes they are.
    #[inline]
    fn number(value: i64) -> Option<([u8; 24], usize)> {
        let mut rest = value.unsigned_abs();
        if rest >= 1_000_000_000_000_000 {
            return None;
        }
        let (mut bytes, mut length) = (0_u128, 0);
        loop {
            bytes = bytes << 8 | u128::from(b'0' + (rest % 10) as u8);
            rest /= 10;
            length += 1;
            if rest == 0 {
                break;
            }
        }
        if value < 0 {
            bytes = bytes << 8 | u128::from(b'-');
            length += 1;
        }
        let mut digits = [0; 24];
        digits[..16].copy_from_slice(&bytes.to_le_bytes());
        Some((digits, length))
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

/// What a part of a record writes besides its text, which the compiler knows.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordPart {
    /// Whether the text starts an item that may follow another one.
    pub separates: u8,
    /// How many containers the text ends, before it starts any.
    pub closes: u8,
    pub opens: u8,
    /// The [`RecordValue`] that goes after the text, or zero.
    pub value: u8,
}

/// A text in whole blocks, with anything after its end. Most are one block or
/// two, and a block is copied without a call.
#[derive(Clone, Copy, Debug)]
pub struct Blocks<'a> {
    pub blocks: &'a [[u8; BLOCK]],
    pub length: usize,
}

pub const BLOCK: usize = 16;

/// The kinds of values in a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RecordValue {
    Null = 1,
    Boolean,
    Signed,
    Unsigned,
    Float,
    Text,
}

/// The value of a part of a record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Plain<'a> {
    Null,
    Boolean(bool),
    Signed(i64),
    Unsigned(u64),
    Float(f64),
    Text(&'a str),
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

    /// Writes what `text` is made of, and then `value`, as the calls for each of
    /// them would: every container and the value count as one value each.
    #[inline]
    pub fn part(&mut self, text: Blocks<'_>, fixed: RecordPart, value: Option<Plain<'_>>) {
        let values = usize::from(fixed.opens) + usize::from(value.is_some());
        self.depth = self.depth.saturating_sub(fixed.closes.into());
        self.depth += usize::from(fixed.opens);
        // A container is looked at before it makes the depth larger.
        let deepest = self.depth - usize::from(value.is_none() && fixed.opens != 0);
        if values > self.left
            || values != 0 && (deepest > MAX_DEPTH || self.text.length() > self.most)
        {
            self.failed = true;
        }
        self.left = self.left.saturating_sub(values);
        if self.failed {
            return;
        }
        if fixed.separates != 0 {
            self.text.separate();
        }
        let out = &mut self.text.out;
        let end = out.len() + text.length;
        for block in text.blocks {
            out.extend_from_slice(block);
        }
        out.truncate(end);
        match value {
            None => {}
            Some(Plain::Null) => out.extend_from_slice(b"null"),
            Some(Plain::Boolean(true)) => out.extend_from_slice(b"true"),
            Some(Plain::Boolean(false)) => out.extend_from_slice(b"false"),
            Some(Plain::Signed(value)) => self.text.digits(value),
            Some(Plain::Unsigned(value)) => match i64::try_from(value) {
                Ok(value) => self.text.digits(value),
                Err(_) => out.extend_from_slice(Digits::unsigned(value.into()).as_str().as_bytes()),
            },
            Some(Plain::Float(value)) => match Digits::float(value) {
                Some(digits) => out.extend_from_slice(digits.as_str().as_bytes()),
                None => self.failed = true,
            },
            Some(Plain::Text(value)) => self.text.quoted(value),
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
    fn short_texts_and_numbers_are_written_as_the_long_ones() {
        let every = "abcdefghijklmnopqrstuvwxyz";
        let mut texts: Vec<String> = (0..=every.len()).map(|end| every[..end].into()).collect();
        for length in 1..=18 {
            for at in 0..length {
                for odd in ["\"", "\\", "\u{1f}", "\0", "\n", " ", "\u{7f}", "é", "🙂"] {
                    let rest = &every[..length - at - 1];
                    texts.push(format!("{}{odd}{rest}", &every[..at]));
                }
            }
        }
        for text in &texts {
            let expected = serde_json::to_string(text).unwrap();
            let mut written = Text::default();
            written.string(text);
            assert_eq!(written.finish(), expected);
            let mut written = Text::default();
            written.key(text);
            written.signed(1);
            assert_eq!(written.finish(), format!("{expected}:1"));
        }
        let mut numbers = vec![0, 7, 10, i64::MAX, i64::MIN];
        for power in 0..19 {
            let round = 10_i64.pow(power);
            numbers.extend([round - 1, round, round + 1, round / 7]);
        }
        for number in numbers.iter().flat_map(|&n| [n, n.wrapping_neg()]) {
            let mut written = Text::default();
            written.signed(number);
            assert_eq!(written.finish(), number.to_string());
        }
    }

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
    fn a_part_writes_and_counts_as_the_calls_it_replaces() {
        let part = |separates, closes, opens| RecordPart {
            separates,
            closes,
            opens,
            value: 0,
        };
        for (left, depth, most) in (0..8)
            .map(|left| (left, 0, 1000))
            .chain((MAX_DEPTH - 3..=MAX_DEPTH + 1).map(|depth| (100, depth, 1000)))
            .chain((0..40).map(|most| (100, 0, most)))
        {
            for value in [
                Plain::Null,
                Plain::Boolean(true),
                Plain::Boolean(false),
                Plain::Signed(i64::MIN),
                Plain::Signed(-12),
                Plain::Unsigned(u64::MAX),
                Plain::Unsigned(7),
                Plain::Float(1.5),
                Plain::Float(f64::NAN),
                Plain::Text("a\"b"),
            ] {
                let mut apart = Writer {
                    left,
                    depth,
                    ..Writer::new(most)
                };
                let mut joined = apart.clone();
                for _ in 0..2 {
                    apart.open(true);
                    apart.key("k");
                    apart.open(false);
                    match value {
                        Plain::Null => apart.null(),
                        Plain::Boolean(value) => apart.boolean(value),
                        Plain::Signed(value) => apart.signed(value),
                        Plain::Unsigned(value) => apart.unsigned(value),
                        Plain::Float(value) => apart.float(value),
                        Plain::Text(value) => apart.string(value),
                    }
                    apart.close(false);
                    apart.key("a longer name");
                    apart.open(false);
                    apart.close(false);
                    apart.close(true);

                    let mut join = |text: &str, fixed, value| {
                        let blocks: Vec<_> = (text.as_bytes().chunks(BLOCK))
                            .map(|chunk| std::array::from_fn(|at| *chunk.get(at).unwrap_or(&b'x')))
                            .collect();
                        let length = text.len();
                        let blocks = &blocks;
                        joined.part(Blocks { blocks, length }, fixed, value);
                    };
                    join("{\"k\":[", part(1, 0, 2), Some(value));
                    join("],\"a longer name\":[", part(0, 1, 1), None);
                    join("]}", part(0, 2, 0), None);
                }
                // A part that ends too long is only noticed after it.
                let spoilt = |it: &Writer| it.failed || it.text.length() > it.most;
                assert_eq!(spoilt(&joined), spoilt(&apart), "{left} {depth} {most}");
                if !spoilt(&apart) {
                    assert_eq!(joined, apart);
                }
            }
        }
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
