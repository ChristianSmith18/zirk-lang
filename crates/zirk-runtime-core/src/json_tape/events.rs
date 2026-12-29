//! Reading a document as a sequence of its parts, for building a tree of
//! values without an index or another tree in between.

use super::{JsonLimits, LINEAR_KEYS, Reader};
use std::collections::HashSet;

/// Receives the parts of a document in postfix order: the values of a
/// container come before the container. What it received must be thrown away
/// if the document turns out to be refused.
pub trait Events {
    fn null(&mut self);
    fn boolean(&mut self, value: bool);
    /// A number as the document spells it.
    fn number(&mut self, token: &str);
    fn string(&mut self, text: &str);
    /// The name of the member whose value comes next, as the document has it.
    fn key(&mut self, name: &str);
    /// The last `length` values are the items of an array.
    fn array(&mut self, length: usize);
    /// The last `length` keys and values are the members of an object.
    fn object(&mut self, length: usize);
}

/// Checks a document of at most `most_values` values while it reports its
/// parts. `None` when it is refused.
pub fn events(
    document: &str,
    limits: JsonLimits,
    most_values: usize,
    events: &mut impl Events,
) -> Option<()> {
    crate::json::validate_limits(limits).ok()?;
    let mut reader = Reader::new(document, limits)?;
    let mut parts = Parts {
        reader: &mut reader,
        events,
        left: most_values,
        keys: Vec::new(),
    };
    parts.value(0)?;
    reader.whitespace();
    (reader.at == reader.bytes.len()).then_some(())
}

struct Parts<'a, 'd, E> {
    reader: &'a mut Reader<'d>,
    events: &'a mut E,
    left: usize,
    /// The names read so far in every open object.
    keys: Vec<(u32, u32)>,
}

impl<E: Events> Parts<'_, '_, E> {
    fn value(&mut self, depth: usize) -> Option<()> {
        if depth > self.reader.limits.max_nesting_depth {
            return None;
        }
        self.left = self.left.checked_sub(1)?;
        self.reader.whitespace();
        match self.reader.bytes.get(self.reader.at)? {
            b'"' => {
                let kept = self.reader.decoded.len();
                let text = self.reader.string()?;
                self.events.string(self.reader.text(text));
                self.reader.decoded.truncate(kept);
            }
            b'{' => self.object(depth + 1)?,
            b'[' => self.array(depth + 1)?,
            b't' => {
                self.reader.literal("true")?;
                self.events.boolean(true);
            }
            b'f' => {
                self.reader.literal("false")?;
                self.events.boolean(false);
            }
            b'n' => {
                self.reader.literal("null")?;
                self.events.null();
            }
            _ => {
                let number = self.reader.number()?;
                self.events.number(self.reader.text(number));
            }
        }
        Some(())
    }

    /// Enters a container. `true` when it is empty, and then it was left.
    fn enter(&mut self, close: u8) -> bool {
        self.reader.at += 1;
        self.reader.whitespace();
        let empty = self.reader.bytes.get(self.reader.at) == Some(&close);
        self.reader.at += usize::from(empty);
        empty
    }

    /// Passes what follows an item. `true` when the container ended.
    fn ended(&mut self, close: u8) -> Option<bool> {
        self.reader.whitespace();
        let byte = *self.reader.bytes.get(self.reader.at)?;
        self.reader.at += 1;
        match byte {
            b',' => Some(false),
            _ => (byte == close).then_some(true),
        }
    }

    fn array(&mut self, inside: usize) -> Option<()> {
        let mut length = 0;
        if !self.enter(b']') {
            loop {
                if length >= self.reader.limits.max_container_items {
                    return None;
                }
                length += 1;
                self.value(inside)?;
                if self.ended(b']')? {
                    break;
                }
            }
        }
        self.events.array(length);
        Some(())
    }

    fn object(&mut self, inside: usize) -> Option<()> {
        let kept = self.reader.decoded.len();
        let first = self.keys.len();
        // The names so far, once there are many.
        let mut seen: Option<HashSet<String>> = None;
        if !self.enter(b'}') {
            loop {
                let length = self.keys.len() - first;
                if length >= self.reader.limits.max_container_items {
                    return None;
                }
                self.reader.whitespace();
                let key = self.reader.string()?;
                let name = self.reader.text(key);
                let keys = &self.keys[first..];
                let repeated = match &mut seen {
                    Some(seen) => !seen.insert(name.to_owned()),
                    None => keys.iter().any(|&key| self.reader.text(key) == name),
                };
                if repeated {
                    return None;
                }
                if seen.is_none() && length == LINEAR_KEYS {
                    let names = keys.iter().map(|&key| self.reader.text(key).to_owned());
                    seen = Some(names.chain([name.to_owned()]).collect());
                }
                self.events.key(name);
                self.keys.push(key);
                self.reader.whitespace();
                if self.reader.bytes.get(self.reader.at) != Some(&b':') {
                    return None;
                }
                self.reader.at += 1;
                self.value(inside)?;
                if self.ended(b'}')? {
                    break;
                }
            }
        }
        let length = self.keys.len() - first;
        self.keys.truncate(first);
        self.reader.decoded.truncate(kept);
        self.events.object(length);
        Some(())
    }
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
