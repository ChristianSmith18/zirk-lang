//! What a program cannot reach is checked, but not generated.

#![cfg(all(feature = "backend", unix))]

use std::path::PathBuf;
use std::process::Command;

struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("zirk-unused-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create");
        Self(path)
    }

    fn zirk(&self, args: &[&str]) -> (bool, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
            .args(args)
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .output()
            .expect("run zirk");
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        (output.status.success(), text)
    }

    fn has(&self, symbol: &str) -> bool {
        let object = std::fs::read(self.0.join("build/program.o")).expect("the object");
        object
            .windows(symbol.len())
            .any(|bytes| bytes == symbol.as_bytes())
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const PROGRAM: &str = "import { println } from std.io::stdout;

contract Greeter {
    greet(): String;
}

class Reached implements Greeter {
    construct() {}
    greet(): String { return \"through a contract\"; }
}

class Forgotten implements Greeter {
    construct() {}
    greet(): String { return \"never\"; }
}

fn never_called(): String { return Forgotten().greet(); }

fn passed_as_a_value(): String { return \"through a value\"; }

fn call(action: Fn() => String): String { return action(); }

fn say(greeter: Greeter): Void { println(greeter.greet()); }

say(Reached());
println(call(passed_as_a_value));
";

#[test]
fn only_what_the_program_reaches_is_in_the_object() {
    let directory = Directory::new("object");
    std::fs::write(directory.0.join("program.zrk"), PROGRAM).expect("write");
    for options in [
        &["run", "program.zrk"][..],
        &["run", "program.zrk", "--release"],
    ] {
        let (_, output) = directory.zirk(options);
        assert_eq!(output, "through a contract\nthrough a value\n");
        assert!(directory.has("zk_say") || options.len() == 3);
        assert!(!directory.has("zk_never_called"), "{options:?}");
        assert!(!directory.has("zk_Forgotten"), "{options:?}");
    }
}

#[test]
fn a_mistake_in_code_nobody_calls_is_still_reported() {
    let directory = Directory::new("mistake");
    let program = PROGRAM.replace("Forgotten().greet()", "1");
    std::fs::write(directory.0.join("program.zrk"), program).expect("write");
    let (success, output) = directory.zirk(&["build", "program.zrk"]);
    assert!(!success && output.contains("return 1"), "{output}");
}
