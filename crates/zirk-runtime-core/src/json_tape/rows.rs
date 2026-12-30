//! Objects of one class, read as a table.
//!
//! The class says which members matter and what each is, so a row holds only
//! its values, in eight bytes each: no names, links or types. Whole documents
//! are still checked by the same reader before any row is used.
//!
//! Only documents where every value is what the class declares become rows.
//! [`read_rows`] refuses everything else, valid or not, and the caller reads it
//! again as an ordinary tape, which tells what is wrong and where.
//!
//! A shape is written as for [`super::Tape::matches`], with these differences:
//! an integer is `i` or `u` and its size in bytes, and a class is always written
//! out. Maps, enums with payloads and optional members have no rows.
//!
//! A block has this layout, with little-endian numbers:
//!
//! ```text
//! rows: u32, document length: u32, width: u32, other cells: u32,
//! cells: u64 * width * rows, other cells: u64 * n, text: rest
//! ```
//!
//! What does not fit in one cell is among the other cells, and its own cell has
//! its number there with [`OTHER`] added: an object is its row, and a list is
//! its length and then its items. An item that is an object is its row, unless
//! it may be null. Whoever reads a cell knows from the class what it is.

use super::{Kind, Reader, Shape, number_fits, word};
use crate::json::JsonLimits;

const HEADER: usize = 16;
const CELL: usize = 8;
/// Set in the number of a cell that is not of a row of the document itself.
const OTHER: u64 = 1 << 63;
/// Where a null is, by type.
const NO_VALUE: u64 = u64::MAX;
const NO_INTEGER: u64 = i64::MIN as u64;
const NO_BOOLEAN: u64 = 2;
/// More than a class will declare.
const MOST_COLUMNS: usize = 256;
/// More than classes will nest, and less than the default limit for documents.
const MOST_LEVELS: usize = 32;
const PAGE_BYTES: usize = 1 << 19;

struct Value<'a> {
    kind: ValueKind<'a>,
    nullable: bool,
}

enum ValueKind<'a> {
    Text,
    /// One of these names.
    Name(Vec<&'a [u8]>),
    Boolean,
    Number,
    Signed(i64),
    Unsigned(u64),
    List(Box<Value<'a>>),
    /// An object of the class with this number.
    Object(usize),
}

/// The members of a class.
type Class<'a> = Vec<(&'a [u8], Value<'a>)>;

/// Reads a class into `classes` and gives its number.
fn class<'a>(shape: &mut Shape<'a>, classes: &mut Vec<Class<'a>>, levels: usize) -> Option<usize> {
    let count = shape.number(b';')?;
    if count == 0 || count > MOST_COLUMNS {
        return None;
    }
    let mut members = Vec::with_capacity(count);
    for _ in 0..count {
        if shape.byte()? != b'!' {
            return None;
        }
        members.push((shape.name()?, value(shape, classes, levels)?));
    }
    classes.push(members);
    Some(classes.len() - 1)
}

fn value<'a>(
    shape: &mut Shape<'a>,
    classes: &mut Vec<Class<'a>>,
    levels: usize,
) -> Option<Value<'a>> {
    let levels = levels.checked_sub(1)?;
    let mut kind = shape.byte()?;
    let nullable = kind == b'?';
    if nullable {
        kind = shape.byte()?;
    }
    let kind = match kind {
        b's' => ValueKind::Text,
        b'e' => {
            let count = shape.number(b';')?;
            ValueKind::Name((0..count).map(|_| shape.name()).collect::<Option<_>>()?)
        }
        b'b' => ValueKind::Boolean,
        b'n' => ValueKind::Number,
        b'i' => ValueKind::Signed(i64::MAX >> (64 - bits(shape)?)),
        b'u' => ValueKind::Unsigned(u64::MAX >> (64 - bits(shape)?)),
        b'[' => ValueKind::List(Box::new(value(shape, classes, levels)?)),
        b'{' => ValueKind::Object(class(shape, classes, levels)?),
        _ => return None,
    };
    Some(Value { kind, nullable })
}

