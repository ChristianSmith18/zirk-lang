//! A parsed JSON document as one flat block of bytes, for typed decoding.
//!
//! Generated codecs know which fields they want, so a tree of values would only
//! be built to be taken apart again. Here a document is checked and indexed in
//! a single pass: one fixed-size record per value, in document order, followed
//! by the text that is not in the document as such. The block has no pointers,
//! so a runtime can keep it in any byte container next to the document, and
//! every read of it is bounds-checked.
//!
//! The reader accepts exactly the documents that [`validate_document`] and
//! `serde_json` accept together; the tests compare them on damaged input.
//!
//! [`validate_document`]: crate::json::validate_document

use std::collections::HashSet;

use crate::json::JsonLimits;

mod build;
mod events;
mod explain;
mod rows;

pub use build::{Builder, from_value};
pub use events::{Events, events};
pub use explain::Mismatch;
pub use rows::{Rows, RowsBlock, read_rows};

/// Values a document may hold, as in `JSON.parse`.
const MAX_NODES: usize = 100_000;
/// Containers a document may nest, as in `JSON.parse`.
const MAX_OPEN: usize = 127;
/// Objects with more fields than this look for duplicate keys in a hash set.
const LINEAR_KEYS: usize = 16;

const HEADER: usize = 8;
const RECORD: usize = 24;

/// The type of a JSON value. The numbers are shared with generated code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Null = 0,
    False = 1,
    True = 2,
    Number = 3,
    String = 4,
    Array = 5,
    Object = 6,
}

#[derive(Clone, Copy)]
struct Record {
    kind: Kind,
    /// The key of an object member.
    key: (u32, u32),
    /// Where the text of a string or number is. For a container, its first
    /// child and how many it has.
    value: (u32, u32),
    /// The next child of the same container, or zero.
    next: u32,
}

impl Record {
    fn bytes(self) -> [u8; RECORD] {
        let mut bytes = [0; RECORD];
        let words = [
            self.kind as u32,
            self.key.0,
            self.key.1,
            self.value.0,
            self.value.1,
            self.next,
        ];
        for (place, word) in bytes.chunks_exact_mut(4).zip(words) {
            place.copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    fn read(bytes: &[u8; RECORD]) -> Option<Self> {
        let word = |at: usize| {
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        Some(Self {
            kind: match word(0) {
                0 => Kind::Null,
                1 => Kind::False,
                2 => Kind::True,
                3 => Kind::Number,
                4 => Kind::String,
                5 => Kind::Array,
                6 => Kind::Object,
                _ => return None,
            },
            key: (word(4), word(8)),
            value: (word(12), word(16)),
            next: word(20),
        })
    }
}

/// The records of a block that is being made, in pages: a large document then
/// has them once, with no copies left behind by growth, and hands them over
/// page by page. Each page starts with room for a header, which the first uses.
struct Records {
    pages: Vec<Vec<u8>>,
    /// A page holds two to this many records.
    shift: u32,
    length: usize,
}

impl Default for Records {
    fn default() -> Self {
        Self::with_pages(15)
    }
}

impl Records {
    fn with_pages(shift: u32) -> Self {
        Self {
            pages: vec![vec![0; HEADER]],
            shift,
            length: 0,
        }
    }

    /// Keeps every record in one page.
    fn together() -> Self {
        Self::with_pages(usize::BITS - 1)
    }

    fn len(&self) -> usize {
        self.length
    }

    fn push(&mut self, record: Record) {
        let page = self.length >> self.shift;
        if page == self.pages.len() {
            let mut bytes = Vec::with_capacity(HEADER + (RECORD << self.shift));
            bytes.resize(HEADER, 0);
            self.pages.push(bytes);
        }
        self.pages[page].extend_from_slice(&record.bytes());
        self.length += 1;
    }

    /// The page of a record and where it starts there.
    fn place(&self, node: usize) -> (usize, usize) {
        let within = node & ((1 << self.shift) - 1);
        (node >> self.shift, HEADER + within * RECORD)
    }

    fn get(&self, node: usize) -> Record {
        let (page, at) = self.place(node);
        let bytes = self.pages[page][at..at + RECORD].try_into();
        Record::read(bytes.expect("a whole record")).expect("only records were pushed")
    }

    fn set(&mut self, node: usize, word: usize, value: u32) {
        let (page, at) = self.place(node);
        let at = at + word * 4;
        self.pages[page][at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn set_key(&mut self, node: usize, key: (u32, u32)) {
        self.set(node, 1, key.0);
        self.set(node, 2, key.1);
    }

    fn set_value(&mut self, node: usize, value: (u32, u32)) {
        self.set(node, 3, value.0);
        self.set(node, 4, value.1);
    }

    fn set_next(&mut self, node: usize, next: usize) {
        self.set(node, 5, next as u32);
    }

    /// Writes the header of the block of a document of `length` bytes.
    fn finish(&mut self, length: usize) -> Option<()> {
        let count = u32::try_from(self.length).ok()?;
        let header = &mut self.pages[0][..HEADER];
        header[..4].copy_from_slice(&count.to_le_bytes());
        header[4..].copy_from_slice(&u32::try_from(length).ok()?.to_le_bytes());
        Some(())
    }

    fn clear(&mut self) {
        self.pages.truncate(1);
        self.pages[0].truncate(HEADER);
        self.length = 0;
    }
}

/// An indexed document, still in the parts it was made in.
pub struct Block {
    records: Records,
    decoded: String,
}

impl Block {
    #[allow(clippy::len_without_is_empty)] // it always has a header
    pub fn len(&self) -> usize {
        HEADER + self.records.len() * RECORD + self.decoded.len()
    }

    /// Hands over the bytes in order, and releases each part after it.
    pub fn write(self, mut write: impl FnMut(&[u8])) {
        for (index, page) in self.records.pages.into_iter().enumerate() {
            write(if index == 0 { &page } else { &page[HEADER..] });
        }
        write(self.decoded.as_bytes());
    }

    pub fn into_bytes(self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.len());
        self.write(|part| bytes.extend_from_slice(part));
        bytes
    }
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// A read-only view of an indexed document.
#[derive(Clone, Copy)]
pub struct Tape<'a> {
    records: &'a [u8],
    document: &'a str,
    decoded: &'a [u8],
}

impl<'a> Tape<'a> {
    /// Views a block that [`read`] made of `document`, or that [`from_value`]
    /// or a [`Builder`] made of the empty one.
    pub fn new(bytes: &'a [u8], document: &'a str) -> Option<Self> {
        let count = word(bytes, 0)? as usize;
        let rest = bytes.get(HEADER..)?;
        let split = count.checked_mul(RECORD)?;
        (word(bytes, 4)? as usize == document.len()).then_some(())?;
        Some(Self {
            records: rest.get(..split)?,
            document,
            decoded: rest.get(split..)?,
        })
    }

    fn record(&self, node: u64) -> Option<Record> {
        let at = usize::try_from(node).ok()?.checked_mul(RECORD)?;
        Record::read(
            self.records
                .get(at..at.checked_add(RECORD)?)?
                .try_into()
                .ok()?,
        )
    }

    fn key_and_next(&self, node: u64) -> Option<((u32, u32), u32)> {
        let at = usize::try_from(node).ok()?.checked_mul(RECORD)?;
        let bytes = self.records.get(at..at.checked_add(RECORD)?)?;
        Some(((word(bytes, 4)?, word(bytes, 8)?), word(bytes, 20)?))
    }

    fn slice(&self, (start, length): (u32, u32)) -> Option<&'a [u8]> {
        let (start, length) = (start as usize, length as usize);
        let (text, start) = match start.checked_sub(self.document.len()) {
            Some(start) => (self.decoded, start),
            None => (self.document.as_bytes(), start),
        };
        text.get(start..start.checked_add(length)?)
    }

    fn str(&self, place: (u32, u32)) -> Option<&'a str> {
        let start = place.0 as usize;
        if start < self.document.len() {
            return self
                .document
                .get(start..start.checked_add(place.1 as usize)?);
        }
        std::str::from_utf8(self.slice(place)?).ok()
    }

    pub fn kind(&self, node: u64) -> Option<Kind> {
        Some(self.record(node)?.kind)
    }

    /// The first child of a container, or zero.
    pub fn child(&self, node: u64) -> u64 {
        match self.record(node) {
            Some(record)
                if matches!(record.kind, Kind::Array | Kind::Object) && record.value.1 > 0 =>
            {
                u64::from(record.value.0)
            }
            _ => 0,
        }
    }

    /// The child after `node`, or zero.
    pub fn next(&self, node: u64) -> u64 {
        self.record(node).map_or(0, |record| u64::from(record.next))
    }

    /// How many children a container has.
    pub fn length(&self, node: u64) -> u64 {
        match self.record(node) {
            Some(record) if matches!(record.kind, Kind::Array | Kind::Object) => {
                u64::from(record.value.1)
            }
            _ => 0,
        }
    }

    /// The member of an object with this key, or zero. The root is nobody's
    /// member, so zero is never a match.
    pub fn field(&self, node: u64, name: &str) -> u64 {
        if self.kind(node) != Some(Kind::Object) {
            return 0;
        }
        let mut child = self.child(node);
        while child != 0 {
            let Some((key, next)) = self.key_and_next(child) else {
                return 0;
            };
            if key.1 as usize == name.len() && self.slice(key) == Some(name.as_bytes()) {
                return child;
            }
            child = u64::from(next);
        }
        0
    }

    /// The key of a member of an object.
    pub fn key(&self, node: u64) -> Option<&'a str> {
        self.str(self.key_and_next(node)?.0)
    }

    /// The text of a string, or a number exactly as it was written.
    pub fn text(&self, node: u64) -> Option<&'a str> {
        let record = self.record(node)?;
        if !matches!(record.kind, Kind::String | Kind::Number) {
            return None;
        }
        self.str(record.value)
    }

