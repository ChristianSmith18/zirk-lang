//! Rebase cloned wrapper-template spans so semantic metadata has one key per
//! materialized application. Source text and byte offsets stay intact.

use zirk_ast::*;
use zirk_diagnostics::{FileId, Span};

fn span(span: &mut Span, file: FileId) {
    *span = Span::in_file(file, span.start, span.end);
}

fn ident(value: &mut Ident, file: FileId) {
    span(&mut value.span, file);
}

pub(crate) fn arm_body(value: &mut ArmBody, file: FileId) {
    match value {
        ArmBody::Expr(expression) => expr(expression, file),
        ArmBody::Block(block) => block_spans(block, file),
    }
}

pub(crate) fn pattern(value: &mut Pattern, file: FileId) {
    match value {
        Pattern::Wildcard(value) => span(value, file),
        Pattern::Binding(value) => ident(value, file),
        Pattern::Variant(value) => {
            ident(&mut value.enum_name, file);
            ident(&mut value.variant, file);
            span(&mut value.span, file);
            for binding in &mut value.bindings {
                pattern(binding, file);
            }
        }
        Pattern::Int(value) => span(&mut value.span, file),
        Pattern::Float(value) => span(&mut value.span, file),
        Pattern::Duration(value) => span(&mut value.span, file),
        Pattern::Str(value) => span(&mut value.span, file),
        Pattern::Char(value) => span(&mut value.span, file),
        Pattern::Bool(value) => span(&mut value.span, file),
        Pattern::Null(value) => span(&mut value.span, file),
        Pattern::Tuple(value) => {
            span(&mut value.span, file);
            for element in &mut value.elements {
                pattern(element, file);
            }
        }
        Pattern::Collection(value) => {
            span(&mut value.span, file);
            for element in &mut value.elements {
                pattern(element, file);
            }
            if let Some(rest) = &mut value.rest {
                ident(rest, file);
            }
        }
        Pattern::Object(value) => {
            span(&mut value.span, file);
            for field in &mut value.fields {
                ident(&mut field.name, file);
                if let Some(binding) = &mut field.binding {
                    ident(binding, file);
                }
                span(&mut field.span, file);
            }
            if let Some(rest) = &mut value.rest {
                ident(rest, file);
            }
        }
        Pattern::Regex(value) => {
            span(&mut value.span, file);
            if let Some(binding) = &mut value.binding {
                ident(binding, file);
            }
        }
        Pattern::Constant(value) => expr(value, file),
    }
}

fn type_ref(value: &mut TypeRef, file: FileId) {
    span(&mut value.span, file);
    for argument in value
        .arguments
        .iter_mut()
        .chain(&mut value.union_with)
        .chain(&mut value.intersection_with)
    {
        type_ref(argument, file);
    }
    if let Some(function) = &mut value.function {
        for parameter in &mut function.params {
            span(&mut parameter.span, file);
            if let Some(label) = &mut parameter.label {
                ident(label, file);
            }
            type_ref(&mut parameter.ty, file);
        }
        type_ref(&mut function.returns, file);
    }
    if let Some(size) = &mut value.fixed_size {
        span(&mut size.span, file);
    }
    if let Some(template) = &mut value.template {
        span(&mut template.span, file);
        for part in &mut template.parts {
            match part {
                TemplateTypePart::Literal {
                    span: part_span, ..
                } => span(part_span, file),
                TemplateTypePart::Interpolation {
                    ty,
                    span: part_span,
                } => {
                    span(part_span, file);
                    type_ref(ty, file);
                }
            }
        }
    }
}

fn parameter(value: &mut Param, file: FileId) {
    ident(&mut value.name, file);
    span(&mut value.span, file);
    type_ref(&mut value.ty, file);
    if let Some(default) = &mut value.default {
        expr(default, file);
    }
}

