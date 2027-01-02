//! The `program` block of a decorator: what runs once, after every decorator,
//! with the values that they attached, and writes code for the whole program.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use zirk_ast::*;
use zirk_diagnostics::{
    Code, Diagnostic, DiagnosticSink, FileId, RelatedLocation, SourceFile, SourceMap, Span,
};
use zirk_interpreter::{
    CompileTimeBudget, CompileTimeExecutor, CompileTimeInput, CompileTimeLimits, ExecutionResult,
    InterpreterLimits, LimitFailure, Value,
};
use zirk_ir::InstKind;
use zirk_runtime_core::permission_grant::APPLICATION_REQUESTER;
use zirk_sema::{CheckedProgram, check_to_run_at_compile_time};

use crate::cache::{DecoratorExpansionCache, KeyOf};
use crate::program_info::{ProgramInfo, as_written, code_kind, text};
use crate::{
    ExpansionOrigin, erase_program_decorators, register_expansion_origin, source_error,
    type_ref_display, valid_generated_identifier,
};

const PACKAGE: &str = "std.decorators";

/// How many times more than one decorator a `program` block can do, which runs
/// for all of them.
const LIMITS: CompileTimeLimits = CompileTimeLimits {
    fuel: InterpreterLimits::MAX_INSTRUCTIONS,
    allocations_bytes: InterpreterLimits::MAX_HEAP_BYTES,
    call_depth: 256,
    builder_operations: 1,
};

/// A value that a decorator attached.
struct Attachment {
    id: String,
    /// The name of its class.
    class: String,
    value: CompileTimeInput,
    target: CompileTimeInput,
    target_kind: DecoratorTargetKind,
    target_span: Span,
    application_span: Span,
}

/// What the decorators of every round leave for the `program` blocks.
#[derive(Default)]
pub(crate) struct Attachments {
    values: Vec<Attachment>,
    /// The name of each decorator that was applied.
    applied: HashSet<String>,
    /// The functions whose body has what a decorator put around it, and the
    /// parameters with rules, which their function checks in its body.
    guarded: HashSet<Span>,
}

/// What `target.attach(value)` gave, before its target is looked up.
pub(crate) struct StagedAttachment {
    decorator_name: String,
    target_kind: DecoratorTargetKind,
    target_span: Span,
    application_span: Span,
    class: String,
    value: CompileTimeInput,
}

#[allow(clippy::result_large_err)] // Staging returns diagnostics by value.
pub(crate) fn decode(
    sources: &SourceMap,
    decorator_name: &str,
    target_kind: DecoratorTargetKind,
    target_span: Span,
    application_span: Span,
    intrinsic: &zirk_interpreter::CompileTimeIntrinsicEvent,
) -> Result<StagedAttachment, Diagnostic> {
    let [value @ CompileTimeInput::TypedRecord { type_name, .. }] = intrinsic.arguments.as_slice()
    else {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!("decorator `@{decorator_name}` can attach only an object of a class"),
            intrinsic.span,
            "what is attached is found later by its class",
            Some("declare a class for the value, such as `class Route { .. }`, and attach one"),
        ));
    };
    Ok(StagedAttachment {
        decorator_name: decorator_name.to_owned(),
        target_kind,
        target_span,
        application_span,
        class: type_name.clone(),
        value: value.clone(),
    })
}

impl Attachments {
    /// Keeps the functions and parameters that a round wraps or gives rules.
    pub(crate) fn guard(&mut self, targets: impl IntoIterator<Item = Span>) {
        self.guarded.extend(targets);
    }

    /// Whether the body of `function` does more than what its package wrote.
    fn guards(&self, function: &FnDecl) -> bool {
        self.guarded.contains(&function.span)
            || (function.params.iter()).any(|parameter| self.guarded.contains(&parameter.span))
    }

    /// Adds what a round attached to the declarations of `program`.
    pub(crate) fn add(
        &mut self,
        sources: &SourceMap,
        program: &Program,
        resolved: &CheckedProgram,
        staged: Vec<StagedAttachment>,
    ) {
        if !has_program_blocks(program) {
            return;
        }
        self.applied.extend(
            (resolved.decorator_application_groups.iter())
                .map(|group| group.decorator_name.clone()),
        );
        if staged.is_empty() {
            return;
        }
        let info = ProgramInfo::new(sources, program);
        for attachment in staged {
            let Some((target_id, target)) =
                info.target(attachment.target_kind, attachment.target_span)
            else {
                continue;
            };
            let decorator = declared_name(&attachment.decorator_name);
            let mut id = format!("{target_id}@{decorator}");
            let same = (self.values.iter().rev())
                .take_while(|other| other.id.starts_with(&target_id))
                .filter(|other| other.id.split_once('~').map_or(&*other.id, |(id, _)| id) == id)
                .count();
            if same > 0 {
                id = format!("{id}~{same}");
            }
            self.values.push(Attachment {
                id,
                class: attachment.class,
                value: attachment.value,
                target,
                target_kind: attachment.target_kind,
                target_span: attachment.target_span,
                application_span: attachment.application_span,
            });
        }
    }
}

/// The functions and methods of `program` with rules on their parameters, when a
/// block can ask for what only runs them.
pub(crate) fn callables_with_rules(
    program: &Program,
    parameters: &std::collections::HashSet<Span>,
) -> Vec<Span> {
    if parameters.is_empty() || !has_program_blocks(program) {
        return Vec::new();
    }
    let has_rules = |params: &[zirk_ast::Param]| {
        (params.iter()).any(|parameter| parameters.contains(&parameter.span))
    };
    let functions = (program.functions.iter())
        .filter(|function| has_rules(&function.params))
        .map(|function| function.span);
    let methods = (program.classes.iter().flat_map(|class| &class.methods))
        .filter(|method| method.body.is_some() && has_rules(&method.params))
        .map(|method| method.span);
    functions.chain(methods).collect()
}

