//! Native/interpreter parity checks for the unified dynamic-object model.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_CASE: AtomicUsize = AtomicUsize::new(0);

fn interpreter_runner() -> PathBuf {
    if let Some(path) = std::env::var_os("ZIRK_REPRO") {
        return PathBuf::from(path);
    }
    let test_executable = std::env::current_exe().expect("test executable path");
    let profile = test_executable
        .parent()
        .and_then(Path::parent)
        .expect("Cargo test executable is under <profile>/deps");
    let runner = profile.join("examples").join(if cfg!(windows) {
        "interp_repro.exe"
    } else {
        "interp_repro"
    });
    assert!(
        runner.is_file(),
        "missing interpreter harness at {}; build it with `cargo build -p zirk-browser --example interp_repro` or set ZIRK_REPRO",
        runner.display()
    );
    runner
}

fn run_same_program(name: &str, program: &str) -> (Output, Output) {
    let case = NEXT_CASE.fetch_add(1, Ordering::Relaxed);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "object_engine_parity_{}_{}_{}",
        std::process::id(),
        case,
        name
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create isolated case directory");
    let source = dir.join(format!("{name}.zrk"));
    std::fs::write(&source, program).expect("write source fixture");
    let native = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .arg("run")
        .arg(&source)
        .current_dir(&dir)
        .output()
        .expect("run native compiler");
    let interpreted = Command::new(interpreter_runner())
        .arg(&source)
        .output()
        .expect("run interpreter harness");
    (native, interpreted)
}

