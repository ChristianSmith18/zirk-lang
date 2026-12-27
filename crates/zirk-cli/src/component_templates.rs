//! Bounded compiler-side validation and emission for framework component views.
//!
//! The v1 template language intentionally supports only string interpolation
//! (`{{ member }}`) and named event callbacks (`on:event="member"`). It does
//! not evaluate expressions or inspect component instances at runtime.

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentTemplateMember {
    pub name: String,
    pub kind: ComponentMemberKind,
    pub type_name: String,
    pub public: bool,
    pub parameter_count: usize,
    pub effects: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentMemberKind {
    Attribute,
    Method,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentTemplateSourceMapEntry {
    pub generated_line: u32,
    pub template_start: usize,
    pub template_end: usize,
    pub member: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedComponentTemplate {
    pub source: String,
    pub source_map: Vec<ComponentTemplateSourceMapEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentTemplateError {
    pub template_start: usize,
    pub template_end: usize,
    pub member: Option<String>,
    pub message: String,
}

/// Validates the bounded v1 template subset and emits ordinary checked Zirk.
/// Text values are HTML escaped at runtime and are accepted only where that
/// escaping is enough (see [`check_interpolation_context`]); event attributes
/// become direct typed callback adapters and are removed from the serialized
/// markup.
pub fn compile_component_template(
    component_type: &str,
    template: &str,
    declared: &[zirk_decorators::ComponentBinding],
    members: &[ComponentTemplateMember],
) -> Result<GeneratedComponentTemplate, ComponentTemplateError> {
    if !is_identifier(component_type) {
        return Err(error(
            0,
            component_type.len(),
            None,
            "invalid component type name",
        ));
    }
    let bindings = declared
        .iter()
        .map(|binding| (binding.template_name.as_str(), binding))
        .collect::<BTreeMap<_, _>>();
    if bindings.len() != declared.len() {
        return Err(error(
            0,
            template.len(),
            None,
            "duplicate template binding name",
        ));
    }
    let members = members
        .iter()
        .map(|member| (member.name.as_str(), member))
        .collect::<BTreeMap<_, _>>();
    let render_name = format!("_zirk_render_{component_type}");
    let mut render_parts = Vec::new();
    // The markup as it will be served, with a `{{}}` for each value.
    let mut markup = String::new();
    let mut callbacks = BTreeMap::<String, (String, Vec<String>, usize, usize)>::new();
    let mut source_map = Vec::new();
    let mut cursor = 0usize;
    let mut literal_start = 0usize;

    while cursor < template.len() {
        let interpolation = template[cursor..].find("{{").map(|offset| cursor + offset);
        let event = template[cursor..].find("on:").map(|offset| cursor + offset);
        let Some(next) = [interpolation, event].into_iter().flatten().min() else {
            render_parts.push(zirk_string_literal(&template[literal_start..]));
            break;
        };
        if next > literal_start {
            render_parts.push(zirk_string_literal(&template[literal_start..next]));
            markup.push_str(&template[literal_start..next]);
        }
        if Some(next) == interpolation {
            let close = template[next + 2..]
                .find("}}")
                .map(|offset| next + 2 + offset)
                .ok_or_else(|| {
                    error(
                        next,
                        template.len(),
                        None,
                        "unterminated component interpolation",
                    )
                })?;
            let member_name = template[next + 2..close].trim();
            if !is_identifier(member_name) {
                return Err(error(
                    next,
                    close + 2,
                    Some(member_name.to_owned()),
                    "interpolation must contain one member name",
                ));
            }
            let binding = bindings.get(member_name).ok_or_else(|| {
                error(
                    next,
                    close + 2,
                    Some(member_name.to_owned()),
                    "template interpolation has no declared component binding",
                )
            })?;
            if binding.member != member_name
                || !matches!(
                    binding.kind,
                    zirk_decorators::ComponentBindingKind::Text
                        | zirk_decorators::ComponentBindingKind::Input
                )
            {
                return Err(error(
                    next,
                    close + 2,
                    Some(member_name.to_owned()),
                    "template interpolation binding does not match its declared member",
                ));
            }
            let member = members.get(member_name).ok_or_else(|| {
                error(
                    next,
                    close + 2,
                    Some(member_name.to_owned()),
                    "template references an unknown component member",
                )
            })?;
            if !member.public || member.kind != ComponentMemberKind::Attribute {
                return Err(error(
                    next,
                    close + 2,
                    Some(member_name.to_owned()),
                    "text and input bindings require a public component attribute",
                ));
            }
            if member.type_name != "String" {
                return Err(error(
                    next,
                    close + 2,
                    Some(member_name.to_owned()),
                    "v1 template interpolation requires a String component attribute",
                ));
            }
            check_interpolation_context(&markup)
                .map_err(|message| error(next, close + 2, Some(member_name.to_owned()), message))?;
            markup.push_str("{{}}");
            render_parts.push(format!("_zirk_escape_html(component.{member_name})"));
            source_map.push(ComponentTemplateSourceMapEntry {
                generated_line: 1,
                template_start: next,
                template_end: close + 2,
                member: member_name.to_owned(),
            });
            cursor = close + 2;
            literal_start = cursor;
        } else {
            let name_start = next + 3;
            let equal = template[name_start..]
                .find('=')
                .map(|offset| name_start + offset)
                .ok_or_else(|| error(next, template.len(), None, "event binding is missing `=`"))?;
            let event_name = template[name_start..equal].trim();
            if !is_identifier(event_name) {
                return Err(error(
                    next,
                    equal,
                    Some(event_name.to_owned()),
                    "event binding name must be an identifier",
                ));
            }
            let mut value_start = equal + 1;
            while template
                .as_bytes()
                .get(value_start)
                .is_some_and(u8::is_ascii_whitespace)
            {
                value_start += 1;
            }
            if template.as_bytes().get(value_start) != Some(&b'"') {
                return Err(error(
                    next,
                    value_start.saturating_add(1),
                    None,
                    "event binding value must use double quotes",
                ));
            }
            let method_start = value_start + 1;
            let value_end = template[method_start..]
                .find('"')
                .map(|offset| method_start + offset)
                .ok_or_else(|| error(next, template.len(), None, "unterminated event binding"))?;
            let method_name = template[method_start..value_end].trim();
            if !is_identifier(method_name) {
                return Err(error(
                    method_start,
                    value_end,
                    Some(method_name.to_owned()),
                    "event binding must name one method",
                ));
            }
            let binding = bindings.get(event_name).ok_or_else(|| {
                error(
                    next,
                    value_end + 1,
                    Some(method_name.to_owned()),
                    "event binding has no declared component binding",
                )
            })?;
            if binding.member != method_name
                || binding.kind != zirk_decorators::ComponentBindingKind::Event
            {
                return Err(error(
                    next,
                    value_end + 1,
                    Some(method_name.to_owned()),
                    "event binding does not match its declared method",
                ));
            }
            let member = members.get(method_name).ok_or_else(|| {
                error(
                    next,
                    value_end + 1,
                    Some(method_name.to_owned()),
                    "event binding references an unknown component method",
                )
            })?;
            if !member.public || member.kind != ComponentMemberKind::Method {
                return Err(error(
                    next,
                    value_end + 1,
                    Some(method_name.to_owned()),
                    "event bindings require a public component method",
                ));
            }
            if member.parameter_count != 0 {
                return Err(error(
                    next,
                    value_end + 1,
                    Some(method_name.to_owned()),
                    "v1 event handlers must not declare parameters",
                ));
            }
            if member.type_name != "Void" {
                return Err(error(
                    next,
                    value_end + 1,
                    Some(method_name.to_owned()),
                    "v1 event handlers must return Void",
                ));
            }
            if callbacks
                .insert(
                    event_name.to_owned(),
                    (
                        method_name.to_owned(),
                        member.effects.clone(),
                        next,
                        value_end + 1,
                    ),
                )
                .is_some()
            {
                return Err(error(
                    next,
                    value_end + 1,
                    Some(method_name.to_owned()),
                    "each v1 event name may be bound only once",
                ));
            }
            cursor = value_end + 1;
            while template
                .as_bytes()
                .get(cursor)
                .is_some_and(u8::is_ascii_whitespace)
            {
                cursor += 1;
            }
            literal_start = cursor;
            source_map.push(ComponentTemplateSourceMapEntry {
                generated_line: 0,
                template_start: next,
                template_end: cursor,
                member: method_name.to_owned(),
            });
        }
    }

    if render_parts.is_empty() {
        render_parts.push("\"\"".to_owned());
    }
    let render_body = render_parts.join(" + ");
    let mut source = format!(
        "share fn {render_name}(component: {component_type}): String {{ return {render_body}; }}\n"
    );
    source.push_str(
        "fn _zirk_escape_html(value: String): String { mut escaped: String = value.replace(\"&\", \"&amp;\"); escaped = escaped.replace(\"<\", \"&lt;\"); escaped = escaped.replace(\">\", \"&gt;\"); escaped = escaped.replace(\"\\\"\", \"&quot;\"); return escaped.replace(\"'\", \"&#39;\"); }\n",
    );
    for (event_index, (event_name, (method, effects, _, _))) in callbacks.into_iter().enumerate() {
        let event_line = 3 + event_index as u32;
        if let Some(mapping) = source_map
            .iter_mut()
            .find(|mapping| mapping.member == method && mapping.generated_line == 0)
        {
            mapping.generated_line = event_line;
        }
        let throws = if effects.is_empty() {
            String::new()
        } else {
            format!(" throws {}", effects.join(" | "))
        };
        source.push_str(&format!(
            "share fn _zirk_event_{component_type}_{event_name}(component: {component_type}){throws} {{ component.{method}(); }}\n"
        ));
    }
    Ok(GeneratedComponentTemplate { source, source_map })
}

/// HTML attributes, besides `data-*` and `aria-*`, whose value is only text.
const TEXT_ATTRIBUTES: &[&str] = &[
    "alt",
    "class",
    "datetime",
    "for",
    "id",
    "label",
    "lang",
    "name",
    "placeholder",
    "role",
    "summary",
    "title",
    "value",
];

const URL_ATTRIBUTES: &[&str] = &[
    "action",
    "cite",
    "formaction",
    "href",
    "poster",
    "src",
    "xlink:href",
];

/// Accepts an interpolation after `markup` only in element text, in a quoted
/// text attribute, or in a quoted URL attribute whose scheme and host are
/// already written. Anything else, or anything unclear, is rejected: HTML
/// escaping does not make a value inert there.
fn check_interpolation_context(markup: &str) -> Result<(), &'static str> {
    const COMMENT: &str = "interpolation is not allowed in a comment or declaration";
    const TAG: &str = "interpolation is not allowed in a tag or attribute name";
    const RAW: &str = "interpolation is not allowed in the body of this element";
    let is_space = |c: char| c.is_ascii_whitespace();
    let ends_name = |c: char| c.is_ascii_whitespace() || c == '/' || c == '>';

    let mut rest = markup;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            if let Some(after) = comment
                .strip_prefix('>')
                .or_else(|| comment.strip_prefix("->"))
            {
                rest = after;
                continue;
            }
            let end = [("-->", comment.find("-->")), ("--!>", comment.find("--!>"))]
                .into_iter()
                .filter_map(|(close, at)| at.map(|at| at + close.len()))
                .min()
                .ok_or(COMMENT)?;
            rest = &comment[end..];
            continue;
        }
        // CDATA sections and the like do not end at the first `>`.
        if rest.starts_with("![") {
            return Err(COMMENT);
        }
        let closing = rest.starts_with('/');
        let name_at = if closing { &rest[1..] } else { rest };
        if !name_at.is_empty()
            && !name_at.starts_with(|c: char| c.is_ascii_alphabetic() || c == '{')
        {
            if closing || name_at.starts_with(['!', '?']) {
                rest = &name_at[name_at.find('>').ok_or(COMMENT)? + 1..];
            }
            // Otherwise the `<` is text.
            continue;
        }
        let name_end = name_at.find(ends_name).ok_or(TAG)?;
        let element = name_at[..name_end].to_ascii_lowercase();
        rest = &name_at[name_end..];

        loop {
            rest = rest.trim_start_matches(|c: char| is_space(c) || c == '/');
            if let Some(after) = rest.strip_prefix('>') {
                rest = after;
                break;
            }
            // The first character belongs to the name even if it is `=`.
            let first = rest.chars().next().ok_or(TAG)?.len_utf8();
            let end = rest[first..]
                .find(|c: char| ends_name(c) || c == '=')
                .ok_or(TAG)?
                + first;
            let attribute = rest[..end].to_ascii_lowercase();
            rest = rest[end..].trim_start_matches(is_space);
            let Some(value) = rest.strip_prefix('=') else {
                if rest.is_empty() || rest.starts_with("{{") {
                    return Err(TAG);
                }
                continue;
            };
            let value = value.trim_start_matches(is_space);
            let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
                let end = value
                    .find(|c: char| is_space(c) || c == '>')
                    .ok_or("interpolation requires a quoted attribute value")?;
                if value[..end].contains("{{") {
                    return Err("interpolation requires a quoted attribute value");
                }
                rest = &value[end..];
                continue;
            };
            match value[1..].find(quote) {
                Some(end) => rest = &value[end + 2..],
                None => {
                    return check_attribute_value(&element, &attribute, &value[1..], closing);
                }
            }
        }

        if closing {
            continue;
        }
        let raw = matches!(
            element.as_str(),
            "script" | "style" | "iframe" | "xmp" | "noembed" | "noframes" | "noscript"
        );
        if element == "plaintext" {
            return Err(RAW);
        }
        if raw || matches!(element.as_str(), "textarea" | "title") {
            let lower = rest.to_ascii_lowercase();
            let close = format!("</{element}");
            let end = lower
                .match_indices(&close)
                .map(|(at, _)| at)
                .find(|at| lower[at + close.len()..].starts_with(ends_name));
            match end {
                // A script can hide its own end tag behind `<!--`.
                Some(end) if !(element == "script" && lower[..end].contains("<!--")) => {
                    rest = &rest[end..];
                }
                // Inside SVG a `title` holds markup, so only plain text passes.
                None if !raw && !rest.contains('<') => return Ok(()),
                _ => return Err(RAW),
            }
        }
    }
    Ok(())
}

