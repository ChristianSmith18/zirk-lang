//! What a class decorator knows about its members: the decorators applied to
//! them, and the routes it declares for its methods.

use super::*;
use zirk_ast::{CollectionElement, UnaryOp};
use zirk_sema::{MemberDecorator, MemberDecoratorArgument, ResolvedDecoratorApplication};

/// Records in each class application the decorators of the class's members,
/// for the decorators that read `member.decorators`. Evaluating the arguments
/// for the others would only reject values that nobody asks for.
pub(super) fn attach(
    sources: &SourceMap,
    program: &Program,
    resolved: &mut CheckedProgram,
    sink: &mut DiagnosticSink,
) -> bool {
    let mut attached = Vec::new();
    for (index, group) in resolved.decorator_application_groups.iter().enumerate() {
        if group.target_kind != DecoratorTargetKind::Class
            || !reads_member_decorators(sources, program, &group.decorator_name)
        {
            continue;
        }
        let Some(class) = find_class(&program.classes, group.target_span) else {
            continue;
        };
        let members = class
            .fields
            .iter()
            .map(|field| field.span)
            .chain(class.methods.iter().map(|method| method.span))
            .collect::<HashSet<_>>();
        let decorators = resolved
            .decorator_applications
            .iter()
            .filter(|application| {
                matches!(
                    application.target_kind,
                    DecoratorTargetKind::Method | DecoratorTargetKind::Attribute
                ) && members.contains(&application.target_span)
            })
            .map(|application| {
                describe(
                    sources,
                    program,
                    resolved,
                    &group.decorator_name,
                    application,
                )
            })
            .collect::<Result<Vec<_>, _>>();
        match decorators {
            Ok(decorators) => attached.push((index, decorators)),
            Err(diagnostic) => {
                sink.emit(*diagnostic);
                return false;
            }
        }
    }
    for (index, decorators) in attached {
        for application in &mut resolved.decorator_application_groups[index].applications {
            application.member_decorators = decorators.clone();
        }
    }
    true
}

fn reads_member_decorators(sources: &SourceMap, program: &Program, decorator: &str) -> bool {
    program
        .decorator_declarations
        .iter()
        .filter(|declaration| declaration.name.name == decorator)
        .flat_map(|declaration| &declaration.targets)
        .filter(|target| target.kind == DecoratorTargetKind::Class)
        .any(|target| {
            sources
                .slice(target.span)
                .split(|letter: char| !letter.is_alphanumeric() && letter != '_')
                .any(|word| word == "decorators")
        })
}

fn find_class(classes: &[ClassDecl], span: Span) -> Option<&ClassDecl> {
    classes.iter().find_map(|class| {
        if class.span == span {
            return Some(class);
        }
        find_class(&class.nested, span)
    })
}

