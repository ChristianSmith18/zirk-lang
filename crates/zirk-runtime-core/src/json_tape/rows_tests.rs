use super::super::tests::Random;
use super::super::{Block, Tape, read, read_with_limits};
use super::*;

const SHAPE: &str = "{5;!2:idi8!4:names!2:onb!1:xn!4:note?s";

/// Compares the rows of a document, if it has them, with its ordinary tape.
/// Tells whether it has.
fn check(document: &str, shape: &str, limits: Option<JsonLimits>) -> bool {
    check_as(document, shape, false, limits)
}

fn check_as(document: &str, shape: &str, single: bool, limits: Option<JsonLimits>) -> bool {
    let Some(rows) = read_rows(document, shape, single, limits) else {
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
    // The ordinary notation has one type of integer.
    let ordinary = ["1", "2", "4", "8"]
        .iter()
        .fold(shape.to_owned(), |shape, size| {
            shape
                .replace(&format!("i{size}"), "i")
                .replace(&format!("u{size}"), "i")
        });
    let mut classes = Vec::new();
    let mut shape = Shape {
        bytes: &shape.as_bytes()[1..],
    };
    let root = class(&mut shape, &mut classes, MOST_LEVELS).unwrap();
    let (mut cell, mut node) = if single {
        assert_eq!(rows.len(), 1);
        (0, 0)
    } else {
        assert_eq!(rows.len(), tape.length(0), "{document}");
        (0, tape.child(0))
    };
    for _ in 0..rows.len() {
        assert!(tape.matches(node, &ordinary), "{document}");
        same_row(&rows, cell, &tape, node, &classes, root);
        cell = rows.next(cell);
        node = tape.next(node);
    }
    assert_eq!(node, 0);
    assert_eq!(rows.cell(cell), None);
    assert_eq!(rows.text(cell), None);
    assert_eq!(rows.cell(u64::MAX), None);
    true
}

fn same_row(
    rows: &Rows<'_>,
    cell: u64,
    tape: &Tape<'_>,
    node: u64,
    classes: &[Class<'_>],
    class: usize,
) {
    for (column, (name, value)) in classes[class].iter().enumerate() {
        let field = tape.field(node, std::str::from_utf8(name).unwrap());
        same(rows, cell + column as u64, tape, field, classes, value);
    }
}

fn same(
    rows: &Rows<'_>,
    cell: u64,
    tape: &Tape<'_>,
    node: u64,
    classes: &[Class<'_>],
    value: &Value<'_>,
) {
    let held = rows.cell(cell).unwrap();
    let kind = tape.kind(node).unwrap();
    assert_eq!(value.null() == Some(held), kind == Kind::Null);
    if kind == Kind::Null {
        return;
    }
    match &value.kind {
        ValueKind::Text | ValueKind::Name(_) | ValueKind::Number => {
            assert_eq!(rows.text(cell), tape.text(node));
        }
        ValueKind::Boolean => assert_eq!(held == 1, kind == Kind::True),
        ValueKind::Signed(most) => {
            assert_eq!(Some(i128::from(held as i64)), tape.integer(node));
            assert!(tape.fits_range(node, -most - 1, *most as u64));
        }
        ValueKind::Unsigned(most) => {
            assert_eq!(Some(i128::from(held)), tape.integer(node));
            assert!(tape.fits_range(node, 0, *most));
        }
        ValueKind::Object(class) => same_row(rows, held, tape, node, classes, *class),
        ValueKind::List(item) => {
            assert_eq!(rows.cell(held), Some(tape.length(node)));
            let (mut cell, mut child) = (held + 1, tape.child(node));
            while child != 0 {
                match item.kind {
                    ValueKind::Object(class) if !item.nullable => {
                        same_row(rows, cell, tape, child, classes, class);
                        cell += classes[class].len() as u64;
                    }
                    _ => {
                        same(rows, cell, tape, child, classes, item);
                        cell += 1;
                    }
                }
                child = tape.next(child);
            }
        }
    }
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
        assert!(check(document, SHAPE, None), "{document}");
        assert!(
            check(document, SHAPE, Some(JsonLimits::default())),
            "{document}"
        );
    }
    let nullable = "{2;!1:a?i8!1:b?b";
    let document = r#"[{"a":1,"b":true},{"a":null,"b":null},{"a":-1,"b":false}]"#;
    assert!(check(document, nullable, None));
    let lowest = r#"[{"a":-9223372036854775808,"b":true}]"#;
    assert!(!check(lowest, nullable, None));
}

#[test]
fn anything_else_has_no_rows() {
    let row = r#"{"id":1,"name":"a","on":true,"x":1,"note":null}"#;
    assert!(check(&format!("[{row},{row}]"), SHAPE, None));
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
            assert!(!check(&document, SHAPE, None), "{document}");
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
        assert!(!check(document, SHAPE, None), "{document}");
    }
    for shape in [
        "",
        "s",
        "{0;",
        "{1;~2:idi8",
        "{1;!2:idi",
        "{1;!2:idi3",
        "{1;!2:ido",
        "{1;!2:id",
        "{1;!2:id[",
        "{1;!2:id{0;",
        "{1;!2:idi8s",
    ] {
        assert!(
            read_rows(&format!("[{row}]"), shape, false, None).is_none(),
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
    assert!(check(&document, SHAPE, None));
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
        check(&damaged, SHAPE, None);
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
            let rows = check(&document, SHAPE, Some(limits));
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
    assert!(check(&list(200_000), "{1;!1:ai8", Some(limits)));
    // With the root, 100,000 values and 100,003.
    assert!(check(&list(33_333), "{1;!1:ai8", None));
    assert!(!check(&list(33_334), "{1;!1:ai8", None));
}

/// A class with other classes, lists of values, of classes, of lists, and of
/// classes that may be null, and an enum.
const NESTED: &str = "{7;!2:idu8!2:by{2;!4:names!3:agei1!5:items[{3;!3:skus!1:nu2!4:tags[?s\
!4:last?{1;!1:xn!4:grid[[i4!5:maybe[?{1;!1:x?n!5:statee2;4:open6:closed";

fn order(id: u64, items: &str) -> String {
    format!(
        r#"{{"id":{id},"by":{{"name":"a\t{id}","age":-7}},"items":[{items}],"last":{{"x":1.5}},"grid":[[1,-2],[],[3]],"maybe":[null,{{"x":2}},{{"x":null}}],"state":"open"}}"#
    )
}

const ITEM: &str = r#"{"sku":"é","n":65535,"tags":["w",null,"\u0067"]}"#;

#[test]
fn nested_objects_and_lists_have_the_values_of_the_tape() {
    let two = format!("{ITEM},{ITEM}");
    // Another order at a deeper level, twice, and a member not declared.
    let other = r#"{"tags":[],"z":[{"sku":"\n"}],"n":0,"sku":""}"#;
    let mixed = format!("{ITEM},{other},{other},{ITEM}");
    for items in ["", ITEM, &two, &mixed] {
        let one = order(18_446_744_073_709_551_615, items);
        let null = order(2, items).replace(r#"{"x":1.5}"#, "null");
        assert!(check_as(&one, NESTED, true, None), "{one}");
        assert!(check_as(&format!(" {null} "), NESTED, true, None));
        let list = format!("[{one},{null},{}]", order(3, ITEM));
        assert!(check(&list, NESTED, None), "{list}");
        assert!(check(&list, NESTED, Some(JsonLimits::default())));
        assert!(!check_as(&list, NESTED, true, None));
        assert!(!check(&one, NESTED, None));
    }
    let good = order(1, ITEM);
    for (from, to) in [
        ("\"id\":1", "\"id\":-1"),
        ("\"id\":1", "\"id\":18446744073709551616"),
        ("-7", "-129"),
        ("-7", "128"),
        ("-7", "null"),
        ("65535", "65536"),
        ("65535", "1,\"n\":2"),
        ("\"open\"", "\"opened\""),
        ("\"open\"", "null"),
        ("[1,-2]", "[1,\"2\"]"),
        ("[1,-2]", "[1,2147483648]"),
        ("[1,-2]", "[1,]"),
        ("[1,-2]", "null"),
        ("{\"x\":2}", "{}"),
        ("{\"x\":2}", "[]"),
    ] {
        let bad = good.replacen(from, to, 1);
        assert_ne!(good, bad);
        assert!(!check_as(&bad, NESTED, true, None), "{bad}");
        assert!(!check(&format!("[{good},{bad}]"), NESTED, None), "{bad}");
    }
}

#[test]
fn damaged_and_limited_nested_documents_are_never_read_differently() {
    let document = format!(
        "[{},{}]",
        order(1, ITEM),
        order(2, &format!("{ITEM},{ITEM}"))
    );
    let mut random = Random(11);
    let pieces = [
        "",
        "\"",
        "\\",
        "{",
        "}",
        "[",
        "]",
        ",",
        ":",
        "1",
        "-",
        "null",
        "{}",
        "[]",
        "\"sku\":\"\",",
        " ",
        "\\u0069",
    ];
    for _ in 0..40_000 {
        let mut damaged = document.clone();
        let mut at = random.below(damaged.len());
        while !damaged.is_char_boundary(at) {
            at -= 1;
        }
        let mut end = (at + random.below(4)).min(damaged.len());
        while !damaged.is_char_boundary(end) {
            end += 1;
        }
        damaged.replace_range(at..end, pieces[random.below(pieces.len())]);
        check(&damaged, NESTED, None);
    }
    let default = JsonLimits::default();
    for value in 1..12 {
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
        ] {
            assert_eq!(
                check(&document, NESTED, Some(limits)),
                read_with_limits(&document, limits).is_some(),
                "{limits:?}"
            );
        }
    }
}

#[test]
fn long_nested_lists_count_every_value() {
    let numbers = |count: usize| format!(r#"{{"a":[{}1]}}"#, "1,".repeat(count - 1));
    let limits = Some(JsonLimits::default());
    assert!(check_as(&numbers(300_000), "{1;!1:a[u1", true, limits));
    // With the object and the list, 100,000 values and one more.
    assert!(check_as(&numbers(99_998), "{1;!1:a[u1", true, None));
    assert!(!check_as(&numbers(99_999), "{1;!1:a[u1", true, None));
    assert!(read(&numbers(99_998)).is_some() && read(&numbers(99_999)).is_none());
}
