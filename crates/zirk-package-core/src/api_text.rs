//! Checks the text of a package API before it becomes part of a source file.
//!
//! A name has to be one identifier, a type exactly one type, and a default value
//! one literal. Anything else could add declarations or statements that the
//! package did not announce.

use std::collections::HashSet;

use crate::api::{
    PackageError, PortableApi, TypedApiDeclaration, TypedApiGenericParameter, TypedApiParameter,
    api_type_syntax,
};
use zirk_ast::{Expr, Param, Program, UnaryOp};
use zirk_diagnostics::{DiagnosticSink, SourceFile};

/// How deep a package may nest its modules. The parser has its own limit for
/// the code inside them.
const MAX_MODULE_DEPTH: usize = 32;

pub(crate) fn validate(api: &PortableApi) -> Result<(), PackageError> {
    let mut check = Check {
        records: records(api),
        ..Check::default()
    };
    check.path(&api.package)?;
    for import in &api.module_imports {
        if import.source_kind == "package" {
            // `package` or `package::module`.
            match import.source_path.split_once("::") {
                Some((package, module)) => {
                    check.path(package)?;
                    check.path(module)?;
                }
                None => check.path(&import.source_path)?,
            }
        }
        for name in &import.names {
            check.name(&name.name)?;
            check.names(name.alias.iter())?;
        }
    }
    check.names(api.module_reexports.iter().map(|item| &item.name))?;
    for declaration in (api.declarations.iter()).flat_map(TypedApiDeclaration::with_nested) {
        if declaration.module_path.len() > MAX_MODULE_DEPTH {
            return Err(PackageError(format!(
                "API declaration `{}` is nested in more than {MAX_MODULE_DEPTH} modules",
                declaration.name
            )));
        }
        check.name(&declaration.name)?;
        check.names(&declaration.module_path)?;
        check.generics(&declaration.type_parameters)?;
        check.parameters(&declaration.parameters)?;
        check.types(&declaration.returns)?;
        check.types(&declaration.throws)?;
        check.types(&declaration.extends)?;
        check.types(&declaration.implements)?;
        for member in &declaration.members {
            check.name(&member.name)?;
            check.generics(&member.type_parameters)?;
            check.parameters(&member.parameters)?;
            check.types(&member.returns)?;
            check.types(&member.throws)?;
            check.field_value(member.default_value.as_deref())?;
        }
        for variant in &declaration.variants {
            check.name(&variant.name)?;
            check.parameters(&variant.fields)?;
        }
    }
    Ok(())
}

/// The types and values already accepted: an API repeats the same few.
#[derive(Default)]
struct Check<'a> {
    /// The classes that a field can start with: building one runs no code.
    records: HashSet<&'a str>,
    types: HashSet<&'a str>,
    values: HashSet<&'a str>,
}

impl<'a> Check<'a> {
    fn name(&self, name: &str) -> Result<(), PackageError> {
        let mut characters = name.chars();
        let valid = characters
            .next()
            .is_some_and(|first| first == '_' || first.is_alphabetic())
            && characters.all(|character| character == '_' || character.is_alphanumeric());
        valid.then_some(()).ok_or_else(|| refused("name", name))
    }