    /// The value of a number written as a plain integer.
    pub fn integer(&self, node: u64) -> Option<i128> {
        let record = self.record(node)?;
        if record.kind != Kind::Number {
            return None;
        }
        let token = self.slice(record.value)?;
        let (negative, digits) = match token {
            [b'-', digits @ ..] => (true, digits),
            digits => (false, digits),
        };
        // Any wider value is outside every type this is used for.
        if digits.is_empty() || digits.len() > 20 {
            return None;
        }
        let mut value = 0_i128;
        for &digit in digits {
            if !digit.is_ascii_digit() {
                return None;
            }
            value = value * 10 + i128::from(digit - b'0');
        }
        Some(if negative { -value } else { value })
    }

    /// Whether a number is a plain integer between `low` and `high`. As in the
    /// text conversions, an unsigned type takes no sign, not even in `-0`.
    pub fn fits_range(&self, node: u64, low: i64, high: u64) -> bool {
        self.integer(node).is_some_and(|value| {
            value >= i128::from(low)
                && value <= i128::from(high)
                && (low < 0 || self.text(node).is_some_and(|text| !text.starts_with('-')))
        })
    }

    /// Reports the parts of `node`, as [`events`] does for a document. `None`
    /// when the block is damaged.
    pub fn replay(&self, node: u64, events: &mut impl Events) -> Option<()> {
        let record = self.record(node)?;
        match record.kind {
            Kind::Null => events.null(),
            Kind::False => events.boolean(false),
            Kind::True => events.boolean(true),
            Kind::Number => events.number(self.str(record.value)?),
            Kind::String => events.string(self.str(record.value)?),
            Kind::Array => {
                let mut length = 0;
                for child in self.children(node) {
                    self.replay(child, events)?;
                    length += 1;
                }
                events.array(length);
            }
            Kind::Object => {
                let mut length = 0;
                for child in self.children(node) {
                    events.key(self.str(self.record(child)?.key)?);
                    self.replay(child, events)?;
                    length += 1;
                }
                events.object(length);
            }
        }
        Some(())
    }

