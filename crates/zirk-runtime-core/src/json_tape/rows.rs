//! A list of objects of one flat class, read as a table.
//!
//! The class says which members matter and what each is, so a row holds only
//! its values, in eight bytes each: no names, links or types. Whole documents
//! are still checked by the same reader before any row is used.
//!
//! Only documents where every item is what the class declares become rows.
//! [`read_rows`] refuses everything else, valid or not, and the caller reads it
//! again as an ordinary tape, which tells what is wrong and where.
//!
//! A block has this layout, with little-endian numbers:
//!
//! ```text
//! rows: u32, document length: u32, width: u32, zero: u32,
//! kinds: u8 * width, slots: u64 * width * rows, text: rest
//! ```

use super::{Kind, Reader, Shape, number_fits, word};
use crate::json::JsonLimits;

const HEADER: usize = 16;
const SLOT: usize = 8;
const NULLABLE: u8 = 0x80;
/// Where a null text would be.
const NO_TEXT: u64 = u64::MAX;
const NO_INTEGER: u64 = i64::MIN as u64;
const NO_BOOLEAN: u64 = 2;
/// More than a class will declare.
const MOST_COLUMNS: usize = 256;
const PAGE_BYTES: usize = 1 << 19;

struct Column<'a> {
    name: &'a [u8],
    kind: u8,
    nullable: bool,
}

/// The columns of the shape of a class, or `None` when a member is optional or
/// is not a single value.
fn columns(shape: &str) -> Option<Vec<Column<'_>>> {
    let mut shape = Shape {
        bytes: shape.as_bytes(),
    };
    if shape.byte()? != b'{' {
        return None;
    }
    let count = shape.number(b';')?;
    if count == 0 || count > MOST_COLUMNS {
        return None;
    }
    let mut columns = Vec::with_capacity(count);
    for _ in 0..count {
        if shape.byte()? != b'!' {
            return None;
        }
        let name = shape.name()?;
        let mut kind = shape.byte()?;
        let nullable = kind == b'?';
        if nullable {
            kind = shape.byte()?;
        }
        if !matches!(kind, b's' | b'b' | b'n' | b'i') {
            return None;
        }
        columns.push(Column {
            name,
            kind,
            nullable,
        });
    }
    shape.bytes.is_empty().then_some(columns)
}

fn pack((start, length): (u32, u32)) -> u64 {
    u64::from(start) | u64::from(length) << 32
}

/// The value of a number written as a plain integer. A negative zero is not
/// one, since an unsigned type refuses it and a slot could not tell.
fn integer(token: &str) -> Option<i64> {
    let (negative, digits) = match token.as_bytes() {
        [b'-', digits @ ..] => (true, digits),
        digits => (false, digits),
    };
    if digits.len() > 19 {
        return None;
    }
    let mut value = 0_u64;
    for digit in digits {
        let digit = digit.wrapping_sub(b'0');
        if digit > 9 {
            return None;
        }
        value = value * 10 + u64::from(digit);
    }
    match negative {
        true if value == 0 => None,
        true => 0_i64.checked_sub_unsigned(value),
        false => i64::try_from(value).ok(),
    }
}

impl Column<'_> {
    fn null(&self) -> Option<u64> {
        self.nullable.then_some(match self.kind {
            b'i' => NO_INTEGER,
            b'b' => NO_BOOLEAN,
            _ => NO_TEXT,
        })
    }
}

/// The rows of a document, still in the parts they were made in.
pub struct RowsBlock {
    start: Vec<u8>,
    pages: Vec<Vec<u8>>,
    decoded: String,
}

impl RowsBlock {
    #[allow(clippy::len_without_is_empty)] // it always has a header
    pub fn len(&self) -> usize {
        let pages: usize = self.pages.iter().map(Vec::len).sum();
        self.start.len() + pages + self.decoded.len()
    }

    /// Hands over the bytes in order, and releases each part after it.
    pub fn write(self, mut write: impl FnMut(&[u8])) {
        write(&self.start);
        for page in self.pages {
            write(&page);
        }
        write(self.decoded.as_bytes());
    }
}

