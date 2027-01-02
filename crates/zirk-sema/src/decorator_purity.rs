//! Conservative compile-time effect checking for decorator bodies.
//!
//! Decorator code has no host authority. This pass follows statically named
//! helpers through the loaded source graph and rejects dynamic dispatch or an
//! operation whose deterministic, effect-free contract is not known.

use std::collections::{BTreeSet, HashMap, HashSet};

use zirk_ast::*;
use zirk_diagnostics::Span;

#[derive(Default)]
struct PurityTraversal {
    visited_functions: HashSet<Span>,
    callable_scopes: Vec<HashMap<String, bool>>,
}

impl PurityTraversal {
    fn insert(&mut self, span: Span) -> bool {
        self.visited_functions.insert(span)
    }

    fn local_callable(&self, name: &str) -> Option<bool> {
        self.callable_scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    fn declare_callable(&mut self, name: String, is_static_closure: bool) {
        if let Some(scope) = self.callable_scopes.last_mut() {
            scope.insert(name, is_static_closure);
        }
    }

    fn invalidate_callable(&mut self, name: &str) {
        if let Some(scope) = self
            .callable_scopes
            .iter_mut()
            .rev()
            .find(|scope| scope.contains_key(name))
        {
            scope.insert(name.to_owned(), false);
        }
    }
}

struct FunctionTarget<'a> {
    declaration: &'a FnDecl,
    inferred_effects: BTreeSet<String>,
}

struct FunctionMap<'a> {
    declarations: HashMap<String, Vec<FunctionTarget<'a>>>,
    pure_builtin_error_constructors: HashSet<String>,
}

