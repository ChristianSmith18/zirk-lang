//! The same source compiles to the same object file, however many times it is
//! compiled. Each compilation is its own process, so anything that depends on
//! the order of an unordered table, or on where a value sits in memory, shows
//! as a difference between the objects.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Programs that between them lower recursion over classes, generic classes,
/// trait defaults, decorators and generated JSON codecs.
const PROGRAMS: [&str; 8] = [
    "tests/corpus/valid/binary_trees.zrk",
    "tests/corpus/valid/generic_class_methods.zrk",
    "tests/corpus/valid/generic_trait_defaults.zrk",
    "tests/corpus/valid/json_generated_codec.zrk",
    "tests/corpus/valid/json_generated_codec_collections.zrk",
    "../../demo/52-decorador-funcion.zrk",
    "../../demo/57-decorador-around-generico-variadico.zrk",
    "../../demo/59-decoradores-generacion-completa.zrk",
];

const COMPILATIONS: usize = 3;

fn compiler() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zirk"))
}

fn object(source: &Path, flags: &[&str], directory: &Path) -> Vec<u8> {
    let name = source.file_name().expect("a file name");
    std::fs::copy(source, directory.join(name)).expect("copy the program");
    let built = Command::new(compiler())
        .arg("build")
        .args(flags)
        .arg(name)
        .current_dir(directory)
        .output()
        .expect("run the compiler");
    assert!(
        built.status.success(),
        "{}: {}",
        source.display(),
        String::from_utf8_lossy(&built.stderr)
    );
    let object = directory
        .join("build")
        .join(name)
        .with_extension(if cfg!(windows) { "obj" } else { "o" });
    let bytes = std::fs::read(&object).expect("read the object");
    std::fs::remove_file(object).expect("remove the object");
    bytes
}

fn compare(flags: &[&str], kind: &str) {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("reproducible-{kind}"));
    std::fs::create_dir_all(&directory).expect("create the directory");
    let mut differing = Vec::new();
    for program in PROGRAMS {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(program);
        let first = object(&source, flags, &directory);
        if (1..COMPILATIONS).any(|_| object(&source, flags, &directory) != first) {
            differing.push(program);
        }
    }
    assert!(differing.is_empty(), "{kind}: {differing:?}");
}

#[test]
fn optimized_objects_are_the_same_every_time() {
    compare(&["--release"], "release");
}

#[test]
fn unoptimized_objects_are_the_same_every_time() {
    compare(&[], "debug");
}