    /// Rebuilds the ordinary value tree of `node`.
    pub fn value(&self, node: u64) -> Option<serde_json::Value> {
        use serde_json::Value;
        Some(match self.kind(node)? {
            Kind::Null => Value::Null,
            Kind::False => Value::Bool(false),
            Kind::True => Value::Bool(true),
            Kind::Number => serde_json::from_str(self.text(node)?).ok()?,
            Kind::String => Value::String(self.text(node)?.to_owned()),
            Kind::Array => {
                let mut items = Vec::new();
                let mut child = self.child(node);
                while child != 0 {
                    items.push(self.value(child)?);
                    child = self.next(child);
                }
                Value::Array(items)
            }
            Kind::Object => {
                let mut members = serde_json::Map::new();
                let mut child = self.child(node);
                while child != 0 {
                    let key = self.str(self.record(child)?.key)?;
                    members.insert(key.to_owned(), self.value(child)?);
                    child = self.next(child);
                }
                Value::Object(members)
            }
        })
    }

    /// Whether `node` has the shape a generated codec expects.
    pub fn matches(&self, node: u64, shape: &str) -> bool {
        let mut shape = Shape {
            bytes: shape.as_bytes(),
        };
        self.fits(Some(node), &mut shape) == Some(true) && shape.bytes.is_empty()
    }

    /// Reads one shape and compares `node` with it. Without a node the shape is
    /// only read past. `None` means the shape itself is malformed.
    fn fits(&self, node: Option<u64>, shape: &mut Shape<'_>) -> Option<bool> {
        let kind = node.and_then(|node| self.kind(node));
        let is = |expected| kind == Some(expected);
        Some(match shape.byte()? {
            b's' => is(Kind::String),
            b'b' => is(Kind::True) || is(Kind::False),
            b'n' => is(Kind::Number) && self.is_number(node?, false),
            b'i' => is(Kind::Number) && self.is_number(node?, true),
            b'o' => is(Kind::Object),
            b'?' => {
                let present = node.filter(|_| !is(Kind::Null));
                let inner = self.fits(present, shape)?;
                is(Kind::Null) || inner
            }
            b'[' => {
                let items = shape.bytes;
                self.fits(None, shape)?;
                is(Kind::Array)
                    && self.children(node?).all(|child| {
                        self.fits(Some(child), &mut Shape { bytes: items }) == Some(true)
                    })
            }
            // Map entries are arrays of exactly a key and a value.
            b'm' => {
                let entry = shape.bytes;
                self.fits(None, shape)?;
                self.fits(None, shape)?;
                is(Kind::Array)
                    && self.children(node?).all(|child| {
                        let mut entry = Shape { bytes: entry };
                        let key = self.child(child);
                        self.kind(child) == Some(Kind::Array)
                            && self.length(child) == 2
                            && self.fits(Some(key), &mut entry) == Some(true)
                            && self.fits(Some(self.next(key)), &mut entry) == Some(true)
                    })
            }
            // The names of an enum without payloads.
            b'e' => {
                let text = node.filter(|_| is(Kind::String)).and_then(|n| self.text(n));
                let mut found = false;
                for _ in 0..shape.number(b';')? {
                    let name = shape.name()?;
                    found |= text.is_some_and(|text| text.as_bytes() == name);
                }
                found
            }
            // The variants of an enum with payloads.
            b'v' => {
                let object = node.filter(|_| is(Kind::Object));
                let tag = object.map(|node| self.field(node, "$variant"));
                let tag = tag.filter(|&tag| tag != 0 && self.kind(tag) == Some(Kind::String));
                let tag = tag.and_then(|tag| self.text(tag));
                let mut found = false;
                for _ in 0..shape.number(b';')? {
                    let name = shape.name()?;
                    let chosen = object.filter(|_| tag.is_some_and(|tag| tag.as_bytes() == name));
                    found |= match shape.byte()? {
                        b'0' => chosen.is_some_and(|node| self.length(node) == 1),
                        b'1' => {
                            let payload = chosen
                                .filter(|&node| self.length(node) == 2)
                                .map(|node| self.field(node, "$payload"))
                                .filter(|&payload| payload != 0);
                            self.members(payload, shape, true)?
                        }
                        _ => return None,
                    };
                }
                found
            }
            b'{' => self.members(node, shape, false)?,
            _ => return None,
        })
    }

    /// Compares the members of an object with a list of named shapes. `closed`
    /// objects may not have others.
    fn members(&self, node: Option<u64>, shape: &mut Shape<'_>, closed: bool) -> Option<bool> {
        let node = node.filter(|&node| self.kind(node) == Some(Kind::Object));
        let count = shape.number(b';')?;
        let mut fits = node.is_some_and(|node| !closed || self.length(node) == count as u64);
        // Members usually come in the declared order.
        let mut expected = node.map_or(0, |node| self.child(node));
        for _ in 0..count {
            let required = match shape.byte()? {
                b'!' => true,
                b'~' => false,
                _ => return None,
            };
            let name = shape.name()?;
            let mut member = 0;
            if let Some(node) = node.filter(|_| fits) {
                let in_order = self
                    .record(expected)
                    .is_some_and(|record| self.slice(record.key) == Some(name));
                member = if expected != 0 && in_order {
                    expected
                } else {
                    self.field(node, std::str::from_utf8(name).ok()?)
                };
                if member != 0 {
                    expected = self.next(member);
                }
            }
            if member == 0 {
                self.fits(None, shape)?;
                fits &= !required;
            } else {
                fits &= self.fits(Some(member), shape)?;
            }
        }
        Some(fits)
    }

    fn children(&self, node: u64) -> impl Iterator<Item = u64> + use<'a> {
        let tape = *self;
        let first = tape.child(node);
        std::iter::successors((first != 0).then_some(first), move |&child| {
            let next = tape.next(child);
            (next != 0).then_some(next)
        })
    }

    /// Whether a number is within the range of a Float64 and, for an integer,
    /// has no fraction there. No type takes a larger number from JSON, or
    /// `1e400` would become an infinity. An integer type refuses `1.0` later,
    /// when it is converted.
    fn is_number(&self, node: u64, integer: bool) -> bool {
        self.text(node)
            .is_some_and(|token| number_fits(token, integer))
    }
}

