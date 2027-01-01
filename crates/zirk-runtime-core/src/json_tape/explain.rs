//! Why a value does not have the shape a generated codec expects, for the
//! answer to whoever sent the document. It runs only after
//! [`Tape::matches`] said no, so it may read the value again.

use super::{Kind, Shape, Tape};

/// More than this and the rest of a long list is not looked at.
const MOST_MISMATCHES: usize = 100;

/// One part of a document that is not what the class declares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mismatch {
    /// Where it is from the start of the document, such as `items[2].name`.
    pub path: String,
    /// `Required`, `Type` or `OneOf`.
    pub rule: &'static str,
    /// What it has to be. It never has the value that was sent.
    pub message: String,
}

struct Found(Vec<Mismatch>);

impl Found {
    fn add(&mut self, path: &str, rule: &'static str, message: impl Into<String>) {
        if !self.is_full() {
            self.0.push(Mismatch {
                path: path.to_owned(),
                rule,
                message: message.into(),
            });
        }
    }

    fn is_full(&self) -> bool {
        self.0.len() >= MOST_MISMATCHES
    }
}

fn member(path: &str, name: &str) -> String {
    // A line separates the parts of what generated code receives.
    let name = name.replace(char::is_control, "?");
    if path.is_empty() {
        name
    } else {
        format!("{path}.{name}")
    }
}

