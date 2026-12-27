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
/// Text values are HTML escaped at runtime; event attributes become direct
/// typed callback adapters and are removed from the serialized markup.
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

fn zirk_string_literal(value: &str) -> String {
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
}
