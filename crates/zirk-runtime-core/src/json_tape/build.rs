//! Indexing a value that already is in memory, part by part.

use super::{Kind, LINEAR_KEYS, MAX_NODES, Record, Records};

/// What a value left behind for the next one is dropped above this size.
const KEPT_BYTES: usize = 64 * 1024;

/// Makes the block of a value from its parts, in document order. It can be
/// used again after [`Builder::finish`], which saves asking for memory for
/// each of many small values.
pub struct Builder {
    records: Records,
    text: String,
    /// The open containers and the last child of each, or zero.
    open: Vec<(usize, usize)>,
    key: (u32, u32),
    failed: bool,
}

impl Default for Builder {
    fn default() -> Self {
        Self {
            records: Records::together(),
            text: String::new(),
            open: Vec::new(),
            key: (0, 0),
            failed: false,
        }
    }
}

impl Builder {
    fn keep(&mut self, text: &str) -> (u32, u32) {
        let place = (u32::try_from(self.text.len()), u32::try_from(text.len()));
        let (Ok(start), Ok(length)) = place else {
            self.failed = true;
            return (0, 0);
        };
        self.text.push_str(text);
        (start, length)
    }

    fn push(&mut self, kind: Kind, value: (u32, u32)) {
        let node = self.records.len();
        if self.failed || node >= MAX_NODES || (node > 0 && self.open.is_empty()) {
            self.failed = true;
            return;
        }
        if let Some((container, last)) = self.open.last_mut() {
            let (first, count) = self.records.get(*container).value;
            let first = if *last == 0 { node as u32 } else { first };
            self.records.set_value(*container, (first, count + 1));
            if *last != 0 {
                self.records.set_next(*last, node);
            }
            *last = node;
        }
        self.records.push(Record {
            kind,
            key: std::mem::take(&mut self.key),
            value,
            next: 0,
        });
    }

    pub fn null(&mut self) {
        self.push(Kind::Null, (0, 0));
    }

    pub fn boolean(&mut self, value: bool) {
        self.push(if value { Kind::True } else { Kind::False }, (0, 0));
    }

    /// `token` is a JSON number.
    pub fn number(&mut self, token: &str) {
        let token = self.keep(token);
        self.push(Kind::Number, token);
    }

    pub fn string(&mut self, text: &str) {
        let text = self.keep(text);
        self.push(Kind::String, text);
    }

    pub fn open(&mut self, is_object: bool) {
        let kind = if is_object { Kind::Object } else { Kind::Array };
        let node = self.records.len();
        self.push(kind, (0, 0));
        self.open.push((node, 0));
    }

    /// The name of the member that comes next.
    pub fn key(&mut self, name: &str) {
        self.key = self.keep(name);
    }

    pub fn close(&mut self) {
        self.open.pop();
    }

    /// Whether a member of the innermost open object, which has no more than a
    /// few, already has this name. `None` when it has too many to look.
    pub fn has_key(&self, name: &str) -> Option<bool> {
        let &(container, last) = self.open.last()?;
        if last == 0 {
            return Some(false);
        }
        let (first, count) = self.records.get(container).value;
        if count as usize > LINEAR_KEYS {
            return None;
        }
        let mut member = first as usize;
        loop {
            let record = self.records.get(member);
            let (start, length) = record.key;
            let start = start as usize;
            if self.text.as_bytes().get(start..start + length as usize)? == name.as_bytes() {
                return Some(true);
            }
            match record.next {
                0 => return Some(false),
                next => member = next as usize,
            }
        }
    }

    /// Hands over the block, unless it would be too large or a part was
    /// missing, and gets ready for another value.
    pub fn finish<R>(&mut self, take: impl FnOnce(&[u8]) -> R) -> Option<R> {
        let good = !self.failed && self.open.is_empty() && self.records.len() > 0;
        let result = good.then(|| self.records.finish(0)).flatten().map(|()| {
            let block = &mut self.records.pages[0];
            block.extend_from_slice(self.text.as_bytes());
            take(block)
        });
        self.clear();
        result
    }

    /// Forgets an unfinished value.
    pub fn clear(&mut self) {
        if self.records.pages[0].capacity() > KEPT_BYTES || self.text.capacity() > KEPT_BYTES {
            *self = Self::default();
        }
        self.records.clear();
        self.text.clear();
        self.open.clear();
        self.key = (0, 0);
        self.failed = false;
    }

    fn value(&mut self, value: &serde_json::Value) {
        use serde_json::Value;
        match value {
            Value::Null => self.null(),
            Value::Bool(value) => self.boolean(*value),
            Value::Number(number) => self.number(number.as_str()),
            Value::String(text) => self.string(text),
            Value::Array(items) => {
                self.open(false);
                items.iter().for_each(|item| self.value(item));
                self.close();
            }
            Value::Object(members) => {
                self.open(true);
                for (name, member) in members {
                    self.key(name);
                    self.value(member);
                }
                self.close();
            }
        }
    }
}

/// Indexes a value that already is a tree.
pub fn from_value(value: &serde_json::Value) -> Option<Vec<u8>> {
    let mut builder = Builder::default();
    builder.value(value);
    builder.finish(<[u8]>::to_vec)
}

#[cfg(test)]
mod tests {
    use super::super::Tape;
    use super::*;
    use serde_json::json;

    fn read(block: &[u8]) -> Option<serde_json::Value> {
        Tape::new(block, "")?.value(0)
    }

    #[test]
    fn a_builder_is_ready_again_after_each_value() {
        let mut builder = Builder::default();
        for value in [
            json!({"a": [1, {"b": null}, []], "c": {}, "d": "text"}),
            json!([[[true]], false, "", {"": ""}]),
            json!("x".repeat(KEPT_BYTES * 2)),
            json!(7),
        ] {
            builder.value(&value);
            assert_eq!(builder.finish(read), Some(Some(value)));
        }
    }

    #[test]
    fn unfinished_and_oversized_values_are_refused() {
        let mut builder = Builder::default();
        assert_eq!(builder.finish(read), None);
        builder.open(true);
        assert_eq!(builder.finish(read), None);
        builder.null();
        builder.null();
        assert_eq!(builder.finish(read), None);
        for (length, fits) in [(MAX_NODES - 1, true), (MAX_NODES, false)] {
            builder.open(false);
            (0..length).for_each(|_| builder.null());
            builder.close();
            assert_eq!(builder.finish(|_| ()).is_some(), fits);
        }
    }

    #[test]
    fn repeated_names_are_seen_in_the_object_that_is_open() {
        let mut builder = Builder::default();
        builder.open(true);
        assert_eq!(builder.has_key("a"), Some(false));
        builder.key("a");
        builder.open(true);
        assert_eq!(builder.has_key("a"), Some(false));
        builder.key("b");
        builder.null();
        assert_eq!(builder.has_key("b"), Some(true));
        builder.close();
        assert_eq!(builder.has_key("a"), Some(true));
        assert_eq!(builder.has_key("b"), Some(false));
        for index in 0..LINEAR_KEYS {
            builder.key(&index.to_string());
            builder.null();
        }
        assert_eq!(builder.has_key("a"), None);
    }
}