impl Tape<'_> {
    /// What of `node` does not have the shape that [`Tape::matches`] compared
    /// it with. A shape that starts with `=` is instead what the node has to
    /// be, in words, for what a shape cannot say. Empty when the node fits or
    /// is not of this document.
    pub fn explain(&self, node: u64, shape: &str) -> Vec<Mismatch> {
        let mut found = Found(Vec::new());
        let Some(path) = self.path_of(node) else {
            return found.0;
        };
        if let Some(message) = shape.strip_prefix('=') {
            found.add(&path, "Type", message);
            return found.0;
        }
        let mut shape = Shape {
            bytes: shape.as_bytes(),
        };
        // A malformed shape explains nothing more.
        let _ = self.differ(node, &mut shape, &path, &mut found);
        found.0
    }

    /// The same as text: three lines for each mismatch. Empty for none.
    pub fn explanation(&self, node: u64, shape: &str) -> String {
        self.explain(node, shape)
            .into_iter()
            .flat_map(|one| [one.path, one.rule.to_owned(), one.message])
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Where a node is from the start of its document.
    fn path_of(&self, node: u64) -> Option<String> {
        self.kind(node)?;
        self.path_in_order(node)
            .or_else(|| self.path_anywhere(node))
    }

    /// A document that was read has its values in order, so each step is the
    /// last child that starts before the node.
    fn path_in_order(&self, node: u64) -> Option<String> {
        let (mut at, mut path) = (0, String::new());
        while at != node {
            let (index, child) = self
                .children(at)
                .enumerate()
                .take_while(|&(_, child)| child <= node)
                .last()?;
            path = self.step(at, index, child, &path)?;
            at = child;
        }
        Some(path)
    }

    /// One that was made from a value can have them in another order.
    fn path_anywhere(&self, node: u64) -> Option<String> {
        let mut pending = vec![(0, String::new())];
        while let Some((at, path)) = pending.pop() {
            if at == node {
                return Some(path);
            }
            for (index, child) in self.children(at).enumerate() {
                pending.push((child, self.step(at, index, child, &path)?));
            }
        }
        None
    }

    fn step(&self, container: u64, index: usize, child: u64, path: &str) -> Option<String> {
        Some(match self.kind(container)? {
            Kind::Object => member(path, self.key(child)?),
            _ => format!("{path}[{index}]"),
        })
    }

    /// Reads one shape, as `fits` does, and adds what `node` has different.
    fn differ(
        &self,
        node: u64,
        shape: &mut Shape<'_>,
        path: &str,
        found: &mut Found,
    ) -> Option<()> {
        let start = shape.bytes;
        let fits = self.fits(Some(node), shape)?;
        if fits || found.is_full() {
            return Some(());
        }
        let kind = self.kind(node)?;
        let mut shape = Shape { bytes: start };
        let before = found.0.len();
        match shape.byte()? {
            b's' => found.add(path, "Type", "must be text"),
            b'b' => found.add(path, "Type", "must be true or false"),
            b'n' => found.add(path, "Type", "must be a number"),
            b'i' => found.add(path, "Type", "must be an integer"),
            b'?' => self.differ(node, &mut shape, path, found)?,
            b'[' if kind == Kind::Array => {
                for (index, child) in self.children(node).enumerate() {
                    let path = format!("{path}[{index}]");
                    let mut item = Shape { bytes: shape.bytes };
                    self.differ(child, &mut item, &path, found)?;
                    if found.is_full() {
                        break;
                    }
                }
            }
            b'm' if kind == Kind::Array => {
                for (index, child) in self.children(node).enumerate() {
                    let path = format!("{path}[{index}]");
                    if self.kind(child) != Some(Kind::Array) || self.length(child) != 2 {
                        found.add(&path, "Type", "must be a list of a key and its value");
                        continue;
                    }
                    let mut entry = Shape { bytes: shape.bytes };
                    for (index, part) in self.children(child).enumerate() {
                        self.differ(part, &mut entry, &format!("{path}[{index}]"), found)?;
                    }
                    if found.is_full() {
                        break;
                    }
                }
            }
            b'[' | b'm' => found.add(path, "Type", "must be a list"),
            b'e' if kind == Kind::String => {
                let names = shape.variants(|_| Some(()))?;
                found.add(path, "OneOf", one_of(&names));
            }
            b'e' => found.add(path, "Type", "must be text"),
            b'v' if kind == Kind::Object => self.differ_variant(node, &mut shape, path, found)?,
            b'{' if kind == Kind::Object => self.differ_members(node, &mut shape, path, found)?,
            b'v' | b'{' | b'o' => found.add(path, "Type", "must be an object"),
            _ => return None,
        }
        if found.0.len() == before {
            found.add(path, "Type", "does not have the expected form");
        }
        Some(())
    }

    /// The `$variant` and the `$payload` of an enum with payloads.
    fn differ_variant(
        &self,
        node: u64,
        shape: &mut Shape<'_>,
        path: &str,
        found: &mut Found,
    ) -> Option<()> {
        let (tag, payload) = (self.field(node, "$variant"), self.field(node, "$payload"));
        let tag_path = member(path, "$variant");
        if tag == 0 {
            found.add(&tag_path, "Required", "is required");
            return Some(());
        }
        if self.kind(tag) != Some(Kind::String) {
            found.add(&tag_path, "Type", "must be text");
            return Some(());
        }
        let mut chosen = None;
        let names = shape.variants(|shape| {
            let name = shape.last_name;
            if shape.rest.byte()? == b'1' {
                let members = shape.rest.bytes;
                self.members(None, &mut shape.rest, true)?;
                if self.text(tag).is_some_and(|text| text.as_bytes() == name) {
                    chosen = Some(members);
                }
            }
            Some(())
        })?;
        if !self.text(tag).is_some_and(|text| names.contains(&text)) {
            found.add(&tag_path, "OneOf", one_of(&names));
            return Some(());
        }
        let Some(members) = chosen else {
            return Some(());
        };
        let path = member(path, "$payload");
        match self.kind(payload) {
            _ if payload == 0 => found.add(&path, "Required", "is required"),
            Some(Kind::Object) => {
                self.differ_members(payload, &mut Shape { bytes: members }, &path, found)?;
            }
            _ => found.add(&path, "Type", "must be an object"),
        }
        Some(())
    }

    fn differ_members(
        &self,
        node: u64,
        shape: &mut Shape<'_>,
        path: &str,
        found: &mut Found,
    ) -> Option<()> {
        for _ in 0..shape.number(b';')? {
            let is_required = shape.byte()? == b'!';
            let name = std::str::from_utf8(shape.name()?).ok()?;
            let path = member(path, name);
            match self.field(node, name) {
                0 => {
                    self.fits(None, shape)?;
                    if is_required {
                        found.add(&path, "Required", "is required");
                    }
                }
                field => self.differ(field, shape, &path, found)?,
            }
        }
        Some(())
    }
}

fn one_of(names: &[&str]) -> String {
    format!("must be one of: {}", names.join(", "))
}

