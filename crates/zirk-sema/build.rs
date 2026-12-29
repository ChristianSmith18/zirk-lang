//! Writes the table of standard library sources that travel inside the
//! toolchain, listing `stdlib/std` so that no file has to be named by hand.

use std::fmt::Write;
use std::path::{Path, PathBuf};

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it");
    let root = Path::new(&manifest).join("../../stdlib/std");
    // Cargo follows a directory to every file below it.
    println!("cargo:rerun-if-changed={}", root.display());
    println!("cargo:rerun-if-changed=build.rs");

    let mut files = Vec::new();
    collect(&root, &mut files);
    let mut entries = files
        .into_iter()
        .map(|path| {
            let relative = path
                .strip_prefix(&root)
                .expect("collected below the root")
                .to_str()
                .expect("standard library paths are UTF-8")
                .replace('\\', "/");
            (relative, path)
        })
        .collect::<Vec<_>>();
    entries.sort();

    let mut table = String::from("&[\n");
    for (relative, path) in entries {
        let path = path.to_str().expect("standard library paths are UTF-8");
        writeln!(table, "    ({relative:?}, include_str!({path:?})),").expect("writes to a string");
    }
    table.push(']');
    let out = std::env::var("OUT_DIR").expect("cargo sets it");
    std::fs::write(Path::new(&out).join("bundled_stdlib.rs"), table).expect("OUT_DIR is writable");
}

fn collect(directory: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).expect("the standard library is readable") {
        let path = entry.expect("the standard library is readable").path();
        if path.is_dir() {
            collect(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "zrk") {
            files.push(path);
        }
    }
}