fn assign_target(value: &mut AssignTarget, file: FileId) {
    match value {
        AssignTarget::Name(value) => ident(value, file),
        AssignTarget::Field(value) => {
            expr(&mut value.object, file);
            ident(&mut value.name, file);
            span(&mut value.span, file);
        }
        AssignTarget::Slice(value) => {
            expr(&mut value.receiver, file);
            for part in [&mut value.start, &mut value.end, &mut value.step]
                .into_iter()
                .flatten()
            {
                expr(part, file);
            }
            span(&mut value.span, file);
        }
        AssignTarget::Index(value) => {
            expr(&mut value.receiver, file);
            expr(&mut value.index, file);
            span(&mut value.span, file);
        }
    }
}

fn block_spans(value: &mut Block, file: FileId) {
    span(&mut value.span, file);
    for statement in &mut value.statements {
        statement_spans(statement, file);
    }
}

fn statement_spans(value: &mut Stmt, file: FileId) {
    match value {
        Stmt::Let(value) => {
            span(&mut value.span, file);
            pattern(&mut value.pattern, file);
            if let Some(ty) = &mut value.ty {
                type_ref(ty, file);
            }
            if let Some(init) = &mut value.init {
                expr(init, file);
            }
        }
        Stmt::MultiLet(value) => {
            span(&mut value.span, file);
            for name in &mut value.names {
                ident(name, file);
            }
            if let Some(ty) = &mut value.ty {
                type_ref(ty, file);
            }
            for init in &mut value.inits {
                expr(init, file);
            }
        }
        Stmt::Assign(value) => {
            span(&mut value.span, file);
            assign_target(&mut value.target, file);
            expr(&mut value.value, file);
        }
        Stmt::MultiAssign(value) => {
            span(&mut value.span, file);
            for target in &mut value.targets {
                assign_target(target, file);
            }
            for assigned in &mut value.values {
                expr(assigned, file);
            }
        }
        Stmt::If(value) => if_stmt(value, file),
        Stmt::Loop(value) => {
            span(&mut value.span, file);
            if let Some(init) = &mut value.init {
                statement_spans(init, file);
            }
            if let Some(condition) = &mut value.condition {
                expr(condition, file);
            }
            if let Some(step) = &mut value.step {
                statement_spans(step, file);
            }
            block_spans(&mut value.body, file);
        }
        Stmt::ForIn(value) => {
            span(&mut value.span, file);
            ident(&mut value.binding, file);
            expr(&mut value.iterable, file);
            block_spans(&mut value.body, file);
        }
        Stmt::Break(value) | Stmt::Continue(value) => span(&mut value.span, file),
        Stmt::Yield(value) => {
            span(&mut value.span, file);
            expr(&mut value.value, file);
        }
        Stmt::Return(value) => {
            span(&mut value.span, file);
            if let Some(returned) = &mut value.value {
                expr(returned, file);
            }
        }
        Stmt::Expr(value) => {
            span(&mut value.span, file);
            expr(&mut value.expr, file);
        }
        Stmt::Block(value) => block_spans(value, file),
        Stmt::Concurrent(value) => {
            span(&mut value.span, file);
            for binding in &mut value.bindings {
                ident(&mut binding.name, file);
                span(&mut binding.span, file);
            }
            block_spans(&mut value.body, file);
        }
        Stmt::Parallel(value) => parallel(value, file),
        Stmt::Throw(value) => {
            span(&mut value.span, file);
            if let Some(thrown) = &mut value.value {
                expr(thrown, file);
            }
        }
        Stmt::Try(value) => {
            span(&mut value.span, file);
            block_spans(&mut value.body, file);
            for catch in &mut value.catches {
                type_ref(&mut catch.ty, file);
                ident(&mut catch.binding, file);
                span(&mut catch.span, file);
                block_spans(&mut catch.body, file);
            }
            if let Some(finally) = &mut value.finally {
                block_spans(finally, file);
            }
        }
        Stmt::Unsafe(value) => {
            span(&mut value.span, file);
            block_spans(&mut value.body, file);
        }
        Stmt::Commit(value) => {
            span(&mut value.span, file);
            block_spans(&mut value.body, file);
        }
        Stmt::LocalClass(value) => class(value, file),
    }
}

