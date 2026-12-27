//! Edits of the dependency sections of a `.zkinit` that leave every other
//! byte, comments included, as it was.

use crate::manifest_parser::section_layout;
use crate::project::ProjectError;

/// `source` with `member` as the last line of `section`, which is created at
/// the end of the file if it is missing.
pub(crate) fn insert(source: &str, section: &str, member: &str) -> Result<String, ProjectError> {
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut output = source.to_string();
    let Some(layout) = section_layout(source, section)? else {
        if !output.is_empty() {
            if !output.ends_with('\n') {
                output.push_str(newline);
            }
            output.push_str(newline);
        }
        output.push_str(&format!(
            "{section} {{{newline}    {member}{newline}}}{newline}"
        ));
        return Ok(output);
    };
    let line_start = source[..layout.close].rfind('\n').map_or(0, |at| at + 1);
    let closing_indent = &source[line_start..layout.close];
    let closes_alone = closing_indent.chars().all(char::is_whitespace);
    let indent = layout
        .members
        .last()
        .map(|(_, range)| {
            let start = source[..range.start].rfind('\n').map_or(0, |at| at + 1);
            source[start..range.start].to_string()
        })
        .filter(|indent| indent.chars().all(char::is_whitespace))
        .unwrap_or_else(|| {
            let outer = if closes_alone { closing_indent } else { "" };
            format!("{outer}    ")
        });
    if closes_alone {
        output.insert_str(line_start, &format!("{indent}{member}{newline}"));
    } else {
        // The section closes on the line of its last member.
        output.insert_str(layout.close, &format!("{newline}{indent}{member}{newline}"));
    }
    Ok(output)
}

/// `source` without the member `name` of `section`; `None` if it has none.
/// Comments around it stay.
pub(crate) fn remove(
    source: &str,
    section: &str,
    name: &str,
) -> Result<Option<String>, ProjectError> {
    let Some(range) = section_layout(source, section)?.and_then(|layout| {
        layout
            .members
            .into_iter()
            .find(|(member, _)| member == name)
            .map(|(_, range)| range)
    }) else {
        return Ok(None);
    };
    let line_start = source[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let line_end = source[range.end..]
        .find('\n')
        .map_or(source.len(), |at| range.end + at + 1);
    let alone = source[line_start..range.start].trim().is_empty()
        && source[range.end..line_end].trim().is_empty();
    let removed = if alone {
        line_start..line_end
    } else {
        // Keep what shares the line, without the space before it.
        let rest = &source[range.end..line_end];
        let space = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        range.start..range.end + space
    };
    let mut output = source.to_string();
    output.replace_range(removed, "");
    Ok(Some(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = "// kept\nproject { name: \"a\"; }\n\ndependencies {\n  # first\n  one: \"1\"; # about one\n  two: {\n    from: \"path:../two\"; // inside\n  }\n}\n// end\n";

    #[test]
    fn a_member_is_added_without_touching_the_rest() {
        let added = insert(MANIFEST, "dependencies", "three: \"3\";").expect("insert");
        assert_eq!(
            added,
            MANIFEST.replace("  }\n}\n", "  }\n  three: \"3\";\n}\n")
        );
    }

    #[test]
    fn removing_keeps_comments_and_reverses_adding() {
        let added = insert(MANIFEST, "dependencies", "three: \"3\";").expect("insert");
        let removed = remove(&added, "dependencies", "three").expect("remove");
        assert_eq!(removed.as_deref(), Some(MANIFEST));
        let removed = remove(MANIFEST, "dependencies", "one").expect("remove");
        assert_eq!(removed, Some(MANIFEST.replace("one: \"1\"; ", "")));
        let removed = remove(MANIFEST, "dependencies", "two").expect("remove");
        assert_eq!(
            removed,
            Some(MANIFEST.replace("  two: {\n    from: \"path:../two\"; // inside\n  }\n", ""))
        );
        assert_eq!(remove(MANIFEST, "dependencies", "none").expect("ok"), None);
        assert_eq!(
            remove(MANIFEST, "dev_dependencies", "one").expect("ok"),
            None
        );
    }

    #[test]
    fn a_missing_or_single_line_section_is_handled() {
        let added = insert("project { }", "dev_dependencies", "a: \"1\";").expect("insert");
        assert_eq!(
            added,
            "project { }\n\ndev_dependencies {\n    a: \"1\";\n}\n"
        );
        let added = insert("dependencies {}\n", "dependencies", "a: \"1\";").expect("insert");
        assert_eq!(added, "dependencies {\n    a: \"1\";\n}\n");
    }
}