fn describe(
    sources: &SourceMap,
    program: &Program,
    resolved: &CheckedProgram,
    reader: &str,
    application: &ResolvedDecoratorApplication,
) -> Result<MemberDecorator, Box<Diagnostic>> {
    let name = zirk_ast::declared_name(&application.decorator_name).to_owned();
    let unreadable = |cause: &str| {
        Box::new(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{}` cannot read the arguments of `@{name}` on `{}`",
                zirk_ast::declared_name(reader),
                application.target_name
            ),
            application.application_span,
            cause,
            Some("use constant text, numbers, booleans, or lists of them"),
        ))
    };
    let declaration = program
        .decorator_declarations
        .iter()
        .find(|declaration| declaration.span == application.decorator_span)
        .ok_or_else(|| unreadable("its declaration is not part of the program"))?;
    let arguments =
        runtime_wrapper_parameter_bindings(sources, resolved, program, declaration, application)
            .map_err(|failure| unreadable(failure.cause.as_deref().unwrap_or(&failure.message)))?
            .iter()
            .map(|(parameter, value)| {
                argument(parameter, value).ok_or_else(|| {
                    unreadable(&format!(
                        "the value of `{}` has no text form",
                        parameter.name.name
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
    let identity = sources.file(declaration.span.file).identity();
    Ok(MemberDecorator {
        member: application.target_span,
        name,
        package: identity.map_or_else(|| "local".to_owned(), |identity| identity.package.clone()),
        arguments,
    })
}

fn argument(parameter: &Param, value: &Expr) -> Option<MemberDecoratorArgument> {
    let (text, values) = match value {
        Expr::Null(_) => (String::new(), Vec::new()),
        Expr::Collection(list) => {
            let values = list
                .elements
                .iter()
                .map(|element| match element {
                    CollectionElement::Scalar(value) => constant_text(value),
                    CollectionElement::Spread(_) => None,
                })
                .collect::<Option<Vec<_>>>()?;
            (String::new(), values)
        }
        value => (constant_text(value)?, Vec::new()),
    };
    Some(MemberDecoratorArgument {
        name: parameter.name.name.clone(),
        type_name: type_ref_display(&parameter.ty),
        value: text,
        values,
        is_null: matches!(value, Expr::Null(_)),
    })
}

fn constant_text(value: &Expr) -> Option<String> {
    Some(match value {
        Expr::Str(value) => value.value.clone(),
        Expr::Char(value) => value.value.clone(),
        Expr::Bool(value) => value.value.to_string(),
        Expr::Int(value) => value.value.to_string(),
        Expr::Float(value) => value.text.clone(),
        Expr::Unary(value) if value.op == UnaryOp::Neg => {
            format!("-{}", constant_text(&value.operand)?)
        }
        _ => return None,
    })
}

/// The list a decorator sees as `member.decorators`.
pub(super) fn input(decorators: &[&MemberDecorator]) -> CompileTimeInput {
    let text = |value: &String| CompileTimeInput::String(value.clone());
    let argument = |argument: &MemberDecoratorArgument| {
        CompileTimeInput::Record(vec![
            text(&argument.name),
            text(&argument.type_name),
            text(&argument.value),
            CompileTimeInput::Value(Value::Boolean(argument.is_null)),
            CompileTimeInput::Sequence(argument.values.iter().map(text).collect()),
        ])
    };
    CompileTimeInput::Sequence(
        decorators
            .iter()
            .map(|decorator| {
                CompileTimeInput::Record(vec![
                    text(&decorator.name),
                    text(&decorator.package),
                    CompileTimeInput::Sequence(decorator.arguments.iter().map(argument).collect()),
                ])
            })
            .collect(),
    )
}

/// A route that a class decorator declares belongs to the method its `handler`
/// names, as if the decorator of that method had declared it.
pub(super) fn assign_routes_to_methods(
    sources: &SourceMap,
    program: &Program,
    emissions: &mut [TargetMetadataEmission],
    sink: &mut DiagnosticSink,
) -> bool {
    let mut valid = true;
    for emission in emissions {
        if emission.schema != "route" || emission.target_kind != DecoratorTargetKind::Class {
            continue;
        }
        let Some(class) = find_class(&program.classes, emission.target_span) else {
            continue;
        };
        let handler = metadata_string_field(emission, "handler")
            .unwrap_or_default()
            .to_owned();
        let Some(method) = class
            .methods
            .iter()
            .find(|method| method.name.name == handler && method.visibility == Visibility::Public)
        else {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` declares a route for `{handler}`, which is not a public method of `{}`",
                    zirk_ast::declared_name(&emission.decorator_name),
                    emission.target_name
                ),
                emission.application_span,
                "a class decorator can declare routes only for the public methods of its class",
                Some("use the `name` of a member whose `kind` is `method` as the handler"),
            ));
            valid = false;
            continue;
        };
        let application = ResolvedDecoratorApplication {
            decorator_name: emission.decorator_name.clone(),
            decorator_span: emission.application_span,
            target_kind: DecoratorTargetKind::Method,
            target_name: handler,
            target_span: method.span,
            application_span: emission.application_span,
            arguments: Vec::new(),
            member_decorators: Vec::new(),
        };
        emission.target_metadata = decorator_target_metadata_input(sources, program, &application);
        emission.target_reference = compiler_declaration_reference(
            sources,
            method.span,
            &application.target_name,
            application.target_kind,
            &emission.target_metadata,
        );
        emission.target_kind = application.target_kind;
        emission.target_span = method.span;
        emission.target_name = application.target_name;
    }
    valid
}
