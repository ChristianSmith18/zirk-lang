//! What a class decorator knows about its members: the decorators applied to
//! them, and the routes it declares for its methods.

use super::*;
use zirk_ast::{CollectionElement, UnaryOp};
use zirk_sema::{
    DecoratorApplicationGroup, MemberDecorator, MemberDecoratorArgument,
    ResolvedDecoratorApplication,
};

/// Records in each application the decorators of the declarations its target
/// contains: the members of a class, for the decorators that read
/// `member.decorators`, the class of a method, for those that read
/// `owner_decorators`, and the parameters of a constructor, method, or
/// function, for those that also read `parameters`. The decorators that read
/// `target.decorators` get the ones of the target itself. Evaluating the arguments
/// for the others would only reject values that nobody asks for.
pub(super) fn attach(
    sources: &SourceMap,
    program: &Program,
    resolved: &mut CheckedProgram,
    sink: &mut DiagnosticSink,
) -> bool {
    let mut attached = Vec::new();
    for (index, group) in resolved.decorator_application_groups.iter().enumerate() {
        let (own, words) = read_words(sources, program, group);
        let reads = |word: &str| words.contains(word);
        let owner = match group.target_kind {
            DecoratorTargetKind::Method if reads("owner_decorators") => {
                owner_of(&program.classes, group.target_span)
            }
            _ => None,
        };
        if !own && owner.is_none() && !reads("decorators") {
            continue;
        }
        let parameters = reads("parameters") && reads("decorators");
        let mut visible = HashSet::new();
        visible.extend(owner);
        visible.extend(own.then_some(group.target_span));
        if !reads("decorators") {
            // Nothing of what the target contains.
        } else if group.target_kind == DecoratorTargetKind::Class {
            let Some(class) = find_class(&program.classes, group.target_span) else {
                continue;
            };
            visible.extend(class.fields.iter().map(|field| field.span));
            visible.extend(class.methods.iter().map(|method| method.span));
            if parameters {
                let constructors = class.constructors.iter().map(|item| &item.params);
                let methods = class.methods.iter().map(|item| &item.params);
                visible.extend(constructors.chain(methods).flatten().map(|item| item.span));
            }
        } else if parameters {
            visible.extend(callable_parameters(program, group.target_span));
        }
        // A parameter that declares a field has each decorator once.
        let mut seen = HashSet::new();
        let decorators = resolved
            .decorator_applications
            .iter()
            .filter(|application| {
                visible.contains(&application.target_span)
                    && seen.insert((
                        &application.decorator_name,
                        application.target_span,
                        application.application_span,
                    ))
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

/// Whether the block that handles this target reads `decorators` of the target
/// itself, and the other words in the block.
fn read_words(
    sources: &SourceMap,
    program: &Program,
    group: &DecoratorApplicationGroup,
) -> (bool, HashSet<String>) {
    let mut own = false;
    let mut words = HashSet::new();
    let targets = program
        .decorator_declarations
        .iter()
        .filter(|declaration| declaration.name.name == group.decorator_name)
        .flat_map(|declaration| &declaration.targets)
        .filter(|target| target.kind == group.target_kind);
    for target in targets {
        let text = sources.slice(target.span);
        let mut before = (0, "");
        for word in text.split(|letter: char| !letter.is_alphanumeric() && letter != '_') {
            if word.is_empty() {
                continue;
            }
            let start = word.as_ptr() as usize - text.as_ptr() as usize;
            let follows = before.1 == target.binding.name && text[before.0..start].trim() == ".";
            if word == "decorators" && follows {
                own = true;
            } else {
                words.insert(word.to_owned());
            }
            before = (start + word.len(), word);
        }
    }
    (own, words)
}

/// The parameters of the function or method at `target`, or of the callable
/// that declares the parameter at `target`.
fn callable_parameters(program: &Program, target: Span) -> Vec<Span> {
    fn methods<'a>(classes: &'a [ClassDecl], found: &mut Vec<(Span, &'a [Param])>) {
        for class in classes {
            found.extend(
                class
                    .methods
                    .iter()
                    .map(|item| (item.span, &item.params[..])),
            );
            found.extend(
                class
                    .constructors
                    .iter()
                    .map(|item| (item.span, &item.params[..])),
            );
            methods(&class.nested, found);
        }
    }
    let mut callables = program
        .functions
        .iter()
        .map(|item| (item.span, &item.params[..]))
        .chain(program.contracts.iter().flat_map(|contract| {
            contract
                .methods
                .iter()
                .map(|item| (item.span, &item.params[..]))
        }))
        .collect::<Vec<_>>();
    methods(&program.classes, &mut callables);
    callables
        .into_iter()
        .find(|(span, parameters)| {
            *span == target || parameters.iter().any(|parameter| parameter.span == target)
        })
        .map(|(_, parameters)| parameters.iter().map(|parameter| parameter.span).collect())
        .unwrap_or_default()
}

fn find_class(classes: &[ClassDecl], span: Span) -> Option<&ClassDecl> {
    classes.iter().find_map(|class| {
        if class.span == span {
            return Some(class);
        }
        find_class(&class.nested, span)
    })
}

/// The class that declares the method at `method`.
fn owner_of(classes: &[ClassDecl], method: Span) -> Option<Span> {
    classes.iter().find_map(|class| {
        let declares = class.methods.iter().any(|item| item.span == method);
        (declares.then_some(class.span)).or_else(|| owner_of(&class.nested, method))
    })
}

/// The list a decorator sees as `target.owner_decorators`.
pub(super) fn of_owner(
    program: &Program,
    application: &ResolvedDecoratorApplication,
) -> CompileTimeInput {
    let owner = (application.target_kind == DecoratorTargetKind::Method)
        .then(|| owner_of(&program.classes, application.target_span))
        .flatten();
    let decorators = application
        .member_decorators
        .iter()
        .filter(|decorator| Some(decorator.member) == owner)
        .collect::<Vec<_>>();
    input(&decorators)
}

/// The list a decorator sees as `target.decorators`.
pub(super) fn of_target(application: &ResolvedDecoratorApplication) -> CompileTimeInput {
    let decorators = application
        .member_decorators
        .iter()
        .filter(|decorator| decorator.member == application.target_span)
        .collect::<Vec<_>>();
    input(&decorators)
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
            Some(
                "use constant text, numbers, booleans, class names, cases of an enum, or lists of them",
            ),
        ))
    };
    let declaration = program
        .decorator_declarations
        .iter()
        .find(|declaration| declaration.span == application.decorator_span)
        .ok_or_else(|| unreadable("its declaration is not part of the program"))?;
    let arguments = runtime_wrapper_parameter_bindings(
        sources,
        resolved,
        program,
        declaration,
        application,
        Variadics::Listed,
    )
    .map_err(|failure| unreadable(failure.cause.as_deref().unwrap_or(&failure.message)))?
    .iter()
    .map(|(parameter, value)| {
        argument(program, resolved, parameter, value).ok_or_else(|| {
            unreadable(&format!(
                "the value of `{}` has no text form",
                parameter.name.name
            ))
        })
    })
    .collect::<Result<Vec<_>, _>>()?;
    let package = |declared: Span| {
        let identity = sources.file(declared.file).identity();
        identity.map_or_else(|| "local".to_owned(), |identity| identity.package.clone())
    };
    let families = resolved
        .decorator_declarations
        .iter()
        .find(|checked| checked.span == declaration.span)
        .into_iter()
        .flat_map(|checked| &checked.families)
        .map(|family| (family.name.clone(), package(family.span)))
        .collect();
    Ok(MemberDecorator {
        member: application.target_span,
        name,
        package: package(declaration.span),
        arguments,
        families,
    })
}

/// Whether an expression is the case of an enum, or a list with one.
pub(super) fn names_enum_case(program: &Program, value: &Expr) -> bool {
    match value {
        Expr::Collection(list) => list.elements.iter().any(|element| {
            matches!(element, CollectionElement::Scalar(value) if enum_case(program, value).is_some())
        }),
        value => enum_case(program, value).is_some(),
    }
}

/// The text of the case of an enum: the value it has, or else its name.
fn enum_case(program: &Program, value: &Expr) -> Option<String> {
    let Expr::Field(access) = value else {
        return None;
    };
    let Expr::Path(name) = access.object.as_ref() else {
        return None;
    };
    let case = (program.enums.iter())
        .find(|declared| declared.name.name == name.name)?
        .variants
        .iter()
        .find(|case| case.name.name == access.name.name && case.associated.is_empty())?;
    match &case.mapping {
        Some(value) => constant_text(value),
        None => Some(case.name.name.clone()),
    }
}

fn argument(
    program: &Program,
    resolved: &CheckedProgram,
    parameter: &Param,
    value: &Expr,
) -> Option<MemberDecoratorArgument> {
    // The declared name and the package of a class, or the text of a constant.
    let constant = |value: &Expr| match value {
        Expr::Path(name) => {
            let mut identity = resolved.class_values.get(&name.span)?.split('|');
            Some((identity.next()?.to_owned(), identity.next()?.to_owned()))
        }
        value => {
            let text = enum_case(program, value).or_else(|| constant_text(value));
            Some((text?, String::new()))
        }
    };
    let (text, values) = match value {
        Expr::Null(_) => (Default::default(), Vec::new()),
        Expr::Collection(list) => {
            let values = list
                .elements
                .iter()
                .map(|element| match element {
                    CollectionElement::Scalar(value) => constant(value),
                    CollectionElement::Spread(_) => None,
                })
                .collect::<Option<Vec<_>>>()?;
            (Default::default(), values)
        }
        value => (constant(value)?, Vec::new()),
    };
    let (value_text, package) = text;
    let (values, packages) = values.into_iter().unzip();
    Some(MemberDecoratorArgument {
        name: parameter.name.name.clone(),
        type_name: type_ref_display(&parameter.ty),
        value: value_text,
        values,
        package,
        packages,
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
            text(&argument.package),
            CompileTimeInput::Sequence(argument.packages.iter().map(text).collect()),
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
                    CompileTimeInput::Sequence(
                        decorator
                            .families
                            .iter()
                            .map(|(name, package)| {
                                CompileTimeInput::Record(vec![text(name), text(package)])
                            })
                            .collect(),
                    ),
                ])
            })
            .collect(),
    )
}

/// A route that a class decorator declares belongs to the method its `handler`
/// names, as if the decorator of that method had declared it. Any other route
/// stays with the class, where a program that serves it reports it.
pub(super) fn assign_routes_to_methods(
    sources: &SourceMap,
    program: &Program,
    emissions: &mut [TargetMetadataEmission],
) {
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
}
