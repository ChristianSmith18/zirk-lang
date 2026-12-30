//! A value held `inmut::strict` that reaches code whose body is not known is
//! one error at the program's own call, however much of the library the
//! program uses.

use std::process::Command;

const LIBRARY: &str = "
fn pipeline(): Void {
    mut other: List<Int32> = [2];
    stdout.println(other.iterator().map((x: Int32): Int32 => x).to_list().length);
}
";

fn check(name: &str, program: &str) -> String {
    let path = std::env::temp_dir().join(format!("zirk-strict-{name}-{}.zrk", std::process::id()));
    let source = format!(
        "import {{ List }} from std.collections;\nimport {{ stdout }} from std.io;\n{program}{LIBRARY}"
    );
    std::fs::write(&path, source).expect("write the program");
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg("check")
        .arg(&path)
        .output()
        .expect("run the compiler");
    let _ = std::fs::remove_file(&path);
    assert!(!output.status.success(), "{name} was accepted");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn an_unknown_callee_is_one_error_at_the_programs_call() {
    for (name, program, reason) in [
        (
            "function_value",
            "fn grow(values: List<Int32>): Void { values.add(1); }
fn main(): Void {
    inmut::strict held: List<Int32> = [1];
    inmut f: Fn(List<Int32>) => Void = grow;
    f(held);
    pipeline();
}
main();
",
            "the function value `f`",
        ),
        (
            "callback",
            "fn each(f: Fn(List<Int32>) => Void): Void {
    inmut::strict held: List<Int32> = [1];
    f(held);
}
each((v: List<Int32>): Void => { v.add(1); });
pipeline();
",
            "the function value `f`",
        ),
        (
            "contract",
            "contract Grower { grow(values: List<Int32>): Void; }
class G implements Grower { public grow(values: List<Int32>): Void { values.add(1); } }
fn run(g: Grower): Void {
    inmut::strict held: List<Int32> = [1];
    g.grow(held);
}
run(G());
pipeline();
",
            "`G.grow`",
        ),
    ] {
        let errors = check(name, program);
        let count = errors
            .lines()
            .filter(|line| line.starts_with("error"))
            .count();
        assert_eq!(count, 1, "{name}: {errors}");
        assert!(errors.contains("error[E0430]"), "{name}: {errors}");
        assert!(errors.contains(reason), "{name}: {errors}");
        assert!(!errors.contains("<zirk>"), "{name}: {errors}");
    }
}