/// Whether a JSON number is finite and, if asked, has no fraction.
fn number_fits(token: &str, integer: bool) -> bool {
    // A shorter number without an exponent is below 1e308.
    if token.len() <= 308 && !token.contains(['.', 'e', 'E']) {
        return true;
    }
    token
        .parse::<f64>()
        .is_ok_and(|value| value.is_finite() && (!integer || value.fract() == 0.0))
}

struct Shape<'a> {
    bytes: &'a [u8],
}

impl<'a> Shape<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (&first, rest) = self.bytes.split_first()?;
        self.bytes = rest;
        Some(first)
    }

    /// Reads digits up to `end`.
    fn number(&mut self, end: u8) -> Option<usize> {
        let mut value = 0_usize;
        loop {
            match self.byte()? {
                digit @ b'0'..=b'9' => {
                    value = value
                        .checked_mul(10)?
                        .checked_add(usize::from(digit - b'0'))?;
                }
                byte if byte == end => return Some(value),
                _ => return None,
            }
        }
    }

    /// Reads a name written as its length, a colon, and its bytes.
    fn name(&mut self) -> Option<&'a [u8]> {
        let length = self.number(b':')?;
        let name = self.bytes.get(..length)?;
        self.bytes = &self.bytes[length..];
        Some(name)
    }
}

/// Checks and indexes a document under the default limits. `None` when
/// `JSON.parse` would refuse it.
pub fn read(document: &str) -> Option<Block> {
    read_from(Reader::new(document, JsonLimits::default())?)
}

/// Checks and indexes a document under the given limits. `None` when
/// `JSON.parse_with_limits` would refuse it. The size of the document bounds
/// how many values it has.
pub fn read_with_limits(document: &str, limits: JsonLimits) -> Option<Block> {
    crate::json::validate_limits(limits).ok()?;
    let mut reader = Reader::new(document, limits)?;
    reader.most_nodes = usize::MAX;
    reader.most_open = usize::MAX;
    read_from(reader)
}

fn read_from(mut reader: Reader<'_>) -> Option<Block> {
    reader.value((0, 0), 0)?;
    reader.whitespace();
    if reader.at != reader.bytes.len() {
        return None;
    }
    let Reader {
        document,
        mut records,
        decoded,
        ..
    } = reader;
    records.finish(document.len())?;
    Some(Block { records, decoded })
}

struct Reader<'a> {
    document: &'a str,
    bytes: &'a [u8],
    at: usize,
    limits: JsonLimits,
    most_nodes: usize,
    most_open: usize,
    records: Records,
    /// Text that is not in the document as such: strings with escapes and
    /// normalized keys. It follows the document in the finished block.
    decoded: String,
    /// The names of the last object at each depth, when none of them had to be
    /// normalized. The objects of a list usually have the same ones, and then
    /// they need not be compared with each other again.
    names: Vec<Vec<(u32, u32)>>,
    /// How many values were read and not kept as records.
    released: usize,
}

impl<'a> Reader<'a> {
    /// `None` when the document is larger than allowed.
    fn new(document: &'a str, limits: JsonLimits) -> Option<Self> {
        if document.len() > limits.max_document_bytes || u32::try_from(document.len()).is_err() {
            return None;
        }
        Some(Self {
            document,
            bytes: document.as_bytes(),
            at: 0,
            limits,
            most_nodes: MAX_NODES,
            most_open: MAX_OPEN,
            records: Records::default(),
            decoded: String::new(),
            names: Vec::new(),
            released: 0,
        })
    }

    fn push(&mut self, kind: Kind, key: (u32, u32), value: (u32, u32)) -> Option<usize> {
        if self.records.len() >= self.most_nodes {
            return None;
        }
        self.records.push(Record {
            kind,
            key,
            value,
            next: 0,
        });
        Some(self.records.len() - 1)
    }

    /// Keeps text outside the document and returns where it will be.
    fn keep(&mut self, text: &str) -> Option<(u32, u32)> {
        let start = self.bytes.len() + self.decoded.len();
        self.decoded.push_str(text);
        Some((u32::try_from(start).ok()?, u32::try_from(text.len()).ok()?))
    }

    fn text(&self, (start, length): (u32, u32)) -> &str {
        let start = start as usize;
        let end = start + length as usize;
        match start.checked_sub(self.bytes.len()) {
            // An empty slice at the very end of the document reads the same
            // from either part.
            Some(start) => &self.decoded[start..start + length as usize],
            None => &self.document[start..end],
        }
    }

    fn is_same_text(&self, left: (u32, u32), right: (u32, u32)) -> bool {
        let text = |(start, length): (u32, u32)| {
            let (start, length) = (start as usize, length as usize);
            match start.checked_sub(self.bytes.len()) {
                Some(start) => &self.decoded.as_bytes()[start..start + length],
                None => &self.bytes[start..start + length],
            }
        };
        left.1 == right.1 && text(left) == text(right)
    }

    fn whitespace(&mut self) {
        while let Some(b' ' | b'\n' | b'\r' | b'\t') = self.bytes.get(self.at) {
            self.at += 1;
        }
    }

    fn literal(&mut self, text: &str) -> Option<()> {
        self.bytes[self.at..].starts_with(text.as_bytes()).then(|| {
            self.at += text.len();
        })
    }

    fn value(&mut self, key: (u32, u32), open: usize) -> Option<usize> {
        if open > self.limits.max_nesting_depth {
            return None;
        }
        self.whitespace();
        match self.bytes.get(self.at)? {
            b'"' => {
                let text = self.string()?;
                self.push(Kind::String, key, text)
            }
            b'{' => self.object(key, open + 1),
            b'[' => self.array(key, open + 1),
            b't' => {
                self.literal("true")?;
                self.push(Kind::True, key, (0, 0))
            }
            b'f' => {
                self.literal("false")?;
                self.push(Kind::False, key, (0, 0))
            }
            b'n' => {
                self.literal("null")?;
                self.push(Kind::Null, key, (0, 0))
            }
            _ => {
                let number = self.number()?;
                self.push(Kind::Number, key, number)
            }
        }
    }