fn check_attribute_value(
    element: &str,
    attribute: &str,
    prefix: &str,
    closing: bool,
) -> Result<(), &'static str> {
    // These elements give ordinary-looking attributes another meaning.
    if closing
        || matches!(
            element,
            "animate" | "animatemotion" | "animatetransform" | "set" | "meta" | "param"
        )
    {
        return Err("interpolation is not allowed in attributes of this element");
    }
    if TEXT_ATTRIBUTES.contains(&attribute)
        || attribute.starts_with("data-")
        || attribute.starts_with("aria-")
    {
        return Ok(());
    }
    if !URL_ATTRIBUTES.contains(&attribute) {
        return Err("interpolation is only allowed in text and URL attributes, \
                    not in event, style, `srcdoc`, or unknown attributes");
    }
    // Here the URL picks the code that runs, or how other URLs resolve.
    if matches!(
        element,
        "base" | "embed" | "frame" | "iframe" | "link" | "object" | "script"
    ) {
        return Err("interpolation is not allowed in a URL attribute of this element");
    }
    // A value placed earlier was already checked against the same prefix.
    let prefix = prefix.split("{{").next().unwrap_or_default();
    let fixed = prefix
        .strip_prefix("https://")
        .or_else(|| prefix.strip_prefix("http://"))
        .and_then(|after| after.find(['/', '?', '#']).map(|end| &after[..end]))
        .is_some_and(|host| {
            !host.is_empty()
                && host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
        });
    if fixed {
        Ok(())
    } else {
        Err("a URL attribute must start with a fixed `https://host/` before an interpolation")
    }
}

