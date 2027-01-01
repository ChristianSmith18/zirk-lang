//! Rules of `std.data::validate`, whose condition the library writes as source.

use super::*;

/// The form in which the value of a rule reaches its condition.
const VALUE: &str = "__zirk_internal_rule_value";
const HELD: &str = "__zirk_internal_rule_held";
const UNIQUE: &str = "$value.to_set().length == $value.length";
const ANSWER: &str = "__zirk_internal_rule_answer";
const INDEX: &str = "__zirk_internal_rule_index";

/// `builder.require_that(kinds, condition, requirement, message, each, values…)`.
#[allow(clippy::result_large_err)] // Staging returns diagnostics by value.
pub(super) fn decode(
    sources: &SourceMap,
    decorator_name: &str,
    intrinsic: &CompileTimeIntrinsicEvent,
) -> Result<WrittenRule, Diagnostic> {
    let fail = |cause: &str| {
        source_error(
            sources,
            Code::new("E0497"),
            format!("decorator `@{decorator_name}` cannot prepare its rule"),
            intrinsic.span,
            cause,
            Some("give the rule values that are text, numbers, booleans or lists of them"),
        )
    };
    let [
        CompileTimeInput::String(kinds),
        CompileTimeInput::String(condition),
        CompileTimeInput::String(requirement),
        CompileTimeInput::String(message),
        CompileTimeInput::Value(Value::Boolean(each)),
        values @ ..,
    ] = intrinsic.arguments.as_slice()
    else {
        return Err(fail(
            "`builder.require_that` takes four texts, a Boolean and the values of the rule",
        ));
    };
    let values = values
        .iter()
        .map(|value| Some((literal(value)?, shown(value)?)))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| fail("a value of the rule cannot be written in the program"))?;
    let mut condition = condition.clone();
    let mut text = if message.is_empty() {
        requirement.clone()
    } else {
        message.clone()
    };
    // From the last one, so that `$1` does not take part of `$10`.
    for (index, (written, shown)) in values.iter().enumerate().rev() {
        let place = format!("${index}");
        condition = condition.replace(
            &format!("$re{index}"),
            &pattern(&intrinsic.arguments[5 + index]),
        );
        condition = condition.replace(
            &format!("$in{index}"),
            &any_of(&intrinsic.arguments[5 + index])
                .ok_or_else(|| fail("the rule needs at least one value"))?,
        );
        condition = condition.replace(&place, written);
        if message.is_empty() {
            text = text.replace(&place, shown);
        }
    }
    Ok(WrittenRule {
        kinds: kinds.clone(),
        condition,
        requirement: text,
        each: *each,
        values: intrinsic.arguments[5..]
            .iter()
            .flat_map(value_kinds)
            .collect(),
        class: None,
        has_message: !message.is_empty(),
    })
}

/// `builder.validate_with(name, package, message, each)`: a class that
/// implements `Validator` checks the value.
#[allow(clippy::result_large_err)] // Staging returns diagnostics by value.
pub(super) fn decode_class(
    sources: &SourceMap,
    decorator_name: &str,
    intrinsic: &CompileTimeIntrinsicEvent,
) -> Result<WrittenRule, Diagnostic> {
    let [
        CompileTimeInput::String(name),
        CompileTimeInput::String(package),
        CompileTimeInput::String(message),
        CompileTimeInput::Value(Value::Boolean(each)),
    ] = intrinsic.arguments.as_slice()
    else {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!("decorator `@{decorator_name}` cannot prepare its rule"),
            intrinsic.span,
            "`builder.validate_with` takes the name and the package of a class, a message and a Boolean",
            None,
        ));
    };
    Ok(WrittenRule {
        kinds: "any".to_owned(),
        condition: String::new(),
        requirement: message.clone(),
        each: *each,
        values: Vec::new(),
        class: Some((package.clone(), name.clone())),
        has_message: !message.is_empty(),
    })
}

