//! `zirk info` and the language server answer alike for the same symbols.

use std::path::{Path, PathBuf};

use zirk_cli::query::info_answer;
use zirk_ide::{IdeSnapshot, Position};
use zirk_lsp::{analyze, best_hover_entry_in_file, hover_text};

const LIB: &str = r#"share fn double(n: Int32): Int32 {
    return n * 2;
}

share class Point {
    mut x: Int32;
    construct(x: Int32) { this.x = x; }
    shifted(by: Int32): Point { return Point(this.x + by); }
}
"#;

const MAIN: &str = r#"import { double, Point } from "./lib";
fn main(): Void {
    inmut año: Int32 = 2;
    inmut s = "é😀"; inmut total = double(año);
    inmut p = Point(total);
    inmut q = p.shifted(total);
    inmut x = q.x;
}
"#;

#[test]
fn types_and_definitions_match_the_language_server() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("info-parity");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::fs::canonicalize(dir).unwrap();
    let main = dir.join("main.zrk");
    std::fs::write(dir.join("lib.zrk"), LIB).unwrap();
    std::fs::write(&main, MAIN).unwrap();

    let analysis = analyze(&main, MAIN);
    let frontend = analysis.frontend.expect("the server analyzes the program");
    let snapshot = IdeSnapshot::new(1, &frontend.sources, &frontend.checked.semantic_index);
    let entry = frontend.sources.files().next().unwrap().0;

    // Every name at a declaration or use site in `main.zrk`.
    let names = ["double", "Point", "año", "total", "p", "shifted", "q", "x"];
    let mut checked = 0;
    let mut unresolved = Vec::new();
    for (index, line) in MAIN.lines().enumerate() {
        let words = line.split(|c: char| !c.is_alphanumeric() && c != '_');
        let mut from = 0;
        for word in words.filter(|word| !word.is_empty()) {
            let at = from + line[from..].find(word).unwrap();
            from = at + word.len();
            if !names.contains(&word) || index == 0 {
                continue;
            }
            let before = &line[..at];
            let column = before.chars().count() as u32 + 1;
            let position = Position {
                line: index as u32,
                character: before.encode_utf16().count() as u32,
            };
            let answer = info_answer(&main, index as u32 + 1, column, false)
                .unwrap_or_else(|failure| panic!("{}", failure.message()));
            let definition = snapshot.definition(entry, position);
            assert_eq!(
                answer.symbol.is_some(),
                definition.is_some(),
                "{word} at {}:{column}",
                index + 1
            );
            let (Some(symbol), Some(definition)) = (answer.symbol, definition) else {
                unresolved.push((index + 1, column));
                continue;
            };
            let source = frontend.sources.file(definition.file);
            let expected = source.line_column(definition.span.start);
            assert_eq!(
                Path::new(&symbol.definition.file),
                Path::new(&definition.path)
            );
            assert_eq!(
                (symbol.definition.line, symbol.definition.column),
                expected,
                "{word} at {}:{column}",
                index + 1
            );

            // The server's hover at the declaration is the symbol's type.
            let offset = source.offset_at_utf16(
                definition.range.start.line,
                definition.range.start.character,
            );
            if let Some(hover) =
                best_hover_entry_in_file(&frontend.checked.type_map, definition.file, offset)
                    .filter(|entry| entry.name.is_some())
            {
                assert_eq!(
                    symbol.signature.as_deref(),
                    Some(hover_text(hover).as_str()),
                    "{word}"
                );
                checked += 1;
            }
        }
    }
    assert_eq!(unresolved, []);
    // Every occurrence with a hover; a class has none of its own.
    assert_eq!(checked, 13);
}

const SHAPES: &str = r#"share class Point {
    mut x: Int32;
    construct(x: Int32) { this.x = x; }
    static origin(): Point { return Point(0); }
}
share class Unit {}
share enum Tone { Light, Dark(level: Int32) }
"#;

const USES: &str = r#"import { Point, Unit, Tone } from "./shapes";
import { Point -> Spot } from "./shapes";
class Here {
    construct() {}
    static make(): Here { return Here(); }
}
enum Side { Left, Right(at: Int32) }
fn main(): Void {
    inmut a = Point(1);
    inmut b = Point.origin();
    inmut c = Unit();
    inmut d = Tone.Light;
    inmut e = Tone.Dark(2);
    inmut f = Here();
    inmut g = Here.make();
    inmut h = Side.Left;
    inmut i = Side.Right(3);
    inmut j = Spot(4);
}
main();
"#;

