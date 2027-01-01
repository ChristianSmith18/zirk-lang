//! Errors that say what to write instead.

// Nothing here runs a program.
#[allow(dead_code)]
#[path = "common/programs.rs"]
mod programs;

use programs::zirk;

#[test]
fn a_function_of_another_type_is_told_which_one_is_expected() {
    for (name, given) in [
        ("result", "(a: String, b: String): Boolean => a == b"),
        ("parameters", "(a: String): Int32 => 1"),
    ] {
        let main = format!("mut names: List<String> = [\"bb\", \"a\"];\nnames.sort_by({given});\n");
        zirk(
            &format!("message_function_{name}"),
            "check",
            &[("main.zrk", &main)],
            &[],
        )
        .refuses(
            "E0403",
            &[
                "this function does not have the expected type",
                "(String, String) => Int32",
            ],
        );
    }
}

#[test]
fn a_tuple_type_in_parentheses_is_told_how_to_write_it() {
    let outcome = zirk(
        "message_tuple_type",
        "check",
        &[("main.zrk", "fn two(): (Int32, Int32) { return (1, 2); }\n")],
        &[],
    );
    assert!(!outcome.success);
    assert!(
        outcome
            .stderr
            .contains("write the type of a tuple as `Tuple<A, B>`"),
        "{}",
        outcome.stderr
    );
}