fn bits(shape: &mut Shape<'_>) -> Option<u32> {
    match shape.byte()? {
        bytes @ (b'1' | b'2' | b'4' | b'8') => Some(8 * u32::from(bytes - b'0')),
        _ => None,
    }
}

fn pack((start, length): (u32, u32)) -> u64 {
    u64::from(start) | u64::from(length) << 32
}

/// The value of a number written only with digits.
fn magnitude(digits: &[u8]) -> Option<u64> {
    if digits.len() > 19 {
        return std::str::from_utf8(digits).ok()?.parse().ok();
    }
    let mut value = 0_u64;
    for digit in digits {
        let digit = digit.wrapping_sub(b'0');
        if digit > 9 {
            return None;
        }
        value = value * 10 + u64::from(digit);
    }
    Some(value)
}

impl Value<'_> {
    fn null(&self) -> Option<u64> {
        self.nullable.then_some(match self.kind {
            ValueKind::Signed(_) | ValueKind::Unsigned(_) => NO_INTEGER,
            ValueKind::Boolean => NO_BOOLEAN,
            _ => NO_VALUE,
        })
    }

    /// The cell of an integer. A negative zero has none, since an unsigned type
    /// refuses it and a cell could not tell.
    fn integer(&self, token: &str) -> Option<u64> {
        let value = match (&self.kind, token.as_bytes()) {
            (ValueKind::Signed(most), [b'-', digits @ ..]) => {
                let value = 0_i64.checked_sub_unsigned(magnitude(digits)?)?;
                (value < 0 && value >= -most - 1).then_some(value as u64)?
            }
            (ValueKind::Signed(most), digits) => {
                magnitude(digits).filter(|&value| value <= *most as u64)?
            }
            (ValueKind::Unsigned(most), digits) => {
                magnitude(digits).filter(|value| value <= most)?
            }
            _ => return None,
        };
        (!self.nullable || value != NO_INTEGER).then_some(value)
    }
}

/// Cells in parts, so that adding one never moves many.
#[derive(Default)]
struct Cells {
    pages: Vec<Vec<u8>>,
}

impl Cells {
    /// How many there are.
    fn len(&self) -> usize {
        match self.pages.split_last() {
            Some((last, full)) => (full.len() * PAGE_BYTES + last.len()) / CELL,
            None => 0,
        }
    }

    fn push(&mut self, cell: u64) {
        match self.pages.last_mut() {
            Some(page) if page.len() < PAGE_BYTES => page.extend_from_slice(&cell.to_le_bytes()),
            last => {
                // The only page of a small document grows as needed.
                let mut page = match last {
                    Some(_) => Vec::with_capacity(PAGE_BYTES),
                    None => Vec::new(),
                };
                page.extend_from_slice(&cell.to_le_bytes());
                self.pages.push(page);
            }
        }
    }

    fn extend(&mut self, cells: &[u64]) {
        match self.pages.last_mut() {
            Some(page) if page.len() + cells.len() * CELL <= PAGE_BYTES => {
                for cell in cells {
                    page.extend_from_slice(&cell.to_le_bytes());
                }
            }
            _ => {
                for &cell in cells {
                    self.push(cell);
                }
            }
        }
    }

    fn truncate(&mut self, count: usize) {
        let bytes = count * CELL;
        self.pages.truncate(bytes.div_ceil(PAGE_BYTES));
        if let Some((last, full)) = self.pages.split_last_mut() {
            last.truncate(bytes - full.len() * PAGE_BYTES);
        }
    }
}

/// The rows of a document, still in the parts they were made in.
pub struct RowsBlock {
    start: Vec<u8>,
    rows: Cells,
    others: Cells,
    decoded: String,
}

impl RowsBlock {
    #[allow(clippy::len_without_is_empty)] // it always has a header
    pub fn len(&self) -> usize {
        self.start.len() + (self.rows.len() + self.others.len()) * CELL + self.decoded.len()
    }