fn normalize(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn interpreted_payload(output: &Output) -> String {
    normalize(&output.stdout)
        .lines()
        .skip(1)
        .filter(|line| !line.starts_with("[completion: "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_parity(name: &str, program: &str, expected: &str) {
    let (native, interpreted) = run_same_program(name, program);
    assert!(
        native.status.success(),
        "native `{name}` failed with status {:?}:\n{}\n{}",
        native.status,
        normalize(&native.stdout),
        normalize(&native.stderr)
    );
    assert!(
        interpreted.status.success(),
        "interpreter `{name}` failed with status {:?}:\n{}\n{}",
        interpreted.status,
        normalize(&interpreted.stdout),
        normalize(&interpreted.stderr)
    );
    assert_eq!(
        normalize(&native.stdout),
        expected,
        "native `{name}` output"
    );
    let mut payload = interpreted_payload(&interpreted);
    if !payload.is_empty() {
        payload.push('\n');
    }
    assert_eq!(payload, expected, "interpreter `{name}` output");
}

#[test]
fn generic_contract_method_specialization_matches_native_and_interpreter() {
    assert_parity(
        "generic_contract_method_specialization",
        r#"import { stdout } from std.io;
type Person = { age: Int32; name: String; };
contract Watched<T> {
    on<K from String & keyof T>(event: "{K}Changed", callback: Fn(T[K]) => Void): Void;
}

class PersonWatcher implements Watched<Person> {
    on<K from String & keyof Person>(event: "{K}Changed", callback: Fn(Person[K]) => Void): Void {
        stdout.println("called");
    }
}

fn attach(person: Watched<Person>): Void {
    person.on("ageChanged", (age): Void => { });
    person.on("nameChanged", (name): Void => { });
}
fn main(): Void {
    mut watcher: Watched<Person> = PersonWatcher();
    attach(watcher);
}
main();"#,
        "called\ncalled\n",
    );
}

#[test]
fn generic_trait_defaults_substitute_contract_types_for_each_adopter() {
    assert_parity(
        "generic_trait_default_substitution",
        r#"import { stdout } from std.io;
trait DefaultContainer<T from Clone> {
    value: T;
    echo(input: T): T { return input; }
    echo_many(input: List<T>): List<T> { return input; }
    get(): T { return this.value; }
    duplicate(): T { return this.value.clone(); }
}
class IntBox implements DefaultContainer<Int32> {
    value: Int32;
    construct(value: Int32) { this.value = value; }
}
class StringBox implements DefaultContainer<String> {
    value: String;
    construct(value: String) { this.value = value; }
}
fn main(): Void {
    mut i: IntBox = IntBox(7);
    mut s: StringBox = StringBox("ok");
    mut ci: DefaultContainer<Int32> = i;
    mut cs: DefaultContainer<String> = s;
    inmut numbers: List<Int32> = [9, 10];
    inmut words: List<String> = ["uno", "dos"];
    stdout.println(i.echo(42));
    stdout.println(i.get());
    stdout.println(s.echo("text"));
    stdout.println(s.get());
    stdout.println(i.duplicate());
    stdout.println(s.duplicate());
    stdout.println(i.echo_many(numbers)[0]);
    stdout.println(s.echo_many(words)[1]);
    stdout.println(ci.echo(84));
    stdout.println(cs.get());
}
main();"#,
        "42\n7\ntext\nok\n7\nok\n9\ndos\n84\nok\n",
    );
}

#[test]
fn nested_generic_contract_arguments_substitute_and_dispatch_recursively() {
    assert_parity(
        "nested_generic_contract_arguments",
        r#"import { stdout } from std.io;
enum Box<T> { Full(value: T) }
contract Container<T> {
    item: T;
    get(): T;
}
contract NestedContainer<T> implements Container<Box<T>> {}
class IntContainer implements NestedContainer<Int32> {
    item: Box<Int32>;
    construct(item: Box<Int32>) { this.item = item; }
    get(): Box<Int32> { return this.item; }
}
fn main(): Void {
    mut value: IntContainer = IntContainer(Box.Full(42));
    mut container: Container<Box<Int32>> = value;
    stdout.println(match container.get() {
        Box.Full(number) => number;
    });
}
main();"#,
        "42\n",
    );
}

#[test]
fn generic_enum_match_dispatches_after_recursive_substitution() {
    assert_parity(
        "generic_enum_match_recursive_substitution",
        r#"import { stdout } from std.io;
enum Box<T> { Full(value: T), Empty }
fn rebox<T>(box: Box<T>): Box<T> {
    return match box {
        Box.Full(value) => Box.Full(value);
        Box.Empty => Box.Empty;
    };
}
fn describe_int(box: Box<Int32>): String {
    return match box {
        Box.Full(value) => "full:" + value.to_string();
        Box.Empty => "empty";
    };
}
fn describe_string(box: Box<String>): String {
    return match box {
        Box.Full(value) => "full:" + value;
        Box.Empty => "empty";
    };
}
fn main(): Void {
    inmut number: Box<Int32> = Box.Full(42);
    inmut text: Box<String> = Box.Full("hola");
    inmut nested: Box<Box<String>> = Box.Full(Box.Full("nested"));
    inmut empty: Box<String> = Box.Empty;
    stdout.println(describe_int(rebox(number)));
    stdout.println(describe_string(rebox(text)));
    stdout.println(match rebox(nested) {
        Box.Full(inner) => describe_string(inner);
        Box.Empty => "empty";
    });
    stdout.println(describe_string(rebox(empty)));
}
main();"#,
        "full:42\nfull:hola\nfull:nested\nempty\n",
    );
}

#[test]
fn datetime_collection_keys_match_native_and_interpreter() {
    assert_parity(
        "datetime_collection_keys",
        r#"import { stdout } from std.io;
fn main(): Void {
    inmut first = DateTime(Date(2026, 10, 27), Time(9, 30));
    inmut equivalent = DateTime(Date(2026, 10, 27), Time(9, 30));
    mut map: Map<DateTime, Int32> = Map();
    map.set(first, 42);
    stdout.println(map.contains_key(equivalent).to_string());
    stdout.println((map.get(equivalent) ?? 0).to_string());
    mut set: Set<DateTime> = Set();
    stdout.println(set.add(first).to_string());
    stdout.println(set.add(equivalent).to_string());
    stdout.println(set.length.to_string());
}
main();"#,
        "true\n42\ntrue\nfalse\n1\n",
    );
}

#[test]
fn decimal_collection_keys_match_native_and_interpreter() {
    assert_parity(
        "decimal_collection_keys",
        r#"import { stdout } from std.io;
fn main(): Void {
    mut map: Map<Decimal, Int32> = Map();
    map.set(1.0, 7);
    stdout.println(map.contains_key(1.00).to_string());
    stdout.println((map.get(1.00) ?? 0).to_string());
    mut set: Set<Decimal> = Set();
    stdout.println(set.add(1.0).to_string());
    stdout.println(set.add(1.00).to_string());
    stdout.println(set.length.to_string());
}
main();"#,
        "true\n7\ntrue\nfalse\n1\n",
    );
}

#[test]
fn decimal_collection_keys_match_at_coefficient_and_scale_boundaries() {
    assert_parity(
        "decimal_collection_boundaries",
        r#"import { stdout } from std.io;
fn main(): Void {
    inmut upper = match Decimal.parse("99999999999999999999999999999999999999") {
        Ok(value) => value;
        Error(_) => Decimal(0);
    };
    inmut upper_scaled = match Decimal.parse("99999999999999999999999999999999999999") {
        Ok(value) => value;
        Error(_) => Decimal(0);
    };
    inmut tiny = match Decimal.parse("0.0000000000000000000000000000000000001") {
        Ok(value) => value;
        Error(_) => Decimal(0);
    };
    inmut tiny_scaled = match Decimal.parse("0.00000000000000000000000000000000000010") {
        Ok(value) => value;
        Error(_) => Decimal(0);
    };
    mut values: Set<Decimal> = Set();
    stdout.println(values.add(upper).to_string());
    stdout.println(values.add(upper_scaled).to_string());
    stdout.println(values.add(tiny).to_string());
    stdout.println(values.add(tiny_scaled).to_string());
    stdout.println(values.length.to_string());
    mut map: Map<Decimal, String> = Map();
    map.set(tiny, "smallest-scale-boundary");
    stdout.println((map.get(tiny_scaled) ?? "missing"));
    mut decimal_values: Map<Decimal, Decimal> = Map();
    decimal_values.set(upper, tiny);
    stdout.println((decimal_values.get(upper_scaled) ?? Decimal(0)).to_string());
}
main();"#,
        "true\nfalse\ntrue\nfalse\n2\nsmallest-scale-boundary\n0.0000000000000000000000000000000000001\n",
    );
}

#[test]
fn nullable_decimal_collection_keys_match_native_and_interpreter() {
    assert_parity(
        "nullable_decimal_collection_keys",
        r#"import { stdout } from std.io;
fn main(): Void {
    inmut absent: Decimal? = null;
    inmut first: Decimal? = 1.0;
    inmut equivalent: Decimal? = 1.00;
    mut values: Set<Decimal?> = Set();
    stdout.println(values.add(absent).to_string());
    stdout.println(values.add(absent).to_string());
    stdout.println(values.add(first).to_string());
    stdout.println(values.add(equivalent).to_string());
    stdout.println(values.length.to_string());
    mut map: Map<Decimal?, String> = Map();
    map.set(absent, "none");
    map.set(first, "some");
    stdout.println((map.get(absent) ?? "missing"));
    stdout.println((map.get(equivalent) ?? "missing"));
    stdout.println(map.length.to_string());
    mut tuple_values: Set<Tuple<Decimal?, Boolean>> = Set();
    stdout.println(tuple_values.add((absent, false)).to_string());
    stdout.println(tuple_values.add((absent, false)).to_string());
    stdout.println(tuple_values.add((first, false)).to_string());
    stdout.println(tuple_values.add((equivalent, false)).to_string());
    stdout.println(tuple_values.length.to_string());
    mut tuple_map: Map<Tuple<Decimal?, Boolean>, Int32> = Map();
    tuple_map.set((first, true), 42);
    stdout.println((tuple_map.get((equivalent, true)) ?? 0).to_string());
}
main();"#,
        "true\nfalse\ntrue\nfalse\n2\nnone\nsome\n2\ntrue\nfalse\ntrue\nfalse\n2\n42\n",
    );
}

#[test]
fn generated_decimal_arithmetic_values_preserve_collection_hash_coherence() {
    let mut program = String::from(
        "import { stdout } from std.io;\nfn main(): Void {\n\
         mut values: Set<Decimal> = Set();\n\
         mut entries: Map<Decimal, Int32> = Map();\n\
         inmut quarter: Decimal = Decimal.parse(\"0.25\") ?? Decimal(0);\n",
    );
    let mut expected = String::new();
    for value in 0..8_i32 {
        let whole = value * 7919 + 1;
        program.push_str(&format!(
            "inmut first_{value}: Decimal = Decimal.parse(\"{whole}.00\") ?? Decimal(0);\n\
             inmut equal_{value}: Decimal = Decimal.parse(\"{whole}.0\") ?? Decimal(0);\n\
             inmut arithmetic_{value}: Decimal = first_{value} + quarter;\n\
             inmut arithmetic_equal_{value}: Decimal = Decimal.parse(\"{whole}.25\") ?? Decimal(0);\n\
             stdout.println(values.add(first_{value}).to_string());\n\
             stdout.println(values.add(equal_{value}).to_string());\n\
             stdout.println(values.add(arithmetic_{value}).to_string());\n\
             stdout.println(values.add(arithmetic_equal_{value}).to_string());\n\
             entries.set(arithmetic_{value}, {value});\n\
             stdout.println((entries.get(arithmetic_equal_{value}) ?? -1).to_string());\n"
        ));
        expected.push_str(&format!("true\nfalse\ntrue\nfalse\n{value}\n"));
    }
    program.push_str("}\nmain();\n");
    assert_parity(
        "generated_decimal_collection_hash_coherence",
        &program,
        &expected,
    );
}

#[test]
fn canonically_equivalent_text_collection_keys_match_native_and_interpreter() {
    assert_parity(
        "canonical_text_collection_keys",
        r#"import { stdout } from std.io;
fn main(): Void {
    mut map: Map<String, Int32> = Map();
    map.set("é", 17);
    stdout.println(map.contains_key("é").to_string());
    stdout.println((map.get("é") ?? 0).to_string());
    mut set: Set<String> = Set();
    stdout.println(set.add("é").to_string());
    stdout.println(set.add("é").to_string());
    stdout.println(set.length.to_string());
    stdout.println(set.remove("é").to_string());
    stdout.println(set.add("é").to_string());
    stdout.println(set.length.to_string());
    mut chars: Set<Char> = Set();
    stdout.println(chars.add('é').to_string());
    stdout.println(chars.add('é').to_string());
    stdout.println(chars.remove('é').to_string());
    stdout.println(chars.add('é').to_string());
    stdout.println(chars.length.to_string());
}
main();"#,
        "true\n17\ntrue\nfalse\n1\ntrue\ntrue\n1\ntrue\nfalse\ntrue\ntrue\n1\n",
    );
}

#[test]
fn nullable_and_heterogeneous_tuple_collection_keys_match_native_and_interpreter() {
    assert_parity(
        "nullable_and_heterogeneous_tuple_collection_keys",
        r#"import { stdout } from std.io;
enum ScalarKey { Count(value: Int128), Ratio(value: Float64?), Empty }
fn main(): Void {
    mut nullable: Set<Int32?> = Set();
    stdout.println(nullable.add(null).to_string());
    stdout.println(nullable.add(null).to_string());
    stdout.println(nullable.add(7).to_string());
    stdout.println(nullable.length.to_string());
    mut tuples: Map<Tuple<Int32, Boolean>, Int32> = Map();
    tuples.set((1, true), 42);
    stdout.println(tuples.contains_key((1, true)).to_string());
    stdout.println((tuples.get((1, true)) ?? 0).to_string());
    mut tuple_set: Set<Tuple<Int32, Boolean>> = Set();
    stdout.println(tuple_set.add((1, true)).to_string());
    stdout.println(tuple_set.add((1, true)).to_string());
    stdout.println(tuple_set.length.to_string());
    mut float_tuples: Set<Tuple<Float64, Boolean>> = Set();
    stdout.println(float_tuples.add((0.0 as Float64, false)).to_string());
    stdout.println(float_tuples.add((-0.0 as Float64, false)).to_string());
    stdout.println(float_tuples.length.to_string());
    mut nullable_tuples: Set<Tuple<Int32?, Boolean>> = Set();
    inmut no_integer: Int32? = null;
    inmut one_integer: Int32? = 1;
    stdout.println(nullable_tuples.add((no_integer, false)).to_string());
    stdout.println(nullable_tuples.add((no_integer, false)).to_string());
    stdout.println(nullable_tuples.add((one_integer, false)).to_string());
    stdout.println(nullable_tuples.length.to_string());
    mut nullable_text: Set<String?> = Set();
    stdout.println(nullable_text.add(null).to_string());
    stdout.println(nullable_text.add(null).to_string());
    stdout.println(nullable_text.add("key").to_string());
    stdout.println(nullable_text.add("key").to_string());
    for value in nullable_text { stdout.println((value ?? "nil")); }
    stdout.println(nullable_text.remove(null).to_string());
    stdout.println(nullable_text.remove(null).to_string());
    stdout.println(nullable_text.remove("key").to_string());
    stdout.println(nullable_text.length.to_string());
    mut nullable_text_map: Map<String?, Int32> = Map();
    nullable_text_map.set(null, 5);
    nullable_text_map.set("key", 6);
    stdout.println(nullable_text_map.contains_key(null).to_string());
    stdout.println((nullable_text_map.get("key") ?? 0).to_string());
    for key in nullable_text_map.keys() { stdout.println((key ?? "nil")); }
    for entry in nullable_text_map.entries() { stdout.println(entry.to_string()); }
    mut enum_keys: Set<ScalarKey> = Set();
    stdout.println(enum_keys.add(ScalarKey.Count(1)).to_string());
    stdout.println(enum_keys.add(ScalarKey.Count(1)).to_string());
    stdout.println(enum_keys.add(ScalarKey.Ratio(0.0 as Float64)).to_string());
    stdout.println(enum_keys.add(ScalarKey.Ratio(-0.0 as Float64)).to_string());
    stdout.println(enum_keys.add(ScalarKey.Empty).to_string());
    stdout.println(enum_keys.add(ScalarKey.Empty).to_string());
    stdout.println(enum_keys.length.to_string());
    mut enum_map: Map<ScalarKey, Int32> = Map();
    enum_map.set(ScalarKey.Ratio(0.0 as Float64), 23);
    stdout.println((enum_map.get(ScalarKey.Ratio(-0.0 as Float64)) ?? 0).to_string());
}

main();"#,
        "true\nfalse\ntrue\n2\ntrue\n42\ntrue\nfalse\n1\ntrue\nfalse\n1\ntrue\nfalse\ntrue\n2\ntrue\nfalse\ntrue\nfalse\nnil\nkey\ntrue\nfalse\ntrue\n0\ntrue\n6\nnil\nkey\n(<Null>, 5)\n(key, 6)\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\n3\n23\n",
    );
}

#[test]
fn enum_text_collection_keys_use_variant_aware_content_snapshots() {
    assert_parity(
        "enum_text_collection_keys",
        r#"import { stdout } from std.io;
enum TextKey { Name(value: String), Character(value: Char), Empty }
fn main(): Void {
    mut source: String = "é";
    mut names: Set<TextKey> = Set();
    stdout.println(names.add(TextKey.Name(source)).to_string());
    source[0] = "x";
    stdout.println(names.contains(TextKey.Name("é")).to_string());
    stdout.println(names.contains(TextKey.Name("x")).to_string());
    stdout.println(names.add(TextKey.Name("é")).to_string());
    stdout.println(names.add(TextKey.Character('é')).to_string());
    stdout.println(names.add(TextKey.Character('é')).to_string());
    stdout.println(names.add(TextKey.Empty).to_string());
    stdout.println(names.add(TextKey.Empty).to_string());
    mut values: Map<TextKey, Int32> = Map();
    values.set(TextKey.Name("é"), 17);
    values.set(TextKey.Character('é'), 23);
    stdout.println((values.get(TextKey.Name("é")) ?? 0).to_string());
    stdout.println((values.get(TextKey.Character('é')) ?? 0).to_string());
    stdout.println(values.length.to_string());
}
main();"#,
        "true\ntrue\nfalse\nfalse\ntrue\nfalse\ntrue\nfalse\n17\n23\n2\n",
    );
}

#[test]
fn aggregate_set_removal_uses_declared_equality_and_preserves_order() {
    assert_parity(
        "aggregate_set_removal_order",
        r#"import { stdout } from std.io;
enum Key { Count(value: Int128), Empty }
enum NestedKey { Value(value: Tuple<Decimal?, Boolean>), Empty }
fn main(): Void {
    mut tuples: Set<Tuple<Int32, Boolean>> = Set();
    tuples.add((1, true));
    tuples.add((2, false));
    stdout.println(tuples.remove((1, true)).to_string());
    stdout.println(tuples.remove((1, true)).to_string());
    tuples.add((1, true));
    for key in tuples { stdout.println(key[0].to_string()); }
    mut nullable: Set<Tuple<Int32?, Boolean>> = Set();
    inmut absent: Int32? = null;
    inmut present: Int32? = 7;
    nullable.add((absent, false));
    nullable.add((present, false));
    stdout.println(nullable.remove((absent, false)).to_string());
    for key in nullable { stdout.println((key[0] ?? 0).to_string()); }
    mut enums: Set<Key> = Set();
    enums.add(Key.Count(10));
    enums.add(Key.Empty);
    stdout.println(enums.remove(Key.Count(10)).to_string());
    enums.add(Key.Count(10));
    for key in enums {
        match key {
            Key.Count(value) => stdout.println(value.to_string());
            Key.Empty => stdout.println("empty");
        }
    }
    inmut decimal_absent: Decimal? = null;
    inmut other_absent: Decimal? = null;
    inmut decimal_present: Decimal? = 1.00;
    inmut decimal_equivalent: Decimal? = 1.0;
    mut nested: Set<NestedKey> = Set();
    nested.add(NestedKey.Value((decimal_absent, false)));
    nested.add(NestedKey.Empty);
    stdout.println(nested.remove(NestedKey.Value((other_absent, false))).to_string());
    stdout.println(nested.remove(NestedKey.Value((decimal_absent, false))).to_string());
    nested.add(NestedKey.Value((decimal_present, true)));
    nested.add(NestedKey.Value((decimal_equivalent, true)));
    stdout.println(nested.length.to_string());
    for key in nested {
        match key {
            NestedKey.Value(_) => stdout.println("value");
            NestedKey.Empty => stdout.println("empty");
        }
    }
}
main();"#,
        "true\nfalse\n2\n1\ntrue\n7\ntrue\nempty\n10\ntrue\nfalse\n2\nempty\nvalue\n",
    );
}

#[test]
fn scalar_collection_hash_matrix_matches_native_and_interpreter() {
    let cases = [
        ("Int8", "1 as Int8"),
        ("Int16", "1 as Int16"),
        ("Int32", "1 as Int32"),
        ("Int64", "1 as Int64"),
        ("Int128", "1 as Int128"),
        ("UInt8", "1 as UInt8"),
        ("UInt16", "1 as UInt16"),
        ("UInt32", "1 as UInt32"),
        ("UInt64", "1 as UInt64"),
        ("UInt128", "1 as UInt128"),
        ("Float16", "1.5 as Float16"),
        ("Float32", "1.5 as Float32"),
        ("Float64", "1.5 as Float64"),
        ("Decimal", "1.5"),
        ("Boolean", "true"),
        ("Char", "'x'"),
        ("String", "\"key\""),
        ("Duration", "1s"),
        ("Date", "Date(2026, 10, 27)"),
        ("Time", "Time(9, 30)"),
        ("DateTime", "DateTime(Date(2026, 10, 27), Time(9, 30))"),
    ];
    let mut program = String::from("import { stdout } from std.io;\nfn main(): Void {\n");
    let mut expected = String::new();
    for (index, (ty, key)) in cases.iter().enumerate() {
        program.push_str(&format!(
            "    mut map_{index}: Map<{ty}, Int32> = Map();\n    map_{index}.set({key}, 17);\
             \n    stdout.println(map_{index}.contains_key({key}).to_string());\
             \n    stdout.println((map_{index}.get({key}) ?? 0).to_string());\
             \n    mut set_{index}: Set<{ty}> = Set();\
             \n    stdout.println(set_{index}.add({key}).to_string());\
             \n    stdout.println(set_{index}.add({key}).to_string());\
             \n    stdout.println(set_{index}.length.to_string());\n"
        ));
        expected.push_str("true\n17\ntrue\nfalse\n1\n");
        if *ty != "Decimal" {
            program.push_str(&format!(
                "    mut value_map_{index}: Map<Int32, {ty}> = Map();\n\
                 value_map_{index}.set({index}, {key});\n\
                 stdout.println(((value_map_{index}.get({index}) ?? {key}) == {key}).to_string());\n"
            ));
            expected.push_str("true\n");
        }
    }
    program.push_str("}\nmain();\n");
    assert_parity("scalar_collection_hash_matrix", &program, &expected);
}

#[test]
fn float128_collection_keys_match_native_and_interpreter() {
    let program = r#"import { stdout } from std.io;
fn main(): Void {
    mut key: Float128 = 1.5 as Float128;
    mut map: Map<Float128, Int32> = Map();
    map.set(key, 17);
    stdout.println(map.contains_key(key).to_string());
    stdout.println((map.get(key) ?? 0).to_string());
    mut set: Set<Float128> = Set();
    stdout.println(set.add(key).to_string());
    stdout.println(set.add(key).to_string());
    stdout.println(set.length.to_string());
}
main();"#;
    assert_parity(
        "float128_collection_keys",
        program,
        "true\n17\ntrue\nfalse\n1\n",
    );
}

#[test]
fn ordered_set_operations_and_add_results_match_native_and_interpreter() {
    let program = r#"import { stdout } from std.io;
fn main(): Void {
    mut left: Set<Int32> = Set();
    mut right: Set<Int32> = Set();
    stdout.println(left.add(3));
    stdout.println(left.add(1));
    stdout.println(left.add(3));
    left.add(4);
    right.add(1);
    right.add(2);
    right.add(4);
    stdout.println(left.union(right).to_string());
    stdout.println(left.intersection(right).to_string());
    stdout.println(left.difference(right).to_string());
    stdout.println(left.symmetric_difference(right).to_string());
    stdout.println(left.is_subset_of(right));
    stdout.println(left.is_superset_of(right));
    stdout.println(left.is_disjoint(right));
    stdout.println(left.to_string());
    stdout.println(right.to_string());
    for value in left { stdout.println(value.to_string()); }
}
main();"#;
    assert_parity(
        "ordered_set_operations",
        program,
        "true\ntrue\nfalse\n{1, 2, 3, 4}\n{1, 4}\n{3}\n{2, 3}\nfalse\nfalse\nfalse\n{1, 3, 4}\n{1, 2, 4}\n3\n1\n4\n",
    );
}

#[test]
fn map_key_and_value_snapshots_preserve_insertion_order_in_both_engines() {
    assert_parity(
        "map_typed_snapshots",
        include_str!("corpus/valid/map_typed_snapshots.zrk"),
        include_str!("corpus/valid/map_typed_snapshots.out"),
    );
}

#[test]
fn url_components_and_builder_match_in_both_engines() {
    assert_parity(
        "http_url_components",
        include_str!("corpus/valid/http_url_components.zrk"),
        include_str!("corpus/valid/http_url_components.out"),
    );
}

#[test]
fn mutable_text_collection_keys_and_elements_use_insertion_snapshots() {
    let program = r#"import { stdout } from std.io;
fn main(): Void {
    mut key: String = "one";
    mut map: Map<String, Int32> = Map();
    mut set: Set<String> = Set();
    map.set(key, 7);
    set.add(key);

    key[0] = 'd';
    stdout.println(map.contains_key("one").to_string());
    stdout.println((map.get("one") ?? 0).to_string());
    stdout.println(map.contains_key(key).to_string());
    stdout.println(set.contains("one").to_string());
    stdout.println(set.contains(key).to_string());

    mut map_keys: Array<String> = map.keys();
    mut exposed_map_key: String = map_keys[0];
    exposed_map_key[0] = 'x';
    stdout.println(map.contains_key("one").to_string());
    stdout.println(set.contains("one").to_string());
}
main();"#;
    assert_parity(
        "mutable_text_collection_snapshots",
        program,
        "true\n7\nfalse\ntrue\nfalse\ntrue\ntrue\n",
    );
}

#[test]
fn typed_collection_rendering_preserves_narrow_and_character_layouts() {
    let program = r#"import { stdout } from std.io;
fn main(): Void {
    mut values: Map<Int32, String> = Map();
    values.set(10, "ten");
    values.set(2, "two");
    values.set(1, "one");
    stdout.println(values.to_string());

    mut letters: Set<Char> = Set();
    letters.add('z');
    letters.add('a');
    stdout.println(letters.to_string());
}
main();"#;
    assert_parity(
        "typed_collection_rendering",
        program,
        "{1: one, 2: two, 10: ten}\n{a, z}\n",
    );
}

#[test]
fn aggregate_nullable_and_float128_map_values_match_both_engines() {
    assert_parity(
        "map_aggregate_values",
        include_str!("corpus/valid/map_aggregate_values.zrk"),
        include_str!("corpus/valid/map_aggregate_values.out"),
    );
}

#[test]
fn collection_failure_types_are_catchable_in_both_engines() {
    let program = r#"import { stdout } from std.io;
fn main(): Void {
    try {
        throw AllocationError("collection growth failed");
    } catch AllocationError(error) {
        stdout.println(error.message());
    }
    try {
        throw EmptyCollectionError("collection is empty");
    } catch EmptyCollectionError(error) {
        stdout.println(error.message());
    }
    try {
        throw EmptyCollectionError("collection is empty as a RuntimeError");
    } catch RuntimeError(error) {
        stdout.println(error.message());
    }
    inmut outcome: Result<Int32, EmptyCollectionError> = Result.Error(EmptyCollectionError("typed empty outcome"));
    match outcome {
        Result.Ok(_) => stdout.println("unexpected value");
        Result.Error(error) => stdout.println(error.message());
    }
}

main();"#;
    assert_parity(
        "collection_failure_types",
        program,
        "collection growth failed\ncollection is empty\ncollection is empty as a RuntimeError\ntyped empty outcome\n",
    );
}

#[test]
fn deque_constructor_has_interpreter_and_native_parity() {
    assert_parity(
        "deque_constructor",
        r#"import { stdout } from std.io;
fn main(): Void {
    mut deque: Deque<Int32> = Deque();
    deque.push_back(1);
    deque.push_front(0);
    deque.push_back(2);
    stdout.println(deque.length.to_string());
    stdout.println(deque.to_string());
    for value in deque { stdout.println(value.to_string()); }
    match deque.pop_front() {
        Result.Ok(value) => stdout.println(value.to_string());
        Result.Error(_) => stdout.println("empty");
    }
    match deque.pop_back() {
        Result.Ok(value) => stdout.println(value.to_string());
        Result.Error(_) => stdout.println("empty");
    }
    deque.clear();
    stdout.println(deque.is_empty.to_string());
    match deque.front() {
        Result.Ok(_) => stdout.println("unexpected");
        Result.Error(_) => stdout.println("empty");
    }
    mut changing: Deque<Int32> = Deque();
    changing.push_back(1);
    try {
        for value in changing { changing.push_back(value); }
    } catch IteratorInvalidatedError(_) {
        stdout.println("invalidated");
    }
}
main();"#,
        "3\n[0, 1, 2]\n0\n1\n2\n0\n2\ntrue\nempty\ninvalidated\n",
    );
}

#[test]
fn queue_and_stack_preserve_fifo_and_lifo_in_both_engines() {
    assert_parity(
        "queue_stack_order",
        r#"import { stdout } from std.io;
fn main(): Void {
    mut queue: Queue<Int32> = Queue();
    queue.enqueue(1);
    queue.enqueue(2);
    match queue.dequeue() {
        Result.Ok(value) => stdout.println(value.to_string());
        Result.Error(_) => stdout.println("empty");
    }
    match queue.peek() {
        Result.Ok(value) => stdout.println(value.to_string());
        Result.Error(_) => stdout.println("empty");
    }
    mut stack: Stack<Int32> = Stack();
    stack.push(1);
    stack.push(2);
    match stack.peek() {
        Result.Ok(value) => stdout.println(value.to_string());
        Result.Error(_) => stdout.println("empty");
    }
    stack.clear();
}

main();"#,
        "1\n2\n2\n",
    );
}

#[test]
fn priority_queue_is_minimum_first_and_iterable_in_both_engines() {
    assert_parity(
        "priority_queue_order",
        r#"import { stdout } from std.io;
fn main(): Void {
    mut values: PriorityQueue<Int32> = PriorityQueue();
    values.enqueue(3);
    values.enqueue(1);
    values.enqueue(2);
    stdout.println(values.length.to_string());
    for value in values { stdout.println(value.to_string()); }
    match values.dequeue() {
        Result.Ok(value) => stdout.println(value.to_string());
        Result.Error(_) => stdout.println("empty");
    }
    stdout.println(values.is_empty.to_string());
}

main();"#,
        "3\n1\n2\n3\n1\nfalse\n",
    );
}

#[test]
fn sequence_families_preserve_reference_and_composite_elements() {
    assert_parity(
        "sequence_family_layouts",
        r#"import { stdout } from std.io;
fn main(): Void {
    mut deque: Deque<String> = Deque();
    deque.push_back("deque-value");
    match deque.pop_front() {
        Result.Ok(value) => stdout.println(value);
        Result.Error(_) => stdout.println("empty");
    }
    mut composite_deque: Deque<Tuple<Int32, String>> = Deque();
    composite_deque.push_back((6, "deque-composite"));
    match composite_deque.pop_front() {
        Result.Ok(value) => stdout.println((value == (6, "deque-composite")).to_string());
        Result.Error(_) => stdout.println("empty");
    }
    mut queue: Queue<Tuple<Int32, String>> = Queue();
    queue.enqueue((7, "queue-value"));
    match queue.dequeue() {
        Result.Ok(value) => stdout.println((value == (7, "queue-value")).to_string());
        Result.Error(_) => stdout.println("empty");
    }
    mut stack: Stack<Tuple<Int32, String>> = Stack();
    stack.push((8, "stack-value"));
    match stack.pop() {
        Result.Ok(value) => stdout.println((value == (8, "stack-value")).to_string());
        Result.Error(_) => stdout.println("empty");
    }
    mut priorities: PriorityQueue<String> = PriorityQueue();
    priorities.enqueue("zulu");
    priorities.enqueue("alpha");
    match priorities.dequeue() {
        Result.Ok(value) => stdout.println(value);
        Result.Error(_) => stdout.println("empty");
    }
}
main();"#,
        "deque-value\ntrue\ntrue\ntrue\nalpha\n",
    );
}

#[test]
fn map_iteration_is_invalidated_by_structural_mutation_only() {
    let program = r#"import { stdout } from std.io;
fn main(): Void {
    mut values: Map<Int32, Int32> = Map();
    values.set(1, 10);
    values.set(2, 20);
    for entry in values {
        values.set(1, 11);
    }
    stdout.println("replacement completed");
    try {
        for entry in values {
            values.set(3, 30);
        }
    } catch IteratorInvalidatedError(error) {
        stdout.println("insertion invalidated");
    }
    stdout.println(values.length.to_string());
    try {
        for entry in values {
            values.remove(2);
        }
    } catch IteratorInvalidatedError(error) {
        stdout.println("removal invalidated");
    }
    stdout.println(values.length.to_string());
}
main();"#;
    assert_parity(
        "map_iteration_invalidation",
        program,
        "replacement completed\ninsertion invalidated\n3\nremoval invalidated\n2\n",
    );
}

#[test]
fn mutable_reference_collection_keys_use_identity_in_both_engines() {
    assert_parity(
        "reference_identity_collection_keys",
        include_str!("corpus/valid/reference_identity_collection_keys.zrk"),
        include_str!("corpus/valid/reference_identity_collection_keys.out"),
    );
}

#[test]
fn list_remove_results_match_native_and_interpreter() {
    assert_parity(
        "collections_list_remove",
        include_str!("corpus/valid/collections_list_remove.zrk"),
        include_str!("corpus/valid/collections_list_remove.out"),
    );
}

#[test]
fn contract_reference_set_keys_keep_underlying_object_identity() {
    assert_parity(
        "contract_reference_set_identity",
        r#"import { stdout } from std.io;
contract HasValue { value: Int32; }
class MutableValue implements HasValue {
    mut value: Int32;
    construct(value: Int32) { this.value = value; }
}
fn main(): Void {
    mut concrete: MutableValue = MutableValue(7);
    mut first_view: HasValue = concrete;
    mut second_view: HasValue = concrete;
    mut distinct: HasValue = MutableValue(7);
    mut values: Set<HasValue> = Set();
    stdout.println(values.add(first_view).to_string());
    stdout.println(values.add(second_view).to_string());
    stdout.println(values.add(distinct).to_string());
    concrete.value = 9;
    stdout.println(values.contains(second_view).to_string());
    stdout.println(values.remove(second_view).to_string());
    stdout.println(values.remove(first_view).to_string());
    stdout.println(values.length.to_string());
    for value in values { stdout.println(value.value.to_string()); }
    inmut absent: HasValue? = null;
    inmut present: HasValue? = first_view;
    mut nullable: Set<HasValue?> = Set();
    stdout.println(nullable.add(absent).to_string());
    stdout.println(nullable.add(absent).to_string());
    stdout.println(nullable.add(present).to_string());
    stdout.println(nullable.contains(present).to_string());
    stdout.println(nullable.remove(absent).to_string());
    stdout.println(nullable.remove(absent).to_string());
    stdout.println(nullable.remove(present).to_string());
    stdout.println(nullable.length.to_string());
}
main();"#,
        "true\nfalse\ntrue\ntrue\ntrue\nfalse\n1\n7\ntrue\nfalse\ntrue\ntrue\ntrue\nfalse\ntrue\n0\n",
    );
}

#[test]
fn float128_arithmetic_comparison_and_format_match_native_and_interpreter() {
    let program = r#"import { stdout } from std.io;
fn main(): Void {
    mut precise: Float128 = 123456789012345678901234567890;
    mut negative_integer: Int128 = -123456789012345678901234567890;
    mut negative: Float128 = negative_integer as Float128;
    mut unsigned_integer: UInt128 = 123456789012345678901234567890;
    mut unsigned: Float128 = unsigned_integer as Float128;
    mut fraction: Float128 = 1.23456;
    stdout.println(precise);
    stdout.println(negative);
    stdout.println(unsigned);
    stdout.println(fraction.format(".3"));
    stdout.println(fraction.format(".3e"));
    stdout.println((1.5 as Float128 + 0.25 as Float128).format(".2"));
    stdout.println(((1.5 as Float128) > (1.0 as Float128)).to_string());
    mut from64: Float128 = (0.1 as Float64) as Float128;
    stdout.println(from64);
    stdout.println((from64 as Float64).to_string());
    stdout.println(((42.75 as Float128) as Int32).to_string());
    stdout.println(((1.0 as Float128) / (0.0 as Float128)).to_string());
    try {
        inmut nan: Float128 = (0.0 as Float128) / (0.0 as Float128);
        stdout.println(nan);
    } catch FloatNanError(error) {
        stdout.println("FloatNanError:" + error.message());
    }
}

main();"#;
    assert_parity(
        "float128_arithmetic_format",
        program,
        "1.2345678901234567890123456789e29\n-1.2345678901234567890123456789e29\n1.2345678901234567890123456789e29\n1.235\n1.235e0\n1.75\ntrue\n0.100000000000000005551115123125782702\n0.1\n42\ninf\nFloatNanError:Float operation produced an indeterminate result (NaN)\n",
    );
}

#[test]
fn float_format_counts_are_bounded_in_both_engines() {
    assert_parity(
        "float_format_limits",
        r#"import { stdout } from std.io;
fn main(): Void {
    inmut x: Float64 = 1.5;
    stdout.println(x.format(".70000").length);
    stdout.println(x.format("70000").length);
    stdout.println((1.5 as Float128).format("070000.2").length);
    stdout.println(x.format("08.2"));
}
main();"#,
        "10002\n10000\n10000\n00001.50\n",
    );
}

#[test]
fn floating_collection_keys_normalize_signed_zero_in_both_engines() {
    let program = r#"import { stdout } from std.io;
fn main(): Void {
    mut positive_half: Float16 = 0.0;
    mut negative_half: Float16 = -0.0;
    mut half_values: Set<Float16> = Set();
    stdout.println(half_values.add(positive_half).to_string());
    stdout.println(half_values.add(negative_half).to_string());
    stdout.println(half_values.length.to_string());
    mut half_map: Map<Float16, Float16> = Map();
    half_map.set(positive_half, negative_half);
    stdout.println((half_map.get(positive_half) ?? positive_half).to_string());

    mut positive_single: Float32 = 0.0;
    mut negative_single: Float32 = -0.0;
    mut single_values: Set<Float32> = Set();
    stdout.println(single_values.add(positive_single).to_string());
    stdout.println(single_values.add(negative_single).to_string());
    stdout.println(single_values.length.to_string());
    mut single_map: Map<Float32, Float32> = Map();
    single_map.set(positive_single, negative_single);
    stdout.println((single_map.get(positive_single) ?? positive_single).to_string());

    mut positive_zero: Float64 = 0.0;
    mut negative_zero: Float64 = -0.0;
    mut values: Set<Float64> = Set();
    stdout.println(values.add(positive_zero).to_string());
    stdout.println(values.add(negative_zero).to_string());
    stdout.println(values.length.to_string());
    stdout.println(values.contains(negative_zero).to_string());

    mut map: Map<Float64, Int32> = Map();
    map.set(positive_zero, 17);
    stdout.println((map.get(negative_zero) ?? 0).to_string());
    stdout.println(map.contains_key(negative_zero).to_string());

    mut float_values: Map<Float64, Float64> = Map();
    float_values.set(positive_zero, negative_zero);
    stdout.println((float_values.get(positive_zero) ?? 1.0).to_string());


    mut positive_quad: Float128 = 0.0 as Float128;
    mut negative_quad: Float128 = -0.0 as Float128;
    mut quad_values: Set<Float128> = Set();
    stdout.println(quad_values.add(positive_quad).to_string());
    stdout.println(quad_values.add(negative_quad).to_string());
    stdout.println(quad_values.length.to_string());
    mut quad_map: Map<Float128, Int128> = Map();
    inmut wide_value: Int128 = 123456789012345678901234567890;
    quad_map.set(positive_quad, wide_value);
    stdout.println((quad_map.get(negative_quad) ?? 0 as Int128).to_string());

    mut wide_keys: Set<Int128> = Set();
    inmut first_wide: Int128 = 123456789012345678901234567890;
    inmut second_wide: Int128 = 123456789012345678901234567891;
    stdout.println(wide_keys.add(first_wide).to_string());
    stdout.println(wide_keys.add(second_wide).to_string());
    stdout.println(wide_keys.add(first_wide).to_string());
    stdout.println(wide_keys.length.to_string());
    mut wide_map: Map<Int128, String> = Map();
    wide_map.set(second_wide, "wide-key");
    stdout.println((wide_map.get(second_wide) ?? "missing"));
}
main();"#;
    assert_parity(
        "floating_collection_keys_signed_zero",
        program,
        "true\nfalse\n1\n-0\ntrue\nfalse\n1\n-0\ntrue\nfalse\n1\ntrue\n17\ntrue\n-0\ntrue\nfalse\n1\n123456789012345678901234567890\ntrue\ntrue\nfalse\n2\nwide-key\n",
    );
}

#[test]
fn floating_collection_keys_distinguish_infinities_and_preserve_equal_lookups() {
    let program = r#"import { stdout } from std.io;
fn main(): Void {
    inmut positive16: Float16 = Float16.parse("inf") ?? 0.0;
    inmut negative16: Float16 = Float16.parse("-inf") ?? 0.0;
    inmut positive64: Float64 = Float64.parse("inf") ?? 0.0;
    inmut negative64: Float64 = Float64.parse("-inf") ?? 0.0;
    inmut positive32: Float32 = Float32.parse("inf") ?? 0.0;
    inmut negative32: Float32 = Float32.parse("-inf") ?? 0.0;
    inmut positive128: Float128 = Float128.parse("inf") ?? 0.0;
    inmut negative128: Float128 = Float128.parse("-inf") ?? 0.0;

    mut values16: Set<Float16> = Set();
    stdout.println(values16.add(positive16).to_string());
    stdout.println(values16.add(negative16).to_string());
    stdout.println(values16.length.to_string());
    mut entries16: Map<Float16, Int32> = Map();
    entries16.set(positive16, 161);
    entries16.set(negative16, 162);
    stdout.println((entries16.get(positive16) ?? 0).to_string());
    stdout.println((entries16.get(negative16) ?? 0).to_string());

    mut values64: Set<Float64> = Set();
    stdout.println(values64.add(positive64).to_string());
    stdout.println(values64.add(positive64).to_string());
    stdout.println(values64.add(negative64).to_string());
    stdout.println(values64.length.to_string());
    stdout.println(values64.contains(positive64).to_string());
    stdout.println(values64.contains(negative64).to_string());
    mut entries64: Map<Float64, Int32> = Map();
    entries64.set(positive64, 41);
    entries64.set(negative64, 42);
    stdout.println((entries64.get(positive64) ?? 0).to_string());
    stdout.println((entries64.get(negative64) ?? 0).to_string());

    mut values32: Set<Float32> = Set();
    stdout.println(values32.add(positive32).to_string());
    stdout.println(values32.add(negative32).to_string());
    stdout.println(values32.length.to_string());
    mut entries32: Map<Float32, Int32> = Map();
    entries32.set(positive32, 31);
    entries32.set(negative32, 32);
    stdout.println((entries32.get(positive32) ?? 0).to_string());
    stdout.println((entries32.get(negative32) ?? 0).to_string());

    mut values128: Set<Float128> = Set();
    stdout.println(values128.add(positive128).to_string());
    stdout.println(values128.add(negative128).to_string());
    stdout.println(values128.length.to_string());
    mut entries128: Map<Float128, Int32> = Map();
    entries128.set(positive128, 1281);
    entries128.set(negative128, 1282);
    stdout.println((entries128.get(positive128) ?? 0).to_string());
    stdout.println((entries128.get(negative128) ?? 0).to_string());
}
main();"#;
    assert_parity(
        "floating_collection_keys_infinities",
        program,
        "true\ntrue\n2\n161\n162\ntrue\nfalse\ntrue\n2\ntrue\ntrue\n41\n42\ntrue\ntrue\n2\n31\n32\ntrue\ntrue\n2\n1281\n1282\n",
    );
}

#[test]
fn repeated_scalar_tuple_keys_use_recursive_value_equality() {
    let program = r#"import { stdout } from std.io;
enum Token {
    Number(value: Int32),
    Error(code: Int32),
    Missing
}
fn main(): Void {
    mut points: Set<Tuple<Int32, Int32>> = Set();
    stdout.println(points.add((1, 2)).to_string());
    stdout.println(points.add((1, 2)).to_string());
    stdout.println(points.contains((1, 2)).to_string());
    stdout.println(points.contains((2, 1)).to_string());
    mut labels: Map<Tuple<Int64, Int64>, String> = Map();
    labels.set((4 as Int64, 9 as Int64), "point");
    stdout.println((labels.get((4 as Int64, 9 as Int64)) ?? "missing"));
    stdout.println(labels.contains_key((9 as Int64, 4 as Int64)).to_string());
    mut nested: Set<Tuple<Tuple<Int32, Int32>, Tuple<Int32, Int32>>> = Set();
    stdout.println(nested.add(((1, 2), (3, 4))).to_string());
    stdout.println(nested.add(((1, 2), (3, 4))).to_string());
    mut tokens: Set<Token> = Set();
    stdout.println(tokens.add(Token.Number(7)).to_string());
    stdout.println(tokens.add(Token.Number(7)).to_string());
    stdout.println(tokens.add(Token.Error(7)).to_string());
    stdout.println(tokens.contains(Token.Error(7)).to_string());
}
main();"#;
    assert_parity(
        "repeated_scalar_tuple_keys",
        program,
        "true\nfalse\ntrue\nfalse\npoint\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\ntrue\n",
    );
}

#[test]
fn dynamic_object_patterns_and_rest_match_across_engines() {
    let program = r#"import { stdout } from std.io;
fn main(): Void {
    inmut profile: Object = { id: 7, name: "Ada", active: true };
    inmut { id, ... details } = profile;
    stdout.println(id as Int32);
    stdout.println(details.name as String);
    stdout.println(details.active as Boolean);
    inmut { id: profile_id, name: profile_name, ... flags } = profile;
    stdout.println(profile_id as Int32);
    stdout.println(profile_name as String);
    stdout.println(flags.active as Boolean);
}
main();

"#;
    assert_parity("object_rest", program, "7\nAda\ntrue\n7\nAda\ntrue\n");
}

#[test]
fn scalar_union_matching_has_native_interpreter_parity() {
    let program = r#"import { stdout } from std.io;
type Value = Int32 | String;
fn identity(value: Value): Value { return value; }
fn apply(transform: Fn(Value) => Value, value: Value): Value { return transform(value); }
fn choose(flag: Boolean): Value {
    if flag { return "ready"; }
    return 42;
}
fn checked(flag: Boolean): Value throws InvalidArgumentError {
    if flag { return "ready"; }
    throw InvalidArgumentError("missing value");
}
fn classify(value: Value): String {
    return match value { 42 => "number"; "ready" => "text"; _ => "other"; };
}
fn main(): Void {
    stdout.println(classify(identity(42)));
    stdout.println(classify(identity("ready")));
    stdout.println(classify(apply(identity, 42)));
    stdout.println(classify(apply(identity, "ready")));
    stdout.println(classify(choose(true)));
    stdout.println(classify(choose(false)));
    try {
        stdout.println(classify(checked(false)));
    } catch InvalidArgumentError(_) {
        stdout.println("caught");
    } finally {
        stdout.println("cleanup");
    }
}
main();
"#;
    assert_parity(
        "scalar_union",
        program,
        "number\ntext\nnumber\ntext\ntext\nnumber\ncaught\ncleanup\n",
    );
}

#[test]
fn class_reference_union_narrowing_has_native_interpreter_parity() {
    let program = r#"import { stdout } from std.io;
class Dog {
    name: String;
    construct(name: String) { this.name = name; }
}
class Cat {
    name: String;
    construct(name: String) { this.name = name; }
}
type Animal = Dog | Cat;
fn describe(animal: Animal): String {
    if animal is Dog { return "dog " + animal.name; }
    if animal is Cat { return "cat " + animal.name; }
    return "unknown";
}
fn main(): Void {
    stdout.println(describe(Dog("Rex")));
    stdout.println(describe(Cat("Miso")));
}
main();
"#;
    assert_parity("class_reference_union", program, "dog Rex\ncat Miso\n");
}

#[test]
fn payload_enum_union_narrowing_has_native_interpreter_parity() {
    let program = r#"import { stdout } from std.io;
enum Message { Success(value: String), Failure(code: Int32), Empty }
type Value = Message | Int32;
fn describe(value: Value): String {
    return match value {
        7 => "number";
        Message.Success(text) => "success " + text;
        Message.Failure(code) => "failure " + code.to_string();
        Message.Empty => "empty";
        _ => "other";
    };
}
fn category(value: Value): String {
    if value is Message { return "message"; }
    return "integer";
}
fn main(): Void {
    stdout.println(describe(7));
    stdout.println(describe(Message.Success("ready")));
    stdout.println(describe(Message.Failure(23)));
    stdout.println(describe(Message.Empty));
    stdout.println(category(Message.Success("tagged")));
    stdout.println(category(7));
}
main();
"#;
    assert_parity(
        "payload_enum_union",
        program,
        "number\nsuccess ready\nfailure 23\nempty\nmessage\ninteger\n",
    );
}

#[test]
fn generic_list_union_payload_dispatch_has_native_interpreter_parity() {
    let program = r#"import { stdout } from std.io;
enum Message { Text(value: String), Count(value: Int32) }
type Value = Message | Boolean;
fn describe(value: Value): String {
    return match value {
        Message.Text(text) => "text " + text;
        Message.Count(count) => "count " + count.to_string();
        true => "true";
        false => "false";
        _ => "other";
    };
}
fn render_all(values: List<Value>): Void {
    for value in values { stdout.println(describe(value)); }
}
fn main(): Void {
    mut values: List<Value> = List();
    values.add(Message.Text("nested"));
    values.add(true);
    values.add(Message.Count(42));
    render_all(values);
    mut current: Value = Message.Count(1);
    current = true;
    current = Message.Text("assigned");
    stdout.println(describe(current));
}
main();
"#;
    assert_parity(
        "generic_list_union_payload",
        program,
        "text nested\ntrue\ncount 42\ntext assigned\n",
    );
}

#[test]
fn map_union_values_round_trip_and_match_across_engines() {
    let program = r#"import { stdout } from std.io;
enum StoredMessage { Text(value: String), Empty }
type Value = StoredMessage | Int32;
fn describe(value: Value?): String {
    return match value {
        null => "missing";
        7 => "number";
        StoredMessage.Text(text) => "text " + text;
        StoredMessage.Empty => "empty";
        _ => "other";
    };
}
fn main(): Void {
    mut values: Map<String, Value> = Map();
    values.set("text", StoredMessage.Text("stored"));
    values.set("number", 7);
    values.set("empty", StoredMessage.Empty);
    stdout.println(describe(values.get("text")));
    stdout.println(describe(values.get("number")));
    stdout.println(describe(values.get("empty")));
    stdout.println(describe(values.get("missing")));
}
main();
"#;
    assert_parity(
        "map_union_values",
        program,
        "text stored\nnumber\nempty\nmissing\n",
    );
}

#[test]
fn union_narrowing_survives_return_error_nested_match_and_finally() {
    let program = r#"import { stdout } from std.io;
type Payload = { kind: "text"; text: String };
type Value = Payload | Int32;
fn describe(value: Value): String {
    if value is Payload {
        return match value.kind {
            "text" => value.text;
        };
    }
    return "number";
}
fn fail(value: Value): String throws InvalidArgumentError {
    if value is Payload { throw InvalidArgumentError(value.text); }
    return "number";
}
fn main(): Void {
    inmut value: Value = { kind: "text", text: "payload stays live" };
    stdout.println(describe(value));
    try {
        stdout.println(fail(value));
    } catch InvalidArgumentError(error) {
        stdout.println(error.message());
    } finally {
        stdout.println(describe(value));
        stdout.println("cleanup");
    }
}
main();
"#;
    assert_parity(
        "union_narrowing_control_flow",
        program,
        "payload stays live\npayload stays live\npayload stays live\ncleanup\n",
    );
}

#[test]
fn collection_reference_union_has_native_interpreter_parity() {
    let program = r#"import { stdout } from std.io;
type Value = Int32 | Array<Int32> | List<Int32> | Map<String, Int32> | Set<Int32> | Deque<Int32> | Queue<Int32> | Stack<Int32>;
type IntArray = Array<Int32>;
type IntList = List<Int32>;
type IntMap = Map<String, Int32>;
type IntSet = Set<Int32>;
type IntDeque = Deque<Int32>;
type IntQueue = Queue<Int32>;
type IntStack = Stack<Int32>;
fn describe(value: Value): String {
    if value is IntArray { return "array " + value.length.to_string(); }
    if value is IntList { return "list " + value.length.to_string(); }
    if value is IntMap { return "map " + (value.get("answer") ?? 0).to_string(); }
    if value is IntSet { return "set " + value.contains(10).to_string(); }
    if value is IntDeque { return "deque " + value.length.to_string(); }
    if value is IntQueue { return "queue " + value.length.to_string(); }
    if value is IntStack { return "stack " + value.length.to_string(); }
    return "number " + value.to_string();
}

fn make_value(kind: Int32): Value {
    if kind == 1 {
        mut values: List<Int32> = List();
        values.add(10);
        values.add(20);
        return values;
    }
    if kind == 2 {
        mut values: Map<String, Int32> = Map();
        values.set("answer", 42);
        return values;
    }
    if kind == 3 {
        mut values: Set<Int32> = Set();
        values.add(10);
        return values;
    }
    if kind == 4 {
        mut values: Array<Int32> = Array(1);
        values[0] = 30;
        return values;
    }
    if kind == 5 {
        mut values: Deque<Int32> = Deque();
        values.push_back(50);
        return values;
    }
    if kind == 6 {
        mut values: Queue<Int32> = Queue();
        values.enqueue(60);
        return values;
    }
    if kind == 7 {
        mut values: Stack<Int32> = Stack();
        values.push(70);
        return values;
    }
    return 7;
}
fn main(): Void {
    stdout.println(describe(make_value(0)));
    stdout.println(describe(make_value(1)));
    stdout.println(describe(make_value(2)));
    stdout.println(describe(make_value(3)));
    stdout.println(describe(make_value(4)));
    stdout.println(describe(make_value(5)));
    stdout.println(describe(make_value(6)));
    stdout.println(describe(make_value(7)));
}
main();
"#;
    assert_parity(
        "collection_reference_union",
        program,
        "number 7\nlist 2\nmap 42\nset true\narray 1\ndeque 1\nqueue 1\nstack 1\n",
    );
}

#[test]
fn union_elements_round_trip_through_ordered_sequences_in_both_engines() {
    assert_parity(
        "union_ordered_sequence_elements",
        r#"import { stdout } from std.io;
type Item = Int32 | String;
fn main(): Void {
    mut deque: Deque<Item> = Deque();
    deque.push_back(3);
    deque.push_back("d");
    for item in deque {
        match item {
            3 => stdout.println("3");
            "d" => stdout.println("d");
            _ => stdout.println("other");
        }
    }
    mut queue: Queue<Item> = Queue();
    queue.enqueue(4);
    queue.enqueue("q");
    match queue.dequeue() {
        Result.Ok(item) => {
            match item {
                4 => stdout.println("4");
                "q" => stdout.println("q");
                _ => stdout.println("other");
            }
        }
        Result.Error(_) => stdout.println("empty");
    }
    mut stack: Stack<Item> = Stack();
    stack.push(5);
    stack.push("s");
    match stack.pop() {
        Result.Ok(item) => {
            match item {
                5 => stdout.println("5");
                "s" => stdout.println("s");
                _ => stdout.println("other");
            }
        }
        Result.Error(_) => stdout.println("empty");
    }
}
main();"#,
        "3\nd\n4\ns\n",
    );
}

#[test]
fn managed_union_elements_in_all_sequence_families_match_across_engines() {
    assert_parity(
        "managed_union_sequence_families",
        r#"import { stdout } from std.io;
class Payload {
    text: String;
    construct(text: String) { this.text = text; }
}
type Item = Payload | Int32;
fn show(item: Item): Void {
    if item is Payload { stdout.println(item.text); }
    else { stdout.println(item.to_string()); }
}
fn main(): Void {
    mut array: Array<Item> = [Payload("array")];
    mut list: List<Item> = List();
    list.add(Payload("list"));
    mut deque: Deque<Item> = Deque();
    deque.push_back(Payload("deque"));
    mut queue: Queue<Item> = Queue();
    queue.enqueue(Payload("queue"));
    mut stack: Stack<Item> = Stack();
    stack.push(Payload("stack"));
    show(array[0]);
    for value in list { show(value); }
    for value in deque { show(value); }
    match queue.dequeue() {
        Result.Ok(value) => show(value);
        Result.Error(_) => stdout.println("queue-empty");
    }
    match stack.pop() {
        Result.Ok(value) => show(value);
        Result.Error(_) => stdout.println("stack-empty");
    }
}
main();"#,
        "array\nlist\ndeque\nqueue\nstack\n",
    );
}

#[test]
fn mixed_literal_union_matching_has_native_interpreter_parity() {
    let program = r#"import { stdout } from std.io;
type State = "ready" | "failed" | 0 | 1 | true | false;
fn describe(value: State): String {
    return match value {
        "ready" => "ready";
        "failed" => "failed";
        0 => "zero";
        1 => "one";
        true => "true";
        false => "false";
    };
}
fn main(): Void {
    stdout.println(describe("ready"));
    stdout.println(describe(1));
    stdout.println(describe(false));
}
main();
"#;
    assert_parity("literal_union", program, "ready\none\nfalse\n");
}

#[test]
fn nullable_union_matching_has_native_interpreter_parity() {
    let program = r#"import { stdout } from std.io;
type Value = Int32 | String?;
fn describe(value: Value): String {
    return match value {
        null => "empty";
        9 => "number";
        "zirk" => "text";
        _ => "other";
    };
}
fn main(): Void {
    stdout.println(describe(null));
    stdout.println(describe(9));
    stdout.println(describe("zirk"));
}
main();
"#;
    assert_parity("nullable_union", program, "empty\nnumber\ntext\n");
}

#[test]
fn enum_singleton_union_matching_has_native_interpreter_parity() {
    let program = r#"import { stdout } from std.io;
enum Shade { Red, Blue }
type Color = Shade.Red | Shade.Blue;
fn describe(value: Color): String {
    return match value {
        Shade.Red => "warm";
        Shade.Blue => "cool";
    };
}
fn main(): Void {
    stdout.println(describe(Shade.Red));
    stdout.println(describe(Shade.Blue));
}
main();
"#;
    assert_parity("enum_singleton_union", program, "warm\ncool\n");
}

#[test]
fn numeric_and_temporal_singleton_unions_match_across_engines() {
    let program = r#"import { stdout } from std.io;
type Wait = 250ms | 1s;
type Day = Date(2026, 12, 25) | Date(2027, 1, 1);
type Ratio = 1.5f64 | 2.5f64;
type Money = 1.25 | 2.5;
type Letter = 'a' | 'b';
fn wait(value: Wait): String { return match value { 250ms => "short"; 1s => "long"; }; }
fn day(value: Day): String { return match value { Date(2026, 12, 25) => "holiday"; Date(2027, 1, 1) => "new year"; }; }
fn ratio(value: Ratio): String { return match value { 1.5f64 => "first"; 2.5f64 => "second"; }; }
fn money(value: Money): String { return match value { 1.25 => "first"; 2.5 => "second"; }; }
fn letter(value: Letter): String { return match value { 'a' => "first"; 'b' => "second"; }; }
fn main(): Void {
    stdout.println(wait(1s));
    stdout.println(day(Date(2027, 1, 1)));
    stdout.println(ratio(2.5f64));
    stdout.println(money(2.5));
    stdout.println(letter('b'));
}

main();
"#;
    assert_parity(
        "numeric_temporal_singleton_unions",
        program,
        "long\nnew year\nsecond\nsecond\nsecond\n",
    );
}

#[test]
fn structural_union_discriminants_and_narrowing_match_across_engines() {
    let program = r#"import { stdout } from std.io;
type NumberEntry = { kind: "number"; value: Int32 };
type TextEntry = { kind: "text"; value: String };
type Entry = NumberEntry | TextEntry;
fn show(entry: Entry): Void {
    if entry.kind == "number" { stdout.println("number {entry.value}"); }
    else if entry.kind == "text" { stdout.println("text {entry.value}"); }
}
fn main(): Void {
    inmut first: Entry = { kind: "number", value: 42 };
    inmut second: Entry = { kind: "text", value: "ready" };
    show(first);
    show(second);
}
main();
"#;
    assert_parity(
        "structural_union_discriminants",
        program,
        "number 42\ntext ready\n",
    );
}

#[test]
fn structural_union_three_alternatives_match_across_engines() {
    let program = r#"import { stdout } from std.io;
type NumberEntry = { kind: "number"; value: Int32 };
type TextEntry = { kind: "text"; value: String };
type FlagEntry = { kind: "flag"; value: Boolean };
type Entry = NumberEntry | TextEntry | FlagEntry;
fn show(entry: Entry): Void {
    if entry.kind == "number" { stdout.println("number {entry.value}"); }
    else if entry.kind == "text" { stdout.println("text {entry.value}"); }
    else if entry.kind == "flag" { stdout.println("flag {entry.value}"); }
}
fn main(): Void {
    inmut number: Entry = { kind: "number", value: 42 };
    inmut text: Entry = { kind: "text", value: "ready" };
    inmut flag: Entry = { kind: "flag", value: true };
    show(number);
    show(text);
    show(flag);
}
main();
"#;
    assert_parity(
        "structural_union_three_alternatives",
        program,
        "number 42\ntext ready\nflag true\n",
    );
}

#[test]
fn structural_union_with_scalar_alternative_matches_across_engines() {
    let program = r#"import { stdout } from std.io;
type TextEntry = { kind: "text"; value: String };
type Entry = TextEntry | 42;
fn identity(entry: Entry): Entry { return entry; }
fn show(entry: Entry): String {
    inmut result: Entry = identity(entry);
    return match result { 42 => "number"; _ => result.value; };
}
fn main(): Void {
    inmut text: Entry = { kind: "text", value: "ready" };
    inmut number: Entry = 42;
    stdout.println(show(text));
    stdout.println(show(number));
}
main();
"#;
    assert_parity(
        "structural_union_scalar_alternative",
        program,
        "ready\nnumber\n",
    );
}

#[test]
fn captured_structural_union_payload_matches_across_engines() {
    let program = r#"import { stdout } from std.io;
type Payload = { text: String };
type Value = Payload | 42;
fn main(): Void {
    inmut captured: Value = { text: "captured structural payload" };
    inmut read: Fn() => Value = (): Value => captured;
    inmut value: Value = read();
    stdout.println(match value { 42 => "number"; _ => value.text; });
}
main();
"#;
    assert_parity(
        "captured_structural_union_payload",
        program,
        "captured structural payload\n",
    );
}

#[test]
fn structural_intersection_view_keeps_identity_across_engines() {
    let program = r#"import { stdout } from std.io;
type Named = { name: String };
type Numbered = { id: Int32 };
type IdentifiedPerson = Named & Numbered;
fn describe(value: IdentifiedPerson): String { return "{value.name}:{value.id}"; }
fn main(): Void {
    mut person: IdentifiedPerson = { name: "Ada", id: 7 };
    mut same: IdentifiedPerson = person;
    same.id = 8;
    stdout.println(describe(person));
}
main();
"#;
    assert_parity("structural_intersection_view", program, "Ada:8\n");
}

#[test]
fn class_contract_intersection_view_keeps_identity_across_engines() {
    let program = r#"import { stdout } from std.io;
contract Named { name: String; }
contract Identified { id: Int32; }
class Entity {
    id: Int32;
    construct(id: Int32) { this.id = id; }
}
class Person extends Entity implements Named, Identified {
    name: String;
    construct(name: String, id: Int32) { super(id); this.name = name; }
}
type NamedPerson = Person & Entity & Named & Identified;
fn describe(value: NamedPerson): String { return value.name + ":" + value.id.to_string(); }
fn main(): Void {
    mut person: NamedPerson = Person("Ada", 7);
    mut same: NamedPerson = person;
    same.name = "Grace";
    same.id = 8;
    stdout.println(describe(person));
}
main();
"#;
    assert_parity("class_contract_intersection_view", program, "Grace:8\n");
}

#[test]
fn open_template_indexed_callback_matches_native_and_interpreter() {
    let program = r#"import { stdout } from std.io;
fn on<T, K from String & keyof T>(value: T, event: "{K}Changed", new_value: T[K], callback: Fn(T[K]) => Void): Void {
    callback(new_value);
}
fn main(): Void {
    inmut person: { age: Int32; name: String } = { age: 42, name: "Ada" };
    on(person, "ageChanged", person.age, (age): Void => { stdout.println(age); });
}
main();
"#;
    assert_parity("open_template_indexed_callback", program, "42\n");
}

#[test]
fn contract_sealing_missing_reads_and_class_properties_match_across_engines() {
    for (name, source, expected) in [
        (
            "dynamic_object_named_read",
            include_str!("corpus/valid/dynamic_object_named_read.zrk"),
            include_str!("corpus/valid/dynamic_object_named_read.out"),
        ),
        (
            "json_stringify_dynamic",
            include_str!("corpus/valid/json_stringify_dynamic.zrk"),
            include_str!("corpus/valid/json_stringify_dynamic.out"),
        ),
        (
            "json_generated_codec",
            include_str!("corpus/valid/json_generated_codec.zrk"),
            include_str!("corpus/valid/json_generated_codec.out"),
        ),
        (
            "json_generated_codec_implicit_json",
            include_str!("corpus/valid/json_generated_codec_implicit_json.zrk"),
            include_str!("corpus/valid/json_generated_codec_implicit_json.out"),
        ),
        (
            "json_generated_codec_collections",
            include_str!("corpus/valid/json_generated_codec_collections.zrk"),
            include_str!("corpus/valid/json_generated_codec_collections.out"),
        ),
        (
            "json_generated_codec_field_defaults",
            include_str!("corpus/valid/json_generated_codec_field_defaults.zrk"),
            include_str!("corpus/valid/json_generated_codec_field_defaults.out"),
        ),
        (
            "json_generated_codec_payload_enum",
            include_str!("corpus/valid/json_generated_codec_payload_enum.zrk"),
            include_str!("corpus/valid/json_generated_codec_payload_enum.out"),
        ),
        (
            "json_stringify_pretty_dynamic",
            include_str!("corpus/valid/json_stringify_pretty_dynamic.zrk"),
            include_str!("corpus/valid/json_stringify_pretty_dynamic.out"),
        ),
        (
            "json_canonicalize_dynamic",
            include_str!("corpus/valid/json_canonicalize_dynamic.zrk"),
            include_str!("corpus/valid/json_canonicalize_dynamic.out"),
        ),
        (
            "json_streaming_public_api",
            include_str!("corpus/valid/json_streaming_public_api.zrk"),
            include_str!("corpus/valid/json_streaming_public_api.out"),
        ),
        (
            "jsonpath_dynamic",
            include_str!("corpus/valid/jsonpath_dynamic.zrk"),
            include_str!("corpus/valid/jsonpath_dynamic.out"),
        ),
        (
            "jsonschema_dynamic",
            include_str!("corpus/valid/jsonschema_dynamic.zrk"),
            include_str!("corpus/valid/jsonschema_dynamic.out"),
        ),
        (
            "contract_conformance",
            include_str!("corpus/valid/dynamic_object_contract_conformance.zrk"),
            include_str!("corpus/valid/dynamic_object_contract_conformance.out"),
        ),
        (
            "callable_contract_operations",
            include_str!("corpus/valid/object_callable_contract_operations.zrk"),
            include_str!("corpus/valid/object_callable_contract_operations.out"),
        ),
        (
            "missing_property",
            include_str!("corpus/valid/dynamic_object_missing_read_catch.zrk"),
            include_str!("corpus/valid/dynamic_object_missing_read_catch.out"),
        ),
        (
            "class_dynamic_properties",
            include_str!("corpus/valid/class_dynamic_object_properties.zrk"),
            include_str!("corpus/valid/class_dynamic_object_properties.out"),
        ),
        (
            "dynamic_cast_mismatch",
            include_str!("corpus/valid/dynamic_cast_mismatch_catch.zrk"),
            include_str!("corpus/valid/dynamic_cast_mismatch_catch.out"),
        ),
        (
            "object_identity",
            include_str!("corpus/valid/structural_equality.zrk"),
            include_str!("corpus/valid/structural_equality.out"),
        ),
        (
            "spread_and_rest",
            include_str!("corpus/valid/spread_rest_operators.zrk"),
            include_str!("corpus/valid/spread_rest_operators.out"),
        ),
    ] {
        assert_parity(name, source, expected);
    }
}

#[test]
fn json5_relaxed_values_and_errors_match_native_and_interpreter() {
    assert_parity(
        "json5_relaxed_values",
        r#"import { JSON } from std.json;
import { stdout } from std.io;
fn main(): Void {
    try {
        inmut value: Dynamic = JSON.parse5("\{ // relaxed syntax\n unquoted: 'text', hex: +0x10, fraction: .5, list: [1, 2,], duplicate: 1, duplicate: 2 \}");
        stdout.println(JSON.stringify(value));
    } catch JsonConversionError(_) { stdout.println("parse failed"); }
    try {
        inmut invalid: Dynamic = JSON.parse5("\{ value: '\\u12' \}");
        stdout.println(JSON.stringify(invalid));
    } catch JsonConversionError(_) { stdout.println("syntax caught"); }
}

main();"#,
        "{\"duplicate\":2.0,\"fraction\":0.5,\"hex\":16.0,\"list\":[1.0,2.0],\"unquoted\":\"text\"}\nsyntax caught\n",
    );
}

#[test]
fn instant_parse_arithmetic_and_format_match_across_engines() {
    assert_parity(
        "instant_temporal",
        include_str!("corpus/valid/instant_temporal.zrk"),
        "2024-03-10T07:30:00+00:00\n1710055800\n1710055800000\n1710055800000000000\n2024-03-10T07:30:00+00:00\ntrue\n2s\n-1\n-1\n-1\ntrue\n",
    );
}

#[test]
fn instant_unix_factories_and_range_errors_match_across_engines() {
    let source = r#"import { stdout } from std.io;
fn main(): Void {
    match Instant.from_unix_seconds(0) {
        Ok(value) => stdout.println(value);
        Error(_) => stdout.println("seconds error");
    };
    match Instant.from_unix_milliseconds(1000) {
        Ok(value) => stdout.println(value);
        Error(_) => stdout.println("milliseconds error");
    };
    match Instant.from_unix_nanoseconds(1500000000) {
        Ok(value) => stdout.println(value);
        Error(_) => stdout.println("nanoseconds error");
    };
    match Instant.from_unix_nanoseconds(-1) {
        Ok(value) => stdout.println(value);
        Error(_) => stdout.println("negative nanoseconds error");
    };
    stdout.println(match Instant.from_unix_seconds(1) {
        Ok(seconds) => match Instant.from_unix_milliseconds(1000) {
            Ok(milliseconds) => seconds == milliseconds;
            Error(_) => false;
        };
        Error(_) => false;
    });
    stdout.println(match Instant.from_unix_seconds(Int64.MAX) {
        Error(_) => true;
        Ok(_) => false;
    });
    stdout.println(match Instant.from_unix_nanoseconds(Int128.MAX) {
        Error(_) => true;
        Ok(_) => false;
    });
}
main();"#;
    assert_parity(
        "instant_unix_factories",
        source,
        "1970-01-01T00:00:00+00:00\n1970-01-01T00:00:01+00:00\n1970-01-01T00:00:01.500+00:00\n1969-12-31T23:59:59.999999999+00:00\ntrue\ntrue\ntrue\n",
    );
}

#[test]
fn time_zone_parsing_and_queries_match_native_and_interpreter() {
    assert_parity(
        "time_zone_parse",
        include_str!("corpus/valid/time_zone_parse.zrk"),
        include_str!("corpus/valid/time_zone_parse.out"),
    );
}

#[test]
fn zoned_datetime_conversion_preserves_the_instant_across_engines() {
    assert_parity(
        "zoned_datetime_facade",
        include_str!("corpus/valid/zoned_datetime_facade.zrk"),
        include_str!("corpus/valid/zoned_datetime_facade.out"),
    );
}

#[test]
fn local_zone_resolution_preserves_typed_dst_error_subclasses() {
    assert_parity(
        "typed_zone_resolution_errors",
        r#"import { stdout } from std.io;
import { Date, DateTime, Time, TimeZone } from std.time;
fn label(error: LocaleError): String {
    if error is AmbiguousLocalTimeError { return "ambiguous"; }
    if error is NonexistentLocalTimeError { return "nonexistent"; }
    if error is InvalidDstPolicyError { return "invalid-policy"; }
    if error is UnknownTimeZoneError { return "unknown-zone"; }
    if error is InvalidTimeZoneError { return "invalid-zone"; }
    if error is TemporalRangeError { return "out-of-range"; }
    return "generic";
}
fn main(): Void {
    match TimeZone.parse("Mars/Base") {
        Ok(_) => stdout.println("unexpected");
        Error(error) => stdout.println(label(error));
    };
    match TimeZone.parse("+25:00") {
        Ok(_) => stdout.println("unexpected");
        Error(error) => stdout.println(label(error));
    };
    match TimeZone.parse("America/New_York") {
        Ok(zone) => {
            match DateTime(Date(2024, 11, 3), Time(1, 30)).in_zone(zone, "reject", "reject") {
                Ok(_) => stdout.println("unexpected");
                Error(error) => stdout.println(label(error));
            };
            match DateTime(Date(2024, 3, 10), Time(2, 30)).in_zone(zone, "reject", "reject") {
                Ok(_) => stdout.println("unexpected");
                Error(error) => stdout.println(label(error));
            };
            match DateTime(Date(2024, 5, 1), Time(12, 0)).in_zone(zone, "bad", "reject") {
                Ok(_) => stdout.println("unexpected");
                Error(error) => stdout.println(label(error));
            };
        }
        Error(_) => stdout.println("zone-unavailable");
    };
}
main();"#,
        "unknown-zone\ninvalid-zone\nambiguous\nnonexistent\ninvalid-policy\n",
    );
}

#[test]
fn localized_temporal_formatting_matches_native_and_interpreter() {
    assert_parity(
        "temporal_locale",
        include_str!("corpus/valid/temporal_locale.zrk"),
        include_str!("corpus/valid/temporal_locale.out"),
    );
}

#[test]
fn localized_temporal_parsing_matches_native_and_interpreter() {
    assert_parity(
        "temporal_locale_parse",
        include_str!("corpus/valid/temporal_locale_parse.zrk"),
        include_str!("corpus/valid/temporal_locale_parse.out"),
    );
}

#[test]
fn localized_zoned_temporal_formatting_matches_native_and_interpreter() {
    assert_parity(
        "temporal_locale_zones",
        include_str!("corpus/valid/temporal_locale_zones.zrk"),
        "November 3, 2024 at 1:30:00\u{202f}AM Eastern Daylight Time\nNovember 3, 2024 at 1:30:00\u{202f}AM Eastern Standard Time\nambiguous time rejected\nMarch 10, 2024 at 3:30:00\u{202f}AM Eastern Daylight Time\n2024年3月10日 2:30:00 GMT+09:00\ninvalid DST policy rejected\n",
    );
}

#[test]
fn tagged_time_shifts_preserve_clock_carry_and_calendar_dst_order() {
    assert_parity(
        "timeshift_tagged_forms",
        include_str!("corpus/valid/timeshift_tagged_forms.zrk"),
        include_str!("corpus/valid/timeshift_tagged_forms.out"),
    );
}

#[test]
fn period_construction_parsing_and_formatting_match_across_engines() {
    assert_parity(
        "period_temporal",
        include_str!("corpus/valid/period_temporal.zrk"),
        include_str!("corpus/valid/period_temporal.out"),
    );
}

#[test]
fn composite_text_collection_keys_match_native_and_interpreter() {
    let program = include_str!("corpus/valid/composite_text_collection_keys.zrk");
    assert_parity(
        "composite_text_collection_keys",
        program,
        "41\nfalse\ntrue\ntrue\nfalse\n1\n2\ntrue\ntrue\ntrue\ntrue\nfalse\n2\n",
    );
}

#[test]
fn union_collection_keys_match_native_and_interpreter() {
    assert_parity(
        "union_collection_keys",
        include_str!("corpus/valid/union_collection_keys.zrk"),
        "70\n80\nfalse\n2\n81\n2\ntrue\ntrue\n93\n73\n2\n111\n2\n112\n100\nboolean\n5\n1\n31\n12\n5\n6\n2\n2\n",
    );
}

#[test]
fn union_scalar_collection_keys_match_native_and_interpreter() {
    assert_parity(
        "union_scalar_collection_keys",
        include_str!("corpus/valid/union_scalar_collection_keys.zrk"),
        "6\n1\n2\n7\n4\n5\n6\n6\ntrue\ntrue\n",
    );
}

#[test]
fn nested_aggregate_union_collections_match_native_and_interpreter() {
    assert_parity(
        "union_nested_aggregate_collection",
        include_str!("corpus/valid/union_nested_aggregate_collection.zrk"),
        "nested union payload\ntrue\n",
    );
}

#[test]
fn collections_iterator_adapters_match_native_and_interpreter() {
    // Deferred execution and the precedence of a declared method.
    assert_parity(
        "collections_iterator_adapters",
        include_str!("corpus/valid/collections_iterator_adapters.zrk"),
        include_str!("corpus/valid/collections_iterator_adapters.out"),
    );
}

#[test]
fn collections_union_conversions_match_native_and_interpreter() {
    assert_parity(
        "collections_union_conversions",
        include_str!("corpus/valid/collections_union_conversions.zrk"),
        include_str!("corpus/valid/collections_union_conversions.out"),
    );
}

#[test]
fn collections_wide_elements_match_native_and_interpreter() {
    assert_parity(
        "collections_wide_elements",
        include_str!("corpus/valid/collections_wide_elements.zrk"),
        include_str!("corpus/valid/collections_wide_elements.out"),
    );
}

#[test]
fn collections_inherited_iterator_match_native_and_interpreter() {
    assert_parity(
        "collections_inherited_iterator",
        include_str!("corpus/valid/collections_inherited_iterator.zrk"),
        include_str!("corpus/valid/collections_inherited_iterator.out"),
    );
}

#[test]
fn collections_eager_operations_match_native_and_interpreter() {
    assert_parity(
        "collections_eager_operations",
        include_str!("corpus/valid/collections_eager_operations.zrk"),
        include_str!("corpus/valid/collections_eager_operations.out"),
    );
}

#[test]
fn collections_sort_with_match_native_and_interpreter() {
    assert_parity(
        "collections_sort_with",
        include_str!("corpus/valid/collections_sort_with.zrk"),
        include_str!("corpus/valid/collections_sort_with.out"),
    );
}

#[test]
fn collections_conversions_match_native_and_interpreter() {
    assert_parity(
        "collections_conversions",
        include_str!("corpus/valid/collections_conversions.zrk"),
        include_str!("corpus/valid/collections_conversions.out"),
    );
}

#[test]
fn collections_lazy_adapters_match_native_and_interpreter() {
    assert_parity(
        "collections_lazy_adapters",
        include_str!("corpus/valid/collections_lazy_adapters.zrk"),
        include_str!("corpus/valid/collections_lazy_adapters.out"),
    );
}

#[test]
fn collections_terminals_match_native_and_interpreter() {
    assert_parity(
        "collections_terminals",
        include_str!("corpus/valid/collections_terminals.zrk"),
        include_str!("corpus/valid/collections_terminals.out"),
    );
}

#[test]
fn temporal_library_programs_match_native_and_interpreter() {
    for (name, program, expected) in [
        (
            "temporal_period_arithmetic",
            include_str!("corpus/valid/temporal_period_arithmetic.zrk"),
            include_str!("corpus/valid/temporal_period_arithmetic.out"),
        ),
        (
            "temporal_durations",
            include_str!("corpus/valid/temporal_durations.zrk"),
            include_str!("corpus/valid/temporal_durations.out"),
        ),
        (
            "temporal_clocks",
            include_str!("corpus/valid/temporal_clocks.zrk"),
            include_str!("corpus/valid/temporal_clocks.out"),
        ),
        (
            "generic_class_built_in_generic_code",
            include_str!("corpus/valid/generic_class_built_in_generic_code.zrk"),
            include_str!("corpus/valid/generic_class_built_in_generic_code.out"),
        ),
        (
            "temporal_duration_period_members",
            include_str!("corpus/valid/temporal_duration_period_members.zrk"),
            include_str!("corpus/valid/temporal_duration_period_members.out"),
        ),
        (
            "temporal_pattern_parsing",
            include_str!("corpus/valid/temporal_pattern_parsing.zrk"),
            include_str!("corpus/valid/temporal_pattern_parsing.out"),
        ),
        (
            "temporal_zones",
            include_str!("corpus/valid/temporal_zones.zrk"),
            include_str!("corpus/valid/temporal_zones.out"),
        ),
        (
            "temporal_typed_values",
            include_str!("corpus/valid/temporal_typed_values.zrk"),
            include_str!("corpus/valid/temporal_typed_values.out"),
        ),
    ] {
        assert_parity(name, program, &expected.replace("\r\n", "\n"));
    }
}

#[test]
fn collections_match_arm_calls_match_native_and_interpreter() {
    assert_parity(
        "collections_match_arm_calls",
        include_str!("corpus/valid/collections_match_arm_calls.zrk"),
        include_str!("corpus/valid/collections_match_arm_calls.out"),
    );
}

#[test]
fn tuple_patterns_match_identically_in_native_and_interpreter() {
    assert_parity(
        "tuple_patterns",
        r#"import { stdout } from std.io;

enum Shape { Dot, Pair(v: Tuple<Int32, String>), Both(v: Tuple<Int32, Int32>, flag: Boolean) }
enum Color { Red, Green }
enum Box<T> { Some(value: T), None }
class Node { inmut name: String; construct(name: String) { this.name = name; } }

fn make(): Tuple<Int32, String> { stdout.println("scrutinee evaluated"); return (2, "two"); }

fn describe(p: Tuple<Int32, Int32>): String {
    return match p {
        (0, 0) => "origin",
        (x, 0) => "x=" + x.to_string(),
        (0, y) => "y=" + y.to_string(),
        (x, y) => "point " + x.to_string() + " " + y.to_string(),
    };
}

fn bools(a: Boolean, b: Boolean): Int32 {
    match (a, b) {
        (true, true) => { return 3; }
        (true, false) => { return 2; }
        (false, true) => { return 1; }
        (false, false) => { return 0; }
    }
}

fn shape(s: Shape): String {
    return match s {
        Shape.Pair((0, name)) => "zero " + name,
        Shape.Pair((n, "x")) => "x " + n.to_string(),
        Shape.Pair((n, name)) => name + "=" + n.to_string(),
        Shape.Both((1, _), _) => "no",
        Shape.Both((a, b), flag) => "both " + (a + b).to_string(),
        Shape.Dot => "dot",
    };
}

fn nested(v: Tuple<Tuple<Int32, Char>, Tuple<Color, Float64>>): String {
    return match v {
        ((1, 'a'), (Color.Red, 1.5f64)) => "exact",
        ((n, _), (Color.Green, _)) => "green " + n.to_string(),
        ((_, c), (_, _)) => "other " + c.to_string(),
    };
}

fn nullable(p: Tuple<Int32?, String?>): String {
    return match p {
        (null, null) => "none",
        (null, s) => "no number",
        (5, _) => "five",
        (n, null) => "no text",
        (_, _) => "both",
    };
}

fn pick(n: Int32) { if n == 0 { return null; } return (n, n + 1); }
fn wide(p: Tuple<Int64, Duration>): Int32 {
    return match p { (50000, 2s) => 1, (_, _) => 0 };
}

fn generic(b: Box<Tuple<Int32, String>>): String {
    return match b {
        Box.Some((1, s)) => "one " + s,
        Box.Some((_, s)) => s,
        Box.None => "none",
    };
}

fn main(): Void {
match make() {
    (2, name) => stdout.println(name),
    (n, _) => stdout.println(n),
}
stdout.println(describe((0, 0)));
stdout.println(describe((4, 0)));
stdout.println(describe((0, 5)));
stdout.println(describe((6, 7)));
stdout.println(bools(true, true) * 1000 + bools(true, false) * 100 + bools(false, true) * 10 + bools(false, false));
stdout.println(shape(Shape.Pair((0, "a"))));
stdout.println(shape(Shape.Pair((3, "x"))));
stdout.println(shape(Shape.Pair((3, "y"))));
stdout.println(shape(Shape.Both((1, 2), true)));
stdout.println(shape(Shape.Both((1, 2), false)));
stdout.println(shape(Shape.Dot));
stdout.println(nested(((1, 'a'), (Color.Red, 1.5f64))));
stdout.println(nested(((9, 'a'), (Color.Green, 1.5f64))));
stdout.println(nested(((9, 'z'), (Color.Red, 1.5f64))));
inmut ni: Int32? = null; inmut ns: String? = null; inmut five: Int32? = 5; inmut six: Int32? = 6; inmut str: String? = "s";
stdout.println(nullable((ni, ns)));
stdout.println(nullable((ni, str)));
stdout.println(nullable((five, ns)));
stdout.println(nullable((six, ns)));
stdout.println(nullable((six, str)));
inmut big: Int64 = 50000; inmut small: Int64 = 5;
stdout.println(wide((big, 2s)));
stdout.println(wide((small, 2s)));
stdout.println(generic(Box.Some((1, "uno"))));
stdout.println(generic(Box.Some((2, "dos"))));
stdout.println(generic(Box.None));

mut i = 0;
mut acc = "";
while i < 200 {
    inmut pair = (Node("n" + i.to_string()), ("s" + i.to_string(), [i, i + 1]));
    match pair {
        (node, (text, values)) => {
            inmut junk = "garbage" + i.to_string() + node.name;
            if i == 199 { acc = node.name + text + values[1].to_string(); }
        }
    }
    i += 1;
}
stdout.println(acc);
inmut (da, (db, dc)) = (1, (2, 3));
stdout.println(da + db * 10 + dc * 100);
match pick(1) {
    (a, b) => stdout.println(a + b),
    null => stdout.println("null"),
}
match pick(0) {
    null => stdout.println("null"),
    (a, b) => stdout.println(a * 10 + b),
}
match pick(1) {
    (2, _) => stdout.println("two"),
    _ => stdout.println("other"),
}
}
main();
"#,
        "scrutinee evaluated\ntwo\norigin\nx=4\ny=5\npoint 6 7\n3210\nzero a\nx 3\ny=3\nno\nno\ndot\nexact\ngreen 9\nother z\nnone\nno number\nfive\nno text\nboth\n1\n0\none uno\ndos\nnone\nn199s199200\n321\n3\nnull\nother\n",
    );
}

#[test]
fn collections_for_over_iterators_match_native_and_interpreter() {
    assert_parity(
        "collections_for_over_iterators",
        include_str!("corpus/valid/collections_for_over_iterators.zrk"),
        include_str!("corpus/valid/collections_for_over_iterators.out"),
    );
}

#[test]
fn collections_union_literals_match_native_and_interpreter() {
    assert_parity(
        "collections_union_literals",
        include_str!("corpus/valid/collections_union_literals.zrk"),
        include_str!("corpus/valid/collections_union_literals.out"),
    );
}

#[test]
fn collections_structural_ops_match_native_and_interpreter() {
    assert_parity(
        "collections_structural_ops",
        include_str!("corpus/valid/collections_structural_ops.zrk"),
        include_str!("corpus/valid/collections_structural_ops.out"),
    );
}

#[test]
fn collections_generic_lists_match_native_and_interpreter() {
    assert_parity(
        "collections_generic_lists",
        include_str!("corpus/valid/collections_generic_lists.zrk"),
        include_str!("corpus/valid/collections_generic_lists.out"),
    );
}

#[test]
fn collections_map_set_members_match_native_and_interpreter() {
    assert_parity(
        "collections_map_set_members",
        include_str!("corpus/valid/collections_map_set_members.zrk"),
        include_str!("corpus/valid/collections_map_set_members.out"),
    );
}

#[test]
fn collections_content_equality_matches_native_and_interpreter() {
    assert_parity(
        "collections_content_equality",
        include_str!("corpus/valid/collections_content_equality.zrk"),
        include_str!("corpus/valid/collections_content_equality.out"),
    );
}

#[test]
fn collections_views_match_native_and_interpreter() {
    assert_parity(
        "collections_views",
        include_str!("corpus/valid/collections_views.zrk"),
        include_str!("corpus/valid/collections_views.out"),
    );
}

#[test]
fn collections_equality_under_changes_matches_native_and_interpreter() {
    assert_parity(
        "collections_equality_changes",
        include_str!("corpus/valid/collections_equality_changes.zrk"),
        include_str!("corpus/valid/collections_equality_changes.out"),
    );
}

#[test]
fn collections_iteration_covariance_matches_native_and_interpreter() {
    assert_parity(
        "collections_iteration_covariance",
        include_str!("corpus/valid/collections_iteration_covariance.zrk"),
        include_str!("corpus/valid/collections_iteration_covariance.out"),
    );
}

#[test]
fn tuple_patterns_skip_null_at_any_depth_in_native_and_interpreter() {
    assert_parity(
        "tuple_patterns_null",
        r#"import { stdout } from std.io;
enum Box<T> { Some(v: T), None }
fn pick(n: Int32) {
    if n == 0 {
        return null;
    }
    return (n, n + 1);
}
fn nested(n: Int32): Void {
    inmut t = (pick(n), 7);
    match t {
        ((a, b), c) => stdout.println(a + b + c),
        _ => stdout.println("nested null"),
    }
}
fn payload(n: Int32): Void {
    inmut x = Box.Some(pick(n));
    match x {
        Box.Some((a, b)) => stdout.println(a + b),
        _ => stdout.println("payload null"),
    }
    match x {
        Box.Some((2, b)) => stdout.println(b),
        Box.Some((a, _)) => stdout.println(a),
        Box.Some(_) => stdout.println("explicit null"),
        Box.None => stdout.println("none"),
    }
}
fn deep(n: Int32): Void {
    match Box.Some((pick(n), 7)) {
        Box.Some(((2, b), _)) => stdout.println(b),
        Box.Some(((a, _), c)) => stdout.println(a + c),
        _ => stdout.println("deep null"),
    }
}
fn main(): Void {
    nested(0);
    nested(1);
    payload(0);
    payload(2);
    deep(0);
    deep(1);
}
main();
"#,
        "nested null\n10\npayload null\nexplicit null\n5\n3\ndeep null\n8\n",
    );
}

#[test]
fn collections_range_limits_matches_native_and_interpreter() {
    assert_parity(
        "collections_range_limits",
        include_str!("corpus/valid/collections_range_limits.zrk"),
        include_str!("corpus/valid/collections_range_limits.out"),
    );
}

#[test]
fn collections_natural_order_matches_native_and_interpreter() {
    assert_parity(
        "collections_natural_order",
        include_str!("corpus/valid/collections_natural_order.zrk"),
        include_str!("corpus/valid/collections_natural_order.out"),
    );
}

#[test]
fn collections_native_for_invalidation_matches_native_and_interpreter() {
    assert_parity(
        "collections_native_for_invalidation",
        include_str!("corpus/valid/collections_native_for_invalidation.zrk"),
        include_str!("corpus/valid/collections_native_for_invalidation.out"),
    );
}

#[test]
fn collections_views_deque_matches_native_and_interpreter() {
    assert_parity(
        "collections_views_deque",
        include_str!("corpus/valid/collections_views_deque.zrk"),
        include_str!("corpus/valid/collections_views_deque.out"),
    );
}

#[test]
fn collections_mixed_union_keys_match_native_and_interpreter() {
    assert_parity(
        "collections_mixed_union_keys",
        include_str!("corpus/valid/collections_mixed_union_keys.zrk"),
        include_str!("corpus/valid/collections_mixed_union_keys.out"),
    );
}

#[test]
fn collections_range_steps_match_native_and_interpreter() {
    assert_parity(
        "collections_range_steps",
        include_str!("corpus/valid/collections_range_steps.zrk"),
        include_str!("corpus/valid/collections_range_steps.out"),
    );
}

#[test]
fn collections_composed_keys_match_native_and_interpreter() {
    assert_parity(
        "collections_composed_keys",
        include_str!("corpus/valid/collections_composed_keys.zrk"),
        include_str!("corpus/valid/collections_composed_keys.out"),
    );
}

#[test]
fn collections_map_value_layouts_match_native_and_interpreter() {
    assert_parity(
        "collections_map_value_layouts",
        include_str!("corpus/valid/collections_map_value_layouts.zrk"),
        include_str!("corpus/valid/collections_map_value_layouts.out"),
    );
}

#[test]
fn reduced_intersections_match_native_and_interpreter() {
    assert_parity(
        "reduced_intersections",
        include_str!("corpus/valid/reduced_intersections.zrk"),
        include_str!("corpus/valid/reduced_intersections.out"),
    );
}

#[test]
fn alias_parameter_heads_match_native_and_interpreter() {
    assert_parity(
        "alias_parameter_heads",
        include_str!("corpus/valid/alias_parameter_heads.zrk"),
        include_str!("corpus/valid/alias_parameter_heads.out"),
    );
}

#[test]
fn list_value_removal_match_native_and_interpreter() {
    assert_parity(
        "list_value_removal",
        include_str!("corpus/valid/list_value_removal.zrk"),
        include_str!("corpus/valid/list_value_removal.out"),
    );
}

#[test]
fn alias_shape_arguments_match_native_and_interpreter() {
    assert_parity(
        "alias_shape_arguments",
        include_str!("corpus/valid/alias_shape_arguments.zrk"),
        include_str!("corpus/valid/alias_shape_arguments.out"),
    );
}

#[test]
fn range_map_values_match_native_and_interpreter() {
    assert_parity(
        "range_map_values",
        include_str!("corpus/valid/range_map_values.zrk"),
        include_str!("corpus/valid/range_map_values.out"),
    );
}

/// Every admitted key kind, alone and under one and two layers of tuple,
/// generic enum payload, nullable, union and alias, as a `Set` element and a
/// `Map` key. Two separately built equal values are one key.
#[test]
fn generated_nested_collection_keys_match_native_and_interpreter() {
    // (type, a value, a different value); text is built at run time.
    const LEAVES: &[(&str, &str, &str)] = &[
        ("Int64", "1", "2"),
        ("String", "text(1)", "text(2)"),
        ("Decimal", "1.5", "2.5"),
        ("Tuple<Int32, String>", "(1, text(1))", "(1, text(2))"),
        ("Payload", "Payload.Text(text(1))", "Payload.Text(text(2))"),
        ("Int64 | String", "text(1)", "text(2)"),
        ("Named & Aged", "first", "second"),
        ("String?", "text(1)", "null"),
        ("Person | String", "first", "text(1)"),
    ];
    const WRAPPERS: &[&str] = &["tuple", "enum", "nullable", "union", "alias"];

    let mut shapes: Vec<(usize, Vec<&str>)> = Vec::new();
    for leaf in 0..LEAVES.len() {
        shapes.push((leaf, Vec::new()));
        for wrapper in WRAPPERS {
            shapes.push((leaf, vec![*wrapper]));
        }
    }
    for (outer, first) in WRAPPERS.iter().enumerate() {
        for (inner, second) in WRAPPERS.iter().enumerate() {
            let leaf = (outer * WRAPPERS.len() + inner) % LEAVES.len();
            shapes.push((leaf, vec![*first, *second]));
        }
    }

    let mut declarations = String::new();
    let mut functions = String::new();
    let mut calls = String::new();
    let mut expected = String::new();
    let mut count = 0;
    for (leaf, wrappers) in shapes {
        let (leaf_type, a, b) = LEAVES[leaf];
        // `T??` is not a type.
        let mut nullable = leaf_type.ends_with('?');
        if wrappers.iter().any(|wrapper| {
            let unsupported = *wrapper == "nullable" && nullable;
            nullable |= *wrapper == "nullable";
            unsupported
        }) {
            continue;
        }
        let case = count;
        count += 1;
        declarations.push_str(&format!("type K{case}x0 = {leaf_type};\n"));
        let mut body = String::new();
        for (name, value) in [("a", a), ("again", a), ("b", b)] {
            body.push_str(&format!("    inmut {name}0: K{case}x0 = {value};\n"));
        }
        for (depth, wrapper) in wrappers.iter().enumerate() {
            let next = depth + 1;
            let previous = format!("K{case}x{depth}");
            let (ty, value) = match *wrapper {
                "tuple" => (format!("Tuple<Boolean, {previous}>"), "(true, {})"),
                "enum" => (format!("Hold<{previous}>"), "Hold.Some({})"),
                "nullable" => (format!("{previous}?"), "{}"),
                "union" => (format!("{previous} | Boolean"), "{}"),
                _ => (previous.clone(), "{}"),
            };
            declarations.push_str(&format!("type K{case}x{next} = {ty};\n"));
            for name in ["a", "again", "b"] {
                let value = value.replace("{}", &format!("{name}{depth}"));
                body.push_str(&format!(
                    "    inmut {name}{next}: K{case}x{next} = {value};\n"
                ));
            }
        }
        let depth = wrappers.len();
        let key = format!("K{case}x{depth}");
        functions.push_str(&format!(
            "fn case{case}(first: Person, second: Person): Void {{\n{body}\
             \x20   mut set: Set<{key}> = Set();\n\
             \x20   set.add(a{depth});\n\
             \x20   set.add(again{depth});\n\
             \x20   set.add(b{depth});\n\
             \x20   inmut size: UInt64 = set.length;\n\
             \x20   inmut found: Boolean = set.contains(again{depth});\n\
             \x20   inmut removed: Boolean = set.remove(again{depth});\n\
             \x20   mut map: Map<{key}, Int32> = Map();\n\
             \x20   map.set(a{depth}, 1);\n\
             \x20   map.set(again{depth}, 2);\n\
             \x20   map.set(b{depth}, 3);\n\
             \x20   stdout.println(\"{case} {{size}} {{found}} {{removed}} {{set.length}} {{map.length}} {{map[a{depth}]}} {{map[b{depth}]}}\");\n\
             }}\n"
        ));
        calls.push_str(&format!("    case{case}(first, second);\n"));
        expected.push_str(&format!("{case} 2 true true 1 2 2 3\n"));
    }

    let program = format!(
        "import {{ stdout }} from std.io;\n\
         contract Named {{ name: String; }}\n\
         contract Aged {{ age: Int32; }}\n\
         class Person implements Named, Aged {{\n\
             mut name: String;\n\
             mut age: Int32;\n\
             construct(name: String, age: Int32) {{ this.name = name; this.age = age; }}\n\
         }}\n\
         enum Payload {{ Text(value: String), Number(value: Int32) }}\n\
         enum Hold<T> {{ Some(value: T), Empty }}\n\
         fn text(n: Int32): String {{ return \"k\" + n.to_string(); }}\n\
         {declarations}{functions}\
         fn main(): Void {{\n\
             inmut first: Person = Person(\"a\", 1);\n\
             inmut second: Person = Person(\"a\", 1);\n\
         {calls}}}\n\
         main();\n"
    );
    assert!(count > 60, "generated {count} cases");
    assert_parity("generated_nested_keys", &program, &expected);
}

#[test]
fn collection_clones_copy_their_contents_in_both_engines() {
    assert_parity(
        "collection_clone_copies_contents",
        include_str!("corpus/valid/collection_clone_copies_contents.zrk"),
        include_str!("corpus/valid/collection_clone_copies_contents.out"),
    );
}

#[test]
fn an_array_of_enums_has_native_interpreter_parity() {
    let program = r#"import { stdout } from std.io;
enum Held { Nothing, One(n: Int32) }
fn main(): Void {
    mut held: Array<Held> = [Held.Nothing, Held.One(7)];
    mut copy = held.clone();
    copy[0] = Held.One(2);
    for item in [held[0], held[1], copy[0]] {
        match item {
            Held.Nothing => { stdout.println("nothing"); }
            Held.One(n) => { stdout.println("one {n}"); }
        }
    }
}
main();
"#;
    assert_parity("array_of_enums", program, "nothing\none 7\none 2\n");
}

#[test]
fn json_stringify_writes_the_fields_of_a_class_instance() {
    assert_parity(
        "json_class_fields",
        r#"import { stdout } from std.io;
import { JSON } from std.json;

class Leaf {
    public x: Int32 = 1;
    construct() {}
}

class Base {
    public id: Int64;
    public tag: String?;

    construct() {
        this.id = 7;
        this.tag = null;
    }
}

class Tree extends Base {
    public child: Leaf;
    public maybe: Leaf?;
    public none: Leaf?;
    public s: String?;
    public n: Int32?;
    public missing: Int32?;
    public f: Float64?;
    public flag: Boolean?;
    public c: Char?;

    construct() {
        super();
        this.child = Leaf();
        this.maybe = Leaf();
        this.none = null;
        this.s = "s";
        this.n = 2;
        this.missing = null;
        this.f = 1.5;
        this.flag = true;
        this.c = 'z';
    }
}

fn main(): Void {
    try {
        stdout.println(JSON.stringify(Tree()));
    } catch JsonConversionError(error) {
        stdout.println(error.message());
    }
}
main();
"#,
        r#"{"id":7,"tag":null,"child":{"x":1},"maybe":{"x":1},"none":null,"s":"s","n":2,"missing":null,"f":1.5,"flag":true,"c":"z"}
"#,
    );
}

#[test]
fn a_multiple_assignment_writes_into_lists_arrays_fields_and_objects() {
    assert_parity(
        "multiple_assignment_into_elements",
        r#"import { stdout } from std.io;

class Point {
    mut x: Int32;

    construct() {
        this.x = 0;
    }
}

fn traced(label: String, value: Int32): Int32 {
    stdout.println(label);
    return value;
}

fn main(): Void {
    mut xs: List<Int32> = [1, 2, 3];
    mut p = Point();
    mut a = 0;

    xs[traced("first index", 0)], p.x, a = traced("first value", 7), traced("second value", 8), xs[1];
    stdout.println("{xs[0]} {p.x} {a}");

    xs[0], xs[2] = xs[2], xs[0];
    stdout.println("{xs[0]} {xs[1]} {xs[2]}");

    mut texts: Array<String> = ["a", "b"];
    texts[0], texts[1] = texts[1], texts[0];
    stdout.println(texts[0] + texts[1]);

    mut bag: Object = { left: 1, right: 2 };
    bag["left"], bag["right"] = bag["right"], bag["left"];
    stdout.println("{bag["left"] as Int32} {bag["right"] as Int32}");
}
main();
"#,
        r#"first value
second value
first index
7 8 2
3 2 7
ba
2 1
"#,
    );
}

#[test]
fn a_fractional_number_converts_to_its_text() {
    assert_parity(
        "string_of_fractional_numbers",
        r#"import { stdout } from std.io;

fn main(): Void {
    mut d = 1.25;
    mut typed: String = String(1.5);
    stdout.println(typed);
    typed = String(d);
    stdout.println(typed);
    stdout.println(String(2.25));
    stdout.println("{String(d)} and {String(0.5)}");

    inmut wide: Float64 = 1.5;
    inmut narrow: Float32 = 0.5;
    mut fromWide: String = String(wide);
    stdout.println("{fromWide} {String(narrow)}");

    inmut exact: Decimal = 10.5;
    stdout.println(String(exact));
}
main();
"#,
        r#"1.5
1.25
2.25
1.25 and 0.5
1.5 0.5
10.5
"#,
    );
}

#[test]
fn json_stringify_writes_the_elements_of_a_typed_list_field() {
    assert_parity(
        "json_list_fields",
        include_str!("corpus/valid/json_list_fields.zrk"),
        include_str!("corpus/valid/json_list_fields.out"),
    );
}

#[test]
fn json_writes_collection_decimal_and_dynamic_fields_alike() {
    assert_parity(
        "json_field_types",
        include_str!("corpus/valid/json_field_types.zrk"),
        include_str!("corpus/valid/json_field_types.out"),
    );
    assert_parity(
        "json_field_collections",
        include_str!("corpus/valid/json_field_collections.zrk"),
        include_str!("corpus/valid/json_field_collections.out"),
    );
}

#[test]
fn the_default_text_of_a_class_ends_at_a_cycle() {
    assert_parity(
        "self_referring_class_text",
        include_str!("corpus/valid/self_referring_class_text.zrk"),
        include_str!("corpus/valid/self_referring_class_text.out"),
    );
}

#[test]
fn objects_and_dynamic_values_have_the_same_text() {
    assert_parity(
        "dynamic_object_text",
        include_str!("corpus/valid/dynamic_object_text.zrk"),
        include_str!("corpus/valid/dynamic_object_text.out"),
    );
}

#[test]
fn a_nullable_dynamic_holds_a_scalar() {
    assert_parity(
        "nullable_dynamic_field",
        include_str!("corpus/valid/nullable_dynamic_field.zrk"),
        include_str!("corpus/valid/nullable_dynamic_field.out"),
    );
}

#[test]
fn only_public_fields_reach_the_text_and_json_of_an_object() {
    assert_parity(
        "private_fields_output",
        include_str!("corpus/valid/private_fields_output.zrk"),
        include_str!("corpus/valid/private_fields_output.out"),
    );
}

#[test]
fn a_tuple_enum_or_union_clone_runs_each_declared_clone() {
    assert_parity(
        "declared_clone_in_aggregates",
        include_str!("corpus/valid/declared_clone_in_aggregates.zrk"),
        include_str!("corpus/valid/declared_clone_in_aggregates.out"),
    );
}

#[test]
fn uncaught_exceptions_are_reported_alike_by_both_engines() {
    // Only native failures reach the end of a file: the checker asks for
    // every other exception to be caught or declared.
    let cases = [
        (
            "index",
            "fn main(): Void { inmut a = [1, 2]; mut at = 9; inmut x = a[at]; }\nmain();\n",
            "IndexOutOfBoundsError",
            "index out of bounds",
        ),
        (
            "remainder",
            "fn main(): Void { mut zero = 0; inmut x = 1 % zero; }\nmain();\n",
            "DivisionByZeroError",
            "division by zero",
        ),
    ];
    for (name, program, class, message) in cases {
        let (native, interpreted) = run_same_program(name, program);
        let line = format!("`{class}` escaped `main` uncaught: {message}");
        assert!(!native.status.success(), "{name}");
        let stderr = normalize(&native.stderr);
        assert!(
            stderr.contains(&format!("fatal error: {line}\n")),
            "native `{name}`: {stderr}"
        );
        let shown = normalize(&interpreted.stdout) + &normalize(&interpreted.stderr);
        assert!(
            shown.contains(&format!("[failure: Runtime {class} {message}]")),
            "interpreter `{name}`: {shown}"
        );
    }
}

#[test]
fn top_level_statements_run_in_source_order_alike() {
    assert_parity(
        "top_level_order",
        r#"
import { stdout } from std.io;
stdout.println("one");
fn main(): Void { stdout.println("in main"); }
mut count = 1;
stdout.println(count);
count = count + 1;
main();
stdout.println(count);
"#,
        "one\n1\nin main\n2\n",
    );
    assert_parity(
        "top_level_without_a_main",
        r#"
import { stdout } from std.io;
mut total = 0;
for mut i = 1; i <= 3; i = i + 1 {
    total = total + i;
}
stdout.println(total);
"#,
        "6\n",
    );
    assert_parity(
        "a_main_no_statement_reaches",
        r#"
import { stdout } from std.io;
fn main(): Void { stdout.println("in main"); }
if false { main(); }
stdout.println("top");
"#,
        "top\n",
    );
}

#[test]
fn a_local_passed_to_a_call_stays_narrowed_from_null() {
    assert_parity(
        "narrowed_across_calls",
        r#"
import { stdout } from std.io;
fn square(x: Int32): Int32 { return x * x; }
fn main(): Void {
    mut job: Int32? = 3;
    while job != null {
        stdout.println(Int64(job) * Int64(job));
        stdout.println(square(job) + square(job));
        job = null;
    }
}
main();
"#,
        "9\n18\n",
    );
}

#[test]
fn a_codec_of_promoted_constructor_parameters_reads_and_writes_its_fields() {
    assert_parity(
        "codec_promoted_parameters",
        r#"
import { stdout } from std.io;
import { JSON, JSONCodec } from std.json;
class Point implements JSONCodec<Point> {
    construct(public x: Int32, public label: String = "origin") {}
}
fn main(): Void {
    try {
        inmut given = Point.decode_json(JSON.parse("\{\"x\": 4, \"label\": \"here\"}"));
        stdout.println(JSON.stringify(given));
        inmut defaulted = Point.decode_json(JSON.parse("\{\"x\": 5}"));
        stdout.println(JSON.stringify(defaulted));
        stdout.println(JSON.stringify(Point(7)));
    } catch JsonConversionError(error) {
        stdout.println("rejected");
    }
}
main();
"#,
        "{\"x\":4,\"label\":\"here\"}\n{\"x\":5,\"label\":\"origin\"}\n{\"x\":7,\"label\":\"origin\"}\n",
    );
}

#[test]
fn a_nullable_field_may_default_to_null() {
    assert_parity(
        "nullable_field_null_default",
        r#"
import { stdout } from std.io;
class Box {
    public x: Int64? = null;
    static y: Int64? = null;
}
class Built {
    public x: Int32? = null;
    construct() {}
}
fn main(): Void {
    inmut box = Box();
    stdout.println(box.x == null);
    stdout.println(Box.y == null);
    stdout.println(Built().x == null);
}
main();
"#,
        "true\ntrue\ntrue\n",
    );
}

#[test]
fn a_decorator_parameter_keeps_its_default_when_applied_bare() {
    assert_parity(
        "decorator_bare_default",
        r#"
import { stdout } from std.io;
fn dec Say(label: String = "hi") {
    function(target) {
        match target.transform {
            Wrap(wrapper) => {
                match target.wrap {
                    Before() => { stdout.println(label); }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
@Say
fn work(): Void {}
@Say("yo")
fn other(): Void {}
fn main(): Void { work(); other(); }
main();
"#,
        "hi\nyo\n",
    );
}

#[test]
fn literals_take_the_type_a_collection_or_union_expects() {
    assert_parity(
        "literals_in_expected_types",
        r#"
import { stdout } from std.io;
type Color = "red" | "blue";
fn pick(pair: Tuple<Color, Int32> | Boolean): Tuple<Color, Int32> | Boolean { return pair; }
fn make(): Tuple<Color, Int32> | String { return ("blue", 2); }
fn exact(): Tuple<Color, Int32> { return ("blue", 2); }
fn main(): Void {
    mut list: List<Color> = [];
    list.add("red");
    list.insert(0, "blue");
    stdout.println(list);
    stdout.println(list.contains("red"));
    mut map: Map<Int32, Color> = Map();
    map.set(1, "blue");
    stdout.println(map[1]);
    _ = pick(("red", 1));
    _ = make();
    stdout.println(exact());
}
main();
"#,
        "[blue, red]\ntrue\nblue\n(blue, 2)\n",
    );
}

#[test]
fn narrowed_scalars_returned_closures_and_match_arms_ending_in_a_call() {
    assert_parity(
        "narrowed_closures_and_arms",
        r#"
import { stdout } from std.io;
fn make(): Fn() => Int32 {
    mut base: Int32 = 1;
    return (): Int32 => base + 1;
}
fn shout(): Int32 { stdout.println("called"); return 1; }
fn main(): Void {
    mut n: Int32? = 3;
    if n != null { stdout.println(n.to_string()); }
    stdout.println(make()());
    match 2 {
        2 => { shout(); },
        _ => {},
    }
}
main();
"#,
        "3\n2\ncalled\n",
    );
}

#[test]
fn a_declared_to_string_and_a_dynamic_value_are_rendered() {
    assert_parity(
        "declared_and_dynamic_text",
        r#"
import { stdout } from std.io;
contract Printable { to_string(): String; }
class A implements Printable {
    #override
    public to_string(): String { return "A!"; }
}
class B {
    #override
    public to_string(): String { return "B!"; }
}
fn main(): Void {
    inmut number: Dynamic = 4;
    inmut text: Dynamic = "four";
    stdout.println(number);
    stdout.println("{number} {text}");
    stdout.println(A());
    stdout.println("{B()}");
}
main();
"#,
        "4\n4 four\nA!\nB!\n",
    );
}

#[test]
fn objects_unions_and_generic_classes_have_a_text_form() {
    assert_parity(
        "text_of_objects_and_unions",
        r#"
import { stdout } from std.io;
class Box<T> { construct() {} }
fn main(): Void {
    inmut object: Object = { a: 1 };
    stdout.println(object);
    stdout.println("{object}");
    stdout.println(object.to_string());
    inmut either: Int32 | String = 3;
    stdout.println(either);
    stdout.println("{either}");
    stdout.println(either.to_string());
    stdout.println(Box<Int32>());
    stdout.println("{Box<String>()}");
}
main();
"#,
        "{a: 1}\n{a: 1}\n{a: 1}\n3\n3\n3\nBox()\nBox()\n",
    );
}

#[test]
fn tuple_elements_are_converted_to_the_expected_member_types() {
    assert_parity(
        "tuple_element_conversions",
        r#"
import { stdout } from std.io;
class Box {}
fn make(a: Int32): Tuple<Int64, Int64?> { return (a, a); }
fn main(): Void {
    inmut a: Int32 = 1;
    inmut t: Tuple<Int64, Int64?> = (a, a);
    stdout.println(t);
    stdout.println(t[0] + 2);
    stdout.println(make(a));
    mut u: Tuple<Int64?, String> | Boolean = (a, "y");
    stdout.println(u);
    u = (2, "z");
    stdout.println(u);
    u = (null, "w");
    stdout.println(u);
    inmut n: Tuple<Int64?, Tuple<Int64, Int64?>> = (a, (a, null));
    stdout.println(n);
    mut list: List<Tuple<Int64, Int64?>> = [(a, a)];
    list.add((a, null));
    stdout.println(list);
    mut m: Tuple<Object?, Int8> | Boolean = (null, 3);
    stdout.println(m);
    m = (Box(), 4);
    stdout.println(m);
}
main();
"#,
        "(1, 1)\n3\n(1, 1)\n(1, y)\n(2, z)\n(<Null>, w)\n(1, (1, <Null>))\n[(1, 1), (1, <Null>)]\n(<Null>, 3)\n(<object>, 4)\n",
    );
}

/// A member that another one covers through a contract leaves the union, and
/// both engines see the type the checker decided.
#[test]
fn a_union_reduced_through_a_contract_has_one_type_in_both_engines() {
    assert_parity(
        "union_reduced_through_a_contract",
        r#"
import { stdout } from std.io;
contract Named { name(): String; }
class Circle implements Named { construct() {} name(): String { return "circle"; } }
type Either = Named | Circle | String;
class Holder { private v: Either; construct(v: Either) { this.v = v; }
    show(): Void { inmut v = this.v; if v is String { stdout.println(v); } else { stdout.println("named"); } } }
fn show(n: Named | Circle): Void { stdout.println(n.name()); }
fn main(): Void {
    show(Circle());
    inmut v: Circle | Named = Circle();
    stdout.println(v.name());
    Holder(Circle()).show();
    Holder("text").show();
    mut l: List<Named | Circle> = [];
    l.add(Circle());
    l.add(Circle());
    stdout.println(l.length);
    stdout.println(l[1].name());
}
main();
"#,
        "circle\ncircle\nnamed\ntext\n2\ncircle\n",
    );
}

/// An operator reaches the override of the left operand's own class, also when
/// the operand is held by a tuple, an enum or a collection.
#[test]
fn operators_dispatch_by_the_class_of_the_left_operand() {
    assert_parity(
        "operators_dispatch_by_runtime_class",
        r#"
import { stdout } from std.io;
class Base {
    public id: Int32;
    construct(id: Int32) { this.id = id; }
    _equals(other: Base): Boolean { return this.id == other.id; }
    _less(other: Base): Boolean { return this.id < other.id; }
}
class Loose extends Base {
    construct(id: Int32) { super(id); }
    #override _equals(other: Base): Boolean { return true; }
    #override _less(other: Base): Boolean { return true; }
}
enum Holder { Of(value: Base) }
fn main(): Void {
    inmut a: Base = Loose(3);
    inmut b: Base = Base(2);
    stdout.println(a == b);
    stdout.println(a != b);
    stdout.println(b == a);
    stdout.println(a < b);
    inmut t: Tuple<Base, Int32> = (a, 1);
    inmut u: Tuple<Base, Int32> = (b, 1);
    stdout.println(t == u);
    stdout.println(Holder.Of(a) == Holder.Of(b));
    inmut l: List<Base> = [a];
    inmut m: List<Base> = [b];
    stdout.println(l == m);
    stdout.println(l.contains(b));
}
main();
"#,
        "true\nfalse\nfalse\ntrue\ntrue\ntrue\ntrue\ntrue\n",
    );
}

#[test]
fn a_default_runs_its_own_cleanup_among_its_own_names() {
    assert_parity(
        "default_with_cleanup",
        include_str!("corpus/valid/default_with_cleanup.zrk"),
        include_str!("corpus/valid/default_with_cleanup.out"),
    );
    assert_parity(
        "default_declared_names",
        include_str!("corpus/valid/default_declared_names.zrk"),
        include_str!("corpus/valid/default_declared_names.out"),
    );
}

#[test]
fn as_takes_a_value_up_to_a_contract_it_implements() {
    assert_parity(
        "as_to_a_contract",
        r#"
import { stdout } from std.io;
contract Named { name(): String; }
contract Sized { size(): Int32; }
contract Holds<T> { held(): T; }
class Base implements Named, Sized {
    construct() {}
    name(): String { return "base"; }
    size(): Int32 { return 2; }
    held(): Int32 { return 3; }
}
class Child extends Base implements Holds<Int32> {
    construct() { super(); }
}
fn pick(value: Named | Sized): Void {
    if value is Named { stdout.println(value.name()); } else { stdout.println("sized"); }
}
fn main(): Void {
    inmut child = Child();
    pick(child as Named);
    pick(child as Sized);
    inmut named: Named = child as Named;
    stdout.println(named.name());
    stdout.println((child as Holds<Int32>).held());
    inmut maybe = child as? Sized;
    if maybe != null { stdout.println(maybe.size()); }
}
main();
"#,
        "base\nsized\nbase\n3\n2\n",
    );
}

#[test]
fn a_contract_is_read_as_one_it_implements() {
    assert_parity(
        "contract_upcast",
        r#"
import { stdout } from std.io;
contract Root { id(): Int32; }
contract Named implements Root { name(): String; }
contract Held<T> { held(): T; }
contract Sub<T> implements Held<T> { other(): Int32; }
class B implements Named, Sub<Int32> {
    construct() {}
    id(): Int32 { return 7; }
    name(): String { return "b"; }
    held(): Int32 { return 3; }
    other(): Int32 { return 4; }
}
contract Sized { size(): Int32; }
fn show(r: Root): Void { stdout.println(r.id()); }
fn up(n: Named): Root { return n; }
fn read(h: Held<Int32>): Void { stdout.println(h.held()); }
fn maybe(n: Named?): Void { inmut r: Root? = n; if r != null { show(r); } else { stdout.println("none"); } }
fn pick(v: Root | Sized): Void { if v is Root { show(v); } else { stdout.println("sized"); } }
fn both(v: Named & Root): Void { show(v); stdout.println(v.name()); }
fn main(): Void {
    inmut n: Named = B();
    inmut r: Root = n;
    show(r);
    show(n);
    show(up(n));
    show(n as Root);
    inmut s: Sub<Int32> = B();
    read(s);
    read(s as Held<Int32>);
    maybe(n);
    maybe(null);
    pick(n);
    both(n);
    inmut either: Named | Root = n;
    if either is Root { show(either); }
    mut l: List<Root> = List<Root>();
    l.add(n);
    show(l[0]);
}
main();
"#,
        "7\n7\n7\n7\n3\n3\n7\nnone\n7\n7\nb\n7\n7\n",
    );
    assert_parity(
        "nullable_reference_widening",
        r#"
import { stdout } from std.io;
contract Shape { area(): Int32; }
class Circle implements Shape { construct() {} area(): Int32 { return 1; } }
fn optional(x: Circle?): Void {
    inmut s: Shape? = x;
    if s != null { stdout.println(s.area()); } else { stdout.println("none"); }
}
class Animal { construct() {} legs(): Int32 { return 4; } }
class Dog extends Animal { construct() { super(); } }
fn animal(d: Dog?): Animal? { return d; }
fn shape(x: Circle?): Shape? { return x; }
fn take(s: Shape?): Void { if s != null { stdout.println(s.area()); } else { stdout.println("none"); } }
fn main(): Void {
    optional(Circle()); optional(null); take(shape(null)); inmut c: Circle? = Circle(); take(c);
    inmut a = animal(Dog()); if a != null { stdout.println(a.legs()); }
    inmut b = animal(null); if b == null { stdout.println("no dog"); }
}
main();
"#,
        "1\nnone\nnone\n1\n4\nno dog\n",
    );
}

#[test]
fn an_open_object_is_required_to_have_what_the_contract_extends() {
    assert_parity(
        "object_inherited_members",
        r#"
import { stdout } from std.io;
contract Root { mut id: Int32; }
contract Named implements Root { mut name: String; }
fn main(): Void {
    mut raw: Object = { name: "no id" };
    try { inmut n: Named = raw; stdout.println("unexpected"); }
    catch ContractViolationError(error) { stdout.println("refused"); }
    mut full: Object = { name: "both", id: 9 };
    inmut n: Named = full;
    inmut r: Root = n;
    stdout.println(r.id);
}
main();
"#,
        "refused\n9\n",
    );
}

#[test]
fn an_open_object_is_checked_against_a_contract_that_may_be_absent() {
    assert_parity(
        "object_to_nullable_contract",
        r#"
import { stdout } from std.io;

contract Named {
    name: String;
}

fn as_named(value: Object?): Named? {
    return value;
}

mut good: Object = { name: "Ana" };
mut bad: Object = { other: 1 };
stdout.println(as_named(null) == null);
inmut first = as_named(good);
stdout.println(first?.name);
try {
    inmut second = as_named(bad);
    stdout.println("accepted");
    stdout.println(second?.name);
} catch ContractViolationError(_) {
    stdout.println("refused");
}
fn plain(value: Object): Named? {
    return value;
}
try {
    inmut third = plain(bad);
    stdout.println("accepted plain");
    stdout.println(third?.name);
} catch ContractViolationError(_) {
    stdout.println("refused plain");
}
"#,
        "true\nAna\nrefused\nrefused plain\n",
    );
    assert_parity(
        "object_to_nullable_contract_places",
        r#"
import { stdout } from std.io;

contract Named {
    name: String;
}
class Person implements Named {
    public mut name: String = "class";
    construct() {}
}
class Box {
    public mut held: Named? = null;
    construct() {}
}
fn show(value: Named?): Void {
    if value != null { stdout.println(value.name); } else { stdout.println("none"); }
}
fn two(a: Named?, b: Named?): Void { show(a); show(b); }
fn raw(name: String): Object { mut o: Object = { name: name }; return o; }
fn absent(): Object? { return null; }
fn from_class(p: Person): Named? { return p; }
fn from_maybe(p: Person?): Named? { return p; }
fn attempt(value: Object?): Void {
    try { show(value); } catch ContractViolationError(_) { stdout.println("refused argument"); }
    try { mut l: List<Named?> = List<Named?>(); l.add(value); show(l[0]); }
    catch ContractViolationError(_) { stdout.println("refused element"); }
    try { mut b = Box(); b.held = value; show(b.held); }
    catch ContractViolationError(_) { stdout.println("refused field"); }
    try { inmut n: Named? = value ?? null; show(n); }
    catch ContractViolationError(_) { stdout.println("refused coalescing"); }
    try { inmut f = (v: Object?): Named? => v; show(f(value)); }
    catch ContractViolationError(_) { stdout.println("refused lambda"); }
}
fn main(): Void {
    attempt(null);
    attempt(raw("open"));
    mut bad: Object = { other: 1 };
    attempt(bad);
    mut maybe: Object? = raw("direct");
    two(maybe, raw("second"));
    two(raw("first"), absent());
    show(from_class(Person()));
    show(from_maybe(Person()));
    show(from_maybe(null));
}
main();
"#,
        "none\nnone\nnone\nnone\nnone\nopen\nopen\nopen\nopen\nopen\n\
         refused argument\nrefused element\nrefused field\nrefused coalescing\nrefused lambda\n\
         direct\nsecond\nfirst\nnone\nclass\nclass\nnone\n",
    );
}

#[test]
fn an_inherited_member_is_reached_through_the_contract_that_extends_it() {
    assert_parity(
        "inherited_contract_members",
        r#"
import { stdout } from std.io;
contract Root { id(): Int32; tag(): String; mut size: Int32; }
contract Middle implements Root { middle(): Int32; }
contract Named implements Middle { name(): String; }
contract Held<T> { held(): T; mut last: T; }
contract Sub<T> implements Held<T> { other(): T; }
contract Fixed implements Held<String> { fixed(): Int32; }
contract Near implements Root { id(): Int32; }
contract Marked { mark(): Int32; }
class B implements Named, Marked {
    mark(): Int32 { return 0; }
    public mut size: Int32 = 5;
    construct() {}
    id(): Int32 { return 1; }
    tag(): String { return "tag"; }
    middle(): Int32 { return 2; }
    name(): String { return "b"; }
}
class H implements Sub<Int32> {
    public mut last: Int32 = 11;
    construct() {}
    held(): Int32 { return 3; }
    other(): Int32 { return 4; }
}
class F implements Fixed {
    public mut last: String = "last";
    construct() {}
    held(): String { return "held"; }
    fixed(): Int32 { return 6; }
}
class N implements Near {
    public mut size: Int32 = 0;
    construct() {}
    id(): Int32 { return 8; }
    tag(): String { return "near"; }
}
fn maybe(n: Named?): Void {
    stdout.println(n?.id());
    stdout.println(n?.tag());
    stdout.println(n?.size);
    if n != null { stdout.println(n.id()); stdout.println(n.size); }
}
fn generic(s: Sub<Int32>): Void { stdout.println(s.held() + s.other()); stdout.println(s.last); }
fn absent(s: Sub<Int32>?): Void { stdout.println(s?.held()); stdout.println(s?.last); }
fn fixed(f: Fixed): Void { stdout.println(f.held().length); stdout.println(f.held()); }
fn both(v: Named & Marked): Void { stdout.println(v.id()); }
fn main(): Void {
    mut n: Named = B();
    stdout.println(n.id());
    stdout.println(n.tag());
    stdout.println(n.size);
    n.size = 9;
    n.size += 1;
    stdout.println(n.size);
    maybe(n);
    maybe(null);
    generic(H());
    absent(H());
    absent(null);
    both(B());
    fixed(F());
    inmut near: Near = N();
    stdout.println(near.id());
    stdout.println(near.tag());
}
main();
"#,
        "1\ntag\n5\n10\n1\ntag\n10\n1\n10\n<Null>\n<Null>\n<Null>\n7\n11\n3\n11\n<Null>\n<Null>\n1\n4\nheld\n8\nnear\n",
    );
}

#[test]
fn a_generic_bound_reaches_what_its_contract_implements() {
    assert_parity(
        "bound_inherited_members",
        r#"
import { stdout } from std.io;
contract Root { id(): Int32; mut size: Int32; }
contract Middle implements Root { middle(): Int32; }
contract Named implements Middle { name(): String; }
contract Held<T> { held(): T; mut last: T; }
contract Sub<T> implements Held<T> { other(): Int32; }
contract Marked { mark(): Int32; }
class B implements Named, Sub<Int32>, Marked {
    public mut size: Int32 = 5;
    public mut last: Int32 = 11;
    construct() {}
    id(): Int32 { return 1; }
    middle(): Int32 { return 2; }
    name(): String { return "b"; }
    held(): Int32 { return 3; }
    other(): Int32 { return 4; }
    mark(): Int32 { return 9; }
}
fn inherited<T from Named>(v: T): Void {
    stdout.println(v.id() + v.middle());
    stdout.println(v.name());
    stdout.println(v.size);
    v.size += 1;
    stdout.println(v.size);
}
fn own<T from Root>(v: T): Int32 { return v.id() + v.size; }
fn generic<T from Held<Int32>>(v: T): Int32 { return v.held() + v.last; }
fn through<T from Sub<Int32>>(v: T): Int32 { return v.held() + v.last + v.other(); }
fn several<T from Marked & Named>(v: T): Int32 { return v.mark() + v.id(); }
fn main(): Void {
    inherited(B());
    inmut n: Named = B();
    inherited(n);
    stdout.println(own(B()));
    stdout.println(own(n));
    inmut m: Middle = B();
    stdout.println(own(m));
    inmut r: Root = B();
    stdout.println(own(r));
    stdout.println(generic(B()));
    inmut h: Held<Int32> = B();
    stdout.println(generic(h));
    inmut s: Sub<Int32> = B();
    stdout.println(generic(s));
    stdout.println(through(s));
    stdout.println(several(B()));
}
main();
"#,
        "3\nb\n5\n6\n3\nb\n5\n6\n6\n7\n6\n6\n14\n14\n14\n18\n10\n",
    );
}

#[test]
fn a_member_read_after_a_safe_read_keeps_its_own_type() {
    assert_parity(
        "member_type_after_safe_read",
        r#"
import { stdout } from std.io;
class C {
    public size: Int32 = 5;
    public note: String? = "n";
    construct() {}
    get(): Int32 { return 8; }
}
contract P { size: Int32; get(): Int32; }
class Q implements P { public size: Int32 = 6; construct() {} get(): Int32 { return 9; } }
fn classes(n: C?): Void {
    inmut a = n?.size;
    inmut g = n?.get();
    inmut t = n?.note;
    if n != null {
        inmut b: Int32 = n.size;
        inmut h: Int32 = n.get();
        stdout.println(b + h);
    }
    inmut c: Int32? = n?.size;
    stdout.println(c);
    if n != null && n.note != null { inmut s: String = n.note; stdout.println(s); }
}
fn contracts(n: P?): Void {
    inmut a = n?.size;
    inmut g = n?.get();
    if n != null {
        inmut b: Int32 = n.size;
        inmut h: Int32 = n.get();
        stdout.println(b + h);
    }
    inmut c: Int32? = n?.size;
    stdout.println(c);
}
fn main(): Void { classes(C()); classes(null); contracts(Q()); contracts(null); }
main();
"#,
        "13\n5\nn\n<Null>\n15\n6\n<Null>\n",
    );
}

#[test]
fn a_bound_instantiated_with_a_class_reaches_the_class_members() {
    assert_parity(
        "bound_instantiated_with_a_class",
        r#"
import { stdout } from std.io;
contract Root { id(): Int32; mut size: Int32; }
contract Named implements Root { name(): String; }
class Plain implements Named {
    public mut size: Int32 = 1;
    construct() {}
    id(): Int32 { return 40; }
    name(): String { return "plain"; }
}
class Own implements Named {
    public mut size: Int32 = 2;
    construct() {}
    id(): Int32 { return 7; }
    name(): String { return "own"; }
}
class Base implements Named { public mut size: Int32 = 3; construct() {}
    id(): Int32 { return 8; }
    name(): String { return "base"; }
}
class Child extends Base { construct() { super(); } 
    #override
    id(): Int32 { return 9; }
}
class Holder<V> implements Named {
    public mut size: Int32 = 4;
    public value: V;
    construct(value: V) { this.value = value; }
    id(): Int32 { return 50; }
    name(): String { return "holder"; }
}
fn show<T from Named>(v: T): Void {
    v.size += 10;
    stdout.println(v.id());
    stdout.println(v.name());
    stdout.println(v.size);
}
class Use<T from Named> {
    construct() {}
    both(v: T): Int32 { return v.id() + v.size; }
}
fn main(): Void {
    show(Plain());
    show(Own());
    inmut b: Base = Child();
    show(b);
    show(Holder("x"));
    stdout.println(Use<Own>().both(Own()));
    inmut n: Named = Own();
    stdout.println(Use<Named>().both(n));
}
main();
"#,
        "40\nplain\n11\n7\nown\n12\n9\nbase\n13\n50\nholder\n14\n9\n9\n",
    );
}

#[test]
fn a_tested_safe_read_is_read_again_as_present() {
    assert_parity(
        "tested_safe_read",
        r#"
import { stdout } from std.io;
class C {
    public size: Int32 = 5;
    public note: String? = "n";
    public mut other: String? = "o";
    construct() {}
}
contract P { size: Int32; note: String?; }
class Q implements P { public size: Int32 = 6; public note: String? = null; construct() {} }
fn tested(n: C?): Void {
    if n?.note != null { inmut s: String = n?.note; stdout.println(s); }
    if n?.size != null { inmut v: Int32 = n?.size; stdout.println(v); }
    if n?.other != null { inmut s: String = n?.other; stdout.println(s); }
    inmut again: Int32? = n?.size;
    stdout.println(again);
}
fn narrowed_both(n: C?): Void {
    if n?.note != null && n != null { inmut s: String = n.note; stdout.println(s); }
}
fn contracts(n: P?): Void {
    if n?.note != null { inmut s: String = n?.note; stdout.println(s); }
    if n?.size != null { inmut v: Int32 = n?.size; stdout.println(v); }
}
fn main(): Void { tested(C()); tested(null); narrowed_both(C()); contracts(Q()); contracts(null); }
main();
"#,
        "n\n5\no\n5\n<Null>\nn\n6\n",
    );
}

#[test]
fn a_class_can_be_passed_stored_and_compared() {
    assert_parity(
        "class_values",
        r#"
import { stdout } from std.io;
contract Guard { allows(): Boolean; }
class LoginGuard implements Guard { allows(): Boolean { return true; } }
class AdminGuard extends LoginGuard {}
class OtherGuard implements Guard { allows(): Boolean { return false; } }
class Holder {
    public kind: Class<Guard>;
    construct(kind: Class<Guard>) { this.kind = kind; }
}
fn is_login(kind: Class<Guard>): Boolean { return kind == LoginGuard; }
fn named(kind: Class<Guard>?): String {
    if kind == null { return "none"; }
    if kind == AdminGuard { return "admin"; }
    if OtherGuard == kind { return "other"; }
    return "login";
}
fn main(): Void {
    stdout.println(is_login(LoginGuard));
    stdout.println(is_login(AdminGuard));
    inmut holder = Holder(OtherGuard);
    stdout.println(named(holder.kind));
    stdout.println(holder.kind != OtherGuard);
    inmut narrow: Class<LoginGuard> = AdminGuard;
    stdout.println(named(narrow));
    inmut kinds: List<Class<Guard>> = [LoginGuard, narrow, OtherGuard];
    for kind in kinds { stdout.println(named(kind)); }
    stdout.println(named(null));
}
main();
"#,
        "true\nfalse\nother\nfalse\nadmin\nlogin\nadmin\nother\nnone\n",
    );
}

#[test]
fn members_of_abstract_classes_match_native_and_interpreter() {
    assert_parity(
        "abstract_class_members",
        include_str!("corpus/valid/abstract_class_members.zrk"),
        include_str!("corpus/valid/abstract_class_members.out"),
    );
    assert_parity(
        "caught_error_as_its_base",
        include_str!("corpus/valid/caught_error_as_its_base.zrk"),
        include_str!("corpus/valid/caught_error_as_its_base.out"),
    );
}