/// Reads a document that is an array of objects of `shape`, under the given
/// limits or else the default ones. `None` when it is anything else, or when
/// the class is not flat.
pub fn read_rows(document: &str, shape: &str, limits: Option<JsonLimits>) -> Option<RowsBlock> {
    let columns = columns(shape)?;
    let mut reader = Reader::new(document, limits.unwrap_or_default())?;
    if let Some(limits) = limits {
        crate::json::validate_limits(limits).ok()?;
        reader.most_nodes = usize::MAX;
        reader.most_open = usize::MAX;
    }
    let width = columns.len() * SLOT;
    let page_bytes = (PAGE_BYTES / width).max(1) * width;
    let mut pages: Vec<Vec<u8>> = vec![Vec::new()];
    let mut row = vec![0_u64; columns.len()];
    let mut members = Vec::new();
    let mut count = 0_usize;

    reader.whitespace();
    if reader.bytes.get(reader.at) != Some(&b'[') {
        return None;
    }
    reader.at += 1;
    reader.released = 1;
    loop {
        if count >= reader.limits.max_container_items {
            return None;
        }
        count += 1;
        reader.whitespace();
        let (at, decoded) = (reader.at, reader.decoded.len());
        if reader.row(&members, &columns, &mut row).is_none() {
            reader.at = at;
            reader.forget(decoded);
            reader.first_row(&mut members, &columns, &mut row)?;
        }
        if reader.released > reader.most_nodes {
            return None;
        }
        if pages.last()?.len() >= page_bytes {
            pages.push(Vec::with_capacity(page_bytes));
        }
        let page = pages.last_mut()?;
        for slot in &row {
            page.extend_from_slice(&slot.to_le_bytes());
        }
        reader.whitespace();
        match reader.bytes.get(reader.at)? {
            b',' => reader.at += 1,
            b']' => break,
            _ => return None,
        }
    }
    reader.at += 1;
    reader.whitespace();
    if reader.at != reader.bytes.len() {
        return None;
    }

    let mut start = Vec::with_capacity(HEADER + columns.len());
    for number in [count, document.len(), columns.len(), 0] {
        start.extend_from_slice(&u32::try_from(number).ok()?.to_le_bytes());
    }
    for column in &columns {
        start.push(column.kind | if column.nullable { NULLABLE } else { 0 });
    }
    Some(RowsBlock {
        start,
        pages,
        decoded: reader.decoded,
    })
}

/// A member in the order the document has them: its name there, and its column
/// if the class declares it.
type Member = ((u32, u32), Option<usize>);

impl Reader<'_> {
    /// Drops the records read so far, and the text kept after `decoded`.
    fn forget(&mut self, decoded: usize) {
        self.records.clear();
        if self.decoded.len() != decoded {
            self.decoded.truncate(decoded);
            // Some of them may have been there.
            self.names.clear();
        }
    }

    fn expect(&mut self, byte: u8) -> Option<()> {
        self.whitespace();
        (self.bytes.get(self.at) == Some(&byte)).then(|| self.at += 1)
    }

    /// Reads an object that has the same names as an earlier one, in the same
    /// order. `None` when it has not, or when a value does not fit.
    fn row(&mut self, members: &[Member], columns: &[Column<'_>], row: &mut [u64]) -> Option<()> {
        let last = members.len().checked_sub(1)?;
        self.expect(b'{')?;
        for (index, &((start, length), column)) in members.iter().enumerate() {
            self.whitespace();
            // The name with its quotes, which it has in the document.
            let name = &self.bytes[start as usize - 1..start as usize + length as usize + 1];
            if !self.bytes[self.at..].starts_with(name) {
                return None;
            }
            self.at += name.len();
            self.expect(b':')?;
            if let Some(column) = column {
                self.whitespace();
                row[column] = self.cell(&columns[column])?;
                self.released += 1;
            } else {
                let decoded = self.decoded.len();
                self.value((0, 0), 2)?;
                self.released += self.records.len();
                self.forget(decoded);
            }
            self.expect(if index == last { b'}' } else { b',' })?;
        }
        self.released += 1;
        Some(())
    }

    fn cell(&mut self, column: &Column<'_>) -> Option<u64> {
        if self.bytes.get(self.at) == Some(&b'n') {
            self.literal("null")?;
            return column.null();
        }
        match column.kind {
            b's' => self.string().map(pack),
            b'b' if self.bytes.get(self.at) == Some(&b't') => self.literal("true").map(|()| 1),
            b'b' => self.literal("false").map(|()| 0),
            _ => {
                let token = self.number()?;
                self.number_cell(column, token)
            }
        }
    }

    fn number_cell(&self, column: &Column<'_>, token: (u32, u32)) -> Option<u64> {
        let text = self.text(token);
        if column.kind == b'n' {
            return number_fits(text, false).then(|| pack(token));
        }
        let value = integer(text)? as u64;
        (!column.nullable || value != NO_INTEGER).then_some(value)
    }

    /// Reads an object as an ordinary one, and learns the order of its members.
    fn first_row(
        &mut self,
        members: &mut Vec<Member>,
        columns: &[Column<'_>],
        row: &mut [u64],
    ) -> Option<()> {
        members.clear();
        let node = self.value((0, 0), 1)?;
        let object = self.records.get(node);
        if object.kind != Kind::Object || object.value.1 == 0 {
            return None;
        }
        let mut found = 0;
        for member in self.members(node) {
            // A name that was written with escapes, or not in normal form.
            if member.key.0 as usize >= self.bytes.len() {
                return None;
            }
            let name = self.text(member.key).as_bytes();
            let column = columns.iter().position(|column| column.name == name);
            if let Some(index) = column {
                let column = &columns[index];
                row[index] = match (column.kind, member.kind) {
                    (_, Kind::Null) => column.null()?,
                    (b's', Kind::String) => pack(member.value),
                    (b'b', Kind::True) => 1,
                    (b'b', Kind::False) => 0,
                    (b'i' | b'n', Kind::Number) => self.number_cell(column, member.value)?,
                    _ => return None,
                };
                found += 1;
            }
            members.push((member.key, column));
        }
        self.released += self.records.len();
        self.records.clear();
        (found == columns.len()).then_some(())
    }
}

/// The rows of a block. A cell is numbered by its row times the width of a row
/// plus its column. A damaged block, or a number past the last cell, gives
/// nothing.
#[derive(Clone, Copy)]
pub struct Rows<'a> {
    kinds: &'a [u8],
    slots: &'a [u8],
    document: &'a str,
    decoded: &'a [u8],
}

