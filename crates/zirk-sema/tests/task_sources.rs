//! The tables in `zirk_sema::task_sources` cover everything that lowering and
//! the standard library can hand a function to.

use std::path::{Path, PathBuf};
use zirk_sema::task_sources::{CALLBACK_INSTRUCTIONS, NATIVE_SOURCES};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn every_instruction_that_takes_code_is_listed() {
    let source = std::fs::read_to_string(root().join("crates/zirk-ir/src/ir.rs")).unwrap();
    let (_, instructions) = source.split_once("pub enum InstKind {\n").unwrap();
    let (instructions, _) = instructions.split_once("\n}\n").unwrap();

    let mut variant = "";
    let mut taking = Vec::new();
    for line in instructions
        .lines()
        .map(|line| line.split("//").next().unwrap())
    {
        if let Some(rest) = line.strip_prefix("    ")
            && rest.starts_with(|c: char| c.is_ascii_uppercase())
        {
            variant = rest.split(|c: char| !c.is_alphanumeric()).next().unwrap();
        }
        let code = ["callback:", "callable:", "callable_slot:", "body:"];
        if code.iter().any(|field| {
            line.split(['{', ','])
                .any(|part| part.trim_start().starts_with(field))
        }) && !taking.contains(&variant)
        {
            taking.push(variant);
        }
    }

    let listed: Vec<&str> = CALLBACK_INSTRUCTIONS
        .iter()
        .map(|(name, _)| *name)
        .collect();
    for name in &taking {
        assert!(
            listed.contains(name),
            "`{name}` is given code to run: list who runs it"
        );
    }
    for name in &listed {
        assert!(
            taking.contains(name),
            "`{name}` is listed and takes no code"
        );
    }
}

/// What comes before the parenthesis that closes an open list.
fn parameters(after: &str) -> &str {
    let mut open = 1;
    let end = after.find(|c: char| {
        open += i32::from(c == '(') - i32::from(c == ')');
        open == 0
    });
    &after[..end.unwrap_or(after.len())]
}

fn zrk_files(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            zrk_files(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "zrk") {
            found.push(path);
        }
    }
}

#[test]
fn every_standard_library_leaf_that_takes_a_function_is_listed() {
    let mut files = Vec::new();
    zrk_files(&root().join("stdlib"), &mut files);

    let mut leaves = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(file).unwrap();
        for declaration in source.split("_native(").collect::<Vec<_>>().windows(2) {
            let start = declaration[0]
                .rfind(|c: char| !c.is_alphanumeric() && c != '_')
                .map_or(0, |at| at + 1);
            // A declaration's parameters are typed; a call's arguments are not.
            if parameters(declaration[1]).contains(": Fn(") {
                leaves.push(format!("{}_native", &declaration[0][start..]));
            }
        }
    }

    assert!(!leaves.is_empty());
    for leaf in &leaves {
        let binding = zirk_sema::stdlib::compiler_binding_for_http_member(leaf);
        assert!(
            binding.is_some_and(|binding| NATIVE_SOURCES.contains(&binding)),
            "`{leaf}` takes a function: list its binding in `NATIVE_SOURCES`"
        );
    }
}