/// The name that the program knows a class of a package by.
pub(super) fn class_name(
    sources: &SourceMap,
    program: &Program,
    package: &str,
    name: &str,
) -> Option<String> {
    program
        .classes
        .iter()
        .find(|class| {
            declared_name(&class.name.name) == name
                && sources
                    .file(class.name.span.file)
                    .identity()
                    .map_or("local", |identity| identity.package.as_str())
                    == package
        })
        .map(|class| class.name.name.clone())
}

/// A regular expression that the whole text has to follow.
fn pattern(value: &CompileTimeInput) -> String {
    let CompileTimeInput::String(text) = value else {
        return String::new();
    };
    let text = text
        .replace('\'', "\\x27")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("re'^(?:{text})$'")
}

/// Whether the value is equal to one of these. Each one is compared on its
/// own, so that its type is the one of the value.
fn any_of(value: &CompileTimeInput) -> Option<String> {
    let CompileTimeInput::Sequence(values) = value else {
        return Some(String::new());
    };
    let cases = values
        .iter()
        .map(|value| Some(format!("$value == {}", literal(value)?)))
        .collect::<Option<Vec<_>>>()?;
    (!cases.is_empty()).then(|| format!("({})", cases.join(" || ")))
}

/// The kinds of the values of a rule, to compare them with the field.
fn value_kinds(value: &CompileTimeInput) -> Vec<&'static str> {
    match value {
        CompileTimeInput::String(_) => vec!["text"],
        CompileTimeInput::Sequence(values) => values.iter().flat_map(value_kinds).collect(),
        CompileTimeInput::Value(Value::Int(_)) => vec!["integer"],
        CompileTimeInput::Value(Value::Float { .. } | Value::Decimal(_)) => vec!["fraction"],
        _ => vec!["other"],
    }
}

/// Whether a value of the rule can be compared with the field, or with the
/// elements of its list.
fn comparable(value: &str, ty: &TypeRef) -> bool {
    match kind(ty) {
        "text" => value == "text",
        "integer" => value == "integer",
        "float" | "decimal" => matches!(value, "integer" | "fraction"),
        "list" | "set" => ty
            .arguments
            .first()
            .is_some_and(|element| comparable(value, element)),
        _ => false,
    }
}

fn literal(value: &CompileTimeInput) -> Option<String> {
    match value {
        CompileTimeInput::String(text) => Some(quoted(text)),
        CompileTimeInput::Sequence(values) => Some(format!(
            "[{}]",
            values
                .iter()
                .map(literal)
                .collect::<Option<Vec<_>>>()?
                .join(", ")
        )),
        CompileTimeInput::Value(Value::Nullable(Some(value))) => {
            literal(&CompileTimeInput::Value((**value).clone()))
        }
        CompileTimeInput::Value(value) => scalar(value),
        _ => None,
    }
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::Boolean(value) => Some(value.to_string()),
        Value::Nullable(None) => Some("null".to_owned()),
        Value::Float { text, .. } | Value::Decimal(text) => Some(text.clone()),
        Value::Int(_) => value
            .as_signed_integer()
            .map(|(_, value)| value.to_string())
            .or_else(|| {
                value
                    .as_unsigned_integer()
                    .map(|(_, value)| value.to_string())
            }),
        _ => None,
    }
}

/// How a message shows a value.
fn shown(value: &CompileTimeInput) -> Option<String> {
    match value {
        CompileTimeInput::String(text) => Some(text.clone()),
        CompileTimeInput::Sequence(values) => Some(
            values
                .iter()
                .map(shown)
                .collect::<Option<Vec<_>>>()?
                .join(", "),
        ),
        _ => literal(value),
    }
}

/// Every character that is not plain is escaped, `{` included, which would
/// start an interpolation.
fn quoted(text: &str) -> String {
    let mut output = String::from("\"");
    for character in text.chars() {
        if character.is_ascii_alphanumeric() || " .,;:-_/@#%&()[]<>=+*!?|'^~`".contains(character) {
            output.push(character);
        } else {
            output.push_str(&format!("\\u{{{:x}}}", character as u32));
        }
    }
    output.push('"');
    output
}

