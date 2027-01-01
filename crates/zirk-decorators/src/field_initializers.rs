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
    /// The function that makes one error of the ones of several fields, which
    /// are then read before any of them gets its value.
    together: Option<String>,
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
            "`builder.initialize_field` accepts one `FieldInitializerDescriptor(field: String, function: String, arguments: Array<String>)`, with an optional `together: String`",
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
    let together = match fields.len() {
        3 => None,
        4 => Some(
            descriptor_string_field(fields, "together")
                .ok_or_else(malformed)?
                .to_owned(),
        )
        .filter(|name| !name.is_empty()),
        _ => return Err(malformed()),
    };
    if type_name != "FieldInitializerDescriptor" {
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
        together,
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
    name: &str,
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
            declared_name(&function.name.name) == name && package(function.name.span) == own
        })
        .map(|function| (function, true))
        .or_else(|| {
            program
                .functions
                .iter()
                .find(|function| function.name.name == name)
                .map(|function| (function, false))
        })
}

/// How a class refers to a function that a decorator names.
fn callee(helper: &FnDecl, of_the_package: bool, span: Span) -> Ident {
    // Named from its own file, a package can keep its function to itself. A
    // function of anyone else must be shared with the file of the class.
    if of_the_package {
        helper.name.clone()
    } else {
        Ident::new(&helper.name.name, span)
    }
}

/// The checker keeps the type of an expression by its span, so each one gets a
/// span of its own. None of the source starts where a field does.
struct Spans {
    field: Span,
    width: u32,
}

impl Spans {
    fn next(&mut self) -> Span {
        self.width += 1;
        Span::in_file(
            self.field.file,
            self.field.start,
            self.field.start + self.width,
        )
    }

    fn name(&mut self, name: &str) -> Expr {
        Expr::Path(Ident::new(name, self.next()))
    }

    fn call(&mut self, callee: Expr, args: Vec<Expr>) -> Expr {
        Expr::Call(CallExpr {
            callee: Box::new(callee),
            type_args: Vec::new(),
            args: args.into_iter().map(Arg::positional).collect(),
            span: self.next(),
        })
    }

    fn member(&mut self, object: Expr, name: &str) -> Expr {
        let span = self.next();
        Expr::Field(FieldExpr {
            object: Box::new(object),
            name: Ident::new(name, span),
            safe: false,
            access: FieldAccess::Dot,
            span,
        })
    }

    fn binary(&mut self, op: BinaryOp, left: Expr, right: Expr) -> Expr {
        Expr::Binary(BinaryExpr {
            op,
            op_span: self.field,
            left: Box::new(left),
            right: Box::new(right),
            span: self.next(),
        })
    }

    fn is_null(&mut self, name: &str) -> Expr {
        let left = self.name(name);
        let right = Expr::Null(NullLit { span: self.next() });
        self.binary(BinaryOp::Eq, left, right)
    }

    fn assign(&mut self, field: &str, value: Expr) -> Stmt {
        let span = self.next();
        Stmt::Assign(AssignStmt {
            target: AssignTarget::Field(FieldExpr {
                object: Box::new(Expr::This(ThisExpr { span: self.next() })),
                name: Ident::new(field, span),
                safe: false,
                access: FieldAccess::Dot,
                span,
            }),
            value,
            span,
        })
    }

    fn throw_if(&mut self, condition: Expr, error: Expr) -> Stmt {
        let span = self.next();
        Stmt::If(IfStmt {
            condition,
            then_branch: Block {
                statements: vec![Stmt::Throw(ThrowStmt {
                    value: Some(error),
                    span,
                })],
                span,
            },
            else_branch: None,
            span,
        })
    }
}

/// The value of one field: the call that gives it, and what is known about it.
struct Reading {
    field: String,
    default: Option<Expr>,
    field_is_nullable: bool,
    call: Expr,
    call_is_nullable: bool,
    /// The type of the field, as one that can be null.
    nullable_type: TypeRef,
    throws: Vec<TypeRef>,
    spans: Spans,
}