/// Takes out what only runs the rules of a function when no code uses it.
/// `uses` has the texts of the code that the blocks wrote.
fn leave_out_unused_rules(program: &mut Program, uses: &str) {
    let used = (uses.match_indices(crate::PARAMETER_RULES))
        .map(|(at, _)| {
            let name = &uses[at..];
            let end = name.find(|next: char| next != '_' && !next.is_alphanumeric());
            &name[..end.unwrap_or(name.len())]
        })
        .collect::<std::collections::HashSet<_>>();
    let is_needed = |name: &Ident| {
        !name.name.starts_with(crate::PARAMETER_RULES) || used.contains(name.name.as_str())
    };
    (program.functions).retain(|function| is_needed(&function.name));
    for class in &mut program.classes {
        class.methods.retain(|method| is_needed(&method.name));
    }
    crate::synchronize_module_class_copies(program);
}

/// Where what is kept of a block is found.
fn slot(sources: &SourceMap, declaration: &DecoratorDecl) -> String {
    let name = declared_name(&declaration.name.name);
    format!("{}:{name}", sources.file(declaration.span.file).name())
}

fn code_slot(sources: &SourceMap, declaration: &DecoratorDecl) -> String {
    format!("code of {}", slot(sources, declaration))
}

/// Reads the code of the blocks while the decorators run, when something that
/// they attach can have changed.
pub(crate) fn read_code_early(
    sources: &SourceMap,
    program: &Program,
    cache: &mut DecoratorExpansionCache,
) {
    for declaration in &program.decorator_declarations {
        if declaration.program.is_some() {
            cache.read_code_early(&code_slot(sources, declaration));
        }
    }
}

fn has_program_blocks(program: &Program) -> bool {
    (program.decorator_declarations.iter()).any(|declaration| declaration.program.is_some())
}

/// What one block asks for, in place of which its entry has a parameter.
enum Asked {
    Attached(Box<TypeRef>),
    Classes,
    Enums,
}

/// Runs the `program` blocks that `program` has and adds the code they write.
/// `read` is the program as the decorators saw it. Returns `None` after
/// reporting an error, or when the work was cancelled.
#[allow(clippy::too_many_arguments)] // One call ties the state of a round to the program it ends with.
pub(crate) fn run(
    sources: &mut SourceMap,
    read: &Program,
    program: &mut Program,
    globals: &[zirk_sema::ProjectGlobalSpec],
    attachments: &Attachments,
    origins: &mut Vec<ExpansionOrigin>,
    keep_rules: bool,
    cancellation: &Option<Arc<AtomicBool>>,
    cache: &mut Option<DecoratorExpansionCache>,
    sink: &mut DiagnosticSink,
) -> Option<Vec<Span>> {
    let mut used = Vec::new();
    if !has_program_blocks(program) {
        return Some(used);
    }
    let mut declarations = (program.decorator_declarations.iter())
        .filter(|declaration| declaration.program.is_some())
        .cloned()
        .collect::<Vec<_>>();
    declarations.sort_by_key(|declaration| {
        let file = crate::portable_source_name(sources, declaration.span);
        (file, declaration.span.start)
    });
    let mut written = HashMap::new();
    let mut texts = String::new();
    for (position, declaration) in declarations.iter().enumerate() {
        let block = declaration.program.as_ref().expect("filtered above");
        let mut body = block.body.clone();
        let asked = take_questions(&mut body, &block.binding.name);
        let attached = (asked.iter())
            .map(|asked| match asked {
                Asked::Attached(class) => {
                    let name = named_class(read, class);
                    (attachments.values.iter())
                        .filter(|attachment| attachment.class == name)
                        .collect()
                }
                Asked::Classes | Asked::Enums => Vec::new(),
            })
            .collect::<Vec<Vec<&Attachment>>>();
        if !attachments.applied.contains(&declaration.name.name)
            && attached.iter().all(Vec::is_empty)
        {
            continue;
        }
        let result = execute(
            sources,
            read,
            program,
            globals,
            declaration,
            block,
            body,
            &asked,
            &attached,
            position,
            &mut used,
            cancellation,
            cache,
            sink,
        )?;
        let [
            CompileTimeInput::Sequence(added),
            CompileTimeInput::Sequence(bodies),
            CompileTimeInput::Sequence(errors),
            ..,
        ] = &result[..]
        else {
            unreachable!("`Program` of `{PACKAGE}` has these fields");
        };
        if !report(sources, read, declaration, attachments, errors, sink) {
            return None;
        }
        if added.is_empty() && bodies.is_empty() {
            continue;
        }
        add_code(
            sources,
            program,
            declaration,
            block,
            added,
            bodies,
            attachments,
            &mut written,
            &mut texts,
            origins,
            sink,
        )?;
    }
    if !keep_rules {
        leave_out_unused_rules(program, &texts);
    }
    Some(used)
}

/// The name that the class of an attached value has in the whole program.
fn named_class(program: &Program, class: &TypeRef) -> String {
    (program.imports.iter())
        .flat_map(|import| &import.names)
        .filter(|name| name.span.file == class.span.file)
        .find(|name| {
            name.alias
                .as_ref()
                .is_some_and(|alias| alias.name == class.name)
        })
        .map_or(&class.name, |name| &name.name.name)
        .clone()
}