    fn array(&mut self, key: (u32, u32), open: usize) -> Option<usize> {
        if open > self.most_open {
            return None;
        }
        let node = self.push(Kind::Array, key, (0, 0))?;
        self.at += 1;
        self.whitespace();
        if self.bytes.get(self.at) == Some(&b']') {
            self.at += 1;
            return Some(node);
        }
        let mut count = 0_usize;
        let mut previous = None;
        loop {
            if count >= self.limits.max_container_items {
                return None;
            }
            count += 1;
            let child = self.value((0, 0), open)?;
            self.link(previous.replace(child), child);
            self.whitespace();
            match self.bytes.get(self.at)? {
                b',' => self.at += 1,
                b']' => {
                    self.at += 1;
                    self.records
                        .set_value(node, (node as u32 + 1, count as u32));
                    return Some(node);
                }
                _ => return None,
            }
        }
    }

    fn object(&mut self, key: (u32, u32), open: usize) -> Option<usize> {
        if open > self.most_open {
            return None;
        }
        let node = self.push(Kind::Object, key, (0, 0))?;
        self.at += 1;
        self.whitespace();
        if self.bytes.get(self.at) == Some(&b'}') {
            self.at += 1;
            return Some(node);
        }
        let mut count = 0_usize;
        let mut previous = None;
        if self.names.len() <= open {
            self.names.resize_with(open + 1, Vec::new);
        }
        let mut names = std::mem::take(&mut self.names[open]);
        // Whether the names so far are the first of `names`.
        let mut follows = true;
        // The names so far, once there are many to compare.
        let mut seen: Option<HashSet<String>> = None;
        loop {
            if count >= self.limits.max_container_items {
                return None;
            }
            self.whitespace();
            let key = self.string()?;
            follows = follows
                && names
                    .get(count)
                    .is_some_and(|&name| self.is_same_text(name, key));
            if !follows {
                if seen.is_none() && count >= LINEAR_KEYS {
                    let names = self.members(node);
                    seen = Some(
                        names
                            .map(|member| self.text(member.key).to_owned())
                            .collect(),
                    );
                }
                let repeated = match &mut seen {
                    Some(seen) => !seen.insert(self.text(key).to_owned()),
                    None => self
                        .members(node)
                        .any(|member| self.is_same_text(member.key, key)),
                };
                if repeated {
                    return None;
                }
            }
            self.whitespace();
            if self.bytes.get(self.at) != Some(&b':') {
                return None;
            }
            self.at += 1;
            count += 1;
            let child = self.value(key, open)?;
            self.link(previous.replace(child), child);
            self.records
                .set_value(node, (node as u32 + 1, count as u32));
            self.whitespace();
            match self.bytes.get(self.at)? {
                b',' => self.at += 1,
                b'}' => {
                    self.at += 1;
                    if !follows {
                        let kept = std::mem::take(&mut names);
                        if !self.normalize_keys(node)? {
                            names = kept;
                            names.clear();
                            names.extend(self.members(node).map(|member| member.key));
                        }
                    }
                    self.names[open] = names;
                    return Some(node);
                }
                _ => return None,
            }
        }
    }

    /// The members read so far of the object at `node`.
    fn members(&self, node: usize) -> impl Iterator<Item = Record> {
        let first = (self.records.get(node).value.1 > 0).then(|| self.records.get(node + 1));
        std::iter::successors(first, |record| {
            (record.next != 0).then(|| self.records.get(record.next as usize))
        })
    }

    fn link(&mut self, previous: Option<usize>, child: usize) {
        if let Some(previous) = previous {
            self.records.set_next(previous, child);
        }
    }

    /// An `Object` compares its keys in normal form C, and a key set again
    /// replaces the value of the first one. Tells whether any key changed.
    fn normalize_keys(&mut self, node: usize) -> Option<bool> {
        let mut changed = false;
        let mut member = node + 1;
        loop {
            let record = self.records.get(member);
            let key = self.text(record.key);
            if let std::borrow::Cow::Owned(normal) = crate::text::nfc(key) {
                let key = self.keep(&normal)?;
                self.records.set_key(member, key);
                changed = true;
            }
            match record.next {
                0 => break,
                next => member = next as usize,
            }
        }
        if !changed {
            return Some(false);
        }
        let mut members = vec![node + 1];
        while let next @ 1.. = self.records.get(*members.last()?).next {
            members.push(next as usize);
        }
        // Keep the last value of each key. Which position it has does not
        // matter to a reader that looks members up by name.
        let mut names = HashSet::new();
        let mut kept: Vec<usize> = members
            .iter()
            .rev()
            .copied()
            .filter(|&member| names.insert(self.text(self.records.get(member).key).to_owned()))
            .collect();
        kept.reverse();
        if kept.len() < members.len() {
            // The dropped members keep their records, but nothing leads to them.
            let value = (kept[0] as u32, kept.len() as u32);
            self.records.set_value(node, value);
            for pair in kept.windows(2) {
                self.link(Some(pair[0]), pair[1]);
            }
            self.link(kept.last().copied(), 0);
        }
        Some(true)
    }

    fn number(&mut self) -> Option<(u32, u32)> {
        let start = self.at;
        let digits = |reader: &mut Self| {
            let start = reader.at;
            while reader.bytes.get(reader.at).is_some_and(u8::is_ascii_digit) {
                reader.at += 1;
            }
            (reader.at > start).then_some(())
        };
        if self.bytes.get(self.at) == Some(&b'-') {
            self.at += 1;
        }
        if self.bytes.get(self.at) == Some(&b'0') {
            self.at += 1;
        } else {
            digits(self)?;
        }
        if self.bytes.get(self.at) == Some(&b'.') {
            self.at += 1;
            digits(self)?;
        }
        if let Some(b'e' | b'E') = self.bytes.get(self.at) {
            self.at += 1;
            if let Some(b'+' | b'-') = self.bytes.get(self.at) {
                self.at += 1;
            }
            digits(self)?;
        }
        let length = self.at - start;
        (length <= self.limits.max_number_bytes).then_some((start as u32, length as u32))
    }

