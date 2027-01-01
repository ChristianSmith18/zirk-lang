//! An import brings in only what the other file publishes.

#[path = "common/programs.rs"]
mod programs;

use programs::zirk;

const TOOLS: &str = "share fn good(): Int32 { return 1; }\n\
                     fn hidden(): Int32 { return 2; }\n\
                     share type Size = Int32;\n\
                     share enum Side { Left, Right }\n";

#[test]
fn an_import_names_what_the_other_file_shares() {
    for (name, import, parts) in [
        (
            "private",
            "good, hidden",
            ["function `hidden` is not accessible", "without `share`"],
        ),
        (
            "missing",
            "good, nowhere",
            ["does not declare `nowhere`", "main.zrk:2:16"],
        ),
        (
            "alias",
            "good, nowhere -> here",
            ["does not declare `nowhere`", "main.zrk:2:16"],
        ),
    ] {
        let main = format!(
            "import {{ println }} from std.io::stdout;\n\
             import {{ {import} }} from \"./tools\";\n\
             println(\"{{good()}}\");\n"
        );
        zirk(
            &format!("import_{name}"),
            "check",
            &[("main.zrk", &main), ("tools.zrk", TOOLS)],
            &[],
        )
        .refuses("E0401", &parts);
    }
}

#[test]
fn a_private_name_is_reported_once_when_it_is_used() {
    let main = "import { hidden } from \"./tools\";\ninmut two = hidden();\n";
    zirk(
        "import_private_used",
        "check",
        &[("main.zrk", main), ("tools.zrk", TOOLS)],
        &[],
    )
    .refuses("E0401", &["main.zrk:1:10"]);
}

#[test]
fn every_kind_of_shared_name_can_be_imported_and_left_unused() {
    let main = "import { println } from std.io::stdout;\n\
                import { good -> fine, Size, Side } from \"./tools\";\n\
                println(\"{fine()}\");\n";
    zirk(
        "import_shared",
        "run",
        &[("main.zrk", main), ("tools.zrk", TOOLS)],
        &[],
    )
    .prints("1\n");
}

#[test]
fn two_files_can_import_each_other() {
    let first = "import { b } from \"./second\";\nshare fn a(): Int32 { return 1; }\n\
                 share fn c(): Int32 { return b(); }\n";
    let second = "import { a } from \"./first\";\nshare fn b(): Int32 { return a() + 1; }\n";
    let main = "import { println } from std.io::stdout;\nimport { c } from \"./first\";\n\
                println(\"{c()}\");\n";
    zirk(
        "import_cycle",
        "run",
        &[
            ("main.zrk", main),
            ("first.zrk", first),
            ("second.zrk", second),
        ],
        &[],
    )
    .prints("2\n");
}