/// Replaces `program.attached<T>()`, `program.classes()` and `program.enums()`
/// by the parameters that have what they give.
fn take_questions(body: &mut Block, binding: &str) -> Vec<Asked> {
    fn question(call: &CallExpr, binding: &str) -> Option<Asked> {
        let Expr::Field(field) = call.callee.as_ref() else {
            return None;
        };
        let Expr::Path(object) = field.object.as_ref() else {
            return None;
        };
        if object.name != binding || !call.args.is_empty() {
            return None;
        }
        match (field.name.name.as_str(), call.type_args.as_slice()) {
            ("attached", [class]) => Some(Asked::Attached(Box::new(class.clone()))),
            ("classes", []) => Some(Asked::Classes),
            ("enums", []) => Some(Asked::Enums),
            _ => None,
        }
    }
    // The tree as data has every expression in one shape, whatever holds it.
    fn visit(value: &mut serde_json::Value, binding: &str, asked: &mut Vec<Asked>) {
        match value {
            serde_json::Value::Object(fields) => {
                if fields.len() == 1
                    && let Some(call) = fields.get("Call")
                    && let Ok(call) = serde_json::from_value::<CallExpr>(call.clone())
                    && let Some(question) = question(&call, binding)
                {
                    let given = Ident::new(parameter_name(asked.len()), call.span);
                    asked.push(question);
                    *value = serde_json::to_value(Expr::Path(given)).expect("a name is data");
                    return;
                }
                for value in fields.values_mut() {
                    visit(value, binding, asked);
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    visit(value, binding, asked);
                }
            }
            _ => {}
        }
    }
    let mut asked = Vec::new();
    let mut data = serde_json::to_value(&*body).expect("the syntax tree can be serialized");
    visit(&mut data, binding, &mut asked);
    if !asked.is_empty() {
        *body = serde_json::from_value(data).expect("only calls changed, into names");
    }
    asked
}

fn parameter_name(index: usize) -> String {
    format!("__zirk_internal_decorator_asked_{index}")
}

const ENTRY: &str = "__zirk_internal_decorator_program_entry";
const BODY: &str = "__zirk_internal_decorator_program_body";

