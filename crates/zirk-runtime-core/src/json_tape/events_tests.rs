use super::super::tests::Random;
use super::super::{Block, Tape, read_with_limits};
use super::*;
use crate::json::{parse_validated_document, validate_document_with_limits};
use serde_json::Value;

/// Builds the ordinary tree.
#[derive(Default)]
struct Tree {
    values: Vec<Value>,
    keys: Vec<String>,
}

impl Events for Tree {
    fn null(&mut self) {
        self.values.push(Value::Null);
    }
    fn boolean(&mut self, value: bool) {
        self.values.push(value.into());
    }
    fn number(&mut self, token: &str) {
        self.values.push(serde_json::from_str(token).unwrap());
    }
    fn string(&mut self, text: &str) {
        self.values.push(text.into());
    }
    fn key(&mut self, name: &str) {
        self.keys.push(name.to_owned());
    }
    fn array(&mut self, length: usize) {
        let items = self.values.split_off(self.values.len() - length);
        self.values.push(items.into());
    }
    fn object(&mut self, length: usize) {
        let values = self.values.split_off(self.values.len() - length);
        let keys = self.keys.split_off(self.keys.len() - length);
        self.values
            .push(Value::Object(keys.into_iter().zip(values).collect()));
    }
}

fn count(value: &Value) -> usize {
    1 + match value {
        Value::Array(items) => items.iter().map(count).sum(),
        Value::Object(members) => members.values().map(count).sum(),
        _ => 0,
    }
}

fn check(document: &str, limits: JsonLimits) {
    let mut tree = Tree::default();
    let read = events(document, limits, usize::MAX, &mut tree);
    let expected = validate_document_with_limits(document, limits)
        .ok()
        .and_then(|()| parse_validated_document(document).ok());
    assert_eq!(
        read.is_some(),
        expected.is_some(),
        "{document:?} {limits:?}"
    );
    let block = read_with_limits(document, limits).map(Block::into_bytes);
    assert_eq!(
        block.is_some(),
        expected.is_some(),
        "{document:?} {limits:?}"
    );
    let Some(expected) = expected else {
        return;
    };
    assert_eq!(tree.values, [expected], "{document:?}");
    let block = block.unwrap();
    let tape = Tape::new(&block, document).unwrap();
    let mut replayed = Tree::default();
    tape.replay(0, &mut replayed).unwrap();
    assert_eq!(replayed.values.last(), tape.value(0).as_ref());
    // An indexed object has its keys as an `Object` compares them.
    if document.is_ascii() && !document.contains("\\u") {
        assert_eq!(replayed.values, tree.values, "{document:?}");
    }
    assert!(tree.keys.is_empty());
    let values = count(&tree.values[0]);
    for (most, accepted) in [(values, true), (values - 1, false)] {
        let read = events(document, limits, most, &mut Tree::default());
        assert_eq!(read.is_some(), accepted, "{document:?}");
    }
}

#[test]
fn the_parts_are_those_of_the_tree_whatever_the_limits() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    for _ in 0..20_000 {
        let mut document = random.document(0);
        // Most damaged documents are refused, and both must refuse the same.
        if random.below(2) == 0 {
            let at = random.below(document.len() + 1);
            if document.is_char_boundary(at) {
                document.insert_str(
                    at,
                    random.pick(&[",", "]", "}", "\"", "[", "1", " ", "\u{c}"]),
                );
            }
        }
        check(&document, JsonLimits::default());
        check(
            &document,
            JsonLimits {
                max_document_bytes: random.below(200),
                max_nesting_depth: random.below(5),
                max_string_bytes: random.below(12),
                max_container_items: random.below(5),
                max_number_bytes: random.below(8),
            },
        );
    }
}

#[test]
fn nesting_and_repeated_names_are_refused_where_validation_refuses_them() {
    for depth in 126..=131 {
        for inner in ["", "1"] {
            let nested = format!("{}{inner}{}", "[".repeat(depth), "]".repeat(depth));
            check(&nested, JsonLimits::default());
        }
    }
    let names: Vec<String> = (0..40).map(|at| format!("\"k{at}\":{at}")).collect();
    check(&format!("{{{}}}", names.join(",")), JsonLimits::default());
    for repeated in ["\"k3\":0", "\"\\u006b20\":0"] {
        let document = format!("{{{},{repeated}}}", names.join(","));
        assert_eq!(
            events(
                &document,
                JsonLimits::default(),
                1_000,
                &mut Tree::default()
            ),
            None
        );
        check(&document, JsonLimits::default());
    }
}
