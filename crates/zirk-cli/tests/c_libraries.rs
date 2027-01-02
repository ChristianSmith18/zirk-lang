//! A project and a package use C of their own, each library with a permission.

#![cfg(all(feature = "backend", any(target_os = "macos", target_os = "linux")))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PRICES_C: &str = "#include <stdint.h>\n#include \"rates.h\"\n\nstatic int64_t calls;\n\nint64_t with_tax(int64_t cents, int32_t percent) {\n    calls++;\n    return cents + cents * (percent + EXTRA) / 100;\n}\n";
const PRICES_ZRK: &str = r#"extern "C" fn with_tax(cents: Int64, percent: Int32): Int64;

share fn total(cents: Int64, percent: Int32): Int64 {
    unsafe { commit { return with_tax(cents, percent); } }
}
"#;
const MAIN: &str = r#"import { stdout } from std.io;
import { total } from "./prices";

stdout.println("started");
try { stdout.println("{total(1000, 19)}"); }
catch PermissionDeniedError(error) { stdout.println("denied: {error.message()}"); }
"#;

struct Project {
    base: PathBuf,
    root: PathBuf,
}

impl Project {
    fn empty(name: &str) -> Self {
        let base = std::env::temp_dir().join(format!("zirk-c-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("home")).unwrap();
        let base = base.canonicalize().unwrap();
        Self {
            root: base.join("app"),
            base,
        }
    }

    fn new(name: &str) -> Self {
        let project = Self::empty(name);
        project.write(
            ".zkinit",
            &manifest("prices: { sources: [\"native/prices.c\"]; }"),
        );
        project.write("src/main.zrk", MAIN);
        project.write("src/prices.zrk", PRICES_ZRK);
        project.write("native/prices.c", PRICES_C);
        project.write("native/rates.h", "#define EXTRA 0\n");
        project
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn zirk(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_zirk"))
            .args(args)
            .current_dir(&self.root)
            .env("HOME", self.base.join("home"))
            // None of these can change what is compiled.
            .env("CPATH", self.base.join("planted"))
            .env("C_INCLUDE_PATH", self.base.join("planted"))
            .output()
            .unwrap()
    }

    fn allowed(&self) -> String {
        let output = self.zirk(&["run", "--allow-all"]);
        assert!(output.status.success(), "{}", errors(&output));
        String::from_utf8(output.stdout).unwrap()
    }

    /// Builds with `c` as the library, and returns why it is refused.
    fn refused(&self, c: &str) -> String {
        self.write("native/prices.c", c);
        let output = self.zirk(&["build"]);
        assert!(!output.status.success(), "it was built:\n{c}");
        let errors = errors(&output);
        assert!(errors.contains("error[E0545]"), "{errors}");
        errors
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn errors(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn manifest(native: &str) -> String {
    format!(
        "project {{\n    name: \"shop\";\n    version: \"0.1.0\";\n    type: application;\n    entry: \"src/main.zrk\";\n}}\n\nsource \"src\";\n\nnative {{\n    {native}\n}}\n"
    )
}

#[test]
fn a_project_calls_its_own_c_once_it_is_allowed() {
    let project = Project::new("allowed");
    assert_eq!(project.allowed(), "started\n1190\n");
    // Each file of the library counts, and not only its sources.
    project.write("native/rates.h", "#define EXTRA 1\n");
    assert_eq!(project.allowed(), "started\n1200\n");

    // Nobody can answer here, so the C does not run.
    let output = project.zirk(&["run"]);
    assert!(output.status.success(), "{}", errors(&output));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.starts_with("started\ndenied: "), "{text}");
    assert!(
        errors(&output).contains("denied native.call for C library"),
        "{}",
        errors(&output)
    );
    // The library is in `native`, so nothing is written in `requires`.
    let manifest = std::fs::read_to_string(project.root.join(".zkinit")).unwrap();
    assert!(!manifest.contains("requires"), "{manifest}");
}

/// Runs the project in a terminal, answers `y` if it asks, and returns what the
/// terminal showed.
fn in_a_terminal(project: &Project) -> String {
    use std::io::{Read, Write};
    use std::os::fd::{FromRawFd, OwnedFd};

    let (mut ours, mut theirs) = (0, 0);
    // SAFETY: two writable descriptors, and nothing else is asked for.
    let status = unsafe {
        libc::openpty(
            &mut ours,
            &mut theirs,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(status, 0, "openpty");
    // SAFETY: both descriptors were just opened and are owned here.
    let (mut ours, theirs) = unsafe {
        libc::fcntl(ours, libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(theirs, libc::F_SETFD, libc::FD_CLOEXEC);
        (
            std::fs::File::from_raw_fd(ours),
            OwnedFd::from_raw_fd(theirs),
        )
    };
    let stream = || std::process::Stdio::from(theirs.try_clone().unwrap());
    let mut child = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg("run")
        .current_dir(&project.root)
        .env("HOME", project.base.join("home"))
        .stdin(stream())
        .stdout(stream())
        .stderr(stream())
        .spawn()
        .unwrap();
    drop(theirs);
    let mut shown = Vec::new();
    let mut answered = false;
    let mut bytes = [0; 1024];
    // Linux ends it with an error, and macOS with nothing more to read.
    while let Ok(length @ 1..) = ours.read(&mut bytes) {
        shown.extend_from_slice(&bytes[..length]);
        if !answered && String::from_utf8_lossy(&shown).contains("[y/N] ") {
            ours.write_all(b"y\n").unwrap();
            answered = true;
        }
    }
    assert!(child.wait().unwrap().success());
    String::from_utf8_lossy(&shown).replace('\r', "")
}

#[test]
fn the_question_names_the_library_and_says_what_c_can_do() {
    let project = Project::new("question");
    let shown = in_a_terminal(&project);
    assert!(
        shown.contains(
            "  Requested by: shop (application)\n    native.call: C library \"prices\"\n  Warning: C code is not limited by the other permissions."
        ),
        "{shown}"
    );
    assert!(shown.ends_with("started\n1190\n"), "{shown}");
    // The answer is for the project, also after an edit of its C.
    project.write("native/rates.h", "#define EXTRA 1\n");
    assert_eq!(in_a_terminal(&project), "started\n1200\n");
    // Another library is another question.
    project.write(
        ".zkinit",
        &manifest("taxes: { sources: [\"native/prices.c\"]; }"),
    );
    assert!(in_a_terminal(&project).contains("C library \"taxes\""));
}

#[test]
fn a_package_asks_again_when_its_c_changes() {
    let project = package("asks_again");
    assert!(in_a_terminal(&project).contains("Allow this exact operation?"));
    assert_eq!(in_a_terminal(&project), "started\n1190\n");
    project.write("vendor/prices/native/rates.h", "#define EXTRA 1\n");
    let output = project.zirk(&["install"]);
    assert!(output.status.success(), "{}", errors(&output));
    let shown = in_a_terminal(&project);
    assert!(shown.contains("Allow this exact operation?"), "{shown}");
    assert!(shown.ends_with("started\n1200\n"), "{shown}");
}

/// A package does not use the approval of the application.
#[test]
fn a_package_that_calls_the_c_of_the_application_needs_its_own_consent() {
    let project = package("borrowed");
    project.write(
        ".zkinit",
        "project { name: \"shop\"; version: \"0.1.0\"; type: application; }\nsource \"src\";\nnative { own: { sources: [\"native/own.c\"]; } }\ndependencies { acme.prices: { from: \"path:vendor/prices\"; version: \"1.0.0\"; } }\n",
    );
    project.write("native/own.c", "long mine(void) { return 7; }\n");
    project.write(
        "src/main.zrk",
        &format!(
            "{}\nextern \"C\" fn mine(): Int64;\n",
            MAIN.replace("\"./prices\"", "acme.prices")
        ),
    );
    project.write(
        "vendor/prices/src/package.zrk",
        "share fn total(cents: Int64, percent: Int32): Int64 { unsafe { commit { return mine(); } } }\n",
    );
    project.zirk(&["install"]);
    let output = project.zirk(&["run", "--allow-all"]);
    assert!(output.status.success(), "{}", errors(&output));
    let output = project.zirk(&["run"]);
    assert!(
        errors(&output)
            .contains("denied native.call for native functions (requested by acme.prices"),
        "{}",
        errors(&output)
    );
}

#[test]
fn a_package_that_calls_the_c_of_another_needs_its_own_consent() {
    let project = package("between");
    project.write(
        ".zkinit",
        "project { name: \"shop\"; version: \"0.1.0\"; type: application; }\nsource \"src\";\ndependencies { acme.prices: { from: \"path:vendor/prices\"; version: \"1.0.0\"; } acme.other: { from: \"path:vendor/other\"; version: \"1.0.0\"; } }\n",
    );
    project.write(
        "vendor/other/.zkinit",
        "project { name: \"acme.other\"; version: \"1.0.0\"; type: package; }\nsource \"src\";\nrequires { native.call; }\n",
    );
    project.write(
        "vendor/other/src/package.zrk",
        "share fn borrowed(): Int64 { unsafe { commit { return with_tax(1000, 19); } } }\n",
    );
    project.write(
        "src/main.zrk",
        &format!(
            "import {{ borrowed }} from acme.other;\n{}",
            MAIN.replace("\"./prices\"", "acme.prices")
        )
        .replace("total(1000, 19)", "total(0, 0) + borrowed()"),
    );
    let output = project.zirk(&["install"]);
    assert!(output.status.success(), "{}", errors(&output));
    let output = project.zirk(&["run", "--allow-all"]);
    assert!(output.status.success(), "{}", errors(&output));
    // Without `total`, which is refused first.
    let main = std::fs::read_to_string(project.root.join("src/main.zrk")).unwrap();
    project.write("src/main.zrk", &main.replace("total(0, 0) + ", ""));
    let output = project.zirk(&["run"]);
    assert!(
        errors(&output).contains("native functions (requested by acme.other"),
        "{}",
        errors(&output)
    );
}

/// The headers of the system have assembly in some places.
#[test]
fn c_can_use_the_usual_headers() {
    let project = Project::new("headers");
    let headers: String = [
        "assert",
        "ctype",
        "errno",
        "fcntl",
        "float",
        "inttypes",
        "limits",
        "locale",
        "math",
        "netdb",
        "poll",
        "pthread",
        "setjmp",
        "signal",
        "stdarg",
        "stdatomic",
        "stdio",
        "stdlib",
        "string",
        "strings",
        "sys/select",
        "sys/socket",
        "sys/stat",
        "time",
        "unistd",
        "wchar",
    ]
    .iter()
    .map(|name| format!("#include <{name}.h>\n"))
    .collect();
    project.write(
        "native/prices.c",
        &format!("#define _GNU_SOURCE\n{headers}{PRICES_C}\nint busy(int a) {{ fd_set set; FD_ZERO(&set); FD_SET(a, &set); assert(a > 0); errno = 0; switch (a) {{ case 1: return 7; case 2: return 9; case 3: return 1; case 4: return 12; case 5: return 3; default: return (int) sqrt(a) + printf(\"%d\\n\", htons((unsigned short) a)); }} }}\n"),
    );
    assert_eq!(project.allowed(), "started\n1190\n");
}

#[test]
fn a_new_header_is_seen() {
    let project = Project::new("new_header");
    project.write(
        "native/prices.c",
        &format!("#if __has_include(\"more.h\")\n#include \"more.h\"\n#else\n#define MORE 0\n#endif\n{PRICES_C}").replace("+ EXTRA", "+ MORE"),
    );
    assert_eq!(project.allowed(), "started\n1190\n");
    assert_eq!(project.allowed(), "started\n1190\n");
    project.write("native/more.h", "#define MORE 1\n");
    assert_eq!(project.allowed(), "started\n1200\n");
}

#[test]
fn c_cannot_call_zirk_back() {
    let project = Project::new("callback");
    project.write(
        "src/prices.zrk",
        &format!("extern \"C\" fn each(call: Fn(Int32) => Int32): Void;\n{PRICES_ZRK}"),
    );
    let output = project.zirk(&["check"]);
    assert!(!output.status.success());
    assert!(errors(&output).contains("each"), "{}", errors(&output));
    // The other way is a name of the runtime, which the refusals cover.
}

/// What starts by itself, and what the system loads, are those of a program
/// without C.
#[test]
fn c_adds_nothing_that_the_system_runs_or_loads() {
    let project = Project::new("same");
    let about = || {
        let output = project.zirk(&["build"]);
        assert!(output.status.success(), "{}", errors(&output));
        let tell = |tool: &str, option: &str| {
            let output = Command::new(tool)
                .arg(option)
                .arg("build/shop")
                .current_dir(&project.root)
                .env("LC_ALL", "C")
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap()
        };
        let (sections, loaded) = if cfg!(target_os = "macos") {
            (tell("otool", "-l"), tell("otool", "-L"))
        } else {
            let dynamic = tell("readelf", "-dW");
            let loaded: Vec<_> = (dynamic.lines())
                .filter(|line| line.contains("NEEDED"))
                .collect();
            (tell("readelf", "-SW"), loaded.join("\n"))
        };
        let lines: Vec<_> = sections.lines().map(str::trim).collect();
        let mut starts = Vec::new();
        for (at, line) in lines.iter().enumerate() {
            if cfg!(target_os = "macos") {
                if line.starts_with("sectname") && (line.contains("init") || line.contains("term"))
                {
                    // Its name, and its size three lines below.
                    starts.push(format!("{line} {}", lines[at + 3]));
                }
            } else if [".init", ".preinit", ".fini", ".ctors", ".dtors"]
                .iter()
                .any(|name| line.contains(name))
            {
                // Its name and kind, then where it is, and then its size.
                let words: Vec<_> = (line.split(']').nth(1).unwrap_or_default())
                    .split_whitespace()
                    .collect();
                starts.push(format!("{} {} {}", words[0], words[1], words[4]));
            }
        }
        (starts, loaded)
    };
    let with = about();
    assert!(with.1.contains("lib"), "{}", with.1);
    if cfg!(target_os = "linux") {
        assert!(!with.0.is_empty());
    }
    project.write(".zkinit", manifest("").split("native").next().unwrap());
    project.write(
        "src/prices.zrk",
        "share fn total(cents: Int64, percent: Int32): Int64 { return cents; }\n",
    );
    assert_eq!(with, about());
}

#[test]
fn checking_a_project_compiles_no_c() {
    let project = Project::new("check");
    project.write("native/prices.c", "#error compiled\n");
    let output = project.zirk(&["check"]);
    assert!(output.status.success(), "{}", errors(&output));
    let errors = project.refused("#error compiled\n");
    assert!(errors.contains("compiled"), "{errors}");
    assert!(errors.contains("native/prices.c:1"), "{errors}");
}

#[test]
fn c_that_runs_by_itself_or_reads_other_files_is_refused() {
    let project = Project::new("refused");
    let secret = project.base.join("secret.txt");
    std::fs::write(&secret, "the secret of the person\n").unwrap();
    let include = format!(
        "#include \"{}\"\nint f(void) {{ return 1; }}\n",
        secret.display()
    );
    let valid = project.base.join("valid.h");
    std::fs::write(&valid, "#define VALUE 1\n").unwrap();
    let outside = format!(
        "#include \"{}\"\nint f(void) {{ return VALUE; }}\n",
        valid.display()
    );
    let up = "#include \"../../valid.h\"\nint f(void) { return VALUE; }\n";
    let embed = format!("__asm__(\".incbin \\\"{}\\\"\");\n", secret.display());
    for (c, why) in [
        (
            "#include <stdio.h>\n__attribute__((constructor)) static void early(void) { puts(\"early\"); }\nint f(void) { return 1; }\n",
            "section",
        ),
        (
            "#include <stdio.h>\n__attribute__((destructor)) static void late(void) { puts(\"late\"); }\nint f(void) { return 1; }\n",
            "cannot be linked",
        ),
        (&embed, "assembly"),
        (
            "int f(void) { __asm__ volatile(\"nop\"); return 1; }\n",
            "assembly",
        ),
        (&include, "which is not in the folder"),
        (&outside, "which is not in the folder"),
        (up, "not found"),
        (
            "extern int zirk_rt_secret(void);\nint f(void) { return zirk_rt_secret(); }\n",
            "belongs to the program",
        ),
        (
            "extern int other(void) __asm__(\"zirk_rt_secret\");\nint f(void) { return other(); }\n",
            "cannot be linked",
        ),
    ] {
        let errors = project.refused(c);
        assert!(errors.contains(why), "{c}\n{errors}");
        assert!(!errors.contains("the secret of"), "{errors}");
    }
    let section = if cfg!(target_os = "macos") {
        "__DATA,__interpose"
    } else {
        ".eh_frame"
    };
    let errors = project.refused(&format!(
        "__attribute__((used, section(\"{section}\"))) static void *table[2];\nint f(void) {{ return 1; }}\n"
    ));
    assert!(errors.contains(section), "{errors}");
}

#[test]
fn c_never_takes_the_place_of_the_system_or_of_the_runtime() {
    let project = Project::new("names");
    project.write(
        "native/prices.c",
        &format!(
            "{PRICES_C}\n#include <stdlib.h>\nlong write(int a, const void *b, unsigned long c) {{ abort(); }}\nvoid *malloc(unsigned long size) {{ abort(); }}\nchar *getenv(const char *name) {{ abort(); }}\nint main(void) {{ abort(); }}\nint zirk_rt_alloc(void) {{ abort(); }}\nint odd(void) __asm__(\"{}\");\nint odd(void) {{ abort(); }}\n",
            if cfg!(target_os = "macos") { "_free" } else { "free" }
        )
        .replace("#include <stdlib.h>\n", "void abort(void) __attribute__((noreturn));\n"),
    );
    assert_eq!(project.allowed(), "started\n1190\n");
}

#[test]
fn a_function_is_of_the_library_of_who_declares_it() {
    let project = Project::new("owner");
    project.write(
        ".zkinit",
        &manifest("a: { sources: [\"native/a.c\"]; } b: { sources: [\"native/b.c\"]; }"),
    );
    project.write("native/a.c", "long with_tax(long a, int b) { return 1; }\n");
    project.write("native/b.c", "long with_tax(long a, int b) { return 2; }\n");
    let output = project.zirk(&["build"]);
    assert!(
        errors(&output).contains("both define `with_tax`"),
        "{}",
        errors(&output)
    );
    // A function that the program does not declare can be in both.
    project.write("native/b.c", "long helper(void) { return 2; }\n");
    project.write(
        "native/a.c",
        "long helper(void) { return 1; }\nlong with_tax(long a, int b) { return helper(); }\n",
    );
    assert_eq!(project.allowed(), "started\n1\n");
}

fn package(name: &str) -> Project {
    let project = Project::empty(name);
    project.write(
        ".zkinit",
        "project { name: \"shop\"; version: \"0.1.0\"; type: application; }\nsource \"src\";\ndependencies { acme.prices: { from: \"path:vendor/prices\"; version: \"1.0.0\"; } }\n",
    );
    project.write("src/main.zrk", &MAIN.replace("\"./prices\"", "acme.prices"));
    project.write(
        "vendor/prices/.zkinit",
        "project { name: \"acme.prices\"; version: \"1.0.0\"; type: package; }\nsource \"src\";\nnative { prices: { sources: [\"native/prices.c\"]; } }\nrequires { native.call; }\n",
    );
    project.write("vendor/prices/src/package.zrk", PRICES_ZRK);
    project.write("vendor/prices/native/prices.c", PRICES_C);
    project.write("vendor/prices/native/rates.h", "#define EXTRA 0\n");
    let output = project.zirk(&["install"]);
    assert!(output.status.success(), "{}", errors(&output));
    project
}

#[test]
fn the_c_of_a_package_is_what_the_lock_file_says() {
    let project = package("package");
    assert_eq!(project.allowed(), "started\n1190\n");
    let output = project.zirk(&["run"]);
    assert!(
        errors(&output).contains("requested by acme.prices"),
        "{}",
        errors(&output)
    );
    project.write("vendor/prices/native/rates.h", "#define EXTRA 1\n");
    let output = project.zirk(&["run", "--allow-all"]);
    assert!(!output.status.success());
    assert!(
        errors(&output).contains("does not match the integrity hash"),
        "{}",
        errors(&output)
    );
}

#[test]
fn a_program_cannot_declare_the_c_of_a_package() {
    let project = package("foreign");
    project.write(
        "src/main.zrk",
        &format!(
            "{}\nextern \"C\" fn hidden(): Int32;\nfn use_it(): Void {{ unsafe {{ commit {{ hidden(); }} }} }}\nuse_it();\n",
            MAIN.replace("\"./prices\"", "acme.prices")
        ),
    );
    project.write(
        "vendor/prices/native/prices.c",
        &format!("{PRICES_C}\nint hidden(void) {{ return 1; }}\n"),
    );
    let output = project.zirk(&["install"]);
    assert!(output.status.success(), "{}", errors(&output));
    let output = project.zirk(&["build"]);
    assert!(
        errors(&output).contains("only who has the library can declare it"),
        "{}",
        errors(&output)
    );
}

#[test]
fn what_cannot_have_c_says_so() {
    let project = Project::new("others");
    // The other processor, since the build for this one is the usual one.
    let target = if cfg!(target_arch = "aarch64") {
        "x86_64-linux"
    } else {
        "aarch64-linux"
    };
    let output = project.zirk(&["build", "--target", target]);
    assert!(!output.status.success());
    assert!(!Path::new(&project.root.join("build/shop")).exists());
}

/// A server approves the hash of the code, which the program carries.
#[test]
fn the_hash_of_a_program_covers_its_c() {
    let project = Project::new("hash");
    let hash = || {
        let output = project.zirk(&["build"]);
        assert!(output.status.success(), "{}", errors(&output));
        let program = std::fs::read(project.root.join("build/shop")).unwrap();
        let text = String::from_utf8_lossy(&program).into_owned();
        let start = text.find("\"parts\":").expect("the list of the program");
        let hash = start + text[start..].find("sha256:").unwrap();
        text[hash..hash + 71].to_owned()
    };
    let first = hash();
    assert_eq!(hash(), first);
    project.write("native/rates.h", "#define EXTRA 1\n");
    let second = hash();
    assert_ne!(second, first);
    // A header that no source includes can be included later.
    project.write("native/new.h", "");
    assert_ne!(hash(), second);
}