/// A variant whose name was just read.
struct Variant<'a, 's> {
    last_name: &'s [u8],
    rest: &'a mut Shape<'s>,
}

impl<'s> Shape<'s> {
    /// Reads a list of variants and returns their names. `after` reads what
    /// follows each name.
    fn variants(
        &mut self,
        mut after: impl FnMut(&mut Variant<'_, 's>) -> Option<()>,
    ) -> Option<Vec<&'s str>> {
        let mut names = Vec::new();
        for _ in 0..self.number(b';')? {
            let last_name = self.name()?;
            names.push(std::str::from_utf8(last_name).ok()?);
            after(&mut Variant {
                last_name,
                rest: self,
            })?;
        }
        Some(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json_tape::{from_value, read};

    /// Each mismatch as `path rule message`.
    fn explained(document: &str, shape: &str) -> Vec<String> {
        let show = |tape: Tape<'_>| {
            assert!(!tape.matches(0, shape), "{document}");
            tape.explain(0, shape)
                .into_iter()
                .map(|one| format!("{} {} {}", one.path, one.rule, one.message))
                .collect::<Vec<_>>()
        };
        let block = read(document).expect("valid JSON").into_bytes();
        let of_text = show(Tape::new(&block, document).expect("whole block"));
        let value = serde_json::from_str(document).expect("valid JSON");
        let block = from_value(&value).expect("representable");
        let of_value = show(Tape::new(&block, "").expect("whole block"));
        assert_eq!(of_text, of_value, "{document}");
        of_text
    }

    #[test]
    fn every_wrong_field_is_named() {
        let shape = "{5;!4:names!3:agei~4:tags[s!2:ok?b!5:priceo";
        assert_eq!(
            explained(
                r#"{"name":7,"tags":["a",1,"b",null],"ok":"yes","price":[]}"#,
                shape
            ),
            [
                "name Type must be text",
                "age Required is required",
                "tags[1] Type must be text",
                "tags[3] Type must be text",
                "ok Type must be true or false",
                "price Type must be an object",
            ]
        );
        assert_eq!(explained("[]", shape), [" Type must be an object"]);
    }

    #[test]
    fn enums_and_maps_are_named() {
        assert_eq!(
            explained(r#"{"a":"Blue"}"#, "{1;!1:ae2;3:Red5:Green"),
            ["a OneOf must be one of: Red, Green"]
        );
        assert_eq!(
            explained(r#"[["a",1],["b","c"],3]"#, "msi"),
            [
                "[1][1] Type must be an integer",
                "[2] Type must be a list of a key and its value"
            ]
        );
        let shape = "v2;4:None06:Circle12;!1:rn!1:xi";
        for (document, expected) in [
            (r#"{}"#, "$variant Required is required"),
            (
                r#"{"$variant":"Square"}"#,
                "$variant OneOf must be one of: None, Circle",
            ),
            (r#"{"$variant":"Circle"}"#, "$payload Required is required"),
            (
                r#"{"$variant":"Circle","$payload":{"r":"1","x":1}}"#,
                "$payload.r Type must be a number",
            ),
            (
                r#"{"$variant":"None","other":1}"#,
                " Type does not have the expected form",
            ),
        ] {
            assert_eq!(explained(document, shape), [expected], "{document}");
        }
    }

    #[test]
    fn a_node_inside_the_document_has_its_whole_path() {
        let document = r#"{"a":1,"items":[{"n":1},{"n":{"z":"x"}}]}"#;
        let block = read(document).expect("valid JSON").into_bytes();
        let tape = Tape::new(&block, document).expect("whole block");
        let items = tape.field(0, "items");
        let inner = tape.field(tape.next(tape.child(items)), "n");
        assert_eq!(
            tape.explanation(inner, "{1;!1:zi"),
            "items[1].n.z\nType\nmust be an integer"
        );
        assert_eq!(
            tape.explanation(inner, "=must fit"),
            "items[1].n\nType\nmust fit"
        );
        assert_eq!(tape.explanation(999, "s"), "");
    }

    #[test]
    fn a_long_list_stops_being_explained() {
        let document = format!("[{}0]", "0,".repeat(5_000));
        assert_eq!(explained(&document, "[s").len(), MOST_MISMATCHES);
    }
}
