//! An installed Zirk works without the repository it was built from.
//!
//! The installable folder is put together by `scripts/package-release.sh`,
//! moved elsewhere, and used under a macOS sandbox that denies reading the
//! repository, the build directory, and the Homebrew libraries.
#![cfg(all(feature = "backend", target_os = "macos"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Reaches the standard library through several packages, so a source that did
/// not travel with the compiler is missed.
const SEVERAL_MODULES: &str = r#"import { stdout } from std.io;
import { List } from std.collections;
import { Path } from std.path::path;
import { Env } from std.environment;
import { JSON } from std.json;

mut names: List<String> = List();
names.add("zirk");
stdout.println(names.length);
stdout.println(Path.of("a/b.txt").as_string());
try {
    stdout.println(JSON.stringify(names));
} catch JsonConversionError(error) {
    stdout.println(error.message());
}
match Env.get("ZIRK_INSTALLED_TEST_UNSET") {
    Ok(_) => stdout.println("set");
    Error(_) => stdout.println("unset");
}
"#;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Installed {
    zirk: PathBuf,
    profile: String,
}

impl Installed {
    fn command(&self, program: &Path, directory: &Path) -> Command {
        let mut command = Command::new("/usr/bin/sandbox-exec");
        command
            .args(["-p", &self.profile])
            .arg(program)
            .current_dir(directory)
            // What a user's shell has: no toolchain variables of this build.
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("HOME", directory);
        command
    }

    fn run(&self, directory: &Path, args: &[&str]) -> String {
        success(
            args,
            self.command(&self.zirk, directory).args(args).output(),
        )
    }
}

fn success(what: &[&str], output: std::io::Result<Output>) -> String {
    let output = output.expect("the command starts");
    assert!(
        output.status.success(),
        "{what:?} failed with {}\n{}{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn the_packaged_folder_works_without_the_repository() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let zirk = Path::new(env!("CARGO_BIN_EXE_zirk"));
    let bin_dir = zirk.parent().unwrap().canonicalize().unwrap();

    let scratch = std::env::temp_dir().join(format!("zirk-installed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let scratch = Scratch(scratch.canonicalize().unwrap());
    assert!(
        !scratch.0.starts_with(&repository),
        "the temporary directory must be outside the repository"
    );

    let packaged = scratch.0.join("packaged");
    let output = success(
        &["package-release.sh"],
        Command::new(repository.join("scripts/package-release.sh"))
            .arg("--bin-dir")
            .arg(&bin_dir)
            .arg("--out")
            .arg(&packaged)
            .output(),
    );
    let folder = PathBuf::from(output.lines().next().expect("the folder is printed"));
    let archive = PathBuf::from(output.lines().nth(1).expect("the archive is printed"));
    assert!(archive.is_file());

    // Installed somewhere else, from the archive.
    let elsewhere = scratch.0.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    success(
        &["tar"],
        Command::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&elsewhere)
            .output(),
    );
    let root = elsewhere.join(folder.file_name().unwrap());
    std::fs::remove_dir_all(&packaged).unwrap();
    success(
        &["shasum"],
        Command::new("/usr/bin/shasum")
            .args(["-a", "256", "-c", "SHA256SUMS"])
            .current_dir(&root)
            .output(),
    );

    let denied = [
        repository.clone(),
        bin_dir.clone(),
        PathBuf::from("/opt/homebrew"),
        PathBuf::from("/usr/local/opt"),
    ]
    .map(|path| format!("(subpath {:?})", path.display().to_string()))
    .join(" ");
    let installed = Installed {
        zirk: root.join("bin/zirk"),
        profile: format!("(version 1)(allow default)(deny file-read* {denied})"),
    };

    let work = scratch.0.join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(
        work.join("hello.zrk"),
        "import { stdout } from std.io;\nstdout.println(\"hello\");\n",
    )
    .unwrap();
    std::fs::write(work.join("modules.zrk"), SEVERAL_MODULES).unwrap();

    // The sandbox does deny the repository.
    let blocked = installed
        .command(Path::new("/bin/cat"), &work)
        .arg(repository.join("Cargo.toml"))
        .output()
        .unwrap();
    assert!(!blocked.status.success());

    assert!(installed.run(&work, &["--version"]).contains("(commit "));
    let check = root.join("bin/zirk-check");
    success(
        &["zirk-check", "--version"],
        installed.command(&check, &work).arg("--version").output(),
    );
    success(
        &["zirk-check", "modules.zrk"],
        installed.command(&check, &work).arg("modules.zrk").output(),
    );

    installed.run(&work, &["check", "hello.zrk"]);
    assert_eq!(installed.run(&work, &["run", "hello.zrk"]), "hello\n");
    for profile in [&[][..], &["--release"][..]] {
        let args = [&["build", "hello.zrk"][..], profile].concat();
        let built = installed.run(&work, &args);
        let executable = work.join(built.trim());
        assert_eq!(
            success(&["hello"], installed.command(&executable, &work).output()),
            "hello\n"
        );
    }
    assert_eq!(
        installed.run(&work, &["run", "modules.zrk"]),
        "1\na/b.txt\n[\"zirk\"]\nunset\n"
    );

    // Without Apple's developer tools, a build says what to install.
    let without_tools = installed
        .command(&installed.zirk, &work)
        .env("DEVELOPER_DIR", work.join("no-developer-tools"))
        .args(["build", "hello.zrk"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&without_tools.stderr);
    assert!(!without_tools.status.success(), "{stderr}");
    assert!(stderr.contains("xcode-select --install"), "{stderr}");

    installed.run(&work, &["new", "app"]);
    assert_eq!(
        installed.run(&work.join("app"), &["run"]),
        "Hello from Zirk!\n"
    );
}