/// Runs one block, and returns the fields of its `Program`.
#[allow(clippy::too_many_arguments)] // The same state as `run`, for one block.
fn execute(
    sources: &mut SourceMap,
    read: &Program,
    documents: &Program,
    globals: &[zirk_sema::ProjectGlobalSpec],
    declaration: &DecoratorDecl,
    block: &DecoratorProgramBlock,
    body: Block,
    asked: &[Asked],
    attached: &[Vec<&Attachment>],
    position: usize,
    used: &mut Vec<Span>,
    cancellation: &Option<Arc<AtomicBool>>,
    cache: &mut Option<DecoratorExpansionCache>,
    sink: &mut DiagnosticSink,
) -> Option<Vec<CompileTimeInput>> {
    let name = declared_name(&declaration.name.name);
    let of_library = |wanted: &str| {
        (read.classes.iter())
            .find(|class| {
                declared_name(&class.name.name) == wanted
                    && package_of(sources, class.span) == Some(PACKAGE)
            })
            .map(|class| &class.name)
    };
    let (Some(program_class), Some(attached_class), Some(info_class), Some(enum_class)) = (
        of_library("Program"),
        of_library("Attached"),
        of_library("ClassInfo"),
        of_library("EnumInfo"),
    ) else {
        sink.emit(source_error(
            sources,
            Code::new("E0497"),
            format!("the `program` block of `@{name}` needs `{PACKAGE}`"),
            block.span,
            "what the block receives is a `Program` of that package",
            Some("write `import { Code, Program } from std.decorators;` in this file"),
        ));
        return None;
    };
    // The entry has the types of the library by the place where each is
    // declared, and those of the block by the block.
    let mut header = DiagnosticSink::new();
    let source = format!("fn {ENTRY}(): Void {{ }}\nfn {BODY}(): Void {{ }}\n");
    let parsed = sources.add(SourceFile::new("<program block>", source));
    let tokens = zirk_lexer::tokenize(sources.file(parsed), &mut header);
    let mut functions = zirk_parser::parse(sources.file(parsed), &tokens, &mut header).functions;
    let mut place = 0;
    let mut next_place = || {
        place += 1;
        Span::in_file(parsed, place, place)
    };
    let library_type = |class: &Ident| TypeRef::new(&class.name, class.span);
    let list_of = |element: TypeRef| {
        let mut list = TypeRef::new("List", element.span);
        list.arguments.push(element);
        list
    };
    let mut parameters = vec![parameter(
        Ident::new(&block.binding.name, block.binding.span),
        library_type(program_class),
        block.binding.span,
    )];
    for (index, asked) in asked.iter().enumerate() {
        let ty = match asked {
            Asked::Attached(class) => {
                let mut attached = library_type(attached_class);
                attached.arguments.push((**class).clone());
                list_of(attached)
            }
            Asked::Classes => list_of(library_type(info_class)),
            Asked::Enums => list_of(library_type(enum_class)),
        };
        let span = next_place();
        parameters.push(parameter(Ident::new(parameter_name(index), span), ty, span));
    }
    let entry_parameters = parameters
        .iter()
        .map(|parameter| {
            let span = next_place();
            let mut parameter = parameter.clone();
            parameter.name.span = span;
            parameter.span = span;
            parameter
        })
        .collect::<Vec<_>>();
    let call = next_place();
    let arguments = entry_parameters
        .iter()
        .map(|parameter| {
            Arg::positional(Expr::Path(Ident::new(&parameter.name.name, next_place())))
        })
        .collect();
    let statements = vec![
        Stmt::Expr(ExprStmt {
            expr: Expr::Call(CallExpr {
                callee: Box::new(Expr::Path(Ident::new(BODY, next_place()))),
                type_args: Vec::new(),
                args: arguments,
                span: call,
            }),
            span: call,
        }),
        Stmt::Return(ReturnStmt {
            value: Some(Expr::Path(Ident::new(&block.binding.name, next_place()))),
            span: next_place(),
        }),
    ];
    functions[0].params = entry_parameters;
    functions[0].return_type = Some(library_type(program_class));
    functions[0].body.statements = statements;
    functions[1].params = parameters;
    functions[1].body = body;
    let part = crate::needed::of_block(read, functions.clone(), block.span);
    let slot = slot(sources, declaration);
    let key = (cache.as_ref()).and_then(|_| key_of(sources, &part, globals));
    let lower = |sources: &mut SourceMap, program: &Program| {
        let mut found = DiagnosticSink::new();
        let token = cancellation.clone().unwrap_or_default();
        let checked = check_to_run_at_compile_time(sources, program, globals, token, &mut found)?;
        if found.has_errors() {
            return Some(Err(found));
        }
        Some(Ok(lower_with_code(program, &checked)))
    };
    // What the block receives, for the code that runs it. Without the code,
    // only to know whether it is the same as another time.
    let inputs_for = |sources: &SourceMap, module: Option<&zirk_ir::Module>| {
        let info = ProgramInfo::new(sources, read).with_documents(documents);
        let mut inputs = vec![CompileTimeInput::Record(vec![
            CompileTimeInput::Sequence(Vec::new()),
            CompileTimeInput::Sequence(Vec::new()),
            CompileTimeInput::Sequence(Vec::new()),
            CompileTimeInput::Value(
                // The names of two blocks are never the same.
                Value::integer(position as i128 * 1_000_000, zirk_ir::IntWidth::I32)
                    .expect("no program has thousands of decorators"),
            ),
            text(sources.project_name.as_deref().unwrap_or_default()),
            text(&sources.project_version),
        ])];
        for (asked, attached) in asked.iter().zip(attached) {
            inputs.push(match asked {
                Asked::Classes => info.classes(),
                Asked::Enums => info.enums(),
                Asked::Attached(_) => CompileTimeInput::Sequence(
                    attached
                        .iter()
                        .map(|attachment| {
                            // What a document has of a field, and the rules of a
                            // function, are known only once every
                            // decorator of the field ran.
                            let target = match attachment.target_kind {
                                _ if info.has_rules() => {
                                    info.target(attachment.target_kind, attachment.target_span)
                                }
                                DecoratorTargetKind::Attribute => {
                                    info.target(attachment.target_kind, attachment.target_span)
                                }
                                _ => None,
                            };
                            let value = match module {
                                Some(module) => attachment.value.clone().for_module(module)?,
                                None => attachment.value.without_module(),
                            };
                            Some(CompileTimeInput::Record(vec![
                                text(&attachment.id),
                                value,
                                target.map_or_else(
                                    || attachment.target.clone(),
                                    |(_, target)| target,
                                ),
                            ]))
                        })
                        .collect::<Option<Vec<_>>>()?,
                ),
            });
        }
        Some(inputs)
    };
    let result_slot = format!("result of {slot}");
    let result_key = key.as_ref().and_then(|key| {
        let mut with_inputs = KeyOf::default();
        with_inputs.add(key)?;
        with_inputs.add_values(&inputs_for(sources, None)?)?;
        Some(with_inputs.finish())
    });
    if let Some((cache, key)) = cache.as_ref().zip(result_key.as_ref())
        && let Some(fields) = cache.kept_values(&result_slot, key)
    {
        used.extend(crate::needed::places(&part));
        return Some(fields);
    }
    let code_slot = code_slot(sources, declaration);
    let known = (cache.as_mut().zip(key.as_ref()))
        .and_then(|(cache, key)| cache.kept_code(&code_slot, key));
    // Only what was lowered from the part alone is the same for the same part.
    let mut of_part = true;
    let module = match known {
        Some(module) => Ok(module),
        None => match lower(sources, &part)? {
            Ok(mut module) => {
                zirk_interpreter::keep_only_reachable_bodies(&mut module, ENTRY);
                if let Some((cache, key)) = cache.as_mut().zip(key.as_ref()) {
                    cache.keep(&code_slot, key, &module);
                }
                Ok(module)
            }
            Err(_) => {
                of_part = false;
                let mut joined = read.clone();
                erase_program_decorators(&mut joined);
                joined.functions.append(&mut functions);
                lower(sources, &joined)?
            }
        },
    };
    let module = match module {
        Ok(module) => module,
        Err(found) => {
            for diagnostic in found.diagnostics() {
                let mut diagnostic = diagnostic.clone();
                // The block is not a function that can say what it throws.
                if diagnostic.message.contains(BODY) {
                    diagnostic.message = diagnostic.message.replace(
                        &format!("`{BODY}`"),
                        &format!("the `program` block of `@{name}`"),
                    );
                    diagnostic.help = Some(
                        "catch it in a `try`, and report it with `program.error(at, message)`"
                            .into(),
                    );
                }
                sink.emit(diagnostic);
            }
            return None;
        }
    };
    let failed = |sink: &mut DiagnosticSink, span: Option<Span>, cause: &str, help: &str| {
        sink.emit(source_error(
            sources,
            Code::new("E0497"),
            format!("the `program` block of `@{name}` cannot run"),
            // Where a person wrote it, and not inside of the library.
            span.filter(|span| span.file != parsed && !of_standard_library(sources, span.file))
                .unwrap_or(block.span),
            cause,
            Some(help),
        ));
    };
    const PURE: &str = "a `program` block runs while the program is compiled: it can use its own \
                        functions and classes, but no files, network, clock or other programs";
    let Some(inputs) = inputs_for(sources, Some(&module)) else {
        failed(
            sink,
            None,
            "a value that was attached has a class that the block does not",
            "attach objects whose fields have the classes that they declare",
        );
        return None;
    };
    let result_key = result_key.filter(|_| of_part);
    if of_part {
        used.extend(crate::needed::places(&part));
    }
    let budget = CompileTimeBudget::new(LIMITS.fuel, LIMITS.allocations_bytes)
        .expect("the limits are positive");
    let executor = match CompileTimeExecutor::new_with_budget(module, ENTRY, LIMITS, budget) {
        Ok(executor) => executor,
        Err(failures) => {
            let failure = failures.first();
            failed(
                sink,
                failure.and_then(|failure| failure.span),
                failure.map_or("it cannot be lowered", |failure| &failure.message),
                PURE,
            );
            return None;
        }
    };
    let execution = executor.execute_inputs_with_intrinsics_cancellable(
        inputs,
        cancellation.clone().unwrap_or_default(),
    );
    match (execution.result, execution.detached_result) {
        (ExecutionResult::Completed { .. }, Some(CompileTimeInput::Record(fields))) => {
            if let Some((cache, key)) = cache.as_mut().zip(result_key.as_ref()) {
                cache.keep_values(&result_slot, key, &fields);
            }
            Some(fields)
        }
        (ExecutionResult::LimitFailure(LimitFailure::Cancelled), _) => None,
        (ExecutionResult::Completed { .. }, _) => {
            failed(
                sink,
                None,
                "the code that it writes is too large, or contains itself",
                "build each `Code` from others that are already complete",
            );
            None
        }
        (result, _) => {
            let (span, cause) = stopped(&result);
            failed(
                sink,
                span,
                &cause,
                "report what is wrong in the program with `program.error(at, message)`",
            );
            None
        }
    }
}

