//! Checks and lowers the decorator bodies a round runs all at once.
//!
//! Each body has to be checked with the whole program, so doing it once per
//! application made the time to compile grow with the number of decorators.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use zirk_ast::{ClassDecl, FnDecl, Program};
use zirk_diagnostics::{DiagnosticSink, SourceMap, Span};
use zirk_interpreter::{CompileTimeBudget, CompileTimeIntrinsicEvent, CompileTimeLimits};
use zirk_sema::{
    CheckedProgram, DecoratorApplicationGroup, ResolvedDecoratorApplication,
    check_to_run_at_compile_time,
};

use crate::cache::{DecoratorExpansionCache, slot_from_parts};
use crate::{
    PreparedCompileTimeCallable, SynthesizedCallable, decorator_cache_slot,
    decorator_execution_phases, decorator_target_metadata_input, erase_program_decorators,
    phase_reports, prepare_compile_time_callables, synthesize_decorator_callable,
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
    /// All those that it receives.
    applications: &'a [ResolvedDecoratorApplication],
    callable: SynthesizedCallable,
}

/// The callables of a round. One that is missing has to be prepared alone,
/// which is also what reports why it is not valid.
#[derive(Default)]
pub(crate) struct PreparedTogether {
    callables: HashMap<Key, PreparedCompileTimeCallable>,
    known: HashMap<Key, Vec<CompileTimeIntrinsicEvent>>,
    slots: HashMap<Key, String>,
    /// The key of what each one does, for the cache to know it another time.
    keys: HashMap<Key, String>,
    /// Under that key, the one that its result has in the cache. Those of the
    /// last time, and those of this one.
    before: BTreeMap<String, String>,
    now: BTreeMap<String, String>,
}

impl PreparedTogether {
    /// What the cache has of this one, which was not prepared.
    pub(crate) fn take_known(
        &mut self,
        group: &DecoratorApplicationGroup,
        application: Option<&ResolvedDecoratorApplication>,
        phase: &str,
    ) -> Option<Vec<CompileTimeIntrinsicEvent>> {
        self.known.remove(&key(group, application, phase))
    }

    /// Where the cache has the result of this one.
    pub(crate) fn slot(
        &self,
        group: &DecoratorApplicationGroup,
        application: Option<&ResolvedDecoratorApplication>,
        phase: &str,
    ) -> Option<String> {
        self.slots.get(&key(group, application, phase)).cloned()
    }

    /// Notes under what key the cache has the result of this one.
    pub(crate) fn has_result(
        &mut self,
        group: &DecoratorApplicationGroup,
        application: Option<&ResolvedDecoratorApplication>,
        phase: &str,
        result: String,
    ) {
        if let Some(key) = self.keys.get(&key(group, application, phase)) {
            self.now.insert(key.clone(), result);
        }
    }

    /// Keeps what is known for another time.
    pub(crate) fn keep(self, cache: &mut DecoratorExpansionCache, round: usize) {
        if self.now != self.before {
            cache.keep(&slot(round), KNOWN, &self.now);
        }
    }

    pub(crate) fn take(
        &mut self,
        group: &DecoratorApplicationGroup,
        application: Option<&ResolvedDecoratorApplication>,
        phase: &str,
    ) -> Option<PreparedCompileTimeCallable> {
        self.callables.remove(&key(group, application, phase))
    }
}

const KNOWN: &str = "results";

fn slot(round: usize) -> String {
    format!("known results of round {round}")
}