    fn names<'n>(&self, names: impl IntoIterator<Item = &'n String>) -> Result<(), PackageError> {
        names.into_iter().try_for_each(|name| self.name(name))
    }

    /// The name of a package, whose segments may contain a hyphen.
    fn path(&self, path: &str) -> Result<(), PackageError> {
        let valid = path.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .chars()
                    .all(|character| matches!(character, '_' | '-') || character.is_alphanumeric())
        });
        valid
            .then_some(())
            .ok_or_else(|| refused("package name", path))
    }

    fn types(&mut self, types: impl IntoIterator<Item = &'a String>) -> Result<(), PackageError> {
        for ty in types {
            if self.types.insert(ty) {
                only_parameter(&format!("value: {}", api_type_syntax(ty)))
                    .filter(|parameter| parameter.default.is_none())
                    .ok_or_else(|| refused("type", ty))?;
            }
        }
        Ok(())
    }

    fn default_value(&mut self, value: Option<&'a str>) -> Result<(), PackageError> {
        let Some(value) = value else {
            return Ok(());
        };
        if self.values.insert(value) {
            only_parameter(&format!("value: Dynamic = {value}"))
                .filter(|parameter| parameter.default.as_ref().is_some_and(is_literal))
                .ok_or_else(|| refused("default value", value))?;
        }
        Ok(())
    }

    /// A literal, or a record made only of literals.
    fn field_value(&mut self, value: Option<&'a str>) -> Result<(), PackageError> {
        let Some(text) = value.filter(|text| !self.values.contains(text)) else {
            return Ok(());
        };
        let is_record = |expression: &Expr| {
            let Expr::Call(call) = expression else {
                return false;
            };
            matches!(&*call.callee, Expr::Path(name) if self.records.contains(name.name.as_str()))
                && call.type_args.is_empty()
                && (call.args.iter()).all(|argument| {
                    argument.name.is_none() && !argument.is_spread && is_literal(&argument.value)
                })
        };
        if only_parameter(&format!("value: Dynamic = {text}"))
            .is_some_and(|parameter| parameter.default.as_ref().is_some_and(is_record))
        {
            return Ok(());
        }
        self.default_value(value)
    }

    fn generics(&mut self, generics: &'a [TypedApiGenericParameter]) -> Result<(), PackageError> {
        for generic in generics {
            self.name(&generic.name)?;
            self.types(&generic.constraints)?;
            self.types(&generic.default)?;
        }
        Ok(())
    }

    fn parameters(&mut self, parameters: &'a [TypedApiParameter]) -> Result<(), PackageError> {
        for parameter in parameters {
            self.name(&parameter.name)?;
            self.types([&parameter.ty])?;
            self.default_value(parameter.default_value.as_deref())?;
        }
        Ok(())
    }
}

/// The public classes at the first level whose only constructor stores its
/// parameters, which the generated source writes with an empty body.
fn records(api: &PortableApi) -> HashSet<&str> {
    let is_alone = |name: &str| {
        (api.declarations.iter())
            .filter(|it| it.name == name)
            .count()
            == 1
    };
    (api.declarations.iter())
        .filter(|class| {
            let mut constructors = (class.members.iter()).filter(|it| it.kind == "constructor");
            class.kind == "class"
                && class.visibility == "public"
                && class.module_path.is_empty()
                && class.type_parameters.is_empty()
                && class.extends.is_none()
                && is_alone(&class.name)
                && constructors.next().is_some_and(|constructor| {
                    constructor.visibility == "public"
                        && !constructor.parameters.is_empty()
                        && (constructor.parameters.iter())
                            .all(|parameter| parameter.promoted_visibility.is_some())
                })
                && constructors.next().is_none()
        })
        .map(|class| class.name.as_str())
        .collect()
}

fn refused(what: &str, text: &str) -> PackageError {
    let shown: String = text.chars().take(80).collect();
    PackageError(format!(
        "the package API contains an invalid {what}: {shown:?}"
    ))
}

fn parse(text: &str) -> Option<Program> {
    let source = SourceFile::new("<package API>", text);
    let mut sink = DiagnosticSink::new();
    let tokens = zirk_lexer::tokenize(&source, &mut sink);
    let program = zirk_parser::parse(&source, &tokens, &mut sink);
    (!sink.has_errors()).then_some(program)
}