    /// Hands over the bytes in order, and releases each part after it.
    pub fn write(self, mut write: impl FnMut(&[u8])) {
        write(&self.start);
        for page in self.rows.pages.into_iter().chain(self.others.pages) {
            write(&page);
        }
        write(self.decoded.as_bytes());
    }
}

/// Reads a document that is an array of objects of the class `shape`, or only
/// one of them, under the given limits or else the default ones. `None` when it
/// is anything else, or when the class has no rows.
pub fn read_rows(
    document: &str,
    shape: &str,
    single: bool,
    limits: Option<JsonLimits>,
) -> Option<RowsBlock> {
    let mut classes = Vec::new();
    let mut shape = Shape {
        bytes: shape.as_bytes(),
    };
    if shape.byte()? != b'{' {
        return None;
    }
    let root = class(&mut shape, &mut classes, MOST_LEVELS)?;
    if !shape.bytes.is_empty() {
        return None;
    }
    let width = classes[root].len();

    let mut reader = Reader::new(document, limits.unwrap_or_default())?;
    if let Some(limits) = limits {
        crate::json::validate_limits(limits).ok()?;
        reader.most_nodes = usize::MAX;
        reader.most_open = usize::MAX;
    }
    let mut table = Table {
        members: classes.iter().map(|_| Vec::new()).collect(),
        classes: &classes,
        open_cells: Vec::new(),
        others: Cells::default(),
    };
    let mut rows = Cells::default();
    reader.whitespace();
    if single {
        reader.row(&mut table, root, 0)?;
        rows.extend(&table.open_cells);
        if reader.released > reader.most_nodes {
            return None;
        }
    } else {
        let mut count = 0_usize;
        reader.expect(b'[')?;
        reader.released = 1;
        loop {
            if count >= reader.limits.max_container_items {
                return None;
            }
            count += 1;
            reader.whitespace();
            reader.row(&mut table, root, 1)?;
            rows.extend(&table.open_cells);
            table.open_cells.clear();
            if reader.released > reader.most_nodes {
                return None;
            }
            reader.whitespace();
            match reader.bytes.get(reader.at)? {
                b',' => reader.at += 1,
                b']' => break,
                _ => return None,
            }
        }
        reader.at += 1;
    }
    reader.whitespace();
    if reader.at != reader.bytes.len() {
        return None;
    }

    let mut start = Vec::with_capacity(HEADER);
    for number in [
        rows.len() / width,
        document.len(),
        width,
        table.others.len(),
    ] {
        start.extend_from_slice(&u32::try_from(number).ok()?.to_le_bytes());
    }
    Some(RowsBlock {
        start,
        rows,
        others: table.others,
        decoded: reader.decoded,
    })
}

/// A member in the order the document has them: its name there, and its column
/// if the class declares it.
type Member = ((u32, u32), Option<usize>);

/// What is known while a document is read.
struct Table<'a> {
    classes: &'a [Class<'a>],
    /// The members that the last object of each class had.
    members: Vec<Vec<Member>>,
    /// The cells of the objects and lists that did not end yet.
    open_cells: Vec<u64>,
    others: Cells,
}