fn if_stmt(value: &mut IfStmt, file: FileId) {
    span(&mut value.span, file);
    expr(&mut value.condition, file);
    block_spans(&mut value.then_branch, file);
    if let Some(otherwise) = &mut value.else_branch {
        match otherwise {
            ElseBranch::Block(block) => block_spans(block, file),
            ElseBranch::If(conditional) => if_stmt(conditional, file),
        }
    }
}

fn parallel(value: &mut ParallelBlock, file: FileId) {
    span(&mut value.span, file);
    for (name, option) in &mut value.options {
        ident(name, file);
        expr(option, file);
    }
    block_spans(&mut value.body, file);
}

fn class(value: &mut ClassDecl, file: FileId) {
    ident(&mut value.name, file);
    span(&mut value.span, file);
    for ty in &mut value.implements {
        type_ref(ty, file);
    }
    if let Some(extends) = &mut value.extends {
        ident(extends, file);
    }
    for field in &mut value.fields {
        ident(&mut field.name, file);
        type_ref(&mut field.ty, file);
        span(&mut field.span, file);
        if let Some(default) = &mut field.default {
            expr(default, file);
        }
    }
    for constructor in &mut value.constructors {
        span(&mut constructor.span, file);
        for parameter_value in &mut constructor.params {
            parameter(parameter_value, file);
        }
        if let Some(throws) = &mut constructor.throws {
            type_ref(throws, file);
        }
        block_spans(&mut constructor.body, file);
    }
    for method in &mut value.methods {
        ident(&mut method.name, file);
        span(&mut method.span, file);
        for parameter_value in &mut method.params {
            parameter(parameter_value, file);
        }
        if let Some(returns) = &mut method.return_type {
            type_ref(returns, file);
        }
        if let Some(throws) = &mut method.throws {
            type_ref(throws, file);
        }
        if let Some(body) = &mut method.body {
            block_spans(body, file);
        }
    }
    for nested in &mut value.nested {
        class(nested, file);
    }
}