impl<'a> Rows<'a> {
    pub fn new(block: &'a [u8], document: &'a str) -> Option<Self> {
        let rows = word(block, 0)? as usize;
        let length = word(block, 4)? as usize;
        let width = word(block, 8)? as usize;
        let rest = block.get(HEADER..)?;
        let kinds = rest.get(..width)?;
        let split = width.checked_add(rows.checked_mul(width)?.checked_mul(SLOT)?)?;
        (width > 0 && length == document.len()).then_some(())?;
        Some(Self {
            kinds,
            slots: rest.get(width..split)?,
            document,
            decoded: rest.get(split..)?,
        })
    }

    /// How many rows there are.
    #[allow(clippy::len_without_is_empty)] // there is always one
    pub fn len(&self) -> u64 {
        (self.slots.len() / SLOT / self.kinds.len()) as u64
    }

    /// The first cell of the row after the one that starts at `cell`.
    pub fn next(&self, cell: u64) -> u64 {
        cell.saturating_add(self.kinds.len() as u64)
    }

    fn cell(&self, cell: u64) -> Option<(u8, u64)> {
        let cell = usize::try_from(cell).ok()?;
        let at = cell.checked_mul(SLOT)?;
        let slot = self.slots.get(at..at.checked_add(SLOT)?)?;
        Some((
            self.kinds[cell % self.kinds.len()],
            u64::from_le_bytes(slot.try_into().ok()?),
        ))
    }

    pub fn kind(&self, cell: u64) -> Option<Kind> {
        let (kind, slot) = self.cell(cell)?;
        let nullable = kind & NULLABLE != 0;
        Some(match kind & !NULLABLE {
            b'b' if slot == NO_BOOLEAN => Kind::Null,
            b'b' if slot == 1 => Kind::True,
            b'b' => Kind::False,
            b'i' if nullable && slot == NO_INTEGER => Kind::Null,
            b'i' => Kind::Number,
            _ if slot == NO_TEXT => Kind::Null,
            b's' => Kind::String,
            _ => Kind::Number,
        })
    }

    /// The text of a string, or of a number that is not kept as an integer.
    pub fn text(&self, cell: u64) -> Option<&'a str> {
        let (kind, slot) = self.cell(cell)?;
        if !matches!(kind & !NULLABLE, b's' | b'n') {
            return None;
        }
        let (start, length) = (slot as u32 as usize, (slot >> 32) as usize);
        match start.checked_sub(self.document.len()) {
            Some(start) => {
                let text = self.decoded.get(start..start.checked_add(length)?)?;
                std::str::from_utf8(text).ok()
            }
            None => self.document.get(start..start.checked_add(length)?),
        }
    }

    pub fn integer(&self, cell: u64) -> Option<i64> {
        let (kind, slot) = self.cell(cell)?;
        (kind & !NULLABLE == b'i').then_some(slot as i64)
    }

    pub fn fits_range(&self, cell: u64, low: i64, high: u64) -> bool {
        self.integer(cell).is_some_and(|value| {
            value >= low && !u64::try_from(value).is_ok_and(|value| value > high)
        })
    }
}

#[cfg(test)]
#[path = "rows_tests.rs"]
mod tests;