/// Everything that the lowered code of `part` depends on. The code has the
/// numbers of files, so it is also about which files there are.
fn key_of(
    sources: &SourceMap,
    part: &Program,
    globals: &[zirk_sema::ProjectGlobalSpec],
) -> Option<String> {
    let mut key = KeyOf::default();
    for (_, file) in sources.files() {
        key.add(&(file.name(), file.authority()))?;
    }
    key.add(&format!("{globals:?}"))?;
    key.add(part)?;
    Some(key.finish())
}

/// Why a block did not reach its end.
fn stopped(result: &ExecutionResult) -> (Option<Span>, String) {
    match result {
        ExecutionResult::LimitFailure(limit) => (
            None,
            match limit {
                LimitFailure::Instructions => format!(
                    "it runs more than {} instructions, as a loop that does not end does",
                    LIMITS.fuel
                ),
                LimitFailure::CallDepth => {
                    format!(
                        "it has more than {} calls one inside another",
                        LIMITS.call_depth
                    )
                }
                _ => format!(
                    "it uses more than {} MB of memory",
                    LIMITS.allocations_bytes / (1024 * 1024)
                ),
            },
        ),
        ExecutionResult::RuntimeFailure(failure) => (
            failure.span,
            format!("{}: {}", failure.category, failure.message),
        ),
        ExecutionResult::CapabilityFailure(failure) => (failure.span, failure.message.clone()),
        ExecutionResult::InternalFailure(failure) => (failure.span, failure.message.clone()),
        _ => (
            None,
            "it uses something that only a running program has".into(),
        ),
    }
}

fn parameter(name: Ident, ty: TypeRef, span: Span) -> Param {
    Param {
        name,
        decorators: Vec::new(),
        ty,
        promoted: None,
        optional: false,
        default: None,
        variadic: false,
        span,
    }
}

fn of_standard_library(sources: &SourceMap, file: FileId) -> bool {
    (sources.file(file).identity()).is_some_and(|identity| identity.package.starts_with("std."))
}

fn package_of(sources: &SourceMap, span: Span) -> Option<&str> {
    let identity = sources.file(span.file).identity()?;
    Some(&identity.package)
}

/// Lowers what runs while the program is compiled. Each `code` block gets the
/// file it is in, which only its place says.
pub(crate) fn lower_with_code(program: &Program, checked: &CheckedProgram) -> zirk_ir::Module {
    let mut module = zirk_ir::lower(program, checked);
    let instructions = (module.functions.iter_mut())
        .flat_map(|function| &mut function.blocks)
        .flat_map(|block| &mut block.instructions);
    for instruction in instructions {
        if let InstKind::ConstInt(value) = &mut instruction.kind
            && *value == zirk_parser::WRITTEN_FILE
            && instruction.span.len() == 1
        {
            *value = i128::from(instruction.span.file.0);
        }
    }
    module
}

/// Reports the errors that a block found. Returns whether there were none.
fn report(
    sources: &SourceMap,
    read: &Program,
    declaration: &DecoratorDecl,
    attachments: &Attachments,
    errors: &[CompileTimeInput],
    sink: &mut DiagnosticSink,
) -> bool {
    if errors.is_empty() {
        return true;
    }
    let declared = ProgramInfo::new(sources, read).declared_ids();
    for error in errors {
        let CompileTimeInput::Record(fields) = error else {
            unreachable!("`WrittenError` is an object");
        };
        let [id, message, cause, help] = [0, 1, 2, 3].map(|index| string(&fields[index]));
        let place = (attachments.values.iter())
            .find(|attachment| attachment.id == id)
            .map(|attachment| attachment.application_span)
            .or_else(|| declared.get(id).copied());
        let mut diagnostic = Diagnostic::error(Code::new("E0498"), message);
        if let Some(span) = place {
            diagnostic = diagnostic
                .at(sources.location(span))
                .with_snippet(sources.file(span.file).snippet(span));
        } else {
            let span = declaration.span;
            diagnostic = diagnostic
                .at(sources.location(span))
                .with_snippet(sources.file(span.file).snippet(span));
        }
        if !cause.is_empty() {
            diagnostic = diagnostic.with_cause(cause);
        }
        if !help.is_empty() {
            diagnostic = diagnostic.with_help(help);
        }
        sink.emit(diagnostic);
    }
    false
}