fn expr(value: &mut Expr, file: FileId) {
    match value {
        Expr::Int(value) => span(&mut value.span, file),
        Expr::Float(value) => span(&mut value.span, file),
        Expr::Duration(value) => span(&mut value.span, file),
        Expr::Regex(value) => span(&mut value.span, file),
        Expr::Char(value) => span(&mut value.span, file),
        Expr::Str(value) => span(&mut value.span, file),
        Expr::Bool(value) => span(&mut value.span, file),
        Expr::Null(value) => span(&mut value.span, file),
        Expr::Path(value) => ident(value, file),
        Expr::Unary(value) => {
            span(&mut value.span, file);
            expr(&mut value.operand, file);
        }
        Expr::Binary(value) => {
            span(&mut value.span, file);
            span(&mut value.op_span, file);
            expr(&mut value.left, file);
            expr(&mut value.right, file);
        }
        Expr::Call(value) => {
            span(&mut value.span, file);
            expr(&mut value.callee, file);
            for ty in &mut value.type_args {
                type_ref(ty, file);
            }
            for argument in &mut value.args {
                span(&mut argument.span, file);
                if let Some(name) = &mut argument.name {
                    ident(name, file);
                }
                expr(&mut argument.value, file);
            }
        }
        Expr::Range(value) => {
            span(&mut value.span, file);
            expr(&mut value.start, file);
            expr(&mut value.end, file);
            if let Some(step) = &mut value.step {
                expr(step, file);
            }
        }
        Expr::Collection(value) => {
            span(&mut value.span, file);
            for element in &mut value.elements {
                match element {
                    CollectionElement::Scalar(value) => expr(value, file),
                    CollectionElement::Spread(value) => {
                        span(&mut value.span, file);
                        expr(&mut value.expr, file);
                    }
                }
            }
        }
        Expr::Object(value) => {
            span(&mut value.span, file);
            for element in &mut value.elements {
                match element {
                    ObjectLiteralElement::Field(field) => {
                        ident(&mut field.name, file);
                        span(&mut field.span, file);
                        if let Some(key) = &mut field.dynamic_key {
                            expr(key, file);
                        }
                        expr(&mut field.value, file);
                    }
                    ObjectLiteralElement::Spread(value) => {
                        span(&mut value.span, file);
                        expr(&mut value.expr, file);
                    }
                }
            }
        }
        Expr::If(value) => if_stmt(value, file),
        Expr::Ternary(value) => {
            span(&mut value.span, file);
            span(&mut value.op_span, file);
            expr(&mut value.condition, file);
            expr(&mut value.when_true, file);
            expr(&mut value.when_false, file);
        }
        Expr::Increment(value) => {
            span(&mut value.span, file);
            span(&mut value.op_span, file);
            assign_target(&mut value.target, file);
        }
        Expr::This(value) => span(&mut value.span, file),
        Expr::Super(value) => {
            span(&mut value.span, file);
            if let Some(name) = &mut value.trait_name {
                ident(name, file);
            }
        }
        Expr::Field(value) => {
            span(&mut value.span, file);
            expr(&mut value.object, file);
            ident(&mut value.name, file);
        }
        Expr::Index(value) => {
            span(&mut value.span, file);
            expr(&mut value.receiver, file);
            expr(&mut value.index, file);
        }
        Expr::Slice(value) => {
            span(&mut value.span, file);
            expr(&mut value.receiver, file);
            for part in [&mut value.start, &mut value.end, &mut value.step]
                .into_iter()
                .flatten()
            {
                expr(part, file);
            }
        }
        Expr::Match(value) => {
            span(&mut value.span, file);
            expr(&mut value.scrutinee, file);
            if let Some(binding) = &mut value.with_binding {
                ident(binding, file);
            }
            for acquisition in &mut value.acquisitions {
                ident(&mut acquisition.binding, file);
                expr(&mut acquisition.expr, file);
            }
            for arm in &mut value.arms {
                span(&mut arm.span, file);
                pattern(&mut arm.pattern, file);
                arm_body(&mut arm.body, file);
            }
            if let Some(body) = &mut value.body {
                arm_body(body, file);
            }
            if let Some(error) = &mut value.error {
                span(&mut error.span, file);
                pattern(&mut error.pattern, file);
                arm_body(&mut error.body, file);
            }
        }
        Expr::Lambda(value) => {
            span(&mut value.span, file);
            for parameter_value in &mut value.params {
                parameter(parameter_value, file);
            }
            type_ref(&mut value.return_type, file);
            match &mut *value.body {
                LambdaBody::Expr(body) => expr(body, file),
                LambdaBody::Block(body) => block_spans(body, file),
            }
        }
        Expr::Variant(value) => {
            span(&mut value.span, file);
            ident(&mut value.enum_name, file);
            ident(&mut value.variant, file);
        }
        Expr::Println(value) => {
            span(&mut value.span, file);
            for argument in &mut value.args {
                expr(argument, file);
            }
        }
        Expr::Cast(value) => {
            span(&mut value.span, file);
            expr(&mut value.expr, file);
            type_ref(&mut value.target, file);
        }
        Expr::Satisfies(value) => {
            span(&mut value.span, file);
            expr(&mut value.expr, file);
            type_ref(&mut value.target, file);
        }
        Expr::Interpolated(value) => {
            span(&mut value.span, file);
            for part in &mut value.parts {
                if let InterpolatedPart::Expr(expression) = part {
                    expr(expression, file);
                }
            }
        }
        Expr::Unsafe(value) => {
            span(&mut value.span, file);
            block_spans(&mut value.body, file);
        }
        Expr::Commit(value) => {
            span(&mut value.span, file);
            block_spans(&mut value.body, file);
        }
        Expr::Parallel(value) => parallel(value, file),
        Expr::Transfer(value) => {
            span(&mut value.span, file);
            expr(&mut value.expr, file);
        }
        Expr::Tuple(value) => {
            span(&mut value.span, file);
            for element in &mut value.elements {
                expr(element, file);
            }
        }
        Expr::Spawn(value) => {
            span(&mut value.span, file);
            match &mut value.body {
                SpawnBody::Expr(body) => expr(body, file),
                SpawnBody::Block(body) => block_spans(body, file),
            }
        }
    }
}
