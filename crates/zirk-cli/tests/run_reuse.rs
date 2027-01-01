//! `zirk run` starts the program it built before only when building again would
//! give the same one.

#![cfg(all(feature = "backend", unix))]

use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Project {
    base: PathBuf,
    root: PathBuf,
}

const MANIFEST: &str = "project {\n    name: \"app\";\n    version: \"0.1.0\";\n    type: application;\n    entry: \"src/main.zrk\";\n}\n\nsource \"src\";\n";
const MAIN: &str = "import { println } from std.io::stdout;\nimport { word } from \"./word\";\n\nfn main(): Void {\n    println(word());\n}\n\nmain();\n";

fn word(text: &str) -> String {
    format!("share fn word(): String {{\n    return \"{text}\";\n}}\n")
}

impl Project {
    fn new(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("zirk-reuse-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("home")).expect("create");
        let base = base.canonicalize().expect("canonicalize");
        let project = Self {
            root: base.join("app"),
            base,
        };
        project.write(".zkinit", MANIFEST);
        project.write("src/main.zrk", MAIN);
        project.write("src/word.zrk", &word("one"));
        project
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("create");
        std::fs::write(path, text).expect("write");
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_zirk"));
        command
            .args(args)
            .current_dir(&self.root)
            .env("HOME", self.base.join("home"));
        command
    }

    fn zirk(&self, args: &[&str]) -> String {
        output(&mut self.command(args))
    }

    /// Runs the project, and whether that built the program again.
    fn run(&self) -> (String, bool) {
        self.run_with(&mut self.command(&["run"]))
    }

    fn run_with(&self, command: &mut Command) -> (String, bool) {
        let before = self.identity();
        let output = output(command);
        (output, before != self.identity())
    }

    fn program(&self) -> PathBuf {
        self.root.join("build/app")
    }

    fn identity(&self) -> Option<(u64, i64, i64)> {
        let metadata = std::fs::metadata(self.program()).ok()?;
        Some((metadata.ino(), metadata.mtime(), metadata.mtime_nsec()))
    }

    fn records(&self) -> PathBuf {
        self.base.join("home/.local/share/zirk/built")
    }

    /// Builds the program and checks that the next start reuses it.
    fn settle(&self) {
        self.run();
        let (output, built) = self.run();
        assert!(!built, "nothing changed: {output}");
    }

    #[track_caller]
    fn assert_built(&self, why: &str) {
        let (output, built) = self.run();
        assert!(built, "{why}: {output}");
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn output(command: &mut Command) -> String {
    let output = command.output().expect("run zirk");
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    text
}

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("set the mode");
}

#[test]
fn an_unchanged_program_is_not_built_again() {
    let project = Project::new("unchanged");
    assert_eq!(project.run(), ("one\n".into(), true));
    assert_eq!(project.run(), ("one\n".into(), false));
    // A file written again with the same text is the same file.
    project.write("src/word.zrk", &word("one"));
    assert_eq!(project.run(), ("one\n".into(), false));
}

#[test]
fn a_change_in_what_the_program_is_built_from_builds_it_again() {
    let project = Project::new("changed");
    project.settle();

    project.write("src/word.zrk", &word("two"));
    assert_eq!(project.run(), ("two\n".into(), true));
    project.settle();

    project.write(
        ".zkinit",
        &format!("{MANIFEST}\nrequires {{ filesystem.read; }}\n"),
    );
    project.assert_built("the manifest changed");
    project.settle();

    let (output, built) = project.run_with(&mut project.command(&["run", "--release"]));
    assert!(built, "another option: {output}");
    let (output, built) =
        project.run_with(project.command(&["run"]).env("ZIRK_ROOT_PER_SLOT", "1"));
    assert!(built, "a variable the compiler reads: {output}");
    project.settle();

    std::fs::remove_file(project.root.join("src/word.zrk")).expect("remove");
    let text = project.zirk(&["run"]);
    assert!(!text.contains("two") && text.contains("word.zrk"), "{text}");
}

#[test]
fn a_source_link_that_leads_elsewhere_builds_it_again() {
    let project = Project::new("link");
    project.write("src/other/first.zrk", &word("first"));
    project.write("src/other/second.zrk", &word("first"));
    let link = project.root.join("src/word.zrk");
    std::fs::remove_file(&link).expect("remove");
    symlink(project.root.join("src/other/first.zrk"), &link).expect("link");
    project.settle();
    std::fs::remove_file(&link).expect("remove");
    symlink(project.root.join("src/other/second.zrk"), &link).expect("link");
    project.assert_built("the link leads to another file");
}

#[test]
fn a_change_in_a_local_package_is_noticed() {
    let project = Project::new("package");
    let library = project.base.join("words");
    std::fs::create_dir_all(library.join("src")).expect("create");
    std::fs::write(
        library.join(".zkinit"),
        "project {\n    name: \"words\";\n    version: \"0.1.0\";\n    type: package;\n    root: \"src/package.zrk\";\n}\n\nsource \"src\";\n",
    )
    .expect("write");
    std::fs::write(library.join("src/package.zrk"), word("packaged")).expect("write");
    let added = project.zirk(&["add", "words", "--path", "../words"]);
    project.write("src/main.zrk", &MAIN.replace("\"./word\"", "words"));
    let (output, _) = project.run();
    assert_eq!(output, "packaged\n", "{added}");
    project.settle();

    std::fs::write(library.join("src/package.zrk"), word("changed")).expect("write");
    let (output, _) = project.run();
    assert!(
        !output.starts_with("packaged"),
        "the program of the old package started: {output}"
    );
}

#[test]
fn a_program_or_a_record_somebody_else_could_write_is_not_used() {
    let project = Project::new("private");
    project.settle();

    // The program was replaced.
    let program = project.program();
    std::fs::write(&program, "#!/bin/sh\necho replaced\n").expect("replace");
    assert_eq!(project.run().0, "one\n");
    project.settle();

    mode(&program, 0o777);
    project.assert_built("others can write the program");
    project.settle();

    let records = project.records();
    mode(&records, 0o777);
    project.assert_built("others can write the records");
    mode(&records, 0o700);
    project.settle();
    for record in std::fs::read_dir(&records).expect("read") {
        let record = record.expect("entry").path();
        assert_eq!(
            std::fs::metadata(&record).expect("metadata").mode() & 0o777,
            0o600
        );
        std::fs::write(&record, "{").expect("damage");
    }
    project.assert_built("the record is damaged");
}

#[test]
fn a_reused_program_shows_the_same_diagnostics_and_asks_for_the_same_permission() {
    let project = Project::new("same");
    project.write(
        ".zkinit",
        &format!("{MANIFEST}\nrequires {{ filesystem.read; }}\n"),
    );
    project.write("input.txt", "secret");
    project.write(
        "src/main.zrk",
        "import { File } from std.fs::fs;\nimport { Path } from std.path::path;\nimport { println } from std.io::stdout;\n\nmatch File.read_text(Path.of(\"input.txt\"), 64) {\n    Error(error) => println(\"refused\");\n    Ok(text) => println(text);\n}\n",
    );
    let (first, built) = project.run();
    assert!(built, "{first}");
    assert!(
        first.contains("refused") && first.contains("denied"),
        "{first}"
    );
    let (second, built) = project.run();
    assert!(!built, "{second}");
    assert_eq!(first, second);
}

/// A stand-in for the linker that counts how many times it is called.
#[cfg(target_os = "macos")]
#[test]
fn a_program_that_needs_the_system_frameworks_is_linked_once() {
    let project = Project::new("linked");
    let bin = project.base.join("bin");
    std::fs::create_dir_all(&bin).expect("create");
    let calls = project.base.join("calls");
    let real = std::env::var("LLVM_SYS_201_PREFIX")
        .map_or_else(|_| "/usr/bin/clang".into(), |prefix| prefix + "/bin/clang");
    let clang = bin.join("clang");
    std::fs::write(
        &clang,
        format!(
            "#!/bin/sh\necho call >> '{}'\nexec '{real}' \"$@\"\n",
            calls.display()
        ),
    )
    .expect("write");
    mode(&clang, 0o755);
    let build = |text: &str| {
        project.write("src/word.zrk", &word(text));
        let _ = std::fs::remove_file(&calls);
        let output = output(
            project
                .command(&["build"])
                .env("LLVM_SYS_201_PREFIX", &project.base),
        );
        assert_eq!(output, "build/app\n");
        std::fs::read_to_string(&calls)
            .expect("calls")
            .lines()
            .count()
    };
    assert_eq!((build("one"), build("two")), (1, 1), "without frameworks");
    project.write(
        "src/main.zrk",
        "import { File } from std.fs::fs;\nimport { Path } from std.path::path;\nimport { println } from std.io::stdout;\nimport { word } from \"./word\";\n\nprintln(word());\nmatch File.read_text(Path.of(\"input.txt\"), 64) {\n    Error(error) => println(\"refused\");\n    Ok(text) => println(text);\n}\n",
    );
    assert_eq!(build("one"), 2, "the linker has to be asked the first time");
    assert_eq!(build("two"), 1);
}

#[test]
fn what_follows_two_dashes_belongs_to_the_program() {
    let project = Project::new("arguments");
    for args in [&["run", "--", "90", "4"][..], &["run", "--", "--help"]] {
        let output = output(&mut project.command(args));
        assert_eq!(output, "one\n");
    }
}
