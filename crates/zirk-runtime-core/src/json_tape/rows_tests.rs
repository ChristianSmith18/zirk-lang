use super::super::tests::Random;
use super::super::{Block, Tape, read, read_with_limits};
use super::*;

const SHAPE: &str = "{5;!2:idi!4:names!2:onb!1:xn!4:note?s";
const NAMES: [&str; 5] = ["id", "name", "on", "x", "note"];

/// Compares the rows of a document, if it has them, with its ordinary tape.
/// Tells whether it has.
fn check(document: &str, shape: &str, names: &[&str], limits: Option<JsonLimits>) -> bool {
    let Some(rows) = read_rows(document, shape, limits) else {
        return false;
    };
    let length = rows.len();
    let mut bytes = Vec::new();
    rows.write(|part| bytes.extend_from_slice(part));
    assert_eq!(bytes.len(), length);
    let rows = Rows::new(&bytes, document).unwrap();

    let block = match limits {
        Some(limits) => read_with_limits(document, limits),
        None => read(document),
    };
    let block = block
        .map(Block::into_bytes)
        .unwrap_or_else(|| panic!("{document}"));
    let tape = Tape::new(&block, document).unwrap();
    assert_eq!(rows.len(), tape.length(0), "{document}");
    let (mut cell, mut node) = (0, tape.child(0));
    while node != 0 {
        assert!(tape.matches(node, shape), "{document}");
        for (column, name) in names.iter().enumerate() {
            let (cell, field) = (cell + column as u64, tape.field(node, name));
            assert_eq!(rows.kind(cell), tape.kind(field), "{document}");
            let kind = rows.kinds[column] & !NULLABLE;
            if rows.kind(cell) == Some(Kind::Null) {
                continue;
            }
            if kind != b'i' {
                if kind != b'b' {
                    assert_eq!(rows.text(cell), tape.text(field), "{document}");
                }
                continue;
            }
            assert_eq!(
                rows.integer(cell).map(i128::from),
                tape.integer(field),
                "{document}"
            );
            for (low, high) in [
                (-128, 127),
                (0, 255),
                (i64::MIN, i64::MAX as u64),
                (0, u64::MAX),
            ] {
                assert_eq!(
                    rows.fits_range(cell, low, high),
                    tape.fits_range(field, low, high),
                    "{document}"
                );
            }
        }
        cell = rows.next(cell);
        node = tape.next(node);
    }
    assert_eq!(rows.kind(cell), None);
    assert_eq!(rows.text(cell), None);
    assert_eq!(rows.integer(u64::MAX), None);
    true
}

#[test]
fn rows_have_the_values_of_the_tape() {
    let good = [
        r#"[{"id":1,"name":"a","on":true,"x":1.5,"note":null}]"#,
        r#" [ { "id" : -7 , "name" : "" , "on" : false , "x" : 1e3 , "note" : "n" } ] "#,
        // Escapes, another order, and members the class does not have.
        r#"[{"id":1,"name":"a\nb","on":true,"x":0,"note":"\u00e9"},{"id":2,"name":"\\","on":true,"x":-0,"note":"é"}]"#,
        r#"[{"id":1,"name":"a","on":true,"x":1,"note":null},{"note":"b","x":2,"on":false,"name":"c","id":3},{"note":"b","x":2,"on":false,"name":"c","id":3}]"#,
        r#"[{"id":1,"z":{"a":["\n",{"\u0062":1}]},"name":"a\t","on":true,"x":1,"note":"\t"},{"id":2,"z":{"a":["\r",{"\u0062":1}]},"name":"b\t","on":true,"x":1,"note":"\r"},{"id":3,"z":0,"name":"c","on":true,"x":1,"note":null}]"#,
        r#"[{"id":9223372036854775807,"name":"a","on":true,"x":1,"note":null},{"id":-9223372036854775808,"name":"a","on":true,"x":1,"note":null}]"#,
    ];
    for document in good {
        assert!(check(document, SHAPE, &NAMES, None), "{document}");
        assert!(
            check(document, SHAPE, &NAMES, Some(JsonLimits::default())),
            "{document}"
        );
    }
    let nullable = "{2;!1:a?i!1:b?b";
    let document = r#"[{"a":1,"b":true},{"a":null,"b":null},{"a":-1,"b":false}]"#;
    assert!(check(document, nullable, &["a", "b"], None));
    let lowest = r#"[{"a":-9223372036854775808,"b":true}]"#;
    assert!(!check(lowest, nullable, &["a", "b"], None));
}