/// Constructions, static method calls and variants, declared here or
/// imported, reach the expected declaration in both answers.
#[test]
fn constructions_static_calls_and_variants_reach_their_declarations() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("info-parity-forms");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::fs::canonicalize(dir).unwrap();
    let main = dir.join("main.zrk");
    std::fs::write(dir.join("shapes.zrk"), SHAPES).unwrap();
    std::fs::write(&main, USES).unwrap();

    let analysis = analyze(&main, USES);
    assert!(
        analysis.diagnostics.is_empty(),
        "{:?}",
        analysis.diagnostics
    );
    let frontend = analysis.frontend.unwrap();
    let snapshot = IdeSnapshot::new(1, &frontend.sources, &frontend.checked.semantic_index);
    let entry = frontend.sources.files().next().unwrap().0;
    let position = |line: u32, column: u32| Position {
        line: line - 1,
        character: column - 1,
    };

    // (line, column) of a name in `main.zrk`, then the file, line and column
    // of the declaration it reaches.
    for (at, expected) in [
        ((9, 15), ("shapes.zrk", 3, 5)),
        ((10, 15), ("shapes.zrk", 1, 13)),
        ((10, 21), ("shapes.zrk", 4, 12)),
        ((11, 15), ("shapes.zrk", 6, 13)),
        ((12, 15), ("shapes.zrk", 7, 12)),
        ((12, 20), ("shapes.zrk", 7, 19)),
        ((13, 20), ("shapes.zrk", 7, 26)),
        ((14, 15), ("main.zrk", 4, 5)),
        ((15, 15), ("main.zrk", 3, 7)),
        ((15, 20), ("main.zrk", 5, 12)),
        ((16, 15), ("main.zrk", 7, 6)),
        ((16, 20), ("main.zrk", 7, 13)),
        ((17, 20), ("main.zrk", 7, 19)),
        ((18, 15), ("shapes.zrk", 3, 5)),
    ] {
        let answer = info_answer(&main, at.0, at.1, false)
            .unwrap_or_else(|failure| panic!("{}", failure.message()));
        let symbol = answer.symbol.unwrap_or_else(|| panic!("{at:?}"));
        assert_eq!(
            (
                Path::new(&symbol.definition.file).file_name().unwrap(),
                symbol.definition.line,
                symbol.definition.column,
            ),
            (std::ffi::OsStr::new(expected.0), expected.1, expected.2),
            "{at:?}"
        );
        let definition = snapshot
            .definition(entry, position(at.0, at.1))
            .unwrap_or_else(|| panic!("{at:?}"));
        assert_eq!(
            Path::new(&symbol.definition.file),
            Path::new(&definition.path)
        );
        let source = frontend.sources.file(definition.file);
        assert_eq!(
            source.line_column(definition.span.start),
            (expected.1, expected.2),
            "{at:?}"
        );
    }

    // Renaming `Point` from a construction rewrites the written class names
    // and leaves the constructor and the local alias alone.
    let edits = snapshot
        .rename(entry, position(9, 15), "Dot")
        .unwrap_or_else(|error| panic!("{error:?}"));
    let mut edited: Vec<(String, u32, u32)> = edits
        .iter()
        .map(|edit| {
            let source = frontend.sources.file(edit.location.file);
            let (line, column) = source.line_column(edit.location.span.start);
            let name = Path::new(&edit.location.path).file_name().unwrap();
            (name.to_string_lossy().into_owned(), line, column)
        })
        .collect();
    edited.sort();
    let expected = [
        ("main.zrk", 1, 10),
        ("main.zrk", 2, 10),
        ("main.zrk", 9, 15),
        ("main.zrk", 10, 15),
        ("shapes.zrk", 1, 13),
        ("shapes.zrk", 4, 22),
        ("shapes.zrk", 4, 37),
    ]
    .map(|(file, line, column)| (file.to_string(), line, column));
    assert_eq!(edited, expected);

    // Find-references and rename include a variable's declaration once.
    let found = snapshot.references(entry, position(9, 11), true);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        snapshot.rename(entry, position(9, 11), "z").unwrap().len(),
        1
    );
}
