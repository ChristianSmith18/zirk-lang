//! Checks and lowers the decorator bodies a round runs all at once.
//!
//! Each body has to be checked with the whole program, so doing it once per
//! application made the time to compile grow with the number of decorators.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use zirk_ast::Program;
use zirk_diagnostics::{DiagnosticSink, SourceMap, Span};
use zirk_interpreter::{CompileTimeBudget, CompileTimeLimits};
use zirk_sema::{
    CheckedProgram, DecoratorApplicationGroup, ResolvedDecoratorApplication,
    check_for_decorator_expansion, check_for_decorator_expansion_with_globals_cancellable,
};

use crate::{
    PreparedCompileTimeCallable, SynthesizedCallable, decorator_execution_phases,
    decorator_target_metadata_input, erase_program_decorators, phase_reports,
    prepare_compile_time_callable, synthesize_decorator_callable,
};

/// The target, the application when it runs alone, the decorator and the phase.
type Key = (Span, Option<Span>, String, String);

fn key(
    group: &DecoratorApplicationGroup,
    application: Option<&ResolvedDecoratorApplication>,
    phase: &str,
) -> Key {
    (
        group.target_span,
        application.map(|application| application.application_span),
        group.decorator_name.clone(),
        phase.to_owned(),
    )
}

struct Request<'a> {
    key: Key,
    /// The application its metadata describes: the first one of a group.
    application: &'a ResolvedDecoratorApplication,
    callable: SynthesizedCallable,
}

/// The callables of a round. One that is missing has to be prepared alone,
/// which is also what reports why it is not valid.
#[derive(Default)]
pub(crate) struct PreparedTogether(HashMap<Key, PreparedCompileTimeCallable>);

impl PreparedTogether {
    pub(crate) fn take(
        &mut self,
        group: &DecoratorApplicationGroup,
        application: Option<&ResolvedDecoratorApplication>,
        phase: &str,
    ) -> Option<PreparedCompileTimeCallable> {
        self.0.remove(&key(group, application, phase))
    }
}

/// Prepares what a round is going to run. Returns `None` when it is cancelled.
pub(crate) fn prepare(
    sources: &mut SourceMap,
    program: &Program,
    resolved: &CheckedProgram,
    cancellation: &Option<Arc<AtomicBool>>,
    budget: &CompileTimeBudget,
) -> Option<PreparedTogether> {
    let mut waiting = requests(sources, program, resolved);
    let mut prepared = PreparedTogether::default();
    // One alone gains nothing here.
    while waiting.len() > 1 {
        let (batch, mut rest) = compatible(waiting);
        let mut joined = program.clone();
        erase_program_decorators(&mut joined);
        for request in &batch {
            for class in &request.callable.classes {
                if !joined.classes.contains(class) {
                    joined.classes.push(class.clone());
                }
            }
            for function in &request.callable.functions {
                if !joined.functions.contains(function) {
                    joined.functions.push(function.clone());
                }
            }
        }
        let roots = batch
            .iter()
            .map(|request| request.callable.entry.clone())
            .collect::<Vec<_>>();
        let part = crate::needed::reachable_from(&joined, &roots);
        let lowered = match lower(sources, &part, cancellation)? {
            Some(lowered) => Some(lowered),
            None => lower(sources, &joined, cancellation)?,
        };
        if let Some((module, checked)) = lowered {
            for request in batch {
                let Ok(mut callable) = prepare_compile_time_callable(
                    module.clone(),
                    &checked,
                    request.callable.entry,
                    CompileTimeLimits::default(),
                    budget.clone(),
                ) else {
                    continue;
                };
                callable.application_metadata = Some(decorator_target_metadata_input(
                    sources,
                    program,
                    request.application,
                ));
                prepared.0.insert(request.key, callable);
            }
        }
        waiting = std::mem::take(&mut rest);
    }
    Some(prepared)
}

/// The checked program and its lowered form, or nothing inside when it has an
/// error. Returns `None` when the work was cancelled.
#[allow(clippy::type_complexity)] // A cancelled run and a wrong program are different answers.
fn lower(
    sources: &mut SourceMap,
    program: &Program,
    cancellation: &Option<Arc<AtomicBool>>,
) -> Option<Option<(Arc<zirk_ir::Module>, CheckedProgram)>> {
    let mut sink = DiagnosticSink::new();
    let checked = match cancellation {
        Some(cancellation) => check_for_decorator_expansion_with_globals_cancellable(
            sources,
            program,
            &[],
            cancellation.clone(),
            &mut sink,
        )?,
        None => check_for_decorator_expansion(sources, program, &mut sink),
    };
    if sink.has_errors() {
        return Some(None);
    }
    let module = Arc::new(zirk_ir::lower(program, &checked));
    Some(Some((module, checked)))
}

fn requests<'a>(
    sources: &SourceMap,
    program: &Program,
    resolved: &'a CheckedProgram,
) -> Vec<Request<'a>> {
    let mut requests = Vec::new();
    for group in &resolved.decorator_application_groups {
        let Some(declaration) = program
            .decorator_declarations
            .iter()
            .find(|declaration| declaration.name.name == group.decorator_name)
        else {
            continue;
        };
        let Some(target) = declaration
            .targets
            .iter()
            .find(|target| target.kind == group.target_kind)
        else {
            continue;
        };
        for phase in decorator_execution_phases(target) {
            if phase_reports(sources, program, declaration, target, group, phase).is_ok() {
                continue;
            }
            let applications = if declaration.repeatable {
                &group.applications[..group.applications.len().min(1)]
            } else {
                &group.applications[..]
            };
            for application in applications {
                let whole = declaration.repeatable.then_some(group);
                if let Ok(callable) = synthesize_decorator_callable(
                    sources,
                    program,
                    &group.decorator_name,
                    group.target_kind,
                    Some(application),
                    whole,
                    Some(phase),
                ) {
                    let alone = whole.is_none().then_some(application);
                    requests.push(Request {
                        key: key(group, alone, phase),
                        application,
                        callable,
                    });
                }
            }
        }
    }
    requests
}

/// Separates the requests that can share a program from those that declare
/// something else under a name the others already use, such as the body of a
/// decorator in another phase.
fn compatible(requests: Vec<Request<'_>>) -> (Vec<Request<'_>>, Vec<Request<'_>>) {
    let mut batch: Vec<Request<'_>> = Vec::new();
    let mut rest = Vec::new();
    for request in requests {
        let clashes = batch.iter().any(|other| {
            other.callable.entry == request.callable.entry
                || other.callable.classes.iter().any(|class| {
                    request
                        .callable
                        .classes
                        .iter()
                        .any(|own| own.name.name == class.name.name && own != class)
                })
                || other.callable.functions.iter().any(|function| {
                    request
                        .callable
                        .functions
                        .iter()
                        .any(|own| own.name.name == function.name.name && own != function)
                })
        });
        if clashes {
            rest.push(request);
        } else {
            batch.push(request);
        }
    }
    (batch, rest)
}