fn string(value: &CompileTimeInput) -> &str {
    match value {
        CompileTimeInput::String(text) => text,
        _ => unreachable!("the field is a `String`"),
    }
}

/// Where a part of the code comes from.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Origin {
    /// The file whose names it uses.
    file: FileId,
    /// It is a default value of that file, which answers for what it does.
    /// The decorator answers for everything else.
    is_default: bool,
}

/// A default value, as a function of the file that declares it. The code only
/// calls it, so the value keeps its own names, and none of its authority
/// reaches what the code does with it.
#[derive(Clone, PartialEq, Eq, Hash)]
struct DefaultValue {
    file: FileId,
    value: String,
    type_name: String,
}

/// The text of the code, and the file whose names each part of it uses.
#[derive(Default)]
struct Written {
    text: String,
    /// Where each part ends, in order.
    parts: Vec<(usize, Origin)>,
    /// The default values that it asks for.
    defaults: Vec<DefaultValue>,
    /// What makes the names of their functions different from any other.
    number: usize,
    /// The files with the `code` blocks that it has.
    blocks: HashSet<FileId>,
    /// A name that is not one, which a program put in `Code.name`.
    wrong_name: Option<String>,
}

impl Written {
    fn push(&mut self, text: &str, file: FileId) {
        self.push_from(
            text,
            Origin {
                file,
                is_default: false,
            },
        );
    }

    fn push_from(&mut self, text: &str, origin: Origin) {
        self.text.push_str(text);
        match self.parts.last_mut() {
            Some((end, last)) if *last == origin => *end = self.text.len(),
            _ => self.parts.push((self.text.len(), origin)),
        }
    }

    /// Writes a `Code`. What has no names of its own goes with those of `file`.
    fn code(&mut self, code: &CompileTimeInput, file: FileId) {
        let CompileTimeInput::Record(fields) = code else {
            unreachable!("`Code` is an object");
        };
        let [
            CompileTimeInput::Value(kind),
            CompileTimeInput::Sequence(texts),
            CompileTimeInput::Sequence(parts),
        ] = &fields[..]
        else {
            unreachable!("`Code` has these fields");
        };
        let (_, kind) = kind.as_signed_integer().expect("the field is an `Int32`");
        match kind {
            code_kind::TEXT => self.push(&literal(string(&texts[0])), file),
            code_kind::LITERAL => self.push(string(&texts[0]), file),
            code_kind::NAME => {
                let name = string(&texts[0]);
                if !valid_generated_identifier(name) || name.contains(zirk_parser::OF_CODE_BLOCKS) {
                    self.wrong_name.get_or_insert_with(|| name.to_owned());
                }
                self.push(name, file);
            }
            code_kind::TOGETHER => {
                for part in parts {
                    self.code(part, file);
                    self.push("\n", file);
                }
            }
            code_kind::WITH_COMMAS => {
                for (index, part) in parts.iter().enumerate() {
                    if index > 0 {
                        self.push(", ", file);
                    }
                    self.code(part, file);
                }
            }
            own if own >= code_kind::DEFAULT => {
                let file = FileId((own - code_kind::DEFAULT) as u32);
                let default = DefaultValue {
                    file,
                    value: string(&texts[0]).to_owned(),
                    type_name: string(&texts[1]).to_owned(),
                };
                let known = self.defaults.iter().position(|known| *known == default);
                let index = known.unwrap_or_else(|| {
                    self.defaults.push(default);
                    self.defaults.len() - 1
                });
                let call = format!("{}()", self.default_name(index));
                self.push(&call, file);
            }
            own if own >= code_kind::REFERENCE => {
                self.push(
                    string(&texts[0]),
                    FileId((own - code_kind::REFERENCE) as u32),
                );
            }
            own => {
                let own = FileId(own as u32);
                self.blocks.insert(own);
                for (index, text) in texts.iter().enumerate() {
                    self.push(string(text), own);
                    if let Some(part) = parts.get(index) {
                        // Two parts never make one token.
                        self.push(" ", own);
                        self.code(part, own);
                        self.push(" ", own);
                    }
                }
            }
        }
    }

    fn default_name(&self, index: usize) -> String {
        format!(
            "__zirk_internal_decorator_default_value_{}_{index}",
            self.number
        )
    }

    /// Declares the functions of the default values, after everything else.
    fn declare_defaults(&mut self) {
        for (index, default) in std::mem::take(&mut self.defaults).into_iter().enumerate() {
            let name = self.default_name(index);
            let DefaultValue {
                file,
                value,
                type_name,
            } = &default;
            self.push_from(
                &format!("fn {name}(): {type_name} {{ return {value}; }}\n"),
                Origin {
                    file: *file,
                    is_default: true,
                },
            );
            self.defaults.push(default);
        }
    }

    fn origin_at(&self, position: u32) -> Origin {
        let index = (self.parts).partition_point(|(end, _)| *end <= position as usize);
        self.parts[index.min(self.parts.len() - 1)].1
    }
}