/// The declared type of the field or the parameter that has the rule.
pub(super) fn target_type(
    program: &mut Program,
    validator: &StagedGeneratedValidator,
) -> Option<TypeRef> {
    fn in_params(params: &[Param], span: Span) -> Option<TypeRef> {
        params
            .iter()
            .find(|param| param.span == span && !param.variadic && !param.optional)
            .map(|param| param.ty.clone())
    }
    fn in_classes(classes: &[ClassDecl], span: Span) -> Option<TypeRef> {
        classes.iter().find_map(|class| {
            class
                .constructors
                .iter()
                .find_map(|constructor| in_params(&constructor.params, span))
                .or_else(|| {
                    class
                        .methods
                        .iter()
                        .filter(|method| method.body.is_some())
                        .find_map(|method| in_params(&method.params, span))
                })
                .or_else(|| in_classes(&class.nested, span))
        })
    }
    if validator.target_kind == DecoratorTargetKind::Class {
        return find_class_at_span_mut(program, validator.target_span)
            .filter(|class| class.type_params.is_empty())
            .map(|class| TypeRef::new(&class.name.name, class.name.span));
    }
    if validator.is_on_field() {
        return find_field(&program.classes, validator.target_span)
            .filter(|field| !field.is_static)
            .map(|field| field.ty.clone());
    }
    program
        .functions
        .iter()
        .find_map(|function| in_params(&function.params, validator.target_span))
        .or_else(|| in_classes(&program.classes, validator.target_span))
}

fn kind(ty: &TypeRef) -> &'static str {
    match declared_name(&ty.name) {
        "String" => "text",
        "Int8" | "Int16" | "Int32" | "Int64" | "Int128" | "UInt8" | "UInt16" | "UInt32"
        | "UInt64" | "UInt128" | "Byte" => "integer",
        "Float16" | "Float32" | "Float64" | "Float128" => "float",
        "Decimal" => "decimal",
        "List" | "Array" => "list",
        "Set" => "set",
        "Map" => "map",
        "Date" => "date",
        "DateTime" => "datetime",
        "Instant" => "instant",
        _ => "other",
    }
}

impl WrittenRule {
    pub(super) fn find_class(&mut self, sources: &SourceMap, program: &Program) {
        if let Some((package, name)) = &mut self.class
            && let Some(known) = class_name(sources, program, package, name)
        {
            *name = known;
        }
    }

