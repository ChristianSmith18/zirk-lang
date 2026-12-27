//! What the semantic index records for constructions, static method calls
//! and variants: each written name, the role and the declaration reached.

use zirk_diagnostics::{DiagnosticSink, FileId, RenderStyle, SourceFile, SourceMap};
use zirk_lexer::tokenize;
use zirk_parser::parse;
use zirk_sema::{ReferenceRole, SemanticIndex, check};

const SOURCE: &str = r#"class Point {
    mut x: Int32;
    construct(x: Int32) { this.x = x; }
    static origin(): Point { return Point(0); }
}
class Unit {}
class Pair {
    mut a: Int32;
    construct(a: Int32) { this.a = a; }
    construct(a: Int32, b: Int32) { this.a = a + b; }
}
enum Tone { Light, Dark(level: Int32) }
fn main(): Void {
    inmut p = Point(1);
    inmut o = Point.origin();
    inmut u = Unit();
    inmut q = Pair(1, 2);
    inmut light = Tone.Light;
    inmut dark = Tone.Dark(3);
    inmut seen = match dark { Tone.Dark(level) => level; Tone.Light => 0; };
}
"#;

fn index() -> SemanticIndex {
    let mut sources = SourceMap::new();
    sources.add(SourceFile::new("test.zrk", SOURCE));
    let source = sources.entry();
    let mut sink = DiagnosticSink::new();
    let tokens = tokenize(source, &mut sink);
    let program = parse(source, &tokens, &mut sink);
    let checked = check(&mut sources, &program, &mut sink);
    assert!(!sink.has_errors(), "{}", sink.render(RenderStyle::Human));
    checked.semantic_index
}

/// The offset of `name` inside the only occurrence of `context`.
fn at(context: &str, name: &str) -> u32 {
    assert_eq!(SOURCE.matches(context).count(), 1, "{context}");
    (SOURCE.find(context).unwrap() + context.find(name).unwrap()) as u32
}

/// Asserts that the name written in `context` refers to the declaration whose
/// name is written in `declaration`.
fn refers(
    index: &SemanticIndex,
    (context, name): (&str, &str),
    role: ReferenceRole,
    (declaration, declared): (&str, &str),
) {
    let file = FileId::ENTRY;
    let reference = index
        .reference_at_position(file, at(context, name))
        .unwrap_or_else(|| panic!("`{name}` in `{context}` is not recorded"));
    assert_eq!(reference.role, role, "{context}");
    let target = index.symbol(reference.target).expect("the target exists");
    assert_eq!(
        target.selection_span.start,
        at(declaration, declared),
        "`{name}` in `{context}`"
    );
}

#[test]
fn a_constructor_call_reaches_the_written_constructor_or_the_class() {
    let index = index();
    let explicit = ("    construct(x: Int32)", "construct");
    refers(
        &index,
        ("p = Point(1)", "Point"),
        ReferenceRole::Call,
        explicit,
    );
    refers(
        &index,
        ("return Point(0)", "Point"),
        ReferenceRole::Call,
        explicit,
    );
    refers(
        &index,
        ("u = Unit()", "Unit"),
        ReferenceRole::Call,
        ("class Unit", "Unit"),
    );
    refers(
        &index,
        ("q = Pair(1, 2)", "Pair"),
        ReferenceRole::Call,
        ("construct(a: Int32, b: Int32)", "construct"),
    );
}

#[test]
fn a_static_method_call_records_the_class_and_the_method() {
    let index = index();
    refers(
        &index,
        ("o = Point.origin()", "Point"),
        ReferenceRole::TypeUse,
        ("class Point", "Point"),
    );
    refers(
        &index,
        ("o = Point.origin()", "origin"),
        ReferenceRole::MemberCall,
        ("static origin()", "origin"),
    );
}

#[test]
fn a_variant_construction_records_the_enum_and_the_variant() {
    let index = index();
    for (context, variant, declaration, role) in [
        (
            "light = Tone.Light",
            "Light",
            "Tone { Light",
            ReferenceRole::Read,
        ),
        (
            "dark = Tone.Dark(3)",
            "Dark",
            "Dark(level: Int32)",
            ReferenceRole::Call,
        ),
    ] {
        refers(
            &index,
            (context, "Tone"),
            ReferenceRole::TypeUse,
            ("enum Tone", "Tone"),
        );
        refers(&index, (context, variant), role, (declaration, variant));
    }
}

#[test]
fn constructors_are_targets_but_not_listed_declarations() {
    let index = index();
    let reference = index
        .reference_at_position(FileId::ENTRY, at("p = Point(1)", "Point"))
        .unwrap();
    let class = index.constructed_class(reference.target).unwrap();
    assert_eq!(index.symbol(class).unwrap().name, "Point");
    assert!(
        index
            .symbols()
            .iter()
            .all(|symbol| index.constructed_class(symbol.id).is_none())
    );
    // Renaming the class reaches its constructions.
    let renamed: Vec<u32> = index
        .rename_references_to(class)
        .map(|reference| reference.span.start)
        .collect();
    assert!(renamed.contains(&at("p = Point(1)", "Point")));
    assert!(renamed.contains(&at("return Point(0)", "Point")));
    assert!(
        index
            .symbol_at_position(FileId::ENTRY, at("    construct(x: Int32)", "construct"))
            .is_none()
    );
}
