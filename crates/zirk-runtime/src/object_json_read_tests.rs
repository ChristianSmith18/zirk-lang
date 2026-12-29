use super::*;
use zirk_runtime_core::json::{parse_validated_document, validate_document};

/// The JSON text of a document read through a tree of `serde_json` values.
fn through_a_tree(document: &str) -> Option<String> {
    validate_document(document).ok()?;
    let tree = parse_validated_document(document).ok()?;
    let mut budget = usize::MAX;
    let value = unsafe { super::super::json_value_to_dynamic(tree, 0, 128, 0, &mut budget) };
    let _value = TemporaryRoots::keeping(value.ok()?);
    unsafe { super::super::dynamic_json_text(value.ok()?) }
}

fn directly(document: &str) -> Option<String> {
    let value = unsafe { read(document, JsonLimits::default(), 100_000, 0) }?;
    let _value = TemporaryRoots::keeping(value);
    unsafe { super::super::dynamic_json_text(value) }
}

#[test]
fn a_document_reads_as_it_does_through_a_tree() {
    let _guard = crate::collector::test_support::test_guard();
    crate::collector::test_support::reset_state_for_tests();
    // Collect often, so a value that nothing keeps is lost.
    crate::collector::test_support::set_threshold_for_tests(512);
    for document in [
        "null",
        "[]",
        "{}",
        " [ true , false , null , \"\" , \"a\\u00e9\\n\" ] ",
        "[0,-0,1.0,1.50,-12.25,1e2,1E2,1e+2,1E-2,1.5e00,1E+400,123456789012345678901234567890]",
        "{\"a\":{\"b\":[{\"c\":[]},{}]},\"text\":\"a longer text than a Dynamic has room for\"}",
        // Names that become the same one, the first of them in front.
        "{\"e\u{301}\":1,\"z\":2,\"\u{e9}\":3}",
        "{\"\u{212a}\":1,\"K\":[2],\"k\":3}",
        // Names that share a place among those kept.
        "[{\"abc\":1,\"axc\":2},{\"abc\":3,\"axc\":4}]",
        "{\"a\":1,\"a\":2}",
        "[1,]",
        "",
    ] {
        assert_eq!(directly(document), through_a_tree(document), "{document}");
    }
    let rows: Vec<String> = (0..400)
        .map(|at| format!("{{\"id\":{at},\"name\":\"row {at}\",\"tags\":[\"x\",{at}.5]}}"))
        .collect();
    let document = format!("[{}]", rows.join(","));
    assert_eq!(directly(&document).as_deref(), Some(&*document));
    crate::collector::test_support::reset_state_for_tests();
}

#[test]
fn a_refused_document_leaves_nothing_behind() {
    let _guard = crate::collector::test_support::test_guard();
    crate::collector::test_support::reset_state_for_tests();
    let limits = JsonLimits::default();
    assert!(unsafe { read("[1,2,3]", limits, 3, 0) }.is_none());
    assert!(unsafe { read("[1,2,3]", limits, 4, 0) }.is_some());
    assert!(unsafe { read("[[1],{\"a\":tru}]", limits, 100, 0) }.is_none());
    crate::collector::test_support::reset_state_for_tests();
}