    /// The type that the condition receives: the value, or each element.
    fn checked_type<'a>(&self, ty: &'a TypeRef) -> Option<&'a TypeRef> {
        if !ty.union_with.is_empty() || !ty.intersection_with.is_empty() {
            return None;
        }
        if !self.each {
            return Some(ty);
        }
        matches!(kind(ty), "list" | "set")
            .then(|| ty.arguments.first())
            .flatten()
            .filter(|element| element.union_with.is_empty() && element.intersection_with.is_empty())
    }

    /// The kinds, and whether the values of the rule are compared with the
    /// value, which `=` says.
    fn kinds(&self) -> (&str, bool) {
        self.kinds
            .strip_prefix('=')
            .map_or((self.kinds.as_str(), false), |kinds| (kinds, true))
    }

    pub(super) fn accepts(&self, ty: &TypeRef) -> bool {
        self.checked_type(ty).is_some_and(|ty| {
            let (kinds, compares) = self.kinds();
            kinds
                .split('|')
                .any(|accepted| accepted == "any" || accepted == kind(ty))
                && (!compares || self.values.iter().all(|value| comparable(value, ty)))
        })
    }

    /// What the rule accepts, for the error of a value of another type.
    pub(super) fn accepted(&self) -> String {
        let (kinds, compares) = self.kinds();
        let kinds = kinds
            .split('|')
            .map(|kind| match kind {
                "text" => "a `String`",
                "integer" => "an integer",
                "float" => "a binary float",
                "decimal" => "a `Decimal`",
                "list" => "a `List` or an `Array`",
                "set" => "a `Set`",
                "map" => "a `Map`",
                "date" => "a `Date`",
                "datetime" => "a `DateTime`",
                "instant" => "an `Instant`",
                _ => "a value of one type",
            })
            .collect::<Vec<_>>()
            .join(", ");
        let kinds = if compares {
            format!("{kinds}, and its values have to be of the type of the field")
        } else {
            kinds
        };
        if self.each {
            format!("with `each: true`, this rule checks a `List`, `Array` or `Set` of: {kinds}")
        } else {
            format!("this rule checks {kinds}")
        }
    }

    /// The check of `value`, which adds its failure to the list that
    /// [`IssueClasses::report_all`] declares. A null value follows every rule.
    pub(super) fn check(
        &self,
        sources: &mut SourceMap,
        validator: &StagedGeneratedValidator,
        issues: &IssueClasses,
        value: &str,
        shown_name: &str,
        ty: &TypeRef,
    ) -> Option<Stmt> {
        let checked = self.checked_type(ty)?;
        let now = match kind(checked) {
            "date" => "Date.today()",
            "datetime" => "DateTime.now_local()",
            _ => "Instant.now()",
        };
        let condition = self
            .condition
            .replace("$now", now)
            .replace("$unique", UNIQUE)
            .replace("$value", VALUE);
        let mut body = match &self.class {
            Some((_, class)) => format!(
                "inmut {ANSWER}: String? = {class}().check({VALUE});\nif {ANSWER} != null {{ throw 0; }}"
            ),
            None => format!("if !({condition}) {{ throw 0; }}"),
        };
        if checked.nullable {
            body = format!(
                "inmut {HELD}_item = {VALUE}_item;\nif {HELD}_item != null {{\ninmut {VALUE} = {HELD}_item;\n{body}\n}}"
            );
        }
        if self.each {
            let item = if checked.nullable {
                format!("{VALUE}_item")
            } else {
                VALUE.to_owned()
            };
            body = format!(
                "mut {INDEX}: UInt64 = 0;\nfor {item} in {VALUE}_all {{\n{body}\n{INDEX} += 1;\n}}"
            );
        }
        let outer = match (self.each, checked.nullable) {
            (true, _) => format!("{VALUE}_all"),
            (false, true) => format!("{VALUE}_item"),
            (false, false) => VALUE.to_owned(),
        };
        body = if self.each && ty.nullable {
            format!(
                "inmut {HELD} = {value};\nif {HELD} != null {{\ninmut {outer} = {HELD};\n{body}\n}}"
            )
        } else {
            format!("inmut {outer} = {value};\n{body}")
        };
        let text = format!("fn __zirk_internal_rule(): Void {{\n{{\n{body}\n}}\n}}\n");
        let name = declared_name(&validator.decorator_name);
        let mut file = SourceFile::new(format!("<rule {name}>"), text);
        file.set_generated_for(validator.application_span.file);
        let id = sources.add(file);
        let mut sink = DiagnosticSink::new();
        let tokens = zirk_lexer::tokenize(sources.file(id), &mut sink);
        let mut parsed = zirk_parser::parse(sources.file(id), &tokens, &mut sink);
        if sink.has_errors() {
            return None;
        }
        let mut check = parsed.functions.pop()?.body.statements.pop()?;
        let path = if self.each {
            self.element_path(issues, validator, shown_name)
        } else {
            issues.text(shown_name, validator.application_span)
        };
        let issue = if self.class.is_some() && !self.has_message {
            let answer = issues.path(ANSWER, validator.application_span);
            issues.issue_saying(validator, path, answer)
        } else {
            issues.issue_at(validator, path)
        };
        issues.collect_issue(&mut check, validator, issue);
        Some(check)
    }

    /// `name[index]`, with the index of the element that fails.
    fn element_path(
        &self,
        issues: &IssueClasses,
        validator: &StagedGeneratedValidator,
        shown_name: &str,
    ) -> Expr {
        let at = validator.application_span;
        let join = |left, right| {
            Expr::Binary(BinaryExpr {
                op: BinaryOp::Add,
                left: Box::new(left),
                right: Box::new(right),
                op_span: at,
                span: issues.place(at),
            })
        };
        let index = issues.member(issues.path(INDEX, at), "to_string", at);
        join(
            join(
                issues.text(&format!("{shown_name}["), at),
                issues.call(index, Vec::new(), at),
            ),
            issues.text("]", at),
        )
    }
}