/// The only parameter of a function declared with `text` between its
/// parentheses, when the file contains nothing else.
fn only_parameter(text: &str) -> Option<Param> {
    const END: &str = "{ }";
    let source = format!("fn only({text}): Void {END}");
    let mut program = parse(&source)?;
    let function = program.functions.pop()?;
    // The body has to be the one written here. Otherwise `text` closed the
    // function itself and hid the rest behind a comment.
    let body = function.body.span;
    let own_body = body.start as usize == source.len() - END.len()
        && body.end as usize == source.len()
        && function.throws.is_none();
    let mut nothing = parse("")?;
    nothing.span = program.span;
    let mut parameters = function.params;
    let parameter = parameters.pop()?;
    (own_body && program == nothing && parameters.is_empty()).then_some(parameter)
}

fn is_literal(expression: &Expr) -> bool {
    match expression {
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Duration(_)
        | Expr::Bool(_)
        | Expr::Null(_)
        | Expr::Str(_)
        | Expr::Char(_) => true,
        Expr::Unary(unary) => {
            matches!(unary.op, UnaryOp::Neg)
                && matches!(&*unary.operand, Expr::Int(_) | Expr::Float(_))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_is_valid(ty: &str) -> bool {
        Check::default().types([&ty.to_owned()]).is_ok()
    }

    fn default_is_valid(value: &str) -> bool {
        Check::default().default_value(Some(value)).is_ok()
    }

    #[test]
    fn a_type_is_one_type_and_nothing_else() {
        for ty in [
            "Int32",
            "String?",
            "Array<Map<String, Int32>>",
            "Int32 | String | Null",
            "Readable & Writable",
            "(Int32, String) => Void",
            "Fn(Int32) => Void",
        ] {
            assert!(type_is_valid(ty), "{ty}");
        }
        for ty in [
            "",
            "Int32, other: Int32",
            "Int32 = 1",
            "Int32): Void { } fn another(value: Int32",
            "Int32): Void { } work(); fn another(value: Int32",
            "Int32 //",
            "Int32 /*",
            "Int32): Void { } //",
            "Int32): Void { work(); } //",
            "Int32): Void { work(); } /*",
            "Int32): Void //",
            "Int32;",
        ] {
            assert!(!type_is_valid(ty), "{ty}");
        }
    }

    #[test]
    fn a_default_value_is_one_literal() {
        for value in [
            "1",
            "-1",
            "-2.5",
            "true",
            "null",
            "\"a\\\"b\"",
            "'c'",
            "5ns",
        ] {
            assert!(default_is_valid(value), "{value}");
        }
        for value in [
            "",
            "work()",
            "name",
            "1, other: Int32 = 2",
            "1; work()",
            "1 //",
            "1): Void { work(); } //",
            "\"{work()}\"",
            "1): Void { } fn another(value: Int32 = 2",
        ] {
            assert!(!default_is_valid(value), "{value}");
        }
    }

    #[test]
    fn a_field_can_start_with_a_record_of_literals() {
        let is_valid = |value: &str| {
            let mut check = Check::default();
            check.records.insert("Names");
            check.field_value(Some(value)).is_ok()
        };
        for value in ["Names(\"a\", 2)", "Names(-1)", "3"] {
            assert!(is_valid(value), "{value}");
        }
        for value in [
            "work()",
            "Names(work())",
            "Names(Names(1))",
            "Names(name)",
            "Names(\"{work()}\")",
            "Names(1); work()",
            "Names(1).run()",
            "Names(1), other: Int32 = 2",
        ] {
            assert!(!is_valid(value), "{value}");
        }
        assert!(!default_is_valid("Names(1)"));
    }

    #[test]
    fn names_are_identifiers() {
        let check = Check::default();
        for name in ["a", "_a1", "año"] {
            assert!(check.name(name).is_ok(), "{name}");
        }
        for name in ["", "1a", "a b", "a;", "a.b", "a\n"] {
            assert!(check.name(name).is_err(), "{name:?}");
        }
        assert!(check.path("acme.template-generator").is_ok());
        assert!(check.path("acme..web").is_err());
        assert!(check.path("acme; x").is_err());
        assert!(check.path("acme::web").is_err());
    }
}
