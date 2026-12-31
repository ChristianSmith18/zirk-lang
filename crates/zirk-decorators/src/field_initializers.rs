//! `builder.initialize_field`: a class decorator names the function that gives
//! a field its value, and every constructor of the class calls it.

use super::*;

#[derive(Debug, Clone)]
pub(super) struct StagedFieldInitializer {
    target_span: Span,
    target_name: String,
    decorator_name: String,
    application_span: Span,
    field: String,
    function: String,
    arguments: Vec<String>,
    intrinsic_span: Span,
}

#[allow(clippy::result_large_err)] // Staging returns diagnostics by value and boxes only at external boundaries.
pub(super) fn decode(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    target_span: Span,
    application_span: Span,
    intrinsic: &CompileTimeIntrinsicEvent,
) -> Result<StagedFieldInitializer, Diagnostic> {
    if target_kind != DecoratorTargetKind::Class {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!("decorator `@{decorator_name}` can initialize only the fields of a class"),
            intrinsic.span,
            "`builder.initialize_field` is a class augmentation operation",
            Some("use it from a class decorator"),
        ));
    }
    let malformed = || {
        source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` supplied a malformed FieldInitializerDescriptor"
            ),
            intrinsic.span,
            "`builder.initialize_field` accepts one `FieldInitializerDescriptor(field: String, function: String, arguments: Array<String>)`",
            Some("name a field of the class, a top-level function, and the texts it receives"),
        )
    };
    let [
        CompileTimeInput::TypedRecord {
            type_name, fields, ..
        },
    ] = intrinsic.arguments.as_slice()
    else {
        return Err(malformed());
    };
    if type_name != "FieldInitializerDescriptor" || fields.len() != 3 {
        return Err(malformed());
    }
    let arguments = fields
        .iter()
        .find(|(name, _)| name == "arguments")
        .and_then(|(_, value)| match value {
            CompileTimeInput::Sequence(values) => values
                .iter()
                .map(|value| match value {
                    CompileTimeInput::String(text) => Some(text.clone()),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>(),
            _ => None,
        });
    let (Some(field), Some(function), Some(arguments)) = (
        descriptor_string_field(fields, "field"),
        descriptor_string_field(fields, "function"),
        arguments,
    ) else {
        return Err(malformed());
    };
    Ok(StagedFieldInitializer {
        target_span,
        target_name: target_name.to_owned(),
        decorator_name: decorator_name.to_owned(),
        application_span,
        field: field.to_owned(),
        function: function.to_owned(),
        arguments,
        intrinsic_span: intrinsic.span,
    })
}

/// The function a decorator names. A package names its own functions, also
/// when the loader reads them under a qualified name. Tells whether it is one of
/// them.
fn find_helper<'a>(
    sources: &SourceMap,
    program: &'a Program,
    initializer: &StagedFieldInitializer,
) -> Option<(&'a FnDecl, bool)> {
    let package = |span: Span| {
        sources
            .file(span.file)
            .identity()
            .map_or("local", |identity| identity.package.as_str())
    };
    let own = package(initializer.intrinsic_span);
    program
        .functions
        .iter()
        .find(|function| {
            declared_name(&function.name.name) == initializer.function
                && package(function.name.span) == own
        })
        .map(|function| (function, true))
        .or_else(|| {
            program
                .functions
                .iter()
                .find(|function| function.name.name == initializer.function)
                .map(|function| (function, false))
        })
}

/// What a constructor runs for one field, and the errors that can come out.
struct Assignment {
    statements: Vec<Stmt>,
    throws: Vec<TypeRef>,
}

pub(super) fn apply(
    sources: &SourceMap,
    program: &mut Program,
    staged: Vec<StagedFieldInitializer>,
    sink: &mut DiagnosticSink,
) -> bool {
    let mut assignments: Vec<(Span, Vec<Assignment>)> = Vec::new();
    let mut initialized = HashSet::new();
    let mut valid = true;
    for initializer in &staged {
        let result = if initialized.insert((initializer.target_span, initializer.field.clone())) {
            assignment(sources, program, initializer)
        } else {
            Err((
                "another decorator already initializes this field".to_owned(),
                "initialize each field once",
            ))
        };
        match result {
            Ok(assignment) => match assignments
                .iter_mut()
                .find(|(span, _)| *span == initializer.target_span)
            {
                Some((_, known)) => known.push(assignment),
                None => assignments.push((initializer.target_span, vec![assignment])),
            },
            Err((cause, help)) => {
                sink.emit(source_error(
                    sources,
                    Code::new("E0497"),
                    format!(
                        "decorator `@{}` cannot initialize `{}` of class `{}`",
                        initializer.decorator_name, initializer.field, initializer.target_name
                    ),
                    initializer.application_span,
                    &cause,
                    Some(help),
                ));
                valid = false;
            }
        }
    }
    if !valid {
        return false;
    }
    for initializer in &staged {
        let Some(field) =
            find_class_at_span_mut(program, initializer.target_span).and_then(|class| {
                class
                    .fields
                    .iter_mut()
                    .find(|field| field.name.name == initializer.field)
            })
        else {
            return false;
        };
        // The constructor evaluates it, and only when the function has no value.
        field.default = None;
    }
    for (span, assignments) in assignments {
        let Some(class) = find_class_at_span_mut(program, span) else {
            return false;
        };
        if class.constructors.is_empty() {
            let at = staged
                .iter()
                .find(|initializer| initializer.target_span == span)
                .map_or(span, |initializer| initializer.application_span);
            class.constructors.push(ConstructDecl {
                params: Vec::new(),
                throws: None,
                body: Block {
                    statements: Vec::new(),
                    span: at,
                },
                visibility: Visibility::Public,
                span: at,
            });
        }
        for constructor in &mut class.constructors {
            for error in assignments.iter().flat_map(|one| &one.throws) {
                include_throw_type(&mut constructor.throws, &error.name, error.span);
            }
            // The base class goes first, as in a constructor written by hand.
            let after_base = constructor
                .body
                .statements
                .iter()
                .position(is_base_constructor_call)
                .map_or(0, |at| at + 1);
            constructor.body.statements.splice(
                after_base..after_base,
                assignments
                    .iter()
                    .flat_map(|one| one.statements.iter().cloned()),
            );
        }
    }
    true
}

fn is_base_constructor_call(statement: &Stmt) -> bool {
    matches!(statement, Stmt::Expr(statement)
        if matches!(&statement.expr, Expr::Call(call)
            if matches!(call.callee.as_ref(), Expr::Super(_))))
}

fn assignment(
    sources: &SourceMap,
    program: &Program,
    initializer: &StagedFieldInitializer,
) -> Result<Assignment, (String, &'static str)> {
    let fail = |cause: String, help: &'static str| Err((cause, help));
    let Some(class) = find_class_at_span(program, initializer.target_span) else {
        return fail(
            "its class is not part of the program".to_owned(),
            "decorate a class that the program declares",
        );
    };
    if class.constructors.is_empty() && class.extends.is_some() {
        return fail(
            "the class extends another one and declares no constructor".to_owned(),
            "declare a constructor that calls `super(...)`",
        );
    }
    let Some(field) = class
        .fields
        .iter()
        .find(|field| field.name.name == initializer.field)
        .filter(|field| !field.is_static)
    else {
        return fail(
            "the class declares no such field, or it is static".to_owned(),
            "name a field that each object has",
        );
    };
    let Some((helper, of_the_package)) = find_helper(sources, program, initializer) else {
        return fail(
            format!("there is no function `{}`", initializer.function),
            "declare the function at the top level, in the package of the decorator",
        );
    };
    let Some(returned) = &helper.return_type else {
        return fail(
            format!("`{}` declares no return type", initializer.function),
            "declare the type of the value it gives",
        );
    };
    let mut value_type = field.ty.clone();
    value_type.nullable = false;
    let type_args = match helper.type_params.as_slice() {
        [] => Vec::new(),
        [parameter] if parameter.name.name == returned.name => vec![value_type.clone()],
        _ => {
            return fail(
                format!(
                    "`{}` has type parameters other than the type it returns",
                    initializer.function
                ),
                "use at most one type parameter, and return it",
            );
        }
    };
    if field.default.is_some() && !returned.nullable {
        return fail(
            format!(
                "the field has a value of its own, and `{}` always gives one",
                initializer.function
            ),
            "return a type that can be null, so that null keeps the value of the field",
        );
    }

    // The checker keeps the type of an expression by its span, so each one gets
    // a span of its own. None of the source starts where a field does.
    let mut width = 0;
    let mut next_span = || {
        width += 1;
        Span::in_file(field.span.file, field.span.start, field.span.start + width)
    };
    let span = next_span();
    // Named from its own file, a package can keep its function to itself. A
    // function of anyone else must be shared with the file of the class.
    let callee = if of_the_package {
        helper.name.clone()
    } else {
        Ident::new(&helper.name.name, span)
    };
    let mut value = Expr::Call(CallExpr {
        callee: Box::new(Expr::Path(callee)),
        type_args,
        args: initializer
            .arguments
            .iter()
            .map(|text| {
                Arg::positional(Expr::Str(StrLit {
                    value: text.clone(),
                    span: next_span(),
                }))
            })
            .collect(),
        span,
    });
    let mut throws = helper
        .throws
        .iter()
        .flat_map(|first| std::iter::once(first).chain(&first.union_with))
        .cloned()
        .collect::<Vec<_>>();
    let mut statements = Vec::new();
    if let Some(default) = &field.default {
        value = Expr::Binary(BinaryExpr {
            op: BinaryOp::Coalesce,
            op_span: span,
            left: Box::new(value),
            right: Box::new(default.clone()),
            span: next_span(),
        });
    } else if returned.nullable && !field.ty.nullable {
        let name = format!("__zirk_internal_field_value_{}", field.name.name);
        let mut read_type = value_type;
        read_type.nullable = true;
        statements.push(Stmt::Let(LetStmt {
            mutability: Mutability::Immutable,
            pattern: Pattern::Binding(Ident::new(&name, span)),
            ty: Some(read_type),
            init: Some(value),
            span,
        }));
        statements.push(validation_if(
            Expr::Binary(BinaryExpr {
                op: BinaryOp::Eq,
                op_span: span,
                left: Box::new(Expr::Path(Ident::new(&name, next_span()))),
                right: Box::new(Expr::Null(NullLit { span: next_span() })),
                span: next_span(),
            }),
            format!("`{}` has no value", field.name.name),
            next_span(),
        ));
        throws.push(TypeRef::new("InvalidArgumentError", span));
        value = Expr::Path(Ident::new(&name, next_span()));
    }
    let target_span = next_span();
    statements.push(Stmt::Assign(AssignStmt {
        target: AssignTarget::Field(FieldExpr {
            object: Box::new(Expr::This(ThisExpr { span: next_span() })),
            name: Ident::new(&field.name.name, target_span),
            safe: false,
            access: FieldAccess::Dot,
            span: target_span,
        }),
        value,
        span,
    }));
    Ok(Assignment { statements, throws })
}