    fn string(&mut self) -> Option<(u32, u32)> {
        if self.bytes.get(self.at) != Some(&b'"') {
            return None;
        }
        self.at += 1;
        let start = self.at;
        self.at += plain_length(&self.bytes[self.at..]);
        if self.bytes.get(self.at)? == &b'"' {
            let length = self.at - start;
            self.at += 1;
            return (length <= self.limits.max_string_bytes)
                .then_some((start as u32, length as u32));
        }

        let kept = self.decoded.len();
        let mut copied = start;
        loop {
            self.decoded.push_str(&self.document[copied..self.at]);
            if self.decoded.len() - kept > self.limits.max_string_bytes {
                return None;
            }
            match self.bytes.get(self.at)? {
                b'"' => {
                    self.at += 1;
                    return Some((
                        u32::try_from(self.bytes.len() + kept).ok()?,
                        (self.decoded.len() - kept) as u32,
                    ));
                }
                b'\\' => {
                    let escape = *self.bytes.get(self.at + 1)?;
                    self.at += 2;
                    let decoded = match escape {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => self.unicode()?,
                        _ => return None,
                    };
                    self.decoded.push(decoded);
                }
                // A control character.
                _ => return None,
            }
            copied = self.at;
            self.at += plain_length(&self.bytes[self.at..]);
        }
    }

    /// The character of a `\u` escape, whose `\u` was read. A character outside
    /// the basic plane takes two of them.
    fn unicode(&mut self) -> Option<char> {
        let first = self.hexadecimal()?;
        if !(0xd800..0xe000).contains(&first) {
            return char::from_u32(first);
        }
        if first >= 0xdc00 || self.bytes.get(self.at..self.at + 2)? != b"\\u" {
            return None;
        }
        self.at += 2;
        let second = self.hexadecimal()?;
        if !(0xdc00..0xe000).contains(&second) {
            return None;
        }
        char::from_u32(0x1_0000 + ((first - 0xd800) << 10) + (second - 0xdc00))
    }

    fn hexadecimal(&mut self) -> Option<u32> {
        let mut value = 0;
        for &byte in self.bytes.get(self.at..self.at + 4)? {
            value = value * 16 + char::from(byte).to_digit(16)?;
        }
        self.at += 4;
        Some(value)
    }
}

/// The high bit of each of eight bytes that is a quote, a backslash or a control
/// character. A borrow may also mark a later byte, never an earlier one.
#[inline]
fn special_bytes(chunk: u64) -> u64 {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    // The bytes that are zero after the XOR, or below 0x20.
    let zero = |value: u64| value.wrapping_sub(ONES) & !value & HIGH;
    let control = chunk.wrapping_sub(ONES * 0x20) & !chunk & HIGH;
    zero(chunk ^ (ONES * u64::from(b'"'))) | zero(chunk ^ (ONES * u64::from(b'\\'))) | control
}

/// Whether none of eight bytes is a quote, a backslash or a control character.
#[inline]
pub(crate) fn is_plain(chunk: u64) -> bool {
    special_bytes(chunk) == 0
}