fn error(
    template_start: usize,
    template_end: usize,
    member: Option<String>,
    message: &str,
) -> ComponentTemplateError {
    ComponentTemplateError {
        template_start,
        template_end,
        member,
        message: message.to_owned(),
    }
}

fn is_identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte == b'_' || byte.is_ascii_alphabetic())
        && bytes.all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
}

pub(crate) fn zirk_string_literal(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 2);
    output.push('"');
    for character in value.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '"' => output.push_str("\\\""),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\0' => output.push_str("\\0"),
            // Braces would otherwise open an interpolation.
            '{' => output.push_str("\\{"),
            '}' => output.push_str("\\}"),
            value => output.push(value),
        }
    }
    output.push('"');
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use zirk_decorators::{ComponentBinding, ComponentBindingKind};

    fn bindings() -> Vec<ComponentBinding> {
        vec![
            ComponentBinding {
                template_name: "title".into(),
                member: "title".into(),
                kind: ComponentBindingKind::Text,
            },
            ComponentBinding {
                template_name: "click".into(),
                member: "save".into(),
                kind: ComponentBindingKind::Event,
            },
        ]
    }

    fn members() -> Vec<ComponentTemplateMember> {
        vec![
            ComponentTemplateMember {
                name: "title".into(),
                kind: ComponentMemberKind::Attribute,
                type_name: "String".into(),
                public: true,
                parameter_count: 0,
                effects: vec![],
            },
            ComponentTemplateMember {
                name: "save".into(),
                kind: ComponentMemberKind::Method,
                type_name: "Void".into(),
                public: true,
                parameter_count: 0,
                effects: vec![],
            },
        ]
    }

    #[test]
    fn compiles_typed_text_and_event_bindings_with_source_maps() {
        let result = compile_component_template(
            "Card",
            "<button on:click=\"save\">{{ title }}</button>",
            &bindings(),
            &members(),
        )
        .unwrap();
        assert!(result.source.contains(
            "return \"<button \" + \">\" + _zirk_escape_html(component.title) + \"</button>\";"
        ));
        assert!(result.source.contains("_zirk_event_Card_click"));
        assert!(!result.source.contains("on:click"));
        assert_eq!(result.source_map.len(), 2);
        assert!(result.source_map[0].template_start < result.source_map[1].template_start);

        let mut sink = zirk_diagnostics::DiagnosticSink::new();
        let source = format!(
            "share class Card {{ construct(public title: String) {{}} save(): Void {{}} }}\n{}",
            result.source
        );
        let file = zirk_diagnostics::SourceFile::new("generated-component.zrk", source);
        let mut sources = zirk_diagnostics::SourceMap::new();
        let file_id = sources.add(file);
        let file = sources.file(file_id);
        let tokens = zirk_lexer::tokenize(file, &mut sink);
        let program = zirk_parser::parse(file, &tokens, &mut sink);
        let _checked = zirk_sema::check(&mut sources, &program, &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    }

    #[test]
    fn rejects_unknown_wrongly_typed_private_and_mismatched_bindings() {
        let template = "<p>{{ missing }}</p>";
        let unknown =
            compile_component_template("Card", template, &bindings(), &members()).unwrap_err();
        assert_eq!(
            unknown.message,
            "template interpolation has no declared component binding"
        );
        assert_eq!((unknown.template_start, unknown.template_end), (3, 16));

        let mut wrong_type = members();
        wrong_type[0].type_name = "Int32".into();
        let error = compile_component_template("Card", "{{ title }}", &bindings(), &wrong_type)
            .unwrap_err();
        assert!(error.message.contains("requires a String"));

        let mut private = members();
        private[0].public = false;
        let error =
            compile_component_template("Card", "{{ title }}", &bindings(), &private).unwrap_err();
        assert!(error.message.contains("public component attribute"));

        let error = compile_component_template(
            "Card",
            "<button on:click=\"unknown\">Save</button>",
            &bindings(),
            &members(),
        )
        .unwrap_err();
        assert!(error.message.contains("does not match its declared method"));

        let mut parameterized = members();
        parameterized[1].parameter_count = 1;
        let error = compile_component_template(
            "Card",
            "<button on:click=\"save\">Save</button>",
            &bindings(),
            &parameterized,
        )
        .unwrap_err();
        assert!(error.message.contains("must not declare parameters"));
    }

    fn compile(template: &str) -> Result<GeneratedComponentTemplate, ComponentTemplateError> {
        compile_component_template("Card", template, &bindings(), &members())
    }

    #[track_caller]
    fn rejected(template: &str, message: &str) {
        match compile(template) {
            Ok(_) => panic!("accepted: {template}"),
            Err(error) => assert!(
                error.message.contains(message),
                "{template}: {}",
                error.message
            ),
        }
    }

    #[test]
    fn keeps_braces_in_the_template_as_text() {
        let result = compile("<style>p { color: red }</style><p>{{ title }}</p>").unwrap();
        assert!(result.source.contains(r"p \{ color: red \}"));
        let source = format!(
            "share class Card {{ construct(public title: String) {{}} }}\n{}",
            result.source
        );
        let mut sink = zirk_diagnostics::DiagnosticSink::new();
        let mut sources = zirk_diagnostics::SourceMap::new();
        let file = zirk_diagnostics::SourceFile::new("braces.zrk", source);
        let id = sources.add(file);
        let file = sources.file(id);
        let tokens = zirk_lexer::tokenize(file, &mut sink);
        let program = zirk_parser::parse(file, &tokens, &mut sink);
        let _checked = zirk_sema::check(&mut sources, &program, &mut sink);
        assert!(!sink.has_errors());
    }

    #[test]
    fn accepts_element_text_and_quoted_text_attributes() {
        for template in [
            "<p>{{ title }}</p>",
            "1 < 2 {{ title }}",
            "<!-- note --><!doctype html><p>{{ title }}</p>",
            "<textarea>{{ title }}</textarea><title>{{ title }}</title>",
            "<style>a > b {}</style><script>x</script>{{ title }}",
            "<a title=\"{{ title }}\" class='x {{ title }}'>y</a>",
            "<input disabled data-name=\"{{ title }}\" aria-label=\"{{ title }}\">",
        ] {
            assert!(compile(template).is_ok(), "{template}");
        }
    }

    #[test]
    fn rejects_unquoted_attribute_values() {
        rejected("<p title={{ title }}>", "quoted attribute value");
        rejected("<p title=a{{ title }}>", "quoted attribute value");
    }

    #[test]
    fn rejects_tag_and_attribute_names() {
        rejected("<{{ title }}>", "tag or attribute name");
        rejected("</{{ title }}>", "tag or attribute name");
        rejected("<h{{ title }}>", "tag or attribute name");
        rejected("<p {{ title }}>", "tag or attribute name");
        rejected("<p data-{{ title }}=\"1\">", "tag or attribute name");
        rejected("<p hidden {{ title }}>", "tag or attribute name");
    }

    #[test]
    fn rejects_event_style_srcdoc_and_unknown_attributes() {
        for attribute in ["onclick", "ONLOAD", "style", "srcdoc", "srcset", "data"] {
            rejected(
                &format!("<p {attribute}=\"{{{{ title }}}}\">"),
                "only allowed in text and URL attributes",
            );
        }
        rejected(
            "<meta name=\"a\" value=\"{{ title }}\">",
            "attributes of this element",
        );
    }

    #[test]
    fn rejects_comments_and_declarations() {
        rejected("<!-- {{ title }} -->", "comment");
        rejected("<!doctype {{ title }}>", "comment");
        rejected("<![CDATA[ > {{ title }} ]]>", "comment");
    }

    #[test]
    fn rejects_script_style_and_raw_text_bodies() {
        for template in [
            "<script>{{ title }}</script>",
            "<SCRIPT type=\"x\">let a = '</scripts>{{ title }}';</script>",
            "<script><!--<script></script>{{ title }}",
            "<style>{{ title }}</style>",
            "<noscript>{{ title }}</noscript>",
            "<svg><title><script>{{ title }}</script></title></svg>",
        ] {
            rejected(template, "body of this element");
        }
    }

    #[test]
    fn rejects_urls_that_load_code_or_change_url_resolution() {
        for (element, attribute) in [
            ("script", "src"),
            ("SCRIPT", "SRC"),
            ("iframe", "src"),
            ("embed", "src"),
            ("object", "href"),
            ("frame", "src"),
            ("link", "href"),
            ("base", "href"),
        ] {
            rejected(
                &format!(
                    "<{element} {attribute}=\"https://example.com/{{{{ title }}}}\"></{element}>"
                ),
                "URL attribute of this element",
            );
        }
    }

    #[test]
    fn requires_a_fixed_scheme_and_host_in_url_attributes() {
        for attribute in [
            "href",
            "src",
            "action",
            "formaction",
            "xlink:href",
            "poster",
        ] {
            let template = format!("<a {attribute}=\"{{{{ title }}}}\">");
            rejected(&template, "fixed `https://host/`");
        }
        for prefix in [
            "/",
            "//host/",
            "https://",
            "https://host",
            "https://host.",
            "javascript://host/",
            "https://user@host/",
        ] {
            let template = format!("<a href=\"{prefix}{{{{ title }}}}\">");
            rejected(&template, "fixed `https://host/`");
        }
        assert!(
            compile("<a href=\"https://example.com/u/{{ title }}?q={{ title }}\">x</a>").is_ok()
        );
    }
}