impl FunctionMap<'_> {
    fn contains_key(&self, name: &str) -> bool {
        self.declarations.contains_key(name)
    }

    fn get(&self, name: &str) -> Option<&Vec<FunctionTarget<'_>>> {
        self.declarations.get(name)
    }

    fn is_pure_builtin_error_constructor(&self, name: &str) -> bool {
        self.pure_builtin_error_constructors.contains(name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PurityViolation {
    pub decorator: String,
    pub operation: String,
    pub call_path: Vec<String>,
    pub span: Span,
}

pub(crate) fn analyze(
    program: &Program,
    applications: &[crate::decorators::ResolvedDecoratorApplication],
    inferred_effects: &HashMap<Span, BTreeSet<String>>,
    pure_builtin_error_constructors: HashSet<String>,
) -> Vec<PurityViolation> {
    let declarations: HashMap<String, Vec<FunctionTarget<'_>>> =
        program
            .functions
            .iter()
            .fold(HashMap::new(), |mut map, function| {
                map.entry(function.name.name.clone())
                    .or_default()
                    .push(FunctionTarget {
                        declaration: function,
                        inferred_effects: inferred_effects
                            .get(&function.name.span)
                            .cloned()
                            .unwrap_or_default(),
                    });
                map
            });
    let functions = FunctionMap {
        declarations,
        pure_builtin_error_constructors,
    };
    let externs = program
        .externs
        .iter()
        .map(|declaration| (declaration.name.name.clone(), declaration.span.file))
        .collect::<HashSet<_>>();
    let mut output = Vec::new();
    for declaration in &program.decorator_declarations {
        for target in &declaration.targets {
            let mut path = vec![declaration.name.name.clone()];
            let mut state = PurityTraversal::default();
            scan_block(
                &target.body,
                declaration.name.span.file,
                &functions,
                &externs,
                program,
                &mut path,
                &mut state,
                &mut output,
            );
        }
    }
    for application in applications {
        for argument in &application.arguments {
            let mut path = vec![format!("{} argument", application.decorator_name)];
            let mut state = PurityTraversal::default();
            scan_expression(
                &argument.expression,
                application.application_span.file,
                &functions,
                &externs,
                program,
                &mut path,
                &mut state,
                &mut output,
            );
        }
    }
    output
}

#[allow(clippy::too_many_arguments)]
fn scan_function<'a>(
    target: &FunctionTarget<'a>,
    functions: &FunctionMap<'a>,
    externs: &HashSet<(String, zirk_diagnostics::FileId)>,
    program: &Program,
    path: &mut Vec<String>,
    state: &mut PurityTraversal,
    output: &mut Vec<PurityViolation>,
) {
    let function = target.declaration;
    if !state.insert(function.span) {
        return;
    }
    path.push(function.name.name.clone());
    if !target.inferred_effects.is_empty() {
        issue(
            path,
            &format!(
                "inferred protected capability effect(s): {}",
                target
                    .inferred_effects
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            function.span,
            output,
        );
    }
    if function.is_unsafe {
        output.push(PurityViolation {
            decorator: path.first().cloned().unwrap_or_default(),
            operation: "unsafe function".into(),
            call_path: path.clone(),
            span: function.name.span,
        });
    } else {
        state.callable_scopes.push(HashMap::new());
        scan_block(
            &function.body,
            function.span.file,
            functions,
            externs,
            program,
            path,
            state,
            output,
        );
        state.callable_scopes.pop();
    }
    path.pop();
}

#[allow(clippy::too_many_arguments)]
fn scan_block<'a>(
    block: &Block,
    file: zirk_diagnostics::FileId,
    functions: &FunctionMap<'a>,
    externs: &HashSet<(String, zirk_diagnostics::FileId)>,
    program: &Program,
    path: &mut Vec<String>,
    state: &mut PurityTraversal,
    output: &mut Vec<PurityViolation>,
) {
    state.callable_scopes.push(HashMap::new());
    for statement in &block.statements {
        scan_statement(
            statement, file, functions, externs, program, path, state, output,
        );
        match statement {
            Stmt::Let(declaration) => {
                if let Some(name) = declaration.pattern.binding_name() {
                    let closure = matches!(declaration.init, Some(Expr::Lambda(_)));
                    state.declare_callable(name.to_owned(), closure);
                }
            }
            Stmt::MultiLet(declaration) => {
                for (index, name) in declaration.names.iter().enumerate() {
                    let closure = matches!(declaration.inits.get(index), Some(Expr::Lambda(_)));
                    state.declare_callable(name.name.clone(), closure);
                }
            }
            Stmt::Assign(assignment) => {
                if let AssignTarget::Name(name) = &assignment.target {
                    state.invalidate_callable(&name.name);
                }
            }
            Stmt::MultiAssign(assignment) => {
                for target in &assignment.targets {
                    if let AssignTarget::Name(name) = target {
                        state.invalidate_callable(&name.name);
                    }
                }
            }
            _ => {}
        }
    }
    state.callable_scopes.pop();
}

#[allow(clippy::too_many_arguments)]
fn scan_statement<'a>(
    statement: &Stmt,
    file: zirk_diagnostics::FileId,
    functions: &FunctionMap<'a>,
    externs: &HashSet<(String, zirk_diagnostics::FileId)>,
    program: &Program,
    path: &mut Vec<String>,
    state: &mut PurityTraversal,
    output: &mut Vec<PurityViolation>,
) {
    macro_rules! expression {
        ($value:expr) => {
            scan_expression(
                $value, file, functions, externs, program, path, state, output,
            )
        };
    }
    match statement {
        Stmt::Let(let_statement) => {
            if let Some(initializer) = &let_statement.init {
                expression!(initializer);
            }
        }
        Stmt::MultiLet(let_statement) => {
            for initializer in &let_statement.inits {
                expression!(initializer);
            }
        }
        Stmt::Assign(assignment) => {
            scan_assignment_target(
                &assignment.target,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
            expression!(&assignment.value);
        }
        Stmt::MultiAssign(assignment) => {
            for target in &assignment.targets {
                scan_assignment_target(
                    target, file, functions, externs, program, path, state, output,
                );
            }
            for value in &assignment.values {
                expression!(value);
            }
        }
        Stmt::If(branch) => {
            expression!(&branch.condition);
            scan_block(
                &branch.then_branch,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
            if let Some(alternative) = &branch.else_branch {
                match alternative {
                    ElseBranch::Block(block) => scan_block(
                        block, file, functions, externs, program, path, state, output,
                    ),
                    ElseBranch::If(branch) => scan_statement(
                        &Stmt::If((**branch).clone()),
                        file,
                        functions,
                        externs,
                        program,
                        path,
                        state,
                        output,
                    ),
                }
            }
        }
        Stmt::Loop(loop_statement) => {
            if let Some(initializer) = &loop_statement.init {
                scan_statement(
                    initializer,
                    file,
                    functions,
                    externs,
                    program,
                    path,
                    state,
                    output,
                );
            }
            if let Some(condition) = &loop_statement.condition {
                expression!(condition);
            }
            if let Some(step) = &loop_statement.step {
                scan_statement(step, file, functions, externs, program, path, state, output);
            }
            scan_block(
                &loop_statement.body,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
        }
        Stmt::ForIn(loop_statement) => {
            expression!(&loop_statement.iterable);
            scan_block(
                &loop_statement.body,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
        }
        Stmt::Yield(yield_statement) => expression!(&yield_statement.value),
        Stmt::Return(return_statement) => {
            if let Some(value) = &return_statement.value {
                expression!(value);
            }
        }
        Stmt::Expr(expr_statement) => expression!(&expr_statement.expr),
        Stmt::Block(block) => scan_block(
            block, file, functions, externs, program, path, state, output,
        ),
        Stmt::Concurrent(block) => {
            issue(path, "concurrent execution", block.span, output);
            scan_block(
                &block.body,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
        }
        Stmt::Parallel(block) => {
            issue(path, "parallel execution", block.span, output);
            for (_, value) in &block.options {
                expression!(value);
            }
            scan_block(
                &block.body,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
        }
        Stmt::Throw(throw_statement) => {
            if let Some(value) = &throw_statement.value {
                expression!(value);
            }
        }
        Stmt::Try(try_statement) => {
            scan_block(
                &try_statement.body,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
            for catch in &try_statement.catches {
                scan_block(
                    &catch.body,
                    file,
                    functions,
                    externs,
                    program,
                    path,
                    state,
                    output,
                );
            }
            if let Some(finally) = &try_statement.finally {
                scan_block(
                    finally, file, functions, externs, program, path, state, output,
                );
            }
        }
        Stmt::Unsafe(block) => {
            issue(path, "unsafe block", block.span, output);
            scan_block(
                &block.body,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
        }
        Stmt::Commit(block) => {
            issue(path, "unsafe commit", block.span, output);
            scan_block(
                &block.body,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
        }
        Stmt::Break(_) | Stmt::Continue(_) => {}
        Stmt::LocalClass(class) => issue(path, "local class declaration", class.span, output),
    }
}

#[allow(clippy::too_many_arguments)]
fn same_type_shape(left: &TypeRef, right: &TypeRef) -> bool {
    fn same_members(left: &[TypeRef], right: &[TypeRef]) -> bool {
        left.len() == right.len()
            && left
                .iter()
                .zip(right)
                .all(|(left, right)| same_type_shape(left, right))
    }

    left.name == right.name
        && left.nullable == right.nullable
        && left.grouped == right.grouped
        && same_members(&left.arguments, &right.arguments)
        && same_members(&left.union_with, &right.union_with)
        && same_members(&left.intersection_with, &right.intersection_with)
        && left.value.is_none()
        && right.value.is_none()
        && left.function.is_none()
        && right.function.is_none()
        && left.template.is_none()
        && right.template.is_none()
        && left.fixed_size.as_ref().map(|size| size.value)
            == right.fixed_size.as_ref().map(|size| size.value)
}

fn pure_descriptor_constructor(constructor: &ConstructDecl, class: &ClassDecl) -> bool {
    let mut assigned = HashSet::new();
    constructor.body.statements.iter().all(|statement| {
        let Stmt::Assign(assignment) = statement else {
            return false;
        };
        let AssignTarget::Field(target) = &assignment.target else {
            return false;
        };
        if !matches!(target.object.as_ref(), Expr::This(_)) {
            return false;
        }
        let Expr::Path(value) = &assignment.value else {
            return false;
        };
        let Some(field) = class
            .fields
            .iter()
            .find(|field| field.name.name == target.name.name)
        else {
            return false;
        };
        let Some(parameter) = constructor
            .params
            .iter()
            .find(|parameter| parameter.name.name == value.name)
        else {
            return false;
        };
        if !same_type_shape(&field.ty, &parameter.ty) || !assigned.insert(target.name.name.as_str())
        {
            return false;
        }
        true
    })
}

fn pure_descriptor_class(class: &ClassDecl) -> bool {
    !class.is_inner
        && class.extends.is_none()
        // The reader and the writer of JSON that the compiler gives to a class
        // do not take part in its creation.
        && class.methods.iter().all(|method| {
            let name = method.name.name.as_str();
            name.starts_with("__") || crate::checker::JSON_CODEC_METHODS.contains(&name)
        })
        && class.nested.is_empty()
        && class
            .fields
            .iter()
            .all(|field| field.default.is_none() && !field.is_static)
        && class
            .constructors
            .iter()
            .filter(|constructor| {
                constructor.params.first().is_none_or(|parameter| {
                    parameter.name.name != crate::checker::JSON_CODEC_PARAMETER
                })
            })
            .all(|constructor| pure_descriptor_constructor(constructor, class))
}

fn collect_pure_descriptor_classes<'a>(
    program: &'a Program,
    name: &str,
    seen: &mut HashSet<Span>,
    output: &mut Vec<&'a ClassDecl>,
) {
    for class in &program.classes {
        if class.name.name == name && seen.insert(class.span) && pure_descriptor_class(class) {
            output.push(class);
        }
    }
    for module in &program.modules {
        collect_pure_descriptor_classes(&module.body, name, seen, output);
    }
}

/// The name of a declaration, for the one that `file` uses.
fn declared_name<'a>(
    program: &'a Program,
    file: zirk_diagnostics::FileId,
    name: &'a str,
) -> &'a str {
    (program.imports.iter())
        .filter(|import| import.span.file == file)
        .flat_map(|import| &import.names)
        .find(|import| import.bound_name().name == name)
        .map_or(name, |import| import.name.name.as_str())
}

/// Whether `callee` is the case of an enum. Making one runs nothing.
fn is_enum_case(program: &Program, file: zirk_diagnostics::FileId, callee: &Expr) -> bool {
    fn declares(program: &Program, name: &str, case: &str) -> bool {
        (program.enums.iter()).any(|declared| {
            declared.name.name == name
                && (declared.variants.iter()).any(|variant| variant.name.name == case)
        }) || (program.modules.iter()).any(|module| declares(&module.body, name, case))
    }
    let Expr::Field(field) = callee else {
        return false;
    };
    let Expr::Path(name) = field.object.as_ref() else {
        return false;
    };
    declares(
        program,
        declared_name(program, file, &name.name),
        &field.name.name,
    )
}

fn is_pure_descriptor_class(program: &Program, name: &str) -> bool {
    let mut candidates = Vec::new();
    collect_pure_descriptor_classes(program, name, &mut HashSet::new(), &mut candidates);
    candidates.len() == 1
}

#[allow(clippy::too_many_arguments)]
fn scan_expression<'a>(
    expression: &Expr,
    file: zirk_diagnostics::FileId,
    functions: &FunctionMap<'a>,
    externs: &HashSet<(String, zirk_diagnostics::FileId)>,
    program: &Program,
    path: &mut Vec<String>,
    state: &mut PurityTraversal,
    output: &mut Vec<PurityViolation>,
) {
    macro_rules! child {
        ($value:expr) => {
            scan_expression(
                $value, file, functions, externs, program, path, state, output,
            )
        };
    }
    match expression {
        Expr::Unary(value) => child!(&value.operand),
        Expr::Binary(value) => {
            child!(&value.left);
            child!(&value.right);
        }
        Expr::Call(call) => {
            let intrinsic_path = decorator_intrinsic_path(&call.callee);
            let safe_collection_intrinsic = match call.callee.as_ref() {
                Expr::Path(name) => {
                    name.name == "List"
                        && !functions.contains_key(&name.name)
                        && !externs.contains(&(name.name.clone(), file))
                }
                // Collection names are only a syntax-level hint here. The
                // compile-time IR preflight independently rejects dynamic or
                // user-defined method dispatch, so this exception cannot
                // grant a custom receiver or host operation execution.
                Expr::Field(field) => matches!(field.name.name.as_str(), "add" | "contains"),
                _ => false,
            };
            let safe_intrinsic = intrinsic_path.is_some_and(|name| {
                let target_diagnostic = name.rsplit_once('.').is_some_and(|(_, operation)| {
                    matches!(operation, "error" | "warning" | "note" | "attach")
                });
                target_diagnostic
                    || safe_collection_intrinsic
                    || matches!(
                        name.as_str(),
                        "target.type.implements"
                            | "builder.add_member"
                            | "builder.add_method"
                            | "builder.add_contract"
                            | "builder.add_descriptor"
                            | "builder.add_registry_entry"
                            | "builder.initialize_field"
                            | "builder.emit_metadata"
                            | "builder.apply_to_target"
                            | "builder.require_nonempty"
                            | "builder.require_min_length"
                            | "builder.require_max_length"
                            | "builder.require_at_least"
                            | "builder.require_at_most"
                            | "builder.require_that"
                            | "builder.validate_with"
                            | "builder.data_option"
                            | "wrapper.before"
                            | "wrapper.after"
                            | "wrapper.catch"
                            | "wrapper.around"
                    )
            });
            if !safe_intrinsic {
                match call.callee.as_ref() {
                    Expr::Path(name) => {
                        if let Some(is_verified_closure) = state.local_callable(&name.name) {
                            if !is_verified_closure {
                                issue_at_path(
                                    path,
                                    "call through a reassigned local callable",
                                    call.span,
                                    output,
                                );
                            }
                        } else {
                            let imported_name = declared_name(program, file, &name.name);
                            if externs.contains(&(imported_name.to_owned(), file)) {
                                issue_at_path(path, "extern/FFI call", call.span, output);
                            } else if matches!(name.name.as_str(), "Map" | "List")
                                && imported_name == name.name
                                && !functions.contains_key(imported_name)
                            {
                                // `Map((key, value), ...)` and `List()` are
                                // bounded deterministic value constructors.
                                // The ordinary checker and const evaluator
                                // validate their typed entries before
                                // materialization.
                            } else if is_pure_descriptor_class(program, imported_name) {
                                // A descriptor class with field storage and
                                // constructors that only copy parameters into
                                // their matching fields can allocate a fresh
                                // invocation-local value. Its typed fields are
                                // detached before a builder sees them.
                            } else if let Some(function) =
                                functions.get(imported_name).and_then(|candidates| {
                                    candidates
                                        .iter()
                                        .find(|function| function.declaration.span.file == file)
                                        .or_else(|| {
                                            (candidates.len() == 1).then_some(&candidates[0])
                                        })
                                })
                            {
                                scan_function(
                                    function, functions, externs, program, path, state, output,
                                );
                            } else if functions.is_pure_builtin_error_constructor(imported_name) {
                                // Compiler-registered error classes have fixed,
                                // field-only constructors. They allocate a typed
                                // error value but cannot run user or host code.
                            } else {
                                issue_at_path(
                                    path,
                                    &format!("unclassified call `{}`", name.name),
                                    call.span,
                                    output,
                                );
                            }
                        }
                    }
                    Expr::Lambda(_) => {
                        // The lambda body is scanned below. Its code target
                        // is statically fixed by this source expression.
                    }
                    // What it holds is scanned below.
                    callee if is_enum_case(program, file, callee) => {}
                    _ => issue_at_path(
                        path,
                        "indirect or dynamically dispatched call",
                        call.span,
                        output,
                    ),
                }
            }
            child!(&call.callee);
            for argument in &call.args {
                child!(&argument.value);
            }
        }
        Expr::Range(value) => {
            child!(&value.start);
            child!(&value.end);
            if let Some(step) = &value.step {
                child!(step);
            }
        }
        Expr::Collection(value) => {
            for element in &value.elements {
                match element {
                    CollectionElement::Scalar(value) => child!(value),
                    CollectionElement::Spread(value) => child!(&value.expr),
                }
            }
        }
        Expr::Object(value) => {
            for element in &value.elements {
                match element {
                    ObjectLiteralElement::Field(field) => {
                        if let Some(key) = &field.dynamic_key {
                            child!(key);
                        }
                        child!(&field.value);
                    }
                    ObjectLiteralElement::Spread(value) => child!(&value.expr),
                }
            }
        }
        Expr::If(value) => {
            child!(&value.condition);
            scan_block(
                &value.then_branch,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
            if let Some(alternative) = &value.else_branch {
                match alternative {
                    ElseBranch::Block(block) => scan_block(
                        block, file, functions, externs, program, path, state, output,
                    ),
                    ElseBranch::If(branch) => scan_statement(
                        &Stmt::If((**branch).clone()),
                        file,
                        functions,
                        externs,
                        program,
                        path,
                        state,
                        output,
                    ),
                }
            }
        }
        Expr::Ternary(value) => {
            child!(&value.condition);
            child!(&value.when_true);
            child!(&value.when_false);
        }
        Expr::Increment(value) => scan_assignment_target(
            &match &value.target {
                AssignTarget::Name(name) => AssignTarget::Name(name.clone()),
                AssignTarget::Field(field) => AssignTarget::Field(field.clone()),
                AssignTarget::Index(index) => AssignTarget::Index(index.clone()),
                AssignTarget::Slice(slice) => AssignTarget::Slice(slice.clone()),
            },
            file,
            functions,
            externs,
            program,
            path,
            state,
            output,
        ),
        Expr::Field(value) => child!(&value.object),
        Expr::Index(value) => {
            child!(&value.receiver);
            child!(&value.index);
        }
        Expr::Slice(value) => {
            child!(&value.receiver);
            if let Some(part) = &value.start {
                child!(part);
            }
            if let Some(part) = &value.end {
                child!(part);
            }
            if let Some(part) = &value.step {
                child!(part);
            }
        }
        Expr::Match(value) => {
            child!(&value.scrutinee);
            for acquisition in &value.acquisitions {
                child!(&acquisition.expr);
            }
            let is_runtime_wrapper_payload = matches!(
                value.scrutinee.as_ref(),
                Expr::Field(field) if field.name.name == "wrap"
            ) && value.arms.iter().any(|arm| {
                matches!(
                    &arm.pattern,
                    Pattern::Variant(pattern)
                        if pattern.enum_name.name == "DecoratorWrapper"
                )
            });
            // Wrapper arms are copied into the ordinary callable body by the
            // expansion coordinator. They run at runtime, so their effects
            // are checked by the normal post-expansion checker rather than
            // the compile-time purity boundary.
            for arm in value.arms.iter().filter(|_| !is_runtime_wrapper_payload) {
                let after_transform = match &arm.pattern {
                    Pattern::Variant(pattern)
                        if pattern.enum_name.name == "DecoratorWrapper"
                            && pattern.variant.name == "After" =>
                    {
                        pattern.bindings.get(1).and_then(Pattern::binding_name)
                    }
                    _ => None,
                };
                let violations_before_arm = output.len();
                scan_arm_body(
                    &arm.body, file, functions, externs, program, path, state, output,
                );
                if let Some(transform_name) = after_transform {
                    // The coordinator validates this compiler-only, one-shot
                    // capability for direct use, escape, and repeated calls.
                    // Do not classify its invocation as an unknown user call.
                    let operation = format!("unclassified call `{transform_name}`");
                    let mut index = 0;
                    output.retain(|violation| {
                        let retain = index < violations_before_arm
                            || !(violation.operation == operation
                                && violation.span.file == arm.span.file
                                && arm.span.start <= violation.span.start
                                && violation.span.end <= arm.span.end);
                        index += 1;
                        retain
                    });
                }
            }
            if let Some(body) = &value.body {
                scan_arm_body(body, file, functions, externs, program, path, state, output);
            }
            if let Some(error) = &value.error {
                scan_arm_body(
                    &error.body,
                    file,
                    functions,
                    externs,
                    program,
                    path,
                    state,
                    output,
                );
            }
        }
        Expr::Lambda(lambda) => {
            let mut parameters = HashMap::new();
            for parameter in &lambda.params {
                parameters.insert(parameter.name.name.clone(), false);
            }
            state.callable_scopes.push(parameters);
            match lambda.body.as_ref() {
                LambdaBody::Expr(value) => child!(value),
                LambdaBody::Block(block) => scan_block(
                    block, file, functions, externs, program, path, state, output,
                ),
            }
            state.callable_scopes.pop();
        }
        Expr::Println(value) => {
            issue(path, "stdout/stderr output", value.span, output);
            for arg in &value.args {
                child!(arg);
            }
        }
        Expr::Cast(value) => child!(&value.expr),
        Expr::Satisfies(value) => child!(&value.expr),
        Expr::Interpolated(value) => {
            for part in &value.parts {
                if let InterpolatedPart::Expr(value) = part {
                    child!(value);
                }
            }
        }
        Expr::Unsafe(value) => {
            issue(path, "unsafe block", value.span, output);
            scan_block(
                &value.body,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
        }
        Expr::Commit(value) => {
            issue(path, "unsafe commit", value.span, output);
            scan_block(
                &value.body,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
        }
        Expr::Parallel(value) => {
            issue(path, "parallel execution", value.span, output);
            for (_, option) in &value.options {
                child!(option);
            }
            scan_block(
                &value.body,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
        }
        Expr::Transfer(value) => {
            issue(path, "ownership transfer", value.span, output);
            child!(&value.expr);
        }
        Expr::Tuple(value) => {
            for element in &value.elements {
                child!(element);
            }
        }
        Expr::Spawn(value) => {
            issue(path, "spawned/concurrent execution", value.span, output);
            match &value.body {
                SpawnBody::Expr(value) => child!(value),
                SpawnBody::Block(block) => scan_block(
                    block, file, functions, externs, program, path, state, output,
                ),
            }
        }
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Duration(_)
        | Expr::Regex(_)
        | Expr::Char(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Null(_)
        | Expr::Path(_)
        | Expr::This(_)
        | Expr::Super(_)
        | Expr::Variant(_) => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_arm_body<'a>(
    body: &ArmBody,
    file: zirk_diagnostics::FileId,
    functions: &FunctionMap<'a>,
    externs: &HashSet<(String, zirk_diagnostics::FileId)>,
    program: &Program,
    path: &mut Vec<String>,
    state: &mut PurityTraversal,
    output: &mut Vec<PurityViolation>,
) {
    match body {
        ArmBody::Expr(expression) => scan_expression(
            expression, file, functions, externs, program, path, state, output,
        ),
        ArmBody::Block(block) => scan_block(
            block, file, functions, externs, program, path, state, output,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_assignment_target<'a>(
    target: &AssignTarget,
    file: zirk_diagnostics::FileId,
    functions: &FunctionMap<'a>,
    externs: &HashSet<(String, zirk_diagnostics::FileId)>,
    program: &Program,
    path: &mut Vec<String>,
    state: &mut PurityTraversal,
    output: &mut Vec<PurityViolation>,
) {
    match target {
        AssignTarget::Name(name) => {
            if matches!(
                name.name.as_str(),
                "target" | "context" | "builder" | "wrapper" | "applications" | "application"
            ) {
                issue(
                    path,
                    "mutation of decorator context or capability",
                    name.span,
                    output,
                );
            }
        }
        AssignTarget::Field(field) => {
            // Heap writes are rejected until the compiler can prove that the
            // receiver is invocation-local and cannot alias a target snapshot,
            // builder, compiler state, or a shared value. Scalar/local binding
            // assignment remains available to pure helpers.
            issue(
                path,
                "mutation through an aliased or shared field",
                field.span,
                output,
            );
            scan_expression(
                &field.object,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
        }
        AssignTarget::Slice(slice) => {
            issue(
                path,
                "mutation through an aliased or shared collection",
                slice.span,
                output,
            );
            let parts = [&slice.start, &slice.end, &slice.step];
            for part in std::iter::once(&slice.receiver).chain(parts.into_iter().flatten()) {
                scan_expression(part, file, functions, externs, program, path, state, output);
            }
        }
        AssignTarget::Index(index) => {
            issue(
                path,
                "mutation through an aliased or shared collection",
                index.span,
                output,
            );
            scan_expression(
                &index.receiver,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
            scan_expression(
                &index.index,
                file,
                functions,
                externs,
                program,
                path,
                state,
                output,
            );
        }
    }
}

fn decorator_intrinsic_path(expression: &Expr) -> Option<String> {
    match expression {
        Expr::Path(name) => Some(name.name.clone()),
        Expr::Field(field) => Some(format!(
            "{}.{}",
            decorator_intrinsic_path(&field.object)?,
            field.name.name
        )),
        _ => None,
    }
}

fn issue(path: &[String], operation: &str, span: Span, output: &mut Vec<PurityViolation>) {
    output.push(PurityViolation {
        decorator: path.first().cloned().unwrap_or_default(),
        operation: operation.to_owned(),
        call_path: path.to_vec(),
        span,
    });
}

fn issue_at_path(path: &[String], operation: &str, span: Span, output: &mut Vec<PurityViolation>) {
    issue(path, operation, span, output);
}

#[cfg(test)]
mod tests {
    use super::*;
    use zirk_diagnostics::{DiagnosticSink, SourceFile, SourceMap};
    use zirk_lexer::tokenize;
    use zirk_parser::parse;

    #[test]
    fn inferred_protected_effects_in_transitive_helpers_are_reported() {
        let mut sources = SourceMap::new();
        let file = sources.add(SourceFile::new(
            "inferred-effects.zrk",
            "fn helper(): Void {}\n\
             fn dec Check() { function(target) { helper(); } }",
        ));
        let mut sink = DiagnosticSink::new();
        let tokens = tokenize(sources.file(file), &mut sink);
        let program = parse(sources.file(file), &tokens, &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );

        let helper = &program.functions[0];
        let effects = HashMap::from([(helper.name.span, BTreeSet::from(["network".to_owned()]))]);
        let violations = analyze(&program, &[], &effects, HashSet::new());
        let violation = violations
            .iter()
            .find(|violation| {
                violation
                    .operation
                    .contains("inferred protected capability")
            })
            .expect("the inferred summary is enforced at the call site");
        assert_eq!(violation.call_path, ["Check", "helper"]);
        assert!(violation.operation.contains("network"));
    }

    #[test]
    fn only_field_only_noninheriting_descriptor_constructors_are_compile_time_pure() {
        let mut sources = SourceMap::new();
        let file = sources.add(SourceFile::new(
            "descriptor-constructors.zrk",
            "class Descriptor { construct(public name: String) {} }\n\
             class Effectful { construct() { stdout.println(\"effect\"); } }\n\
             class Defaulted { public name: String = \"default\"; }\n\
             class Derived extends Descriptor {}\n\
             fn dec Check() { function(target) {} }",
        ));
        let mut sink = DiagnosticSink::new();
        let tokens = tokenize(sources.file(file), &mut sink);
        let program = parse(sources.file(file), &tokens, &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        assert!(is_pure_descriptor_class(&program, "Descriptor"));
        assert!(!is_pure_descriptor_class(&program, "Effectful"));
        assert!(!is_pure_descriptor_class(&program, "Defaulted"));
        assert!(!is_pure_descriptor_class(&program, "Derived"));
    }
}