/// How many bytes come before the first quote, backslash or control character.
/// Eight are looked at together.
pub fn plain_length(bytes: &[u8]) -> usize {
    let special = |byte: u8| byte == b'"' || byte == b'\\' || byte < 0x20;
    let mut at = 0;
    while let Some(chunk) = bytes.get(at..at + 8) {
        let found = special_bytes(u64::from_le_bytes(chunk.try_into().expect("eight bytes")));
        if found != 0 {
            return at + found.trailing_zeros() as usize / 8;
        }
        at += 8;
    }
    at + bytes[at..]
        .iter()
        .position(|&byte| special(byte))
        .unwrap_or(bytes.len() - at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::{validate_document, validate_json_schema};
    use serde_json::Value;

    /// What `JSON.parse` made of a document before this reader existed, with
    /// the keys an `Object` would hold.
    fn reference(document: &str) -> Option<Value> {
        fn normalize(value: Value, nodes: &mut usize) -> Value {
            *nodes += 1;
            match value {
                Value::Array(items) => Value::Array(
                    items
                        .into_iter()
                        .map(|item| normalize(item, nodes))
                        .collect(),
                ),
                Value::Object(members) => {
                    let mut object = serde_json::Map::new();
                    for (key, value) in members {
                        object.insert(crate::text::nfc(&key).into_owned(), normalize(value, nodes));
                    }
                    Value::Object(object)
                }
                other => other,
            }
        }
        validate_document(document).ok()?;
        let value = serde_json::from_str(document).ok()?;
        let mut nodes = 0;
        let value = normalize(value, &mut nodes);
        (nodes <= MAX_NODES).then_some(value)
    }

    fn check(document: &str) {
        let block = read(document).map(Block::into_bytes);
        let value = block
            .as_deref()
            .map(|block| Tape::new(block, document).unwrap().value(0).unwrap());
        assert_eq!(value, reference(document), "{document:?}");
        if let Some(value) = value {
            let block = from_value(&value).unwrap();
            assert_eq!(Tape::new(&block, "").unwrap().value(0), Some(value));
        }
    }

    /// A small deterministic generator, so a failure can be repeated.
    pub(super) struct Random(pub(super) u64);

    impl Random {
        pub(super) fn below(&mut self, bound: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % bound as u64) as usize
        }

        pub(super) fn pick<'a>(&mut self, options: &[&'a str]) -> &'a str {
            options[self.below(options.len())]
        }

        fn string(&mut self) -> String {
            let mut text = String::from("\"");
            for _ in 0..self.below(5) {
                text.push_str(self.pick(&[
                    "a",
                    "plain text",
                    "ñ",
                    "日本",
                    "e\u{301}",
                    "\u{212a}",
                    "K",
                    "\\n",
                    "\\\"",
                    "\\\\",
                    "\\/",
                    "\\u0041",
                    "\\u00e9",
                    "\\ud83d\\ude00",
                    "\\u0000",
                    "🙂",
                    " ",
                ]));
            }
            text.push('"');
            text
        }

        fn number(&mut self) -> &'static str {
            self.pick(&[
                "0",
                "-0",
                "7",
                "-12",
                "2147483647",
                "2147483648",
                "-9223372036854775808",
                "18446744073709551616",
                "1.0",
                "1.5",
                "10e-1",
                "1e2",
                "1E+400",
                "0.000",
                "0e9",
                "12e-1",
                "120e-1",
                "1e-9999999999999999999999",
                "123456789012345678901234567890",
            ])
        }

        pub(super) fn document(&mut self, depth: usize) -> String {
            let space = self.pick(&["", "", "", " ", "\n\t", "\r "]);
            let value = match self.below(if depth == 0 { 5 } else { 9 }) {
                0 => "null".to_owned(),
                1 => "true".to_owned(),
                2 => "false".to_owned(),
                3 => self.number().to_owned(),
                4 => self.string(),
                5 | 6 => {
                    let items: Vec<_> = (0..self.below(5))
                        .map(|_| self.document(depth - 1))
                        .collect();
                    format!("[{}]", items.join(","))
                }
                _ => {
                    let count = if self.below(10) == 0 {
                        30
                    } else {
                        self.below(5)
                    };
                    let members: Vec<_> = (0..count)
                        .map(|index| {
                            let key = if self.below(3) == 0 {
                                self.string()
                            } else {
                                format!("\"key{index}\"")
                            };
                            format!("{key}{space}:{}", self.document(depth - 1))
                        })
                        .collect();
                    format!("{{{}}}", members.join(","))
                }
            };
            format!("{space}{value}{space}")
        }
    }

    #[test]
    fn it_accepts_what_the_parser_accepted() {
        let nested = |open: &str, close: &str, count| open.repeat(count) + &close.repeat(count);
        for document in [
            "",
            " ",
            "nul",
            "nulll",
            "null null",
            "[1,]",
            "[,1]",
            "{,}",
            "{\"a\"}",
            "{\"a\":}",
            "{\"a\":1,}",
            "{a:1}",
            "01",
            "-",
            "+1",
            "1.",
            ".5",
            "1e",
            "1e+",
            "--1",
            "0x1",
            "NaN",
            "Infinity",
            "\"",
            "\"\\\"",
            "\"\\x\"",
            "\"\\u12\"",
            "\"\\u12g4\"",
            "\"\\+123\"",
            "\"\\u+123\"",
            "\"\\ud800\"",
            "\"\\udc00\"",
            "\"\\ud800\\u0041\"",
            "\"\\ud800x\"",
            "\"a\u{1}\"",
            "\"12345678\n\"",
            "\"\u{7f}\"",
            "\u{feff}1",
            "\u{c}1",
            "\u{b}1",
            "1\u{a0}",
            "[1 2]",
            "[1",
            "{\"a\":1",
            "]",
            "}",
            "[}",
            "{]",
            "tru",
            "true1",
            "\"a\"\"b\"",
            "/**/1",
            "{\"x\":1,\"\\u0078\":2}",
            "{\"e\u{301}\":1,\"\u{e9}\":2}",
            "{\"\u{212a}\":1,\"K\":[2]}",
            "{\"a\":{\"K\":1,\"\u{212a}\":2,\"z\":3},\"b\":4}",
            // Objects that share the first names of the one before.
            r#"[{"a":1,"b":2},{"a":1,"b":2},{"a":1,"c":2,"b":3}]"#,
            r#"[{"a":1,"b":2},{"a":1,"b":2,"a":3}]"#,
            r#"[{"a":1,"b":2},{"a":1,"a":2}]"#,
            r#"[{"a":1,"b":2},{"a":1},{"a":1,"b":2,"\u0062":3}]"#,
            r#"[{"a":{"a":1}},{"a":{"a":1,"b":2}},{"b":{"a":1,"b":2}}]"#,
            "[{\"\u{212a}\":1,\"K\":2},{\"\u{212a}\":1,\"K\":2},{\"K\":1,\"\u{212a}\":2}]",
            "\"\"",
            "[\"\",\"\"]",
            "{\"\":\"\"}",
        ] {
            check(document);
        }
        // One repeated name after more than are compared one by one.
        let many = |last: &str| {
            let names: Vec<_> = (0..30).map(|name| format!("\"{name}\":0")).collect();
            format!("{{{},{last}}}", names.join(","))
        };
        for last in ["\"30\":0", "\"3\":0", "\"29\":0"] {
            check(&many(last));
            check(&format!("[{},{}]", many("\"30\":0"), many(last)));
            let more = format!("\"30\":0,{last}");
            check(&format!("[{},{}]", many("\"30\":0"), many(&more)));
        }
        for count in [126, 127, 128, 129, 5_000, 32_766, 32_767, 32_768, 70_000] {
            check(&nested("[", "]", count));
            check(&nested("{\"a\":[", "]}", count / 2));
        }
        check(&"1".repeat(4_096));
        check(&"1".repeat(4_097));
        for count in [MAX_NODES - 1, MAX_NODES] {
            check(&format!("[{}]", vec!["1"; count].join(",")));
        }
        for length in 0..40 {
            for end in ["", "\\n", "\n", "\u{1f}", "\u{20}", "é", "\u{80}"] {
                check(&format!("\"{}{end}tail\"", "x".repeat(length)));
            }
        }
    }

    #[test]
    fn random_and_damaged_documents_read_the_same() {
        let mut random = Random(0x5eed_1234_dead_beef);
        for _ in 0..40_000 {
            let document = random.document(4);
            check(&document);
            let mut bytes = document.into_bytes();
            for _ in 0..1 + random.below(3) {
                let at = random.below(bytes.len());
                match random.below(4) {
                    0 => drop(bytes.remove(at)),
                    1 => bytes.insert(at, b"\"\\{}[],:0-.eE \nu\x01"[random.below(17)]),
                    2 => bytes[at] = random.below(256) as u8,
                    _ => bytes.truncate(at.max(1)),
                }
                if bytes.is_empty() {
                    bytes.push(b' ');
                }
            }
            check(&String::from_utf8_lossy(&bytes));
        }
    }

    #[test]
    fn damaged_blocks_are_refused_or_read_without_panicking() {
        let document = r#"{"a":[1,"tw\u00f6",{"b":null}],"$variant":"ñ","$payload":{"n":1}}"#;
        let block = read(document).unwrap().into_bytes();
        let mut random = Random(77);
        for _ in 0..20_000 {
            let mut damaged = block.clone();
            for _ in 0..1 + random.below(4) {
                let at = random.below(damaged.len());
                damaged[at] = random.below(256) as u8;
            }
            damaged.truncate(random.below(damaged.len() * 2) + 1);
            let Some(tape) = Tape::new(&damaged, document) else {
                continue;
            };
            for node in 0..9 {
                // A damaged link could form a loop, so chains are not followed.
                let _ = (tape.kind(node), tape.child(node), tape.next(node));
                let _ = (tape.length(node), tape.text(node), tape.integer(node));
            }
        }
    }

    #[test]
    fn integers_are_read_only_when_written_plainly() {
        for (document, expected) in [
            ("0", Some(0)),
            ("-0", Some(0)),
            ("18446744073709551615", Some(i128::from(u64::MAX))),
            ("-9223372036854775808", Some(i128::from(i64::MIN))),
            ("1.0", None),
            ("1e2", None),
            ("123456789012345678901", None),
            ("\"1\"", None),
            ("true", None),
        ] {
            let block = read(document).unwrap().into_bytes();
            assert_eq!(
                Tape::new(&block, document).unwrap().integer(0),
                expected,
                "{document}"
            );
        }
    }

    #[test]
    fn numbers_beyond_float64_fit_no_number_shape() {
        for (document, fits) in [
            ("1e308".to_owned(), true),
            ("1e309".to_owned(), false),
            ("-1e400".to_owned(), false),
            ("1e-400".to_owned(), true),
            ("9".repeat(308), true),
            ("9".repeat(309), false),
        ] {
            let block = read(&document).unwrap().into_bytes();
            let tape = Tape::new(&block, &document).unwrap();
            assert_eq!(tape.matches(0, "n"), fits, "{document}");
        }
    }

    /// Every construct of the shape language next to the schema it replaces.
    #[test]
    fn shapes_accept_what_their_schemas_accepted() {
        let shapes = [
            ("s", r#"{"type":"string"}"#),
            ("b", r#"{"type":"boolean"}"#),
            ("i", r#"{"type":"integer"}"#),
            ("n", r#"{"type":"number"}"#),
            ("o", r#"{"type":"object"}"#),
            ("?i", r#"{"anyOf":[{"type":"integer"},{"type":"null"}]}"#),
            ("[s", r#"{"type":"array","items":{"type":"string"}}"#),
            (
                "[?[i",
                r#"{"type":"array","items":{"anyOf":[{"type":"array","items":{"type":"integer"}},{"type":"null"}]}}"#,
            ),
            (
                "msi",
                r#"{"type":"array","items":{"type":"array","prefixItems":[{"type":"string"},{"type":"integer"}],"items":false,"minItems":2,"maxItems":2}}"#,
            ),
            ("e2;1:a4:key1", r#"{"type":"string","enum":["a","key1"]}"#),
            (
                "{3;!4:key0i~4:key1[s!4:key2o",
                r#"{"type":"object","properties":{"key0":{"type":"integer"},"key1":{"type":"array","items":{"type":"string"}},"key2":{"type":"object"}},"required":["key0","key2"]}"#,
            ),
            (
                "v2;1:a01:b12;!4:key0i!4:key1s",
                r#"{"oneOf":[{"type":"object","properties":{"$variant":{"const":"a"}},"required":["$variant"],"additionalProperties":false},{"type":"object","properties":{"$variant":{"const":"b"},"$payload":{"type":"object","properties":{"key0":{"type":"integer"},"key1":{"type":"string"}},"required":["key0","key1"],"additionalProperties":false}},"required":["$variant","$payload"],"additionalProperties":false}]}"#,
            ),
        ];
        let mut random = Random(0xabc_def1);
        let mut accepted = [0; 12];
        for round in 0..6_000 {
            let mut value = |depth| match random.below(8) {
                0 => random.number().to_owned(),
                1 => "\"a\"".to_owned(),
                2 => "\"key1\"".to_owned(),
                3 => format!(
                    "[{}]",
                    random.pick(&["", "1", "\"a\"", "null,[1]", "\"a\",\"b\""])
                ),
                4 => format!(
                    "[{}]",
                    random.pick(&[
                        "[\"a\",1]",
                        "[\"a\",1],[\"b\",2.0]",
                        "[\"a\"]",
                        "[\"a\",1,2]",
                        "[1,1]"
                    ])
                ),
                _ => random.document(depth),
            };
            let (a, b, c) = (value(1), value(1), value(1));
            let document = match round % 6 {
                0 => a,
                1 => format!("{{\"key0\":{a},\"key1\":{b},\"key2\":{{}}}}"),
                2 => format!("{{\"key2\":{{}},\"key0\":1,\"other\":{c}}}"),
                3 => format!("{{\"$variant\":\"b\",\"$payload\":{{\"key1\":{b},\"key0\":{a}}}}}"),
                4 => format!("{{\"$variant\":{a}}}"),
                _ => format!(
                    "{{\"$payload\":{{\"key0\":1,\"key1\":\"a\"{}}},\"$variant\":\"b\"{}}}",
                    random.pick(&["", ",\"x\":1"]),
                    random.pick(&["", ",\"x\":1"])
                ),
            };
            let Some(block) = read(&document).map(Block::into_bytes) else {
                continue;
            };
            let tape = Tape::new(&block, &document).unwrap();
            for (index, (shape, schema)) in shapes.iter().enumerate() {
                // It gave no answer about a document with a number beyond
                // Float64, wherever that number was.
                let Ok(issues) = validate_json_schema(schema, &document, JsonLimits::default())
                else {
                    assert!(document.contains("1E+400"), "{document}");
                    continue;
                };
                let valid = issues.is_empty();
                assert_eq!(tape.matches(0, shape), valid, "{shape} {document}");
                accepted[index] += usize::from(valid);
            }
        }
        // Each construct was seen both accepting and refusing.
        assert!(
            accepted.iter().all(|&count| count > 0 && count < 6_000),
            "{accepted:?}"
        );
    }
}