/// Prepares what a round is going to run, without what the cache has. Returns
/// `None` when it is cancelled.
pub(crate) fn prepare(
    sources: &mut SourceMap,
    program: &Program,
    resolved: &CheckedProgram,
    globals: &[zirk_sema::ProjectGlobalSpec],
    cache: Option<(&mut DecoratorExpansionCache, usize)>,
    cancellation: &Option<Arc<AtomicBool>>,
    budget: &CompileTimeBudget,
) -> Option<PreparedTogether> {
    let mut waiting = requests(sources, program, resolved);
    let mut prepared = PreparedTogether::default();
    if let Some((cache, round)) = cache {
        prepared.before = cache.kept(&slot(round), KNOWN).unwrap_or_default();
        let mut dependencies = crate::needed::Dependencies::new(sources, program, globals);
        let mut alike = HashMap::<String, usize>::new();
        waiting.retain(|request| {
            let Request {
                key,
                callable,
                applications,
                ..
            } = request;
            // Two methods with the same name have each its own.
            let named = decorator_cache_slot(sources, request.application, &key.3, cache);
            let index = alike.entry(named.clone()).or_default();
            let slot = slot_from_parts(&[named, index.to_string()]);
            *index += 1;
            prepared.slots.insert(key.clone(), slot.clone());
            let metadata = decorator_target_metadata_input(sources, program, request.application);
            let input = format!("{}:{}:{applications:?}:{metadata:?}", callable.entry, key.3);
            let own = (&callable.classes, &callable.functions);
            let Some(of_what_it_does) =
                (dependencies.as_mut()).and_then(|known| known.key_of(&own, &input))
            else {
                return true;
            };
            let result = prepared.before.get(&of_what_it_does);
            let known = result
                .and_then(|result| Some((result.clone(), cache.read(&slot, result, sources)?)));
            prepared.keys.insert(key.clone(), of_what_it_does.clone());
            if let Some((result, events)) = known {
                prepared.now.insert(of_what_it_does, result);
                prepared.known.insert(key.clone(), events);
                return false;
            }
            true
        });
        if !waiting.is_empty() {
            crate::program_blocks::read_code_early(sources, program, cache);
        }
    }
    while !waiting.is_empty() {
        let mut batch = Batch::default();
        waiting = waiting
            .into_iter()
            .filter_map(|request| batch.add(request))
            .collect();
        let (classes, functions) = (batch.classes.clone(), batch.functions.clone());
        let part = crate::needed::reachable_from(program, classes, functions);
        let lowered = match lower(sources, &part, cancellation)? {
            Some(lowered) => Some(lowered),
            None => {
                let mut joined = program.clone();
                erase_program_decorators(&mut joined);
                joined.classes.append(&mut batch.classes);
                joined.functions.append(&mut batch.functions);
                lower(sources, &joined, cancellation)?
            }
        };
        if let Some((module, checked)) = lowered {
            let callables = prepare_compile_time_callables(
                &module,
                &checked,
                &batch.roots,
                CompileTimeLimits::default(),
                budget,
            );
            for ((key, application), callable) in batch.requests.into_iter().zip(callables) {
                let Ok(mut callable) = callable else {
                    continue;
                };
                callable.application_metadata = Some(decorator_target_metadata_input(
                    sources,
                    program,
                    application,
                ));
                prepared.callables.insert(key, callable);
            }
        }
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
    let cancellation = cancellation.clone().unwrap_or_default();
    let checked = check_to_run_at_compile_time(sources, program, &[], cancellation, &mut sink)?;
    if sink.has_errors() {
        return Some(None);
    }
    let module = Arc::new(crate::program_blocks::lower_with_code(program, &checked));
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
                        applications: if declaration.repeatable {
                            &group.applications
                        } else {
                            std::slice::from_ref(application)
                        },
                        callable,
                    });
                }
            }
        }
    }
    requests
}

/// Requests that share a program, and what they declare in it. Most declare the
/// same body, so each declaration is kept once.
#[derive(Default)]
struct Batch<'a> {
    /// In the order of `roots`, the entry of each one.
    requests: Vec<(Key, &'a ResolvedDecoratorApplication)>,
    roots: Vec<String>,
    classes: Vec<ClassDecl>,
    functions: Vec<FnDecl>,
    /// Where each declaration is, by its name.
    class_places: HashMap<String, usize>,
    function_places: HashMap<String, usize>,
}

impl<'a> Batch<'a> {
    /// Gives the request back when it declares something else under a name
    /// that is already used, such as the body of a decorator in another phase.
    fn add(&mut self, request: Request<'a>) -> Option<Request<'a>> {
        let callable = &request.callable;
        let clashes = callable.classes.iter().any(|class| {
            self.class_places
                .get(&class.name.name)
                .is_some_and(|&place| self.classes[place] != *class)
        }) || callable.functions.iter().any(|function| {
            function.name.name == callable.entry
                && self.function_places.contains_key(&callable.entry)
                || self
                    .function_places
                    .get(&function.name.name)
                    .is_some_and(|&place| self.functions[place] != *function)
        });
        if clashes {
            return Some(request);
        }
        for class in request.callable.classes {
            if !self.class_places.contains_key(&class.name.name) {
                self.class_places
                    .insert(class.name.name.clone(), self.classes.len());
                self.classes.push(class);
            }
        }
        for function in request.callable.functions {
            if !self.function_places.contains_key(&function.name.name) {
                self.function_places
                    .insert(function.name.name.clone(), self.functions.len());
                self.functions.push(function);
            }
        }
        self.roots.push(request.callable.entry);
        self.requests.push((request.key, request.application));
        None
    }
}