impl Table<'_> {
    /// Moves the open cells after `start` to the others and gives the cell that
    /// stands for them.
    fn close(&mut self, start: usize) -> u64 {
        let at = self.others.len() as u64 | OTHER;
        self.others.extend(&self.open_cells[start..]);
        self.open_cells.truncate(start);
        at
    }
}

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

    /// Reads an object of a class, inside `open` others, and adds its row to
    /// the open cells.
    fn row(&mut self, table: &mut Table<'_>, class: usize, open: usize) -> Option<()> {
        // An empty object could be this deep. It is no row anyway.
        if open + 1 > self.limits.max_nesting_depth {
            return None;
        }
        let (at, decoded, released) = (self.at, self.decoded.len(), self.released);
        let (start, others) = (table.open_cells.len(), table.others.len());
        // A class does not contain itself, so nothing else uses these.
        let mut members = std::mem::take(&mut table.members[class]);
        if !self.known_row(table, class, &members, open)? {
            self.at = at;
            self.released = released;
            self.forget(decoded);
            self.learn(&table.classes[class], &mut members, open)?;
            self.at = at;
            self.forget(decoded);
            table.open_cells.truncate(start);
            table.others.truncate(others);
            self.known_row(table, class, &members, open)?
                .then_some(())?;
        }
        table.members[class] = members;
        Some(())
    }

    /// Reads an object that has the same names as an earlier one, in the same
    /// order. Tells whether it has. `None` when a value does not fit.
    fn known_row(
        &mut self,
        table: &mut Table<'_>,
        class: usize,
        members: &[Member],
        open: usize,
    ) -> Option<bool> {
        self.expect(b'{')?;
        let start = table.open_cells.len();
        let columns = &table.classes[class];
        table.open_cells.resize(start + columns.len(), 0);
        for (index, &((name, length), column)) in members.iter().enumerate() {
            self.whitespace();
            // The name with its quotes, which it has in the document.
            let name = &self.bytes[name as usize - 1..name as usize + length as usize + 1];
            if !self.bytes[self.at..].starts_with(name) {
                return Some(false);
            }
            self.at += name.len();
            self.expect(b':')?;
            if let Some(column) = column {
                self.whitespace();
                let cell = self.cell(table, &columns[column].1, open + 1)?;
                table.open_cells[start + column] = cell;
            } else {
                let decoded = self.decoded.len();
                self.value((0, 0), open + 1)?;
                self.released += self.records.len();
                self.forget(decoded);
            }
            self.whitespace();
            match self.bytes.get(self.at)? {
                b',' if index + 1 < members.len() => self.at += 1,
                b'}' if index + 1 == members.len() => {
                    self.at += 1;
                    self.released += 1;
                    return Some(true);
                }
                b',' | b'}' => return Some(false),
                _ => return None,
            }
        }
        // No other object was read before.
        Some(false)
    }

    /// Reads a value inside `open` containers and gives its cell.
    fn cell(&mut self, table: &mut Table<'_>, value: &Value<'_>, open: usize) -> Option<u64> {
        self.released += 1;
        if self.bytes.get(self.at) == Some(&b'n') {
            self.literal("null")?;
            return value.null();
        }
        Some(match &value.kind {
            ValueKind::Text => pack(self.string()?),
            ValueKind::Name(names) => {
                let text = self.string()?;
                names.contains(&self.text(text).as_bytes()).then_some(())?;
                pack(text)
            }
            ValueKind::Boolean if self.bytes.get(self.at) == Some(&b't') => {
                self.literal("true")?;
                1
            }
            ValueKind::Boolean => {
                self.literal("false")?;
                0
            }
            ValueKind::Number => {
                let token = self.number()?;
                number_fits(self.text(token), false).then(|| pack(token))?
            }
            ValueKind::Signed(_) | ValueKind::Unsigned(_) => {
                let token = self.number()?;
                value.integer(self.text(token))?
            }
            ValueKind::Object(class) => {
                self.released -= 1;
                let start = table.open_cells.len();
                self.row(table, *class, open)?;
                table.close(start)
            }
            ValueKind::List(item) => {
                let start = table.open_cells.len();
                table.open_cells.push(0);
                table.open_cells[start] = self.items(table, item, open)?;
                table.close(start)
            }
        })
    }

    /// Adds the items of a list to the open cells, and tells how many it has.
    fn items(&mut self, table: &mut Table<'_>, item: &Value<'_>, open: usize) -> Option<u64> {
        if open + 1 > self.limits.max_nesting_depth {
            return None;
        }
        self.expect(b'[')?;
        self.whitespace();
        if self.bytes.get(self.at) == Some(&b']') {
            self.at += 1;
            return Some(0);
        }
        let mut count = 0;
        loop {
            if count >= self.limits.max_container_items {
                return None;
            }
            count += 1;
            self.whitespace();
            match item.kind {
                ValueKind::Object(class) if !item.nullable => self.row(table, class, open + 1)?,
                _ => {
                    let cell = self.cell(table, item, open + 1)?;
                    table.open_cells.push(cell);
                }
            }
            self.whitespace();
            match self.bytes.get(self.at)? {
                b',' => self.at += 1,
                b']' => {
                    self.at += 1;
                    return Some(count as u64);
                }
                _ => return None,
            }
        }
    }

    /// Reads an object as an ordinary one, and learns the order of its members.
    fn learn(&mut self, class: &Class<'_>, members: &mut Vec<Member>, open: usize) -> Option<()> {
        members.clear();
        let node = self.value((0, 0), open)?;
        if self.records.get(node).kind != Kind::Object {
            return None;
        }
        let mut found = 0;
        for member in self.members(node) {
            // A name that was written with escapes, or not in normal form.
            if member.key.0 as usize >= self.bytes.len() {
                return None;
            }
            let name = self.text(member.key).as_bytes();
            let column = class.iter().position(|&(column, _)| column == name);
            found += usize::from(column.is_some());
            members.push((member.key, column));
        }
        (found == class.len()).then_some(())
    }
}

