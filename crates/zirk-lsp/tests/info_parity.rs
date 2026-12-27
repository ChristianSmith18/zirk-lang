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
            // Neither resolves a constructor call: the index records none.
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
    // `Point(total)` is a call of a constructor.
    assert_eq!(unresolved, [(5, 15)]);
    // Every other occurrence; a class has no hover of its own.
    assert_eq!(checked, 13);
}