#[test]
fn anything_else_has_no_rows() {
    let row = r#"{"id":1,"name":"a","on":true,"x":1,"note":null}"#;
    assert!(check(&format!("[{row},{row}]"), SHAPE, &NAMES, None));
    for other in [
        "1",
        "{}",
        r#"{"id":1,"name":"a","on":true,"x":1}"#,
        r#"{"id":1.0,"name":"a","on":true,"x":1,"note":null}"#,
        r#"{"id":-0,"name":"a","on":true,"x":1,"note":null}"#,
        r#"{"id":01,"name":"a","on":true,"x":1,"note":null}"#,
        r#"{"id":9223372036854775808,"name":"a","on":true,"x":1,"note":null}"#,
        r#"{"id":"1","name":"a","on":true,"x":1,"note":null}"#,
        r#"{"id":1,"name":null,"on":true,"x":1,"note":null}"#,
        r#"{"id":1,"name":"a","on":1,"x":1,"note":null}"#,
        r#"{"id":1,"name":"a","on":true,"x":1e999,"note":null}"#,
        r#"{"id":1,"name":"a","on":true,"x":1,"note":null,"id":2}"#,
        r#"{"id":1,"name":"a","on":true,"x":1,"note":null,}"#,
        r#"{"id":1,"name":"a","on":true,"x":1,"note":null"#,
        r#"{"id":1,"name":"a	","on":true,"x":1,"note":null}"#,
    ] {
        for document in [
            format!("[{other}]"),
            format!("[{row},{other}]"),
            format!("[{other},{row}]"),
        ] {
            assert!(!check(&document, SHAPE, &NAMES, None), "{document}");
        }
    }
    for document in [
        "",
        "[",
        "[]",
        "[] ",
        "{}",
        &format!("[{row}] x"),
        &format!("[{row},]"),
        row,
    ] {
        assert!(!check(document, SHAPE, &NAMES, None), "{document}");
    }
    for shape in [
        "",
        "s",
        "{0;",
        "{1;~2:idi",
        "{1;!2:id[i",
        "{1;!2:ido",
        "{1;!2:id",
    ] {
        assert!(
            read_rows(&format!("[{row}]"), shape, None).is_none(),
            "{shape}"
        );
    }
}

#[test]
fn damaged_and_limited_documents_are_never_read_differently() {
    let row = |id: usize| {
        format!(
            r#"{{"id":{id},"name":"n\n{id}","extra":[{{"k":"\t"}}],"on":true,"x":0.5,"note":"é"}}"#
        )
    };
    let document = format!("[{},{},{}]", row(1), row(22), row(333));
    assert!(check(&document, SHAPE, &NAMES, None));
    let mut random = Random(7);
    let pieces = [
        "", "\"", "\\", "{", "}", "[", "]", ",", ":", "1", "-", "null", "true", "\"id\"",
        "\"x\":1,", " ", "\\u0069",
    ];
    for _ in 0..40_000 {
        let mut damaged = document.clone();
        for _ in 0..=random.below(2) {
            let mut at = random.below(damaged.len());
            while !damaged.is_char_boundary(at) {
                at -= 1;
            }
            let mut end = (at + random.below(4)).min(damaged.len());
            while !damaged.is_char_boundary(end) {
                end += 1;
            }
            damaged.replace_range(at..end, pieces[random.below(pieces.len())]);
        }
        check(&damaged, SHAPE, &NAMES, None);
    }
    for value in 1..12 {
        let default = JsonLimits::default();
        for limits in [
            JsonLimits {
                max_nesting_depth: value,
                ..default
            },
            JsonLimits {
                max_string_bytes: value,
                ..default
            },
            JsonLimits {
                max_container_items: value,
                ..default
            },
            JsonLimits {
                max_number_bytes: value,
                ..default
            },
            JsonLimits {
                max_document_bytes: document.len() - 6 + value,
                ..default
            },
        ] {
            let rows = check(&document, SHAPE, &NAMES, Some(limits));
            assert_eq!(
                rows,
                read_with_limits(&document, limits).is_some(),
                "{limits:?}"
            );
        }
    }
}

#[test]
fn many_rows_take_several_pages_and_count_every_value() {
    let list = |count: usize| {
        let rows: Vec<_> = (0..count)
            .map(|id| format!(r#"{{"a":{id},"b":[]}}"#))
            .collect();
        format!("[{}]", rows.join(","))
    };
    let limits = JsonLimits {
        max_container_items: 1_000_000,
        ..JsonLimits::default()
    };
    assert!(check(&list(200_000), "{1;!1:ai", &["a"], Some(limits)));
    // With the root, 100,000 values and 100,003.
    assert!(check(&list(33_333), "{1;!1:ai", &["a"], None));
    assert!(!check(&list(33_334), "{1;!1:ai", &["a"], None));
}
