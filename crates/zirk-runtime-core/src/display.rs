//! Rendering of program- and package-supplied text in consent prompts and
//! permission reports.

use std::borrow::Cow;

/// Characters that would let a value leave its own line, drive the terminal, or
/// reorder the text around it: C0 and C1 controls, DEL, the line and paragraph
/// separators, and the bidirectional controls.
fn is_unsafe_to_display(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{061c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// `text` with every such character written as a visible escape. Only for
/// display: matching and signing keep the real value.
pub fn escape_display(text: &str) -> Cow<'_, str> {
    if !text.contains(is_unsafe_to_display) {
        return Cow::Borrowed(text);
    }
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if is_unsafe_to_display(character) {
            escaped.extend(character.escape_default());
        } else {
            escaped.push(character);
        }
    }
    Cow::Owned(escaped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_separators_and_bidi_characters_become_visible() {
        assert_eq!(
            escape_display("a\nb\r\tc\0\u{1b}[2J\u{7f}\u{9b}"),
            r"a\nb\r\tc\u{0}\u{1b}[2J\u{7f}\u{9b}"
        );
        for character in [
            '\u{061c}', '\u{200e}', '\u{200f}', '\u{2028}', '\u{2029}', '\u{202a}', '\u{202e}',
            '\u{2066}', '\u{2069}',
        ] {
            assert_eq!(
                escape_display(&character.to_string()),
                format!("\\u{{{:x}}}", u32::from(character))
            );
        }
        assert_eq!(
            escape_display(r"C:\data\café 文.txt"),
            r"C:\data\café 文.txt"
        );
    }
}
