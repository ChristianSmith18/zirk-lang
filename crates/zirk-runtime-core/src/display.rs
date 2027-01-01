//! Rendering of program- and package-supplied text in consent prompts and
//! permission reports.

use std::borrow::Cow;

use unicode_general_category::{GeneralCategory, get_general_category};

/// What a secret value renders as.
pub const REDACTED: &str = "<redacted>";

/// The field of `std.environment.SecretString` that holds its payload. A class
/// with this field, its own or inherited, is a secret class.
pub const SECRET_PAYLOAD_FIELD: &str = "__secret_payload";

/// The type tag a class descriptor gives a payload field, so the runtime never
/// lists, reads, or serializes it.
pub const CONCEALED_FIELD_TAG: u32 = u32::MAX;

/// Set in the tag word of a field the JSON of its object leaves out. The tag
/// is the low half of the word.
pub const UNLISTED_FIELD_BIT: u64 = 1 << 32;

/// Where the length of a field's name in JSON is, in the word with the length
/// of its name. It is zero when both are the same.
pub const JSON_NAME_SHIFT: u32 = 32;

/// Set beside the tag of a declared field that is a nullable reference, which
/// an object keeps as one pointer, null when absent. The size and the reference
/// offsets of its record are those of the flag and pointer that such a value is
/// everywhere else.
pub const NULLABLE_POINTER_FIELD_BIT: u64 = 1 << 33;

/// The type tag a class descriptor gives a `Dynamic` field: the field holds a
/// `Dynamic` box.
pub const DYNAMIC_FIELD_TAG: u32 = u32::MAX - 2;

/// In the table of list element types: each element is a `Dynamic` box.
pub const LIST_ELEMENT_BOXED: u32 = u32::MAX - 1;

/// In that table: the runtime cannot tell what the elements are.
pub const LIST_ELEMENT_UNKNOWN: u32 = u32::MAX;

/// Characters that would let a value leave its own line, drive the terminal,
/// reorder the text around it, or be there without being seen: every control,
/// format, separator, private-use, and unassigned character but the ASCII
/// space, plus the other default-ignorable code points.
fn is_unsafe_to_display(character: char) -> bool {
    if character == ' ' || character.is_ascii_graphic() {
        return false;
    }
    matches!(
        get_general_category(character),
        GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
            | GeneralCategory::SpaceSeparator
            | GeneralCategory::PrivateUse
            | GeneralCategory::Unassigned
    ) || is_default_ignorable_outside_those_categories(character)
}

/// The assigned `Default_Ignorable_Code_Point` characters that are letters or
/// marks. The unassigned and format ones are covered by their category.
fn is_default_ignorable_outside_those_categories(character: char) -> bool {
    matches!(
        character,
        '\u{034f}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180d}'
            | '\u{180f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{ffa0}'
            | '\u{e0100}'..='\u{e01ef}'
    )
}

/// `text` with every such character written as a visible escape, and every
/// backslash doubled so that no real text reads like an escape. Only for
/// display: matching and signing keep the real value.
pub fn escape_display(text: &str) -> Cow<'_, str> {
    let needs_escape = |character| character == '\\' || is_unsafe_to_display(character);
    if !text.contains(needs_escape) {
        return Cow::Borrowed(text);
    }
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if needs_escape(character) {
            escaped.extend(character.escape_default());
        } else {
            escaped.push(character);
        }
    }
    Cow::Owned(escaped)
}

/// Writes a report that may quote package-supplied text: every character
/// [`escape_display`] hides becomes visible, but the report keeps its own line
/// breaks and backslashes.
pub fn write_report(output: &mut impl std::fmt::Write, text: &str) -> std::fmt::Result {
    for character in text.chars() {
        if character != '\n' && is_unsafe_to_display(character) {
            write!(output, "{}", character.escape_default())?;
        } else {
            output.write_char(character)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_keeps_its_lines_but_not_terminal_controls() {
        let mut shown = String::new();
        write_report(&mut shown, "C:\\a\nb\u{1b}[2J\r").unwrap();
        assert_eq!(shown, "C:\\a\nb\\u{1b}[2J\\r");
    }

    #[test]
    fn invisible_and_line_breaking_characters_become_visible() {
        for (text, shown) in [
            // Controls.
            ("\n", r"\n"),
            ("\r", r"\r"),
            ("\t", r"\t"),
            ("\0", r"\u{0}"),
            ("\u{1b}[2J", r"\u{1b}[2J"),
            ("\u{7f}", r"\u{7f}"),
            ("\u{9b}", r"\u{9b}"),
            // Format characters, bidirectional controls among them.
            ("\u{ad}", r"\u{ad}"),
            ("\u{61c}", r"\u{61c}"),
            ("\u{200b}", r"\u{200b}"),
            ("\u{200d}", r"\u{200d}"),
            ("\u{200f}", r"\u{200f}"),
            ("\u{202e}", r"\u{202e}"),
            ("\u{2060}", r"\u{2060}"),
            ("\u{2066}", r"\u{2066}"),
            ("\u{feff}", r"\u{feff}"),
            ("\u{e0041}", r"\u{e0041}"),
            // Line, paragraph, and non-ASCII space separators.
            ("\u{2028}", r"\u{2028}"),
            ("\u{2029}", r"\u{2029}"),
            ("\u{a0}", r"\u{a0}"),
            ("\u{2003}", r"\u{2003}"),
            ("\u{3000}", r"\u{3000}"),
            // Private use and unassigned.
            ("\u{e000}", r"\u{e000}"),
            ("\u{10fffd}", r"\u{10fffd}"),
            ("\u{378}", r"\u{378}"),
            ("\u{2065}", r"\u{2065}"),
            ("\u{fff0}", r"\u{fff0}"),
            ("\u{e0000}", r"\u{e0000}"),
            ("\u{e0fff}", r"\u{e0fff}"),
            // Default-ignorable letters and marks.
            ("\u{34f}", r"\u{34f}"),
            ("\u{115f}", r"\u{115f}"),
            ("\u{1160}", r"\u{1160}"),
            ("\u{17b4}", r"\u{17b4}"),
            ("\u{17b5}", r"\u{17b5}"),
            ("\u{180b}", r"\u{180b}"),
            ("\u{180f}", r"\u{180f}"),
            ("\u{3164}", r"\u{3164}"),
            ("\u{fe00}", r"\u{fe00}"),
            ("\u{fe0f}", r"\u{fe0f}"),
            ("\u{ffa0}", r"\u{ffa0}"),
            ("\u{e0100}", r"\u{e0100}"),
            // A backslash cannot pass for the start of an escape.
            (r"\u{202e}", r"\\u{202e}"),
            (r"a\nb", r"a\\nb"),
            (r"C:\data", r"C:\\data"),
        ] {
            assert_eq!(escape_display(text), shown, "{text:?}");
        }
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        for text in [
            "acme.alpha 1.0.0 [sha256:0f] via app -> acme.alpha",
            "/srv/données/café 文件.txt",
            "Ünïcode – “quotes” 🚀",
            "cafe\u{301}",
        ] {
            assert!(matches!(escape_display(text), Cow::Borrowed(_)), "{text:?}");
        }
    }
}