/// What a constructor runs for some fields, and the errors that can come out.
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
    let mut fail = |initializer: &StagedFieldInitializer, (cause, help): Failure| {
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
    };
    // The fields that are read together, each group where its first one is.
    let mut groups: Vec<(&StagedFieldInitializer, Vec<Reading>)> = Vec::new();
    for initializer in &staged {
        let result = if initialized.insert((initializer.target_span, initializer.field.clone())) {
            reading(sources, program, initializer)
        } else {
            Err((
                "another decorator already initializes this field".to_owned(),
                "initialize each field once",
            ))
        };
        let reading = match result {
            Ok(reading) => reading,
            Err(failure) => {
                fail(initializer, failure);
                continue;
            }
        };
        let group = groups.iter_mut().find(|(first, _)| {
            first.together.is_some()
                && first.together == initializer.together
                && first.target_span == initializer.target_span
                && first.intrinsic_span.file == initializer.intrinsic_span.file
        });
        match group {
            Some((_, readings)) => readings.push(reading),
            None => groups.push((initializer, vec![reading])),
        }
    }
    for (index, (initializer, readings)) in groups.into_iter().enumerate() {
        let assignment = match &initializer.together {
            Some(name) => match collector(sources, program, initializer, name) {
                Ok(collector) => assign_together(readings, &collector, index),
                Err(failure) => {
                    fail(initializer, failure);
                    continue;
                }
            },
            None => assign_alone(readings),
        };
        match assignments
            .iter_mut()
            .find(|(span, _)| *span == initializer.target_span)
        {
            Some((_, known)) => known.push(assignment),
            None => assignments.push((initializer.target_span, vec![assignment])),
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

/// Why a field cannot be initialized, and what to do.
type Failure = (String, &'static str);

fn reading(
    sources: &SourceMap,
    program: &Program,
    initializer: &StagedFieldInitializer,
) -> Result<Reading, Failure> {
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
    let Some((helper, of_the_package)) =
        find_helper(sources, program, initializer, &initializer.function)
    else {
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

    let mut spans = Spans {
        field: field.span,
        width: 0,
    };
    let span = spans.next();
    let call = Expr::Call(CallExpr {
        callee: Box::new(Expr::Path(callee(helper, of_the_package, span))),
        type_args,
        args: initializer
            .arguments
            .iter()
            .map(|text| {
                Arg::positional(Expr::Str(StrLit {
                    value: text.clone(),
                    span: spans.next(),
                }))
            })
            .collect(),
        span,
    });
    let mut nullable_type = value_type;
    nullable_type.nullable = true;
    Ok(Reading {
        field: field.name.name.clone(),
        default: field.default.clone(),
        field_is_nullable: field.ty.nullable,
        call,
        call_is_nullable: returned.nullable,
        nullable_type,
        throws: helper
            .throws
            .iter()
            .flat_map(|first| std::iter::once(first).chain(&first.union_with))
            .cloned()
            .collect(),
        spans,
    })
}

fn local(mutability: Mutability, name: &str, ty: TypeRef, value: Expr, span: Span) -> Stmt {
    Stmt::Let(LetStmt {
        mutability,
        pattern: Pattern::Binding(Ident::new(name, span)),
        ty: Some(ty),
        init: Some(value),
        span,
    })
}

/// Each field gets its value as soon as it is read.
fn assign_alone(readings: Vec<Reading>) -> Assignment {
    let mut statements = Vec::new();
    let mut throws = Vec::new();
    for mut reading in readings {
        throws.append(&mut reading.throws);
        let spans = &mut reading.spans;
        let mut value = reading.call;
        if let Some(default) = reading.default {
            value = spans.binary(BinaryOp::Coalesce, value, default);
        } else if reading.call_is_nullable && !reading.field_is_nullable {
            let name = format!("__zirk_internal_field_value_{}", reading.field);
            let span = spans.next();
            statements.push(local(
                Mutability::Immutable,
                &name,
                reading.nullable_type,
                value,
                span,
            ));
            statements.push(validation_if(
                spans.is_null(&name),
                format!("`{}` has no value", reading.field),
                spans.next(),
            ));
            throws.push(TypeRef::new("InvalidArgumentError", span));
            value = spans.name(&name);
        }
        statements.push(spans.assign(&reading.field, value));
    }
    Assignment { statements, throws }
}

/// The function that makes one error of several.
struct Collector {
    function: FnDecl,
    of_the_package: bool,
    list: TypeRef,
    error: TypeRef,
}

fn collector(
    sources: &SourceMap,
    program: &Program,
    initializer: &StagedFieldInitializer,
    name: &str,
) -> Result<Collector, Failure> {
    let Some((function, of_the_package)) = find_helper(sources, program, initializer, name) else {
        return Err((
            format!("there is no function `{name}`"),
            "declare the function at the top level, in the package of the decorator",
        ));
    };
    let types = match (function.params.as_slice(), &function.return_type) {
        ([errors], Some(error)) => Some((&errors.ty, error)),
        _ => None,
    };
    let Some((list, error)) = types.filter(|(list, error)| {
        list.name == "List"
            && !list.nullable
            && !error.nullable
            && function.throws.is_none()
            && matches!(list.arguments.as_slice(), [one] if one.name == error.name)
    }) else {
        return Err((
            format!("`{name}` does not make one error of a list of them"),
            "declare one parameter `List<E>`, the return type `E`, and no errors of its own",
        ));
    };
    Ok(Collector {
        function: function.clone(),
        of_the_package,
        list: list.clone(),
        error: error.clone(),
    })
}

/// Reads every field, and only then gives them their values, so that one error
/// can tell everything that is wrong.
fn assign_together(readings: Vec<Reading>, collector: &Collector, group: usize) -> Assignment {
    let failures = format!("__zirk_internal_field_failures_{group}");
    let mut statements = Vec::new();
    let mut assigned = Vec::new();
    let mut throws = vec![collector.error.clone()];
    let thrown = |spans: &mut Spans| {
        let span = spans.next();
        let function = callee(&collector.function, collector.of_the_package, span);
        let errors = spans.name(&failures);
        spans.call(Expr::Path(function), vec![errors])
    };
    let mut first = None;
    for mut reading in readings {
        let spans = &mut reading.spans;
        if first.is_none() {
            let span = spans.next();
            statements.push(local(
                Mutability::Immutable,
                &failures,
                collector.list.clone(),
                Expr::Collection(CollectionLiteralExpr {
                    elements: Vec::new(),
                    span,
                }),
                span,
            ));
        }
        let name = format!("__zirk_internal_field_value_{}", reading.field);
        let span = spans.next();
        let catches = (reading.throws.iter()).any(|error| error.name == collector.error.name);
        if catches {
            statements.push(local(
                Mutability::Mutable,
                &name,
                reading.nullable_type,
                Expr::Null(NullLit { span }),
                span,
            ));
            let span = spans.next();
            let error = "__zirk_internal_field_failure";
            let add = spans.name(&failures);
            let add = spans.member(add, "add");
            let caught = spans.name(error);
            let add = spans.call(add, vec![caught]);
            statements.push(Stmt::Try(TryStmt {
                body: Block {
                    statements: vec![Stmt::Assign(AssignStmt {
                        target: AssignTarget::Name(Ident::new(&name, span)),
                        value: reading.call,
                        span,
                    })],
                    span,
                },
                catches: vec![CatchClause {
                    ty: collector.error.clone(),
                    binding: Ident::new(error, span),
                    body: Block {
                        statements: vec![Stmt::Expr(ExprStmt { expr: add, span })],
                        span,
                    },
                    span,
                }],
                finally: None,
                span,
            }));
        } else {
            statements.push(local(
                Mutability::Immutable,
                &name,
                reading.nullable_type,
                reading.call,
                span,
            ));
        }
        throws.extend(
            (reading.throws.into_iter()).filter(|error| error.name != collector.error.name),
        );

        let mut value = spans.name(&name);
        if let Some(default) = reading.default {
            value = spans.binary(BinaryOp::Coalesce, value, default);
        } else if !reading.field_is_nullable {
            if reading.call_is_nullable {
                assigned.push(validation_if(
                    spans.is_null(&name),
                    format!("`{}` has no value", reading.field),
                    spans.next(),
                ));
                throws.push(TypeRef::new("InvalidArgumentError", span));
            } else {
                // It has a value here, which only the checker does not know.
                let condition = spans.is_null(&name);
                let error = thrown(spans);
                assigned.push(spans.throw_if(condition, error));
            }
        }
        assigned.push(spans.assign(&reading.field, value));
        first.get_or_insert(reading.spans);
    }
    if let Some(mut spans) = first {
        let length = spans.name(&failures);
        let length = spans.member(length, "length");
        let zero = Expr::Int(IntLit {
            value: 0,
            span: spans.next(),
        });
        let condition = spans.binary(BinaryOp::Gt, length, zero);
        let error = thrown(&mut spans);
        statements.push(spans.throw_if(condition, error));
    }
    statements.append(&mut assigned);
    Assignment { statements, throws }
}
