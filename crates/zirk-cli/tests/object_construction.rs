//! What an object holds from its first moment, and what its class must have.

#[path = "common/programs.rs"]
mod programs;

use programs::{Outcome, zirk};

fn run(name: &str, source: &str) -> Outcome {
    zirk(
        &format!("construction_{name}"),
        "run",
        &[("main.zrk", &with_output(source))],
        &[],
    )
}

fn check(name: &str, source: &str) -> Outcome {
    zirk(
        &format!("construction_{name}"),
        "check",
        &[("main.zrk", &with_output(source))],
        &[],
    )
}

fn with_output(source: &str) -> String {
    format!("import {{ println }} from std.io::stdout;\n{source}")
}

#[test]
fn a_class_has_every_method_of_the_abstract_class_it_extends() {
    check(
        "abstract_method",
        "class Broken extends RuntimeError { message(): String { return \"broken\"; } cause(): Error? { return null; } stack_trace(): StackTrace { return StackTrace(); } }\n\
         try { throw Broken(); } catch Broken(error) { println(error.code()); }\n",
    )
    .refuses("E0429", &["Broken", "code"]);
}

#[test]
fn a_field_of_a_generic_class_can_start_empty() {
    run(
        "generic_defaults",
        "class Basket<T> {\n\
             public mut items: List<T> = [];\n\
             public mut names: Map<String, T> = Map();\n\
             public mut rows: List<List<T>> = [];\n\
             put(item: T): Void { this.items.add(item); this.rows.add([item]); }\n\
         }\n\
         inmut numbers = Basket<Int32>();\n\
         inmut words = Basket<String>();\n\
         numbers.put(7);\n\
         words.put(\"seven\");\n\
         println(\"{numbers.items[0]} {words.items[0]} {words.rows.length} {numbers.names.length}\");\n",
    )
    .prints("7 seven 1 0\n");
}

#[test]
fn a_subclass_without_a_constructor_keeps_what_its_bases_construct() {
    run(
        "inherited_constructor",
        "class Base {\n\
             public inmut size: Int32;\n\
             public inmut name: String;\n\
             construct(size: Int32 = 5) { this.size = size; this.name = \"base\"; }\n\
         }\n\
         class Middle extends Base { public inmut extra: Int32 = 2; }\n\
         class Leaf extends Middle { public inmut more: Int32 = 3; }\n\
         inmut middle = Middle();\n\
         inmut leaf = Leaf();\n\
         println(\"{middle.size} {middle.name} {middle.extra}\");\n\
         println(\"{leaf.size} {leaf.name} {leaf.extra} {leaf.more}\");\n",
    )
    .prints("5 base 2\n5 base 2 3\n");
}

#[test]
fn a_base_constructor_finds_the_defaults_of_the_subclass() {
    run(
        "defaults_first",
        "class Pet { public inmut name: String = \"rex\"; }\n\
         class Base {\n\
             public inmut size: Int32;\n\
             construct() { this.size = this.measure(); }\n\
             measure(): Int32 { return 1; }\n\
         }\n\
         class Owner extends Base {\n\
             public inmut pet: Pet = Pet();\n\
             #override measure(): Int32 { return this.pet.name.length; }\n\
         }\n\
         println(\"{Owner().size}\");\n",
    )
    .prints("3\n");
}

const PET: &str = "class Pet { inmut age: Int32; construct(age: Int32) { this.age = age; } }\n";

#[test]
fn a_method_cannot_read_a_field_that_its_constructor_has_not_filled() {
    check(
        "early_method",
        &format!(
            "{PET}class User {{\n\
                 inmut pet: Pet;\n\
                 construct() {{ this.show(); this.pet = Pet(1); }}\n\
                 show(): Void {{ this.age(); }}\n\
                 age(): Int32 {{ return this.pet.age; }}\n\
             }}\n"
        ),
    )
    .refuses(
        "E0405",
        &[
            "`pet` is read before it holds a value",
            "`age` runs from here",
        ],
    );
}

#[test]
fn an_override_cannot_read_a_field_before_super_returns() {
    check(
        "early_override",
        &format!(
            "{PET}class Base {{ construct() {{ this.show(); }} show(): Void {{ }} }}\n\
             class User extends Base {{\n\
                 inmut pet: Pet;\n\
                 construct() {{ super(); this.pet = Pet(1); }}\n\
                 #override show(): Void {{ println(\"{{this.pet.age}}\"); }}\n\
             }}\n"
        ),
    )
    .refuses("E0405", &["`pet` is read before it holds a value"]);
}

#[test]
fn a_function_cannot_read_an_empty_field_of_the_object_it_receives() {
    check(
        "early_argument",
        &format!(
            "{PET}fn age_of(user: User): Int32 {{ return user.pet.age; }}\n\
             class User {{\n\
                 inmut pet: Pet;\n\
                 construct() {{ age_of(this); this.pet = Pet(1); }}\n\
             }}\n"
        ),
    )
    .refuses("E0405", &["`age_of` runs from here"]);
}

#[test]
fn a_constructor_calls_what_reads_only_fields_with_a_value() {
    run(
        "early_allowed",
        &format!(
            "{PET}class User {{\n\
                 inmut pet: Pet;\n\
                 mut steps: Int32;\n\
                 construct() {{\n\
                     this.count();\n\
                     this.pet = Pet(4);\n\
                     this.count();\n\
                     this.steps += this.age();\n\
                 }}\n\
                 count(): Void {{ this.steps += 1; }}\n\
                 age(): Int32 {{ return this.pet.age; }}\n\
                 total(): Int32 {{ return this.steps; }}\n\
             }}\n\
             println(\"{{User().total()}}\");\n"
        ),
    )
    .prints("6\n");
}

#[test]
fn a_class_gives_its_reason_to_an_error_of_the_language() {
    let main = r#"import { println } from std.io::stdout;
class NotFound extends InvalidArgumentError {
    construct(name: String) { super(name == "" ? "nothing" : name + " is missing"); }
}
class Missing extends NotFound { construct() { super("the key"); } }
fn find(name: String): Void throws NotFound { throw NotFound(name); }
try { find("A"); } catch InvalidArgumentError(error) { println(error.message()); }
try { throw Missing(); } catch Throwable(error) { println(error.message()); }
"#;
    zirk(
        "construction_native_error",
        "run",
        &[("main.zrk", main)],
        &[],
    )
    .prints("A is missing\nthe key is missing\n");
}