/// The rows of a block. A cell is numbered by its row times the width of a row
/// plus its column. A damaged block, or a number past the last cell, gives
/// nothing.
#[derive(Clone, Copy)]
pub struct Rows<'a> {
    width: usize,
    /// How many cells the rows have.
    own: usize,
    cells: &'a [u8],
    document: &'a str,
    decoded: &'a [u8],
}

impl<'a> Rows<'a> {
    #[inline]
    pub fn new(block: &'a [u8], document: &'a str) -> Option<Self> {
        let width = word(block, 8)? as usize;
        let own = (word(block, 0)? as usize).checked_mul(width)?;
        let bytes = own
            .checked_add(word(block, 12)? as usize)?
            .checked_mul(CELL)?;
        let (cells, decoded) = block.get(HEADER..)?.split_at_checked(bytes)?;
        (width > 0 && word(block, 4)? as usize == document.len()).then_some(Self {
            width,
            own,
            cells,
            document,
            decoded,
        })
    }

    /// How many rows there are.
    #[allow(clippy::len_without_is_empty)] // there is always one
    pub fn len(&self) -> u64 {
        (self.own / self.width) as u64
    }

    /// The first cell of the row after the one that starts at `cell`.
    pub fn next(&self, cell: u64) -> u64 {
        cell.saturating_add(self.width as u64)
    }

    /// What a cell has: an integer, a Boolean, or the number of another cell.
    #[inline]
    pub fn cell(&self, cell: u64) -> Option<u64> {
        let at = match cell & OTHER {
            0 => usize::try_from(cell).ok().filter(|&at| at < self.own)?,
            _ => usize::try_from(cell ^ OTHER).ok()?.checked_add(self.own)?,
        };
        let at = at.checked_mul(CELL)?;
        let cell = self.cells.get(at..at.checked_add(CELL)?)?;
        Some(u64::from_le_bytes(cell.try_into().ok()?))
    }

    /// The text of a string, or of a number that is not an integer. It means
    /// nothing for another cell.
    #[inline]
    pub fn text(&self, cell: u64) -> Option<&'a str> {
        let place = self.cell(cell)?;
        let (start, length) = (place as u32 as usize, (place >> 32) as usize);
        match start.checked_sub(self.document.len()) {
            Some(start) => {
                let text = self.decoded.get(start..start.checked_add(length)?)?;
                std::str::from_utf8(text).ok()
            }
            None => self.document.get(start..start.checked_add(length)?),
        }
    }
}

#[cfg(test)]
#[path = "rows_tests.rs"]
mod tests;