/// A text as the literal that gives it.
fn literal(text: &str) -> String {
    let mut literal = String::with_capacity(text.len() + 2);
    literal.push('"');
    for character in text.chars() {
        match character {
            '"' | '\\' | '{' | '}' => {
                literal.push('\\');
                literal.push(character);
            }
            '\n' => literal.push_str("\\n"),
            '\r' => literal.push_str("\\r"),
            '\t' => literal.push_str("\\t"),
            other if other.is_control() || is_direction_control(other) => {
                literal.push_str(&format!("\\u{{{:X}}}", other as u32));
            }
            other => literal.push(other),
        }
    }
    literal.push('"');
    literal
}

/// The characters that change the direction of a text, which source code
/// cannot have as they are.
fn is_direction_control(character: char) -> bool {
    matches!(
        character,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Whether each of `wanted` is the default value of some parameter of its file,
/// so that no other code can pass for one and act in the name of that file.
fn are_defaults(sources: &SourceMap, program: &Program, wanted: &[DefaultValue]) -> bool {
    if wanted.is_empty() {
        return true;
    }
    let of_classes = program.classes.iter().flat_map(|class| {
        let methods = class.methods.iter().flat_map(|method| &method.params);
        methods.chain(class.constructors.iter().flat_map(|item| &item.params))
    });
    let declared = (program.functions.iter())
        .flat_map(|function| &function.params)
        .chain(of_classes)
        .filter_map(|parameter| {
            let value = parameter.default.as_ref()?.span();
            Some(DefaultValue {
                file: value.file,
                value: as_written(crate::program_info::default_text(sources, parameter, value)),
                type_name: as_written(&type_ref_display(&parameter.ty)),
            })
        })
        .collect::<HashSet<_>>();
    wanted.iter().all(|value| declared.contains(value))
}

/// Parses what a block wrote and adds it to the program.
#[allow(clippy::too_many_arguments)] // The same state as `run`, for one block.
fn add_code(
    sources: &mut SourceMap,
    program: &mut Program,
    declaration: &DecoratorDecl,
    block: &DecoratorProgramBlock,
    added: &[CompileTimeInput],
    bodies: &[CompileTimeInput],
    attachments: &Attachments,
    written_bodies: &mut HashMap<Span, String>,
    texts: &mut String,
    origins: &mut Vec<ExpansionOrigin>,
    sink: &mut DiagnosticSink,
) -> Option<()> {
    let name = declared_name(&declaration.name.name);
    let own = declaration.span.file;
    let refuse = |sources: &SourceMap,
                  sink: &mut DiagnosticSink,
                  message: String,
                  cause: &str,
                  help: &str| {
        sink.emit(source_error(
            sources,
            Code::new("E0497"),
            message,
            block.span,
            cause,
            Some(help),
        ));
    };
    let mut written = Written {
        number: sources.files().count(),
        ..Written::default()
    };
    for code in added {
        written.code(code, own);
        written.push("\n", own);
    }
    let mut targets = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        let CompileTimeInput::Record(fields) = body else {
            unreachable!("`WrittenBody` is an object");
        };
        let wanted = string(&fields[0]);
        let package = package_of(sources, declaration.span);
        let found = program.functions.iter().position(|function| {
            declared_name(&function.name.name) == wanted
                && package_of(sources, function.span) == package
                && sources.file(function.span.file).generated_for().is_none()
        });
        let Some(found) = found else {
            refuse(
                sources,
                sink,
                format!("`@{name}` writes the body of `{wanted}`, which does not exist"),
                "a `program` block writes the body of functions of its own package",
                "declare the function in the package of the decorator, with the body that it has when nothing writes it",
            );
            return None;
        };
        // A package that is already compiled can only give a shared function.
        let of_package = (sources.file(own).authority())
            .is_some_and(|package| package != APPLICATION_REQUESTER && package != "local");
        if of_package && !program.functions[found].shared {
            refuse(
                sources,
                sink,
                format!("`@{name}` writes the body of `{wanted}`, which is not `share`"),
                "a package can only write the body of a function that it shares",
                &format!("write `share fn {wanted}`"),
            );
            return None;
        }
        if attachments.guards(&program.functions[found]) {
            refuse(
                sources,
                sink,
                format!("`@{name}` writes the body of `{wanted}`, which other decorators change"),
                "the new body would leave out the rules of its parameters, or what runs around it",
                "put those decorators on a function that calls this one",
            );
            return None;
        }
        if let Some(other) = written_bodies.insert(program.functions[found].span, name.to_owned()) {
            refuse(
                sources,
                sink,
                format!("`@{name}` writes the body of `{wanted}`, which `@{other}` also writes"),
                "a function has one body",
                "write it in one place, with everything that it needs",
            );
            return None;
        }
        targets.push(found);
        written.push(&format!("fn {}(): Void {{\n", body_name(index)), own);
        written.code(&fields[1], own);
        written.push("\n}\n", own);
    }
    if let Some(wrong) = &written.wrong_name {
        refuse(
            sources,
            sink,
            format!("`@{name}` writes the name `{wrong}`, which is not valid"),
            "a name has letters, digits and `_`, and does not start with a digit",
            "use `program.new_name(text)` with letters to declare something",
        );
        return None;
    }

    written.declare_defaults();
    texts.push_str(&written.text);
    // Each file whose names the code uses has a copy of its own of the text.
    let file_name = format!("<code written by @{name}>");
    let text = SourceFile::new(file_name, std::mem::take(&mut written.text));
    let first = sources.add(text.clone());
    let mut readers = HashMap::new();
    // The library can do what no program can, such as calling the host.
    if !of_standard_library(sources, own)
        && (written.parts.iter()).any(|(_, origin)| of_standard_library(sources, origin.file))
    {
        refuse(
            sources,
            sink,
            format!("the code that `@{name}` writes cannot be added"),
            "part of it has the names of a file of the standard library",
            "write in the file of the decorator the code that uses the library",
        );
        return None;
    }
    // What the code does is done by the package of the decorator, so another one
    // cannot choose it: it would act in the name of this one.
    let authority = |file| match sources.file(file).authority() {
        None | Some(APPLICATION_REQUESTER) => "local",
        Some(package) => package,
    };
    let foreign = (written.blocks.iter())
        .map(|file| authority(*file))
        .filter(|author| *author != authority(own))
        .min();
    if let Some(author) = foreign {
        refuse(
            sources,
            sink,
            format!("the code that `@{name}` writes cannot be added"),
            &format!(
                "part of it is from a `code` block of `{author}`, and this package would answer for what it does"
            ),
            "write that code in the package of the decorator, and call a function of the other one",
        );
        return None;
    }
    if !are_defaults(sources, program, &written.defaults) {
        refuse(
            sources,
            sink,
            format!("the code that `@{name}` writes cannot be added"),
            "part of it says that it is a default value, and no parameter has it",
            "use the `default_value` that the program gives",
        );
        return None;
    }
    for (_, origin) in &written.parts {
        if !readers.contains_key(origin) {
            let writer = if origin.is_default { origin.file } else { own };
            let reader = text.reading_as(sources.file(origin.file), sources.file(writer));
            readers.insert(*origin, sources.add(reader));
        }
    }
    let mut found = DiagnosticSink::new();
    let mut tokens = zirk_lexer::tokenize(sources.file(first), &mut found);
    let mut names = zirk_parser::Renames::new();
    for token in &mut tokens {
        let file = readers[&written.origin_at(token.span.start)];
        token.span.file = file;
        match &mut token.kind {
            zirk_lexer::TokenKind::Identifier(name)
                if name.contains(zirk_parser::WRITTEN_DOLLAR) =>
            {
                names.insert(name.clone(), name.replace(zirk_parser::WRITTEN_DOLLAR, "$"));
            }
            zirk_lexer::TokenKind::InterpolatedStr(parts) => {
                for part in parts {
                    if let zirk_lexer::StrPart::Expr { text, span } = part {
                        span.file = file;
                        for word in text.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
                            if word.contains(zirk_parser::WRITTEN_DOLLAR) {
                                names.insert(
                                    word.to_owned(),
                                    word.replace(zirk_parser::WRITTEN_DOLLAR, "$"),
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let tokens = zirk_parser::expand_std_net_namespace(tokens);
    let mut code = zirk_parser::parse_renaming(sources.file(first), &tokens, &mut found, &names);
    let length = sources.file(first).text().len() as u32;
    for reader in readers.values() {
        register_expansion_origin(
            sources,
            origins,
            Span::in_file(*reader, 0, length),
            block.span,
            name,
            declaration.span,
            DecoratorTargetKind::Class,
            name,
            declaration.span,
            "Program",
            "program.write",
            0,
            format!("the `program` block of `@{name}` wrote this code"),
        );
    }
    if found.has_errors() {
        for diagnostic in found.diagnostics() {
            let mut diagnostic = diagnostic.clone();
            diagnostic.related.push(RelatedLocation {
                message: format!("the `program` block of `@{name}` wrote this code"),
                location: sources.location(block.span),
                snippet: Some(sources.file(block.span.file).snippet(block.span)),
            });
            sink.emit(diagnostic);
        }
        return None;
    }
    let refused = if !code.body.is_empty() {
        Some("statements outside of a function")
    } else if !code.decorator_syntax_spans.is_empty() || !code.decorator_declarations.is_empty() {
        Some("a decorator, and decorators already ran")
    } else if !code.imports.is_empty() || !code.uses.is_empty() {
        Some("an `import`, and the code already has the names of the file of its block")
    } else if code.package.is_some()
        || !code.modules.is_empty()
        || !code.module_reexports.is_empty()
        || !code.externs.is_empty()
    {
        Some("a package, a module or an external function")
    } else {
        None
    };
    if let Some(refused) = refused {
        refuse(
            sources,
            sink,
            format!("the code that `@{name}` writes cannot be added"),
            &format!("it has {refused}"),
            "write functions, classes, enums and contracts",
        );
        return None;
    }
    for index in 0..written.defaults.len() {
        let name = written.default_name(index);
        assert!(
            (code.functions.iter()).any(|function| function.name.name == name),
            "a default value is a function of its own"
        );
    }
    for (index, &target) in targets.iter().enumerate() {
        let name = body_name(index);
        let position = (code.functions.iter())
            .position(|function| function.name.name == name)
            .expect("the text declares it");
        program.functions[target].body = code.functions.remove(position).body;
    }
    for (origin, reader) in &readers {
        let imports = (program.imports.iter())
            .filter(|import| import.span.file == origin.file)
            .map(|import| crate::import_for_wrapper_file(import, *reader))
            .collect::<Vec<_>>();
        program.imports.extend(imports);
        let uses = (program.uses.iter())
            .filter(|item| item.span.file == origin.file)
            .map(|item| crate::use_for_wrapper_file(item, *reader))
            .collect::<Vec<_>>();
        program.uses.extend(uses);
    }
    program.enums.append(&mut code.enums);
    program.classes.append(&mut code.classes);
    program.contracts.append(&mut code.contracts);
    program.functions.append(&mut code.functions);
    program.json_requests.append(&mut code.json_requests);
    program.named_calls.append(&mut code.named_calls);
    program.data_options.append(&mut code.data_options);
    program.type_aliases.append(&mut code.type_aliases);
    Some(())
}

fn body_name(index: usize) -> String {
    format!("__zirk_internal_decorator_written_body_{index}")
}
