//! Compile-time decorator expansion shared by native and browser frontends.
//!
//! This crate is intentionally above semantic analysis, portable IR, and the
//! interpreter in the dependency graph. It coordinates those existing stages
//! without making lower-level compiler crates depend on the expansion driver.

#![forbid(unsafe_code)]

mod cache;
mod data_options;
mod failures;
mod field_initializers;
mod framework_metadata;
mod member_decorators;
mod needed;
mod program_blocks;
mod program_info;
mod together;
mod wrapper_body;
mod wrapper_spans;
mod written_rule;
pub use cache::DecoratorCacheStats;
pub use framework_metadata::{
    DeclarationIdentity, DeclarationReference, FRAMEWORK_METADATA_SCHEMA_VERSION,
    FrameworkDescriptor, FrameworkMetadata, HttpMethod, MetadataError, ProviderConstructionStep,
    ProviderDependency, ProviderDescriptor, ProviderGraphError, ProviderGraphOverlay,
    ProviderOverlayError, ProviderPlan, ProviderQualifier, ProviderScope, ProviderToken,
    ResolvedProviderDependency, RouteDescriptor, RouteParameterBinding, RouteParameterDescriptor,
    RouteValidator, framework_metadata_record_fields, framework_metadata_record_schema,
    framework_metadata_schema_record_type, parse_route_validator, resolve_provider_graph,
    resolve_provider_graph_with_overlay,
};
pub use needed::leave_out_unused;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use zirk_ast::*;
use zirk_diagnostics::{
    Code, Diagnostic, DiagnosticSink, FileId, Severity, SourceFile, SourceMap, Span,
};
use zirk_interpreter::{
    CapabilityFailure, CompileTimeBudget, CompileTimeExecution, CompileTimeExecutor,
    CompileTimeIntrinsicEvent, CompileTimeLimits, ExecutionResult,
};
pub use zirk_interpreter::{CompileTimeInput, Value};
use zirk_sema::{
    CheckedProgram, ProjectGlobalSpec, check_declarations, check_for_decorator_expansion,
    check_for_decorator_expansion_with_globals,
    check_for_decorator_expansion_with_globals_cancellable, check_with_globals,
    check_with_globals_cancellable,
};

/// The HTTP methods a route can declare.
pub const ROUTE_METHODS: [&str; 8] = [
    "GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "HEAD", "QUERY",
];

/// How many starts a file of generated places has.
const GENERATED_PLACES: u32 = 1 << 16;

const MAX_EXPANSION_ROUNDS: usize = 3;
const MAX_RUNTIME_WRAPPER_LAYERS: usize = 3;
const MAX_GENERATED_NODES_PER_EXPANSION: usize = 10_000;
const MAX_GENERATED_BYTES_PER_EXPANSION: usize = 4 * 1024 * 1024;
const MAX_GENERATED_NODES_PER_COMPILATION: usize = 100_000;
const MAX_GENERATED_BYTES_PER_COMPILATION: usize = 32 * 1024 * 1024;
const GENERATED_NODE_OVERHEAD_BYTES: usize = 8;
const GENERATED_SCALAR_BYTES: usize = 16;
const MAX_WRAPPER_AGGREGATE_DEPTH: usize = 16;
const MAX_WRAPPER_AGGREGATE_ELEMENTS: usize = 4_096;
const MAX_WRAPPER_AGGREGATE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy)]
struct ExpansionLimits {
    rounds: usize,
    nodes_per_expansion: usize,
    bytes_per_expansion: usize,
    nodes_per_compilation: usize,
    bytes_per_compilation: usize,
}

impl Default for ExpansionLimits {
    fn default() -> Self {
        Self {
            rounds: MAX_EXPANSION_ROUNDS,
            nodes_per_expansion: MAX_GENERATED_NODES_PER_EXPANSION,
            bytes_per_expansion: MAX_GENERATED_BYTES_PER_EXPANSION,
            nodes_per_compilation: MAX_GENERATED_NODES_PER_COMPILATION,
            bytes_per_compilation: MAX_GENERATED_BYTES_PER_COMPILATION,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpansionLimitFailure {
    Rounds { limit: usize },
    GeneratedNodes { limit: usize },
    GeneratedBytes { limit: usize },
}

#[derive(Debug)]
struct ExpansionBudget {
    limits: ExpansionLimits,
    rounds: usize,
    generated_nodes: usize,
    generated_bytes: usize,
}

#[derive(Debug, Clone)]
struct StagedGeneratedMember {
    target_span: Span,
    target_name: String,
    decorator_name: String,
    application_span: Span,
    member: FieldDecl,
}

#[derive(Debug, Clone)]
struct StagedGeneratedMethod {
    target_span: Span,
    target_name: String,
    decorator_name: String,
    application_span: Span,
    name: String,
    helper_name: String,
    visibility: Visibility,
    intrinsic_span: Span,
}

#[derive(Debug, Clone)]
struct StagedGeneratedContract {
    target_span: Span,
    target_name: String,
    decorator_name: String,
    application_span: Span,
    contract: TypeRef,
}

#[derive(Debug, Clone)]
struct StagedRegistryEntry {
    target_span: Span,
    target_name: String,
    decorator_name: String,
    application_span: Span,
    registry_name: String,
    element_type: String,
    value: CompileTimeInput,
    intrinsic_span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GeneratedValidationRule {
    NonEmptyString,
    MinimumStringLength(usize),
    MaximumStringLength(usize),
    MinimumNumeric(NumericBound),
    MaximumNumeric(NumericBound),
    /// A rule of `std.data::validate`.
    That(WrittenRule),
}

/// A rule whose condition the standard library wrote as source, where `$value`
/// is the value.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WrittenRule {
    /// The values it accepts, such as `text` or `text|collection`.
    kinds: String,
    condition: String,
    requirement: String,
    /// Whether it checks each element instead of the whole value.
    each: bool,
    /// The kinds of its values, such as `integer`.
    values: Vec<&'static str>,
    /// The class that checks the value instead of a condition: its package and
    /// its name, and then the name that the program knows it by.
    class: Option<(String, String)>,
    /// Whether the decorator has its own message.
    has_message: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NumericBound {
    Integer(i128),
    Float { text: String, suffix: String },
    Decimal(String),
}

impl GeneratedValidationRule {
    /// What the rule asks of a value, without the value.
    fn requirement(&self) -> String {
        let characters = |count: usize| match count {
            1 => "1 character".to_owned(),
            count => format!("{count} characters"),
        };
        match self {
            Self::NonEmptyString => "must not be empty".to_owned(),
            Self::MinimumStringLength(minimum) => {
                format!("must have at least {}", characters(*minimum))
            }
            Self::MaximumStringLength(maximum) => {
                format!("must have at most {}", characters(*maximum))
            }
            Self::MinimumNumeric(bound) => {
                format!("must be at least {}", numeric_bound_text(bound))
            }
            Self::MaximumNumeric(bound) => {
                format!("must be at most {}", numeric_bound_text(bound))
            }
            Self::That(rule) => rule.requirement.clone(),
        }
    }
}

/// How the names of [`parameter_rules_name`] start.
const PARAMETER_RULES: &str = "__zirk_internal_decorator_rules_";

/// The name of the function that only runs the rules of the parameters of the
/// route handler `handler`, the one at `span` of `all`, which are the functions
/// of the program or the methods of its class. A route with steps around the
/// call runs it before them.
///
/// Several can have the same name, so it has the place among them, and not a
/// position, which a change of the text before it would move.
pub fn parameter_rules_name<'a>(
    handler: &str,
    span: Span,
    all: impl Iterator<Item = (&'a str, Span)>,
) -> String {
    let before = all
        .filter(|(name, _)| *name == handler)
        .take_while(|(_, one)| *one != span)
        .count();
    format!("{PARAMETER_RULES}{handler}_{before}")
}

/// The handlers of the routes, in a program with steps around a call. The
/// application of a module can add them while it runs.
fn handlers_with_steps(emissions: &[TargetMetadataEmission]) -> Vec<Span> {
    let has_steps = emissions.iter().any(|emission| {
        emission.schema == "route_group"
            || emission.schema == "route_step"
                && metadata_string_field(emission, "stage") == Some("around")
    });
    (emissions.iter())
        .filter(|emission| has_steps && emission.schema == "route")
        .map(|emission| emission.target_span)
        .collect()
}

/// How a `ParameterError` names the parameter that it is about.
pub fn parameter_place(name: &str, start: u32) -> String {
    format!("{name}@{start}")
}

#[derive(Debug, Clone)]
struct StagedGeneratedValidator {
    target_span: Span,
    target_kind: DecoratorTargetKind,
    target_name: String,
    decorator_name: String,
    application_span: Span,
    rule: GeneratedValidationRule,
    /// What reports a failure, when the program uses `std.data`.
    issues: Option<Arc<IssueClasses>>,
    /// The declared type of the value.
    ty: Option<TypeRef>,
}

impl StagedGeneratedValidator {
    /// The error that a value which does not follow the rule throws.
    fn error(&self) -> &str {
        self.issues
            .as_ref()
            .map_or("InvalidArgumentError", |issues| {
                if self.is_on_parameter() {
                    issues.parameter_error.as_str()
                } else {
                    issues.error.as_str()
                }
            })
    }

    /// Whether the rule guards a field, which is checked at the end of the
    /// constructors and at every later assignment, or a parameter.
    fn is_on_field(&self) -> bool {
        self.target_kind == DecoratorTargetKind::Attribute
    }

    fn is_on_parameter(&self) -> bool {
        self.target_kind == DecoratorTargetKind::Parameter
    }
}

#[derive(Debug, Clone)]
struct StagedDecoratorApplication {
    target_span: Span,
    target_name: String,
    source_decorator_name: String,
    decorator_name: String,
    application_span: Span,
    intrinsic_span: Span,
}

#[derive(Debug, Clone)]
struct StagedGeneratedWrapper {
    target_span: Span,
    target_kind: DecoratorTargetKind,
    target_binding: String,
    target_name: String,
    decorator_name: String,
    application_span: Span,
    returns: Option<zirk_sema::Type>,
    returns_type_name: Option<String>,
    throws_types: Vec<TypeRef>,
    /// Compile-time decorator parameters bound as ordinary typed locals in
    /// this runtime layer. Each repeatable application owns its own values.
    parameter_bindings: Vec<(Param, Expr)>,
    /// Source decorator parameter names mapped to hygienic runtime locals.
    parameter_renames: HashMap<String, String>,
    arm: DecoratorArm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpansionOrigin {
    pub generated_file: String,
    pub generated_start: u32,
    pub generated_end: u32,
    pub application_span: Span,
    pub message: String,
    pub id: String,
    pub decorator_name: String,
    pub decorator_declaration: PortableSourceRange,
    pub application: PortableSourceRange,
    pub target_identity: String,
    pub target_kind: String,
    pub target_name: String,
    pub phase: String,
    pub operation: String,
    pub generated_range: PortableSourceRange,
    pub original_range: PortableSourceRange,
    pub expansion_round: u32,
    pub parent: Option<String>,
}

/// Detached metadata emitted by one decorator application for exactly one
/// decorated declaration. Graph aggregation is intentionally a later phase.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetMetadataEmission {
    pub schema: String,
    pub record_type: String,
    pub value: CompileTimeInput,
    pub target_metadata: CompileTimeInput,
    pub target_reference: DeclarationReference,
    pub target_kind: DecoratorTargetKind,
    pub target_name: String,
    pub target_span: Span,
    /// The exact intrinsic call site, used to retain one emission when the
    /// coordinator revisits the same application in a later expansion round.
    pub intrinsic_span: Span,
    pub decorator_name: String,
    pub application_span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortableSourceRange {
    pub file: String,
    pub start: u32,
    pub end: u32,
}

impl Default for ExpansionBudget {
    fn default() -> Self {
        Self::new(ExpansionLimits::default())
    }
}

impl ExpansionBudget {
    fn new(limits: ExpansionLimits) -> Self {
        Self {
            limits,
            rounds: 0,
            generated_nodes: 0,
            generated_bytes: 0,
        }
    }

    fn begin_round(&mut self) -> Result<(), ExpansionLimitFailure> {
        if self.rounds >= self.limits.rounds {
            return Err(ExpansionLimitFailure::Rounds {
                limit: self.limits.rounds,
            });
        }
        self.rounds += 1;
        Ok(())
    }

    /// Reserves one complete application's detached generated descriptors.
    /// The budget is updated only after the complete group fits both its local
    /// and whole-compilation bounds, so an overflow never stages a prefix.
    fn stage_generated_output(
        &mut self,
        events: &[CompileTimeIntrinsicEvent],
        program: Option<&Program>,
    ) -> Result<(), ExpansionLimitFailure> {
        let mut expansion_nodes = 0usize;
        let mut expansion_bytes = 0usize;
        for event in events.iter().filter(|event| {
            event.operation.starts_with("builder.") || event.operation.starts_with("wrapper.")
        }) {
            // Account for the event and its detached descriptor tree, plus
            // the typed AST nodes created by supported operations. These are
            // canonical budget units, not `size_of` values, so the same
            // source reaches the same limit on 32-bit and 64-bit hosts.
            let mut materialized_nodes: usize = match event.operation.as_str() {
                "builder.add_member"
                | "builder.add_method"
                | "builder.add_registry_entry"
                | "builder.emit_metadata" => 3,
                "builder.initialize_field" => 12,
                "builder.apply_to_target" => 1,
                "builder.require_nonempty"
                | "builder.require_min_length"
                | "builder.require_max_length"
                | "builder.require_at_least"
                | "builder.require_at_most" => 12,
                "builder.require_that" | "builder.validate_with" => 32,
                _ => 0,
            };
            let copied_helper_bytes = if event.operation == "builder.add_method" {
                event
                    .arguments
                    .first()
                    .and_then(|argument| match argument {
                        CompileTimeInput::TypedRecord { fields, .. } => {
                            descriptor_string_field(fields, "function_name")
                        }
                        _ => None,
                    })
                    .and_then(|helper_name| {
                        program?
                            .functions
                            .iter()
                            .find(|function| function.name.name == helper_name)
                    })
                    .and_then(|helper| helper.span.end.checked_sub(helper.span.start))
                    .map_or(0, |length| length as usize)
            } else {
                0
            };
            // A generated method copies its helper body and signature. Source
            // span length is a conservative host-independent upper bound for
            // cloned syntax nodes and the corresponding source bytes.
            materialized_nodes = materialized_nodes.checked_add(copied_helper_bytes).ok_or(
                ExpansionLimitFailure::GeneratedNodes {
                    limit: self.limits.nodes_per_expansion,
                },
            )?;
            let materialized_bytes = materialized_nodes
                .checked_mul(GENERATED_NODE_OVERHEAD_BYTES)
                .and_then(|bytes| bytes.checked_add(copied_helper_bytes))
                .ok_or(ExpansionLimitFailure::GeneratedBytes {
                    limit: self.limits.bytes_per_expansion,
                })?;
            expansion_nodes = expansion_nodes
                .checked_add(1)
                .and_then(|nodes| nodes.checked_add(materialized_nodes))
                .and_then(|nodes| {
                    event.arguments.iter().try_fold(nodes, |nodes, argument| {
                        nodes.checked_add(input_node_count(argument)?)
                    })
                })
                .ok_or(ExpansionLimitFailure::GeneratedNodes {
                    limit: self.limits.nodes_per_expansion,
                })?;
            expansion_bytes = expansion_bytes
                .checked_add(event.operation.len())
                .and_then(|bytes| bytes.checked_add(2 * GENERATED_NODE_OVERHEAD_BYTES))
                .and_then(|bytes| bytes.checked_add(materialized_bytes))
                .and_then(|bytes| {
                    event.arguments.iter().try_fold(bytes, |bytes, argument| {
                        bytes.checked_add(input_byte_count(argument)?)
                    })
                })
                .ok_or(ExpansionLimitFailure::GeneratedBytes {
                    limit: self.limits.bytes_per_expansion,
                })?;
        }
        if expansion_nodes > self.limits.nodes_per_expansion {
            return Err(ExpansionLimitFailure::GeneratedNodes {
                limit: self.limits.nodes_per_expansion,
            });
        }
        if expansion_bytes > self.limits.bytes_per_expansion {
            return Err(ExpansionLimitFailure::GeneratedBytes {
                limit: self.limits.bytes_per_expansion,
            });
        }
        let Some(total_nodes) = self.generated_nodes.checked_add(expansion_nodes) else {
            return Err(ExpansionLimitFailure::GeneratedNodes {
                limit: self.limits.nodes_per_compilation,
            });
        };
        let Some(total_bytes) = self.generated_bytes.checked_add(expansion_bytes) else {
            return Err(ExpansionLimitFailure::GeneratedBytes {
                limit: self.limits.bytes_per_compilation,
            });
        };
        if total_nodes > self.limits.nodes_per_compilation {
            return Err(ExpansionLimitFailure::GeneratedNodes {
                limit: self.limits.nodes_per_compilation,
            });
        }
        if total_bytes > self.limits.bytes_per_compilation {
            return Err(ExpansionLimitFailure::GeneratedBytes {
                limit: self.limits.bytes_per_compilation,
            });
        }
        self.generated_nodes = total_nodes;
        self.generated_bytes = total_bytes;
        Ok(())
    }

    /// Reserves every synthesized wrapper layer as one transaction. Source
    /// bytes are used as a conservative node upper bound: each source AST
    /// node consumes at least one byte, while generated bindings and lambda
    /// shells receive explicit units of their own.
    fn stage_wrapper_output(
        &mut self,
        sources: &SourceMap,
        wrappers: &[StagedGeneratedWrapper],
    ) -> Result<(), ExpansionLimitFailure> {
        let mut expansion_nodes = 0usize;
        let mut expansion_bytes = 0usize;
        for wrapper in wrappers {
            let source = sources.file(wrapper.arm.span.file).text();
            let start = (wrapper.arm.span.start as usize).min(source.len());
            let end = (wrapper.arm.span.end as usize).min(source.len());
            let arm_bytes = end.saturating_sub(start);
            let binding_bytes =
                wrapper
                    .parameter_bindings
                    .iter()
                    .try_fold(0usize, |bytes, (parameter, value)| {
                        bytes
                            .checked_add(parameter.name.name.len())
                            .and_then(|bytes| bytes.checked_add(parameter.ty.name.len()))
                            .and_then(|bytes| bytes.checked_add(wrapper_literal_size(value)))
                    });
            let Some(binding_bytes) = binding_bytes else {
                return Err(ExpansionLimitFailure::GeneratedBytes {
                    limit: self.limits.bytes_per_expansion,
                });
            };
            expansion_nodes = expansion_nodes
                .checked_add(arm_bytes)
                .and_then(|nodes| nodes.checked_add(wrapper.parameter_bindings.len()))
                .and_then(|nodes| nodes.checked_add(1))
                .ok_or(ExpansionLimitFailure::GeneratedNodes {
                    limit: self.limits.nodes_per_expansion,
                })?;
            expansion_bytes = expansion_bytes
                .checked_add(arm_bytes)
                .and_then(|bytes| bytes.checked_add(binding_bytes))
                .and_then(|bytes| bytes.checked_add(GENERATED_NODE_OVERHEAD_BYTES))
                .ok_or(ExpansionLimitFailure::GeneratedBytes {
                    limit: self.limits.bytes_per_expansion,
                })?;
        }
        if expansion_nodes > self.limits.nodes_per_expansion {
            return Err(ExpansionLimitFailure::GeneratedNodes {
                limit: self.limits.nodes_per_expansion,
            });
        }
        if expansion_bytes > self.limits.bytes_per_expansion {
            return Err(ExpansionLimitFailure::GeneratedBytes {
                limit: self.limits.bytes_per_expansion,
            });
        }
        let total_nodes = self.generated_nodes.checked_add(expansion_nodes).ok_or(
            ExpansionLimitFailure::GeneratedNodes {
                limit: self.limits.nodes_per_compilation,
            },
        )?;
        let total_bytes = self.generated_bytes.checked_add(expansion_bytes).ok_or(
            ExpansionLimitFailure::GeneratedBytes {
                limit: self.limits.bytes_per_compilation,
            },
        )?;
        if total_nodes > self.limits.nodes_per_compilation {
            return Err(ExpansionLimitFailure::GeneratedNodes {
                limit: self.limits.nodes_per_compilation,
            });
        }
        if total_bytes > self.limits.bytes_per_compilation {
            return Err(ExpansionLimitFailure::GeneratedBytes {
                limit: self.limits.bytes_per_compilation,
            });
        }
        self.generated_nodes = total_nodes;
        self.generated_bytes = total_bytes;
        Ok(())
    }
}

fn wrapper_literal_size(expression: &Expr) -> usize {
    match expression {
        Expr::Int(_) | Expr::Duration(_) => GENERATED_SCALAR_BYTES,
        Expr::Char(value) => value.value.len() + GENERATED_NODE_OVERHEAD_BYTES,
        Expr::Str(value) => value.value.len() + GENERATED_NODE_OVERHEAD_BYTES,
        Expr::Bool(_) | Expr::Null(_) => GENERATED_SCALAR_BYTES,
        _ => GENERATED_SCALAR_BYTES,
    }
}

fn input_node_count(input: &CompileTimeInput) -> Option<usize> {
    let children = match input {
        CompileTimeInput::Sequence(values)
        | CompileTimeInput::Record(values)
        | CompileTimeInput::Variant { fields: values, .. } => values.as_slice(),
        CompileTimeInput::TypedRecord { fields, .. } => {
            let mut count = 1usize;
            for (_, value) in fields {
                count = count.checked_add(input_node_count(value)?)?;
            }
            return Some(count);
        }
        CompileTimeInput::Value(_) | CompileTimeInput::String(_) => return Some(1),
    };
    children.iter().try_fold(1usize, |count, child| {
        count.checked_add(input_node_count(child)?)
    })
}

fn input_byte_count(input: &CompileTimeInput) -> Option<usize> {
    match input {
        CompileTimeInput::Value(_) => Some(GENERATED_SCALAR_BYTES),
        CompileTimeInput::String(value) => value.len().checked_add(GENERATED_NODE_OVERHEAD_BYTES),
        CompileTimeInput::Sequence(values)
        | CompileTimeInput::Record(values)
        | CompileTimeInput::Variant { fields: values, .. } => values
            .iter()
            .try_fold(GENERATED_NODE_OVERHEAD_BYTES, |bytes, value| {
                bytes.checked_add(input_byte_count(value)?)
            }),
        CompileTimeInput::TypedRecord {
            type_name, fields, ..
        } => fields.iter().try_fold(
            type_name
                .len()
                .checked_add(2 * GENERATED_NODE_OVERHEAD_BYTES)?,
            |bytes, (name, value)| {
                bytes
                    .checked_add(name.len())?
                    .checked_add(GENERATED_NODE_OVERHEAD_BYTES)?
                    .checked_add(input_byte_count(value)?)
            },
        ),
    }
}

/// Coordinator output. `resolved` retains the typed source applications for
/// tooling; `checked` describes only the erased runtime program.
#[derive(Debug, Clone)]
pub struct ExpansionResult {
    pub program: Program,
    pub checked: CheckedProgram,
    pub resolved: CheckedProgram,
    pub cache_stats: DecoratorCacheStats,
    /// Generated-code to application mappings, including later-round parents.
    pub origins: Vec<ExpansionOrigin>,
    /// Typed, target-local metadata records for compiler-owned aggregation.
    pub framework_metadata: Vec<TargetMetadataEmission>,
    /// The functions and classes that decorators may run. Only told when the
    /// bodies are left for the end.
    pub used_by_decorators: Vec<Span>,
    /// The names of the fields that have a rule. What was generated depends on
    /// every body that writes one of them.
    pub fields_with_rules: Vec<String>,
    /// The parameter that each statement with rules checks. Those statements
    /// are before the ones that were written in the body.
    pub rules_of_parameters: Vec<Span>,
    /// The declarations that `program` blocks used. Their bodies were checked
    /// with the block.
    pub used_by_blocks: Vec<Span>,
}

/// Source identity retained for a verified compile-time helper dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileTimeFunctionIdentity {
    pub name: String,
    pub span: Span,
}

/// Verified IR and the complete statically reachable helper identity set for
/// one compile-time callable.
pub struct PreparedCompileTimeCallable {
    executor: CompileTimeExecutor,
    entry: String,
    helper_dependencies: Vec<CompileTimeFunctionIdentity>,
    application_metadata: Option<CompileTimeInput>,
    /// The class each name written as a `Class<T>` value stands for. The text
    /// of a decorator does not say it: an import or an alias does.
    class_values: HashMap<Span, String>,
}

fn default_compile_time_budget(
    limits: CompileTimeLimits,
    span: Option<Span>,
) -> Result<CompileTimeBudget, Vec<CapabilityFailure>> {
    CompileTimeBudget::new(limits.fuel, limits.allocations_bytes).map_err(|message| {
        vec![CapabilityFailure {
            code: "ZCT008".into(),
            message,
            span,
        }]
    })
}

impl PreparedCompileTimeCallable {
    pub fn entry(&self) -> &str {
        &self.entry
    }

    pub fn helper_dependencies(&self) -> &[CompileTimeFunctionIdentity] {
        &self.helper_dependencies
    }

    pub fn execute(&self, arguments: Vec<Value>) -> ExecutionResult {
        self.executor.execute(arguments)
    }

    pub fn execute_inputs(&self, arguments: Vec<CompileTimeInput>) -> ExecutionResult {
        self.executor.execute_inputs(arguments)
    }

    pub fn execute_inputs_with_intrinsics(
        &self,
        arguments: Vec<CompileTimeInput>,
    ) -> CompileTimeExecution {
        self.executor.execute_inputs_with_intrinsics(arguments)
    }

    pub fn execute_inputs_cancellable(
        &self,
        arguments: Vec<CompileTimeInput>,
        cancellation: Arc<AtomicBool>,
    ) -> ExecutionResult {
        self.executor
            .execute_inputs_cancellable(arguments, cancellation)
    }

    pub fn execute_inputs_with_intrinsics_cancellable(
        &self,
        arguments: Vec<CompileTimeInput>,
        cancellation: Arc<AtomicBool>,
    ) -> CompileTimeExecution {
        self.executor
            .execute_inputs_with_intrinsics_cancellable(arguments, cancellation)
    }

    /// Executes a generated decorator application with only the immutable
    /// target metadata belonging to that application.
    pub fn execute_application(&self) -> ExecutionResult {
        self.execute_application_cancellable(Arc::new(AtomicBool::new(false)))
    }

    /// Executes one source-ordered repeatable group with its immutable
    /// application records materialized by the generated compile-time entry.
    pub fn execute_application_group(&self) -> ExecutionResult {
        self.execute_application()
    }

    pub fn execute_application_cancellable(
        &self,
        cancellation: Arc<AtomicBool>,
    ) -> ExecutionResult {
        let Some(metadata) = self.application_metadata.clone() else {
            return ExecutionResult::InternalFailure(zirk_interpreter::InternalFailure {
                message: "compile-time callable has no decorator application metadata".into(),
                span: None,
            });
        };
        self.execute_inputs_cancellable(vec![metadata], cancellation)
    }

    pub fn execute_application_with_intrinsics_cancellable(
        &self,
        cancellation: Arc<AtomicBool>,
    ) -> CompileTimeExecution {
        let Some(metadata) = self.application_metadata.clone() else {
            return CompileTimeExecution {
                result: ExecutionResult::InternalFailure(zirk_interpreter::InternalFailure {
                    message: "compile-time callable has no decorator application metadata".into(),
                    span: None,
                }),
                detached_result: None,
                intrinsics: Vec::new(),
            };
        };
        self.execute_inputs_with_intrinsics_cancellable(vec![metadata], cancellation)
    }
}

fn execute_cached_application(
    prepared: &PreparedCompileTimeCallable,
    cancellation: Arc<AtomicBool>,
    sources: &SourceMap,
    cache: &mut Option<cache::DecoratorExpansionCache>,
    slot: String,
    key: String,
) -> CompileTimeExecution {
    let Some(cache) = cache.as_mut().filter(|_| !slot.is_empty()) else {
        return prepared.execute_application_with_intrinsics_cancellable(cancellation);
    };
    if let Some(intrinsics) = cache.read(&slot, &key, sources) {
        return CompileTimeExecution::kept(intrinsics);
    }
    let execution = prepared.execute_application_with_intrinsics_cancellable(cancellation);
    if matches!(execution.result, ExecutionResult::Completed { .. }) {
        cache.record(slot, key, &execution.intrinsics, sources);
    } else {
        cache.note_execution();
    }
    execution
}

fn decorator_cache_slot(
    sources: &SourceMap,
    application: &zirk_sema::ResolvedDecoratorApplication,
    phase: &str,
    cache: &cache::DecoratorExpansionCache,
) -> String {
    cache::slot_from_parts(&[
        "zirk-decorator-cache-slot-v2".to_owned(),
        cache.project_identity().to_owned(),
        application.decorator_name.clone(),
        format!("{:?}", application.target_kind),
        application.target_name.clone(),
        source_name(sources, application.target_span).to_owned(),
        phase.to_owned(),
    ])
}

#[allow(clippy::too_many_arguments)] // Expansion diagnostics need source, target, phase, and event context.
fn register_execution_origins(
    sources: &SourceMap,
    origins: &mut Vec<ExpansionOrigin>,
    events: &[CompileTimeIntrinsicEvent],
    applications: &[zirk_sema::ResolvedDecoratorApplication],
    decorator_name: &str,
    target_kind: DecoratorTargetKind,
    target_name: &str,
    phase: &str,
    expansion_round: u32,
) {
    for event in events {
        for application in applications {
            register_expansion_origin(
                sources,
                origins,
                event.span,
                application.application_span,
                decorator_name,
                application.decorator_span,
                target_kind,
                target_name,
                application.target_span,
                phase,
                &event.operation,
                expansion_round,
                format!(
                    "generated by `@{decorator_name}` {phase} for {} `{target_name}`",
                    decorator_target_name(target_kind)
                ),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)] // Cache identity includes all independent inputs that affect generated output.
fn decorator_cache_key(
    sources: &SourceMap,
    program: &Program,
    globals: &[ProjectGlobalSpec],
    group: &zirk_sema::DecoratorApplicationGroup,
    target: &DecoratorTargetBlock,
    phase: &str,
    prepared: &PreparedCompileTimeCallable,
    cache: &cache::DecoratorExpansionCache,
) -> String {
    let mut parts = vec![
        "zirk-decorator-cache-v1".to_owned(),
        env!("CARGO_PKG_VERSION").to_owned(),
        "portable-ir-v1".to_owned(),
        "compile-time-api-v1".to_owned(),
        format!("framework-metadata-schema-v{FRAMEWORK_METADATA_SCHEMA_VERSION}"),
        "declaration-reference-v1".to_owned(),
        cache::aggregate_schema_id().to_owned(),
        format!(
            "aggregate-limits:depth={MAX_WRAPPER_AGGREGATE_DEPTH}:elements={MAX_WRAPPER_AGGREGATE_ELEMENTS}:bytes={MAX_WRAPPER_AGGREGATE_BYTES}:fuel=1000000:allocation-bytes=33554432"
        ),
        cache.project_identity().to_owned(),
        phase.to_owned(),
        format!("{:?}:{}", group.target_kind, group.target_name),
        format!("{}:{}", group.target_span.start, group.target_span.end),
        format!("application-metadata:{:?}", prepared.application_metadata),
        format!("project-globals:{globals:?}"),
        format!("target-block:{}", sources.slice(target.span)),
    ];
    let declaration = program
        .decorator_declarations
        .iter()
        .find(|declaration| declaration.name.name == group.decorator_name);
    if let Some(declaration) = declaration {
        parts.push(format!(
            "decorator:{}:{}:{}",
            declaration.name.name,
            source_name(sources, declaration.span),
            sources.slice(declaration.span)
        ));
    }
    parts.push(format!(
        "target-source:{}:{}",
        source_name(sources, group.target_span),
        sources.slice(group.target_span)
    ));
    for application in &group.applications {
        parts.push(format!(
            "application:{}:{}:{}",
            application.decorator_name,
            source_name(sources, application.application_span),
            sources.slice(application.application_span)
        ));
        for argument in &application.arguments {
            parts.push(format!(
                "argument:{:?}:{}:{:?}:{}",
                argument.name,
                argument.is_spread,
                argument.ty,
                sources.slice(argument.span)
            ));
            parts.push(format!("argument-classes:{:?}", argument.classes));
        }
    }
    let helpers = prepared.helper_dependencies().iter();
    let mut classes = helpers
        .map(|helper| helper.span)
        .chain(declaration.map(|declaration| declaration.span))
        .flat_map(|within| {
            prepared.class_values.iter().filter(move |(at, _)| {
                at.file == within.file && at.start >= within.start && at.end <= within.end
            })
        })
        .map(|(at, class)| (source_name(sources, *at), at.start, class))
        .collect::<Vec<_>>();
    classes.sort_unstable();
    parts.push(format!("named-classes:{classes:?}"));
    for helper in prepared.helper_dependencies() {
        parts.push(format!(
            "helper:{}:{}:{}",
            helper.name,
            source_name(sources, helper.span),
            sources.slice(helper.span)
        ));
    }
    cache::key_from_parts(&parts)
}

fn source_name(sources: &SourceMap, span: Span) -> &str {
    sources.file(span.file).name()
}

#[allow(clippy::too_many_arguments)] // Each field in the provenance node comes from a different expansion boundary.
fn register_expansion_origin(
    sources: &SourceMap,
    origins: &mut Vec<ExpansionOrigin>,
    generated_span: Span,
    application_span: Span,
    decorator_name: &str,
    decorator_declaration_span: Span,
    target_kind: DecoratorTargetKind,
    target_name: &str,
    target_span: Span,
    phase: &str,
    operation: &str,
    expansion_round: u32,
    message: String,
) {
    let generated_file = source_name(sources, generated_span).to_owned();
    let generated_range = portable_range(sources, generated_span);
    let original_range = portable_range(sources, application_span);
    let application = portable_range(sources, application_span);
    let decorator_declaration = portable_range(sources, decorator_declaration_span);
    let target_range = portable_range(sources, target_span);
    let target_kind = decorator_target_name(target_kind).to_owned();
    let target_identity = format!(
        "{}::{}::{}::{}",
        target_range.file, target_kind, target_name, target_range.start
    );
    let parent = origins
        .iter()
        .filter(|origin| {
            origin.generated_range.file == application.file
                && origin.generated_range.start <= application.start
                && application.start <= origin.generated_range.end
        })
        .min_by_key(|origin| {
            origin
                .generated_range
                .end
                .saturating_sub(origin.generated_range.start)
        })
        .map(|origin| origin.id.clone());
    let id = stable_origin_id(&[
        decorator_name,
        &decorator_declaration.file,
        &decorator_declaration.start.to_string(),
        &decorator_declaration.end.to_string(),
        &application.file,
        &application.start.to_string(),
        &application.end.to_string(),
        &target_identity,
        phase,
        operation,
        &generated_range.file,
        &generated_range.start.to_string(),
        &generated_range.end.to_string(),
        &expansion_round.to_string(),
        parent.as_deref().unwrap_or(""),
    ]);
    if origins.iter().any(|origin| origin.id == id) {
        return;
    }
    origins.push(ExpansionOrigin {
        generated_file,
        generated_start: generated_span.start,
        generated_end: generated_span.end,
        application_span,
        message,
        id,
        decorator_name: decorator_name.to_owned(),
        decorator_declaration,
        application,
        target_identity,
        target_kind,
        target_name: target_name.to_owned(),
        phase: phase.to_owned(),
        operation: operation.to_owned(),
        generated_range,
        original_range,
        expansion_round,
        parent,
    });
}

fn portable_range(sources: &SourceMap, span: Span) -> PortableSourceRange {
    PortableSourceRange {
        file: portable_source_name(sources, span),
        start: span.start,
        end: span.end,
    }
}

fn portable_source_name(sources: &SourceMap, span: Span) -> String {
    let source = sources.file(span.file);
    if let Some(identity) = source.identity() {
        let source_path = std::path::Path::new(source.name()).canonicalize();
        let package_root = std::path::Path::new(&identity.package_root).canonicalize();
        if let (Ok(source_path), Ok(package_root)) = (source_path, package_root)
            && let Ok(relative) = source_path.strip_prefix(package_root)
        {
            let relative = relative.to_string_lossy().replace('\\', "/");
            if !relative.is_empty()
                && relative
                    .split('/')
                    .all(|part| !part.is_empty() && part != "." && part != "..")
            {
                return format!("{}/{relative}", identity.package);
            }
        }
        let module = identity
            .canonical_module_path
            .split('.')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>();
        if !module.is_empty()
            && module
                .iter()
                .all(|part| !part.contains(['/', '\\', ':']) && *part != ".." && *part != ".")
        {
            return format!("{}/{}.zrk", identity.package, module.join("/"));
        }
        return format!("{}/<entry>.zrk", identity.package);
    }
    source.name().replace('\\', "/")
}

fn stable_origin_id(parts: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(b"zirk-decorator-origin-v1\0");
    for part in parts {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part.as_bytes());
    }
    format!("sha256:{:x}", digest.finalize())
}

fn attach_expansion_origins(
    sources: &SourceMap,
    sink: &mut DiagnosticSink,
    origins: &[ExpansionOrigin],
) {
    if origins.is_empty() {
        return;
    }
    sink.update_diagnostics(|diagnostic| {
        let (Some(location), Some(snippet)) = (&diagnostic.location, &diagnostic.snippet) else {
            return;
        };
        let Some(file_id) = sources.find(&location.file) else {
            return;
        };
        let utf16_column = snippet
            .line_text
            .chars()
            .take(location.column.saturating_sub(1) as usize)
            .map(char::len_utf16)
            .sum::<usize>() as u32;
        let generated_offset = sources
            .file(file_id)
            .offset_at_utf16(location.line.saturating_sub(1), utf16_column);
        let mut pending = origins
            .iter()
            .filter(|origin| {
                origin.generated_file == location.file
                    && origin.generated_start <= generated_offset
                    && generated_offset <= origin.generated_end
            })
            .collect::<Vec<_>>();
        pending.sort_by_key(|origin| origin.generated_end.saturating_sub(origin.generated_start));
        let mut visited = HashSet::new();
        let mut related = Vec::new();
        for origin in pending {
            collect_origin_chain(sources, origins, origin, 0, &mut visited, &mut related);
        }
        for origin in related {
            if !diagnostic.related.contains(&origin) {
                diagnostic.related.push(origin);
            }
        }
    });
}

fn collect_origin_chain(
    sources: &SourceMap,
    origins: &[ExpansionOrigin],
    origin: &ExpansionOrigin,
    depth: usize,
    visited: &mut HashSet<(String, u32, u32)>,
    related: &mut Vec<zirk_diagnostics::RelatedLocation>,
) {
    if depth >= 8 {
        return;
    }
    let span = origin.application_span;
    let span_key = (source_name(sources, span).to_owned(), span.start, span.end);
    if !visited.insert(span_key) {
        return;
    }
    let location = sources.location(span);
    let snippet = sources.file(span.file).snippet(span);
    related.push(zirk_diagnostics::RelatedLocation {
        message: origin.message.clone(),
        location: location.clone(),
        snippet: Some(snippet),
    });
    for parent in origins.iter().filter(|candidate| {
        candidate.generated_file == source_name(sources, span)
            && candidate.generated_start <= span.start
            && span.start <= candidate.generated_end
    }) {
        collect_origin_chain(sources, origins, parent, depth + 1, visited, related);
    }
}

/// Lowers a semantically checked callable and its program to portable IR,
/// verifies its reachable compile-time call graph, and retains source-linked
/// identities for every statically reached helper. The caller must pass the
/// checked program corresponding to `program` with no semantic errors.
pub fn lower_compile_time_callable(
    program: &Program,
    checked: &CheckedProgram,
    entry: impl Into<String>,
    limits: CompileTimeLimits,
) -> Result<PreparedCompileTimeCallable, Vec<CapabilityFailure>> {
    let budget =
        CompileTimeBudget::new(limits.fuel, limits.allocations_bytes).map_err(|message| {
            vec![CapabilityFailure {
                code: "ZCT008".into(),
                message,
                span: None,
            }]
        })?;
    lower_compile_time_callable_with_budget(program, checked, entry, limits, budget)
}

/// Lowers a verified compile-time callable that consumes a shared
/// whole-compilation budget.
pub fn lower_compile_time_callable_with_budget(
    program: &Program,
    checked: &CheckedProgram,
    entry: impl Into<String>,
    limits: CompileTimeLimits,
    budget: CompileTimeBudget,
) -> Result<PreparedCompileTimeCallable, Vec<CapabilityFailure>> {
    let module = Arc::new(program_blocks::lower_with_code(program, checked));
    prepare_compile_time_callable(module, checked, entry.into(), limits, budget)
}

/// Verifies one entry of a lowered program, which other entries may share.
fn prepare_compile_time_callable(
    module: Arc<zirk_ir::Module>,
    checked: &CheckedProgram,
    entry: String,
    limits: CompileTimeLimits,
    budget: CompileTimeBudget,
) -> Result<PreparedCompileTimeCallable, Vec<CapabilityFailure>> {
    let helper_dependencies = compile_time_helper_dependencies(&ModuleCalls::new(&module), &entry)?;
    let executor = CompileTimeExecutor::new_with_budget(module, entry.clone(), limits, budget)?;
    Ok(PreparedCompileTimeCallable {
        executor,
        entry,
        helper_dependencies,
        application_metadata: None,
        class_values: checked.class_values.clone(),
    })
}

/// Prepares several entries of one module, in their order.
fn prepare_compile_time_callables(
    module: &Arc<zirk_ir::Module>,
    checked: &CheckedProgram,
    entries: &[String],
    limits: CompileTimeLimits,
    budget: &CompileTimeBudget,
) -> Vec<Result<PreparedCompileTimeCallable, Vec<CapabilityFailure>>> {
    let calls = ModuleCalls::new(module);
    entries
        .iter()
        .zip(CompileTimeExecutor::for_entries(
            module, entries, limits, budget,
        ))
        .map(|(entry, executor)| {
            Ok(PreparedCompileTimeCallable {
                helper_dependencies: compile_time_helper_dependencies(&calls, entry)?,
                executor: executor?,
                entry: entry.clone(),
                application_metadata: None,
                class_values: checked.class_values.clone(),
            })
        })
        .collect()
}

/// Type-checks and lowers one decorator target body as an isolated callable.
///
/// This body-only form is useful for validation and helper dependency review.
/// Use [`lower_decorator_application_callable`] to provide the selected
/// application's target name and kind as a typed immutable snapshot.
pub fn lower_decorator_body_callable(
    sources: &mut SourceMap,
    program: &Program,
    decorator_name: &str,
    target_kind: DecoratorTargetKind,
    limits: CompileTimeLimits,
) -> Result<PreparedCompileTimeCallable, Vec<CapabilityFailure>> {
    let budget = default_compile_time_budget(limits, None)?;
    lower_decorator_callable(
        sources,
        program,
        decorator_name,
        target_kind,
        None,
        None,
        None,
        limits,
        budget,
    )
}

/// Lowers one resolved decorator application and its target body as a zero-
/// argument compile-time entry. The generated entry evaluates the application's
/// original typed arguments and invokes the target body in the same isolated
/// interpreter arena.
pub fn lower_decorator_application_callable(
    sources: &mut SourceMap,
    program: &Program,
    application: &zirk_sema::ResolvedDecoratorApplication,
    limits: CompileTimeLimits,
) -> Result<PreparedCompileTimeCallable, Vec<CapabilityFailure>> {
    lower_decorator_application_callable_with_budget(
        sources,
        program,
        application,
        limits,
        default_compile_time_budget(limits, Some(application.application_span))?,
    )
}

/// Lowers one application against a caller-owned whole-compilation budget.
pub fn lower_decorator_application_callable_with_budget(
    sources: &mut SourceMap,
    program: &Program,
    application: &zirk_sema::ResolvedDecoratorApplication,
    limits: CompileTimeLimits,
    budget: CompileTimeBudget,
) -> Result<PreparedCompileTimeCallable, Vec<CapabilityFailure>> {
    lower_decorator_callable(
        sources,
        program,
        &application.decorator_name,
        application.target_kind,
        Some(application),
        None,
        None,
        limits,
        budget,
    )
}

/// Lowers one contiguous repeatable application group. Its source-ordered,
/// typed arguments are materialized as immutable `applications` records and
/// passed to the decorator body in one invocation.
pub fn lower_decorator_application_group_callable(
    sources: &mut SourceMap,
    program: &Program,
    group: &zirk_sema::DecoratorApplicationGroup,
    limits: CompileTimeLimits,
) -> Result<PreparedCompileTimeCallable, Vec<CapabilityFailure>> {
    lower_decorator_application_group_callable_with_budget(
        sources,
        program,
        group,
        limits,
        default_compile_time_budget(limits, Some(group.target_span))?,
    )
}

/// Lowers a repeatable group against a caller-owned whole-compilation budget.
pub fn lower_decorator_application_group_callable_with_budget(
    sources: &mut SourceMap,
    program: &Program,
    group: &zirk_sema::DecoratorApplicationGroup,
    limits: CompileTimeLimits,
    budget: CompileTimeBudget,
) -> Result<PreparedCompileTimeCallable, Vec<CapabilityFailure>> {
    let Some(first) = group.applications.first() else {
        return Err(vec![CapabilityFailure {
            code: "ZCT002".into(),
            message: "a repeatable decorator application group cannot be empty".into(),
            span: Some(group.target_span),
        }]);
    };
    if group.applications.iter().any(|application| {
        application.decorator_name != group.decorator_name
            || application.target_kind != group.target_kind
            || application.target_span != group.target_span
    }) {
        return Err(vec![CapabilityFailure {
            code: "ZCT002".into(),
            message: "repeatable applications must share a decorator and target".into(),
            span: Some(group.target_span),
        }]);
    }
    lower_decorator_callable(
        sources,
        program,
        &group.decorator_name,
        group.target_kind,
        Some(first),
        Some(group),
        None,
        limits,
        budget,
    )
}

fn lower_decorator_application_callable_for_phase_with_budget(
    sources: &mut SourceMap,
    program: &Program,
    application: &zirk_sema::ResolvedDecoratorApplication,
    phase: &str,
    limits: CompileTimeLimits,
    budget: CompileTimeBudget,
) -> Result<PreparedCompileTimeCallable, Vec<CapabilityFailure>> {
    lower_decorator_callable(
        sources,
        program,
        &application.decorator_name,
        application.target_kind,
        Some(application),
        None,
        Some(phase),
        limits,
        budget,
    )
}

fn lower_decorator_application_group_callable_for_phase_with_budget(
    sources: &mut SourceMap,
    program: &Program,
    group: &zirk_sema::DecoratorApplicationGroup,
    phase: &str,
    limits: CompileTimeLimits,
    budget: CompileTimeBudget,
) -> Result<PreparedCompileTimeCallable, Vec<CapabilityFailure>> {
    let Some(first) = group.applications.first() else {
        return Err(vec![CapabilityFailure {
            code: "ZCT002".into(),
            message: "a repeatable decorator application group cannot be empty".into(),
            span: Some(group.target_span),
        }]);
    };
    lower_decorator_callable(
        sources,
        program,
        &group.decorator_name,
        group.target_kind,
        Some(first),
        Some(group),
        Some(phase),
        limits,
        budget,
    )
}

#[allow(clippy::too_many_arguments)] // Lowering combines declaration, target, phase, and budget context.
fn lower_decorator_callable(
    sources: &mut SourceMap,
    program: &Program,
    decorator_name: &str,
    target_kind: DecoratorTargetKind,
    application: Option<&zirk_sema::ResolvedDecoratorApplication>,
    application_group: Option<&zirk_sema::DecoratorApplicationGroup>,
    phase_override: Option<&str>,
    limits: CompileTimeLimits,
    budget: CompileTimeBudget,
) -> Result<PreparedCompileTimeCallable, Vec<CapabilityFailure>> {
    let SynthesizedCallable {
        entry,
        target_span,
        classes,
        functions,
    } = synthesize_decorator_callable(
        sources,
        program,
        decorator_name,
        target_kind,
        application,
        application_group,
        phase_override,
    )?;
    let mut lowered_program = program.clone();
    erase_program_decorators(&mut lowered_program);
    lowered_program.classes.extend(classes);
    lowered_program.functions.extend(functions);

    let mut sink = DiagnosticSink::new();
    let checked = check_for_decorator_expansion(sources, &lowered_program, &mut sink);
    if sink.has_errors() {
        return Err(sink
            .diagnostics()
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Error)
            .map(|diagnostic| CapabilityFailure {
                code: diagnostic.code.to_string(),
                message: diagnostic.cause.as_deref().map_or_else(
                    || {
                        format!(
                            "{}:{}:{}: {}: {}",
                            diagnostic
                                .location
                                .as_ref()
                                .map_or("<generated>", |location| { location.file.as_str() }),
                            diagnostic
                                .location
                                .as_ref()
                                .map_or(0, |location| location.line),
                            diagnostic
                                .location
                                .as_ref()
                                .map_or(0, |location| location.column),
                            diagnostic.code,
                            diagnostic.message
                        )
                    },
                    |cause| {
                        format!(
                            "{}:{}:{}: {}: {}; {}",
                            diagnostic
                                .location
                                .as_ref()
                                .map_or("<generated>", |location| { location.file.as_str() }),
                            diagnostic
                                .location
                                .as_ref()
                                .map_or(0, |location| location.line),
                            diagnostic
                                .location
                                .as_ref()
                                .map_or(0, |location| location.column),
                            diagnostic.code,
                            diagnostic.message,
                            cause
                        )
                    },
                ),
                // SourceMap currently exposes no reverse mapping from the
                // rendered line/column to a byte span; the target block is
                // still an actionable source location for this failure.
                span: Some(target_span),
            })
            .collect());
    }
    let mut prepared =
        lower_compile_time_callable_with_budget(&lowered_program, &checked, entry, limits, budget)?;
    if let Some(application) = application {
        prepared.application_metadata = Some(decorator_target_metadata_input(
            sources,
            program,
            application,
        ));
    }
    Ok(prepared)
}

/// The declarations that run one decorator body for one target, to be checked
/// together with the program.
pub(crate) struct SynthesizedCallable {
    entry: String,
    target_span: Span,
    classes: Vec<ClassDecl>,
    functions: Vec<FnDecl>,
}

fn synthesize_decorator_callable(
    sources: &SourceMap,
    program: &Program,
    decorator_name: &str,
    target_kind: DecoratorTargetKind,
    application: Option<&zirk_sema::ResolvedDecoratorApplication>,
    application_group: Option<&zirk_sema::DecoratorApplicationGroup>,
    phase_override: Option<&str>,
) -> Result<SynthesizedCallable, Vec<CapabilityFailure>> {
    let Some(declaration) = program
        .decorator_declarations
        .iter()
        .find(|declaration| declaration.name.name == decorator_name)
    else {
        return Err(vec![CapabilityFailure {
            code: "ZCT002".into(),
            message: format!("decorator declaration `{decorator_name}` does not exist"),
            span: None,
        }]);
    };
    let Some(target) = declaration
        .targets
        .iter()
        .find(|target| target.kind == target_kind)
    else {
        return Err(vec![CapabilityFailure {
            code: "ZCT002".into(),
            message: format!(
                "decorator `{decorator_name}` has no `{}` target body",
                decorator_target_name(target_kind)
            ),
            span: Some(declaration.span),
        }]);
    };

    let body_entry = format!(
        "$zirk.decorator.{}.{}",
        declaration.name.name,
        decorator_target_name(target_kind)
    );
    // The file counts: two files can have an application at the same place.
    let named = |kind: &str, at: Span| format!("{body_entry}.{kind}.{}.{}", at.file.0, at.start);
    let entry = application_group.map_or_else(
        || {
            application.map_or_else(
                || body_entry.clone(),
                |application| named("apply", application.application_span),
            )
        },
        |group| named("group", group.applications[0].application_span),
    );
    if let Some(application) = application
        && (application.decorator_name != decorator_name || application.target_kind != target_kind)
    {
        return Err(vec![CapabilityFailure {
            code: "ZCT002".into(),
            message: "resolved decorator application does not match the requested target body"
                .into(),
            span: Some(application.application_span),
        }]);
    }
    let mut classes = Vec::new();
    let mut functions = Vec::new();
    let target_record_name = application.map(|_| {
        format!(
            "$zirk.decorator.target.{}.{}",
            target.span.file.0, target.span.start
        )
    });
    let target_contracts = application.map_or_else(Vec::new, |application| {
        let mut data = DecoratorTargetInputData::new(sources, application);
        find_decorator_target_data(program, application, &mut data);
        contracts_for_target_data(program, &data)
    });
    let generated_application_parameter_span = Span::empty_in(target.span.file, target.span.start);
    let generated_target_parameter_span =
        Span::empty_in(target.span.file, target.span.start.saturating_add(1));
    let generated_entry_target_parameter_span =
        Span::empty_in(target.span.file, target.span.start.saturating_add(2));
    let generated_applications_binding_span =
        Span::empty_in(target.span.file, target.span.start.saturating_add(3));
    if let Some(target_record_name) = &target_record_name {
        classes.extend(decorator_target_metadata_classes(
            target_record_name,
            target.span,
        ));
    }
    let group_types = application_group.map(|_| {
        decorator_application_group_classes(&declaration.parameters, declaration.span, &entry)
    });
    if let Some((arguments_class, application_class)) = &group_types {
        classes.push(arguments_class.clone());
        classes.push(application_class.clone());
    }
    let mut intrinsic_functions = Vec::new();
    let mut parameters = if application_group.is_some() {
        Vec::new()
    } else {
        declaration.parameters.clone()
    };
    for parameter in &mut parameters {
        parameter.decorators.clear();
    }
    // A function ends with its list of values, and a decorator may have more
    // parameters after it: `@OneOf(1, 2, message: "...")`.
    let values_before_the_end = variadic_before_the_end(&declaration.parameters);
    if let Some(index) = values_before_the_end
        && application_group.is_none()
    {
        let values = parameters.remove(index);
        parameters.push(values);
    }
    let target_parameter_name = "$zirk.decorator.target_value";
    if let Some((_, application_class)) = &group_types {
        let mut list_type = TypeRef::new("List", target.span);
        list_type
            .arguments
            .push(TypeRef::new(&application_class.name.name, target.span));
        parameters.push(Param {
            name: Ident::new(
                "$zirk.decorator.application_values",
                generated_application_parameter_span,
            ),
            decorators: Vec::new(),
            ty: list_type,
            promoted: None,
            optional: false,
            default: None,
            variadic: false,
            span: generated_application_parameter_span,
        });
    }
    if let Some(target_record_name) = &target_record_name {
        let target_parameter = Param {
            name: Ident::new(target_parameter_name, generated_target_parameter_span),
            decorators: Vec::new(),
            ty: TypeRef::new(target_record_name, generated_target_parameter_span),
            promoted: None,
            optional: false,
            default: None,
            variadic: false,
            span: generated_target_parameter_span,
        };
        if application_group.is_some() {
            parameters.push(target_parameter);
        } else {
            // First, because nothing can follow a variadic parameter and a
            // defaulted one could take its value.
            parameters.insert(0, target_parameter);
        }
    }
    let body = if target_record_name.is_some() {
        let mut inner_statements = Vec::new();
        if let Some((_, application_class)) = &group_types {
            let mut applications_type = TypeRef::new("List", generated_application_parameter_span);
            applications_type.arguments.push(TypeRef::new(
                &application_class.name.name,
                generated_application_parameter_span,
            ));
            inner_statements.push(Stmt::Let(LetStmt {
                mutability: Mutability::Strict,
                pattern: Pattern::Binding(Ident::new(
                    "applications",
                    generated_application_parameter_span,
                )),
                ty: Some(applications_type),
                init: Some(Expr::Path(Ident::new(
                    "$zirk.decorator.application_values",
                    generated_application_parameter_span,
                ))),
                span: generated_application_parameter_span,
            }));
        }
        inner_statements.push(Stmt::Let(LetStmt {
            mutability: Mutability::Strict,
            pattern: Pattern::Binding(target.binding.clone()),
            ty: target_record_name
                .as_ref()
                .map(|name| TypeRef::new(name, target.binding.span)),
            init: Some(Expr::Path(Ident::new(
                target_parameter_name,
                target.binding.span,
            ))),
            span: target.binding.span,
        }));
        let mut target_body = target.body.clone();
        let phase = phase_override.unwrap_or_else(|| decorator_execution_phase(target));
        let phase_bindings = specialize_decorator_transform_phase(
            &mut target_body,
            &target.binding.name,
            phase,
            application_group.is_some(),
        )
        .map_err(|message| {
            vec![CapabilityFailure {
                code: "ZCT009".into(),
                message,
                span: Some(target.span),
            }]
        })?;
        if phase == "Wrap" {
            erase_target_wrapper_payload_matches(&mut target_body, &target.binding.name);
        }
        if phase == "Inspect" {
            rewrite_decorator_context_accessors(
                &mut target_body,
                &target.binding.name,
                phase_bindings.context.as_deref(),
                phase_bindings.applications.as_deref(),
                application_group.is_some(),
            )
            .map_err(|message| {
                vec![CapabilityFailure {
                    code: "ZCT009".into(),
                    message,
                    span: Some(target.span),
                }]
            })?;
        }
        rewrite_decorator_type_accessors(&mut target_body, &target.binding.name, &target_contracts);
        intrinsic_functions = rewrite_compile_time_diagnostics(
            &mut target_body,
            &target.binding.name,
            phase_bindings.context.as_deref(),
        )
        .map_err(|message| {
            vec![CapabilityFailure {
                code: "ZCT009".into(),
                message,
                span: Some(target.span),
            }]
        })?;
        inner_statements.extend(target_body.statements);
        Block {
            statements: vec![Stmt::Block(Block {
                statements: inner_statements,
                span: target.body.span,
            })],
            span: target.body.span,
        }
    } else {
        target.body.clone()
    };
    functions.push(FnDecl {
        name: Ident::new(body_entry.clone(), target.span),
        decorators: Vec::new(),
        type_params: Vec::new(),
        params: parameters,
        // Let the checker infer the body result. Expansion can later interpret
        // a typed phase result without weakening ordinary runtime signatures.
        return_type: None,
        throws: Some(TypeRef::new("Throwable", target.span)),
        body,
        shared: false,
        is_unsafe: false,
        is_const: false,
        is_generator: false,
        span: target.span,
    });
    functions.extend(intrinsic_functions);
    if let Some(group) = application_group {
        let (arguments_class, application_class) = group_types
            .as_ref()
            .expect("repeatable group types were synthesized");
        let application_values = group
            .applications
            .iter()
            .map(|application| {
                let arguments_call_span = Span::empty_in(
                    application.application_span.file,
                    application.application_span.start,
                );
                let arguments = Expr::Call(CallExpr {
                    callee: Box::new(Expr::Path(Ident::new(
                        &arguments_class.name.name,
                        application.application_span,
                    ))),
                    type_args: Vec::new(),
                    args: application
                        .arguments
                        .iter()
                        .map(|argument| Arg {
                            name: argument
                                .name
                                .as_ref()
                                .map(|name| Ident::new(name.clone(), argument.span)),
                            value: argument.expression.clone(),
                            is_spread: argument.is_spread,
                            span: argument.span,
                        })
                        .collect(),
                    span: arguments_call_span,
                });
                Expr::Call(CallExpr {
                    callee: Box::new(Expr::Path(Ident::new(
                        &application_class.name.name,
                        application.application_span,
                    ))),
                    type_args: Vec::new(),
                    args: vec![Arg::positional(arguments)],
                    span: application.application_span,
                })
            })
            .collect::<Vec<_>>();
        let generated_list_call_span = Span::empty_in(
            group.target_span.file,
            group.target_span.start.saturating_add(4),
        );
        let list = Expr::Call(CallExpr {
            callee: Box::new(Expr::Path(Ident::new("List", generated_list_call_span))),
            type_args: Vec::new(),
            args: application_values
                .into_iter()
                .map(Arg::positional)
                .collect(),
            span: generated_list_call_span,
        });
        let applications_name = "$zirk.decorator.applications";
        let mut applications_type = TypeRef::new("List", group.target_span);
        applications_type.arguments.push(TypeRef::new(
            &application_class.name.name,
            group.target_span,
        ));
        let call_arguments = vec![
            Arg::positional(Expr::Path(Ident::new(
                applications_name,
                generated_applications_binding_span,
            ))),
            Arg::positional(Expr::Path(Ident::new(
                target_parameter_name,
                generated_entry_target_parameter_span,
            ))),
        ];
        let call = Expr::Call(CallExpr {
            callee: Box::new(Expr::Path(Ident::new(&body_entry, target.span))),
            type_args: Vec::new(),
            args: call_arguments,
            span: group.target_span,
        });
        let invocation_statement = Stmt::Return(ReturnStmt {
            value: Some(call),
            span: group.target_span,
        });
        functions.push(FnDecl {
            name: Ident::new(entry.clone(), group.target_span),
            decorators: Vec::new(),
            type_params: Vec::new(),
            params: vec![Param {
                name: Ident::new(target_parameter_name, generated_entry_target_parameter_span),
                decorators: Vec::new(),
                ty: target_record_name
                    .as_ref()
                    .map(|name| TypeRef::new(name, generated_entry_target_parameter_span))
                    .expect("group execution requires target metadata"),
                promoted: None,
                optional: false,
                default: None,
                variadic: false,
                span: generated_entry_target_parameter_span,
            }],
            return_type: None,
            throws: Some(TypeRef::new("Throwable", group.target_span)),
            body: Block {
                statements: vec![
                    Stmt::Let(LetStmt {
                        mutability: Mutability::Immutable,
                        pattern: Pattern::Binding(Ident::new(
                            applications_name,
                            generated_applications_binding_span,
                        )),
                        ty: Some(applications_type),
                        init: Some(list),
                        span: generated_applications_binding_span,
                    }),
                    invocation_statement,
                ],
                span: group.target_span,
            },
            shared: false,
            is_unsafe: false,
            is_const: false,
            is_generator: false,
            span: group.target_span,
        });
    } else if let Some(application) = application {
        let call_span = application.application_span;
        let mut call_arguments = vec![Arg::positional(Expr::Path(Ident::new(
            target_parameter_name,
            call_span,
        )))];
        let given = application
            .arguments
            .iter()
            .map(|argument| Arg {
                name: argument
                    .name
                    .as_ref()
                    .map(|name| Ident::new(name.clone(), argument.span)),
                value: argument.expression.clone(),
                is_spread: argument.is_spread,
                span: argument.span,
            })
            .collect::<Vec<_>>();
        call_arguments.extend(match values_before_the_end {
            Some(index) => with_values_last(&declaration.parameters, index, given),
            None => given,
        });
        let call = Expr::Call(CallExpr {
            callee: Box::new(Expr::Path(Ident::new(body_entry, target.span))),
            type_args: Vec::new(),
            args: call_arguments,
            span: call_span,
        });
        let invocation_statement = Stmt::Return(ReturnStmt {
            value: Some(call),
            span: call_span,
        });
        functions.push(FnDecl {
            name: Ident::new(entry.clone(), call_span),
            decorators: Vec::new(),
            type_params: Vec::new(),
            params: target_record_name
                .as_ref()
                .map(|name| {
                    vec![Param {
                        name: Ident::new(target_parameter_name, call_span),
                        decorators: Vec::new(),
                        ty: TypeRef::new(name, call_span),
                        promoted: None,
                        optional: false,
                        default: None,
                        variadic: false,
                        span: call_span,
                    }]
                })
                .unwrap_or_default(),
            return_type: None,
            throws: Some(TypeRef::new("Throwable", call_span)),
            body: Block {
                statements: vec![invocation_statement],
                span: call_span,
            },
            shared: false,
            is_unsafe: false,
            is_const: false,
            is_generator: false,
            span: call_span,
        });
    }
    Ok(SynthesizedCallable {
        entry,
        target_span: target.span,
        classes,
        functions,
    })
}

fn decorator_target_name(kind: DecoratorTargetKind) -> &'static str {
    match kind {
        DecoratorTargetKind::Class => "class",
        DecoratorTargetKind::Attribute => "attribute",
        DecoratorTargetKind::Function => "function",
        DecoratorTargetKind::Method => "method",
        DecoratorTargetKind::Parameter => "parameter",
    }
}

fn rewrite_compile_time_diagnostics(
    block: &mut Block,
    target_binding: &str,
    payload_binding: Option<&str>,
) -> Result<Vec<FnDecl>, String> {
    fn visit_block(
        block: &mut Block,
        target_binding: &str,
        payload_binding: Option<&str>,
        intrinsics: &mut Vec<FnDecl>,
    ) -> Result<(), String> {
        for statement in &mut block.statements {
            visit_statement(statement, target_binding, payload_binding, intrinsics)?;
        }
        Ok(())
    }

    fn visit_class(
        class: &mut ClassDecl,
        target_binding: &str,
        payload_binding: Option<&str>,
        intrinsics: &mut Vec<FnDecl>,
    ) -> Result<(), String> {
        for field in &mut class.fields {
            if let Some(default) = &mut field.default {
                visit_expression(default, target_binding, payload_binding, intrinsics)?;
            }
        }
        for constructor in &mut class.constructors {
            visit_block(
                &mut constructor.body,
                target_binding,
                payload_binding,
                intrinsics,
            )?;
            for parameter in &mut constructor.params {
                if let Some(default) = &mut parameter.default {
                    visit_expression(default, target_binding, payload_binding, intrinsics)?;
                }
            }
        }
        for method in &mut class.methods {
            if let Some(body) = &mut method.body {
                visit_block(body, target_binding, payload_binding, intrinsics)?;
            }
            for parameter in &mut method.params {
                if let Some(default) = &mut parameter.default {
                    visit_expression(default, target_binding, payload_binding, intrinsics)?;
                }
            }
        }
        for nested in &mut class.nested {
            visit_class(nested, target_binding, payload_binding, intrinsics)?;
        }
        Ok(())
    }

    fn visit_statement(
        statement: &mut Stmt,
        target_binding: &str,
        payload_binding: Option<&str>,
        intrinsics: &mut Vec<FnDecl>,
    ) -> Result<(), String> {
        match statement {
            Stmt::Let(value) => {
                if let Some(init) = &mut value.init {
                    visit_expression(init, target_binding, payload_binding, intrinsics)?;
                }
            }
            Stmt::MultiLet(value) => {
                for init in &mut value.inits {
                    visit_expression(init, target_binding, payload_binding, intrinsics)?;
                }
            }
            Stmt::Assign(value) => {
                visit_assignment_target(
                    &mut value.target,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
                visit_expression(
                    &mut value.value,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
            }
            Stmt::MultiAssign(value) => {
                for target in &mut value.targets {
                    visit_assignment_target(target, target_binding, payload_binding, intrinsics)?;
                }
                for expression in &mut value.values {
                    visit_expression(expression, target_binding, payload_binding, intrinsics)?;
                }
            }
            Stmt::If(value) => visit_if(value, target_binding, payload_binding, intrinsics)?,
            Stmt::Loop(value) => {
                if let Some(init) = &mut value.init {
                    visit_statement(init, target_binding, payload_binding, intrinsics)?;
                }
                if let Some(condition) = &mut value.condition {
                    visit_expression(condition, target_binding, payload_binding, intrinsics)?;
                }
                if let Some(step) = &mut value.step {
                    visit_statement(step, target_binding, payload_binding, intrinsics)?;
                }
                visit_block(&mut value.body, target_binding, payload_binding, intrinsics)?;
            }
            Stmt::ForIn(value) => {
                visit_expression(
                    &mut value.iterable,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
                visit_block(&mut value.body, target_binding, payload_binding, intrinsics)?;
            }
            Stmt::Yield(value) => {
                visit_expression(
                    &mut value.value,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
            }
            Stmt::Return(value) => {
                if let Some(expression) = &mut value.value {
                    visit_expression(expression, target_binding, payload_binding, intrinsics)?;
                }
            }
            Stmt::Expr(value) => {
                visit_expression(&mut value.expr, target_binding, payload_binding, intrinsics)?;
            }
            Stmt::Block(value) | Stmt::Concurrent(ConcurrentBlock { body: value, .. }) => {
                visit_block(value, target_binding, payload_binding, intrinsics)?;
            }
            Stmt::Parallel(value) => {
                for (_, option) in &mut value.options {
                    visit_expression(option, target_binding, payload_binding, intrinsics)?;
                }
                visit_block(&mut value.body, target_binding, payload_binding, intrinsics)?;
            }
            Stmt::Throw(value) => {
                if let Some(expression) = &mut value.value {
                    visit_expression(expression, target_binding, payload_binding, intrinsics)?;
                }
            }
            Stmt::Try(value) => {
                visit_block(&mut value.body, target_binding, payload_binding, intrinsics)?;
                for clause in &mut value.catches {
                    visit_block(
                        &mut clause.body,
                        target_binding,
                        payload_binding,
                        intrinsics,
                    )?;
                }
                if let Some(finally) = &mut value.finally {
                    visit_block(finally, target_binding, payload_binding, intrinsics)?;
                }
            }
            Stmt::Unsafe(value) => {
                visit_block(&mut value.body, target_binding, payload_binding, intrinsics)?
            }
            Stmt::Commit(value) => {
                visit_block(&mut value.body, target_binding, payload_binding, intrinsics)?
            }
            Stmt::LocalClass(value) => {
                visit_class(value, target_binding, payload_binding, intrinsics)?
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
        }
        Ok(())
    }

    fn visit_if(
        value: &mut IfStmt,
        target_binding: &str,
        payload_binding: Option<&str>,
        intrinsics: &mut Vec<FnDecl>,
    ) -> Result<(), String> {
        visit_expression(
            &mut value.condition,
            target_binding,
            payload_binding,
            intrinsics,
        )?;
        visit_block(
            &mut value.then_branch,
            target_binding,
            payload_binding,
            intrinsics,
        )?;
        if let Some(branch) = &mut value.else_branch {
            match branch {
                ElseBranch::Block(block) => {
                    visit_block(block, target_binding, payload_binding, intrinsics)?
                }
                ElseBranch::If(branch) => {
                    visit_if(branch, target_binding, payload_binding, intrinsics)?
                }
            }
        }
        Ok(())
    }

    fn visit_assignment_target(
        target: &mut AssignTarget,
        target_binding: &str,
        payload_binding: Option<&str>,
        intrinsics: &mut Vec<FnDecl>,
    ) -> Result<(), String> {
        match target {
            AssignTarget::Name(_) => {}
            AssignTarget::Field(value) => {
                visit_expression(
                    &mut value.object,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
            }
            AssignTarget::Slice(value) => {
                visit_expression(
                    &mut value.receiver,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
                for part in [&mut value.start, &mut value.end, &mut value.step]
                    .into_iter()
                    .flatten()
                {
                    visit_expression(part, target_binding, payload_binding, intrinsics)?;
                }
            }
            AssignTarget::Index(value) => {
                visit_expression(
                    &mut value.receiver,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
                visit_expression(
                    &mut value.index,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
            }
        }
        Ok(())
    }

    fn visit_arm_body(
        body: &mut ArmBody,
        target_binding: &str,
        payload_binding: Option<&str>,
        intrinsics: &mut Vec<FnDecl>,
    ) -> Result<(), String> {
        match body {
            ArmBody::Expr(expression) => {
                visit_expression(expression, target_binding, payload_binding, intrinsics)?;
            }
            ArmBody::Block(block) => {
                visit_block(block, target_binding, payload_binding, intrinsics)?
            }
        }
        Ok(())
    }

    fn visit_expression(
        expression: &mut Expr,
        target_binding: &str,
        payload_binding: Option<&str>,
        intrinsics: &mut Vec<FnDecl>,
    ) -> Result<(), String> {
        match expression {
            Expr::Call(call) => {
                let operation = decorator_intrinsic_path(&call.callee).and_then(|path| {
                    let target_operation = path
                        .strip_prefix(&format!("{target_binding}."))
                        .filter(|operation| {
                            matches!(*operation, "error" | "warning" | "note" | "attach")
                        })
                        .map(|operation| format!("target.{operation}"));
                    let payload_operation = payload_binding.and_then(|binding| {
                        path.strip_prefix(&format!("{binding}."))
                            .filter(|operation| {
                                matches!(
                                    *operation,
                                    "add_member"
                                        | "add_method"
                                        | "add_contract"
                                        | "add_descriptor"
                                        | "add_registry_entry"
                                        | "initialize_field"
                                        | "emit_metadata"
                                        | "apply_to_target"
                                        | "require_nonempty"
                                        | "require_min_length"
                                        | "require_max_length"
                                        | "require_at_least"
                                        | "require_at_most"
                                        | "require_that"
                                        | "validate_with"
                                        | "data_option"
                                        | "add"
                                )
                            })
                            .map(|operation| {
                                let kind = if operation == "add" {
                                    "wrapper"
                                } else {
                                    "builder"
                                };
                                format!("{kind}.{operation}")
                            })
                    });
                    target_operation.or(payload_operation)
                });
                if let Some(operation) = operation {
                    let is_about_target = operation.starts_with("target.");
                    let is_diagnostic = is_about_target && operation != "target.attach";
                    if (is_about_target && call.args.len() != 1)
                        || (matches!(
                            operation.as_str(),
                            "builder.add_method"
                                | "builder.add_contract"
                                | "builder.initialize_field"
                        ) && call.args.len() != 1)
                        || (operation == "builder.require_nonempty" && !call.args.is_empty())
                        || (matches!(
                            operation.as_str(),
                            "builder.require_min_length"
                                | "builder.require_max_length"
                                | "builder.require_at_least"
                                | "builder.require_at_most"
                        ) && call.args.len() != 1)
                        || (operation == "builder.require_that" && call.args.len() < 5)
                        || (operation == "builder.validate_with" && call.args.len() != 4)
                        || (operation == "builder.data_option" && call.args.len() != 3)
                        || (operation == "builder.apply_to_target" && call.args.len() != 1)
                        || (operation == "builder.emit_metadata" && call.args.len() != 2)
                        || call
                            .args
                            .iter()
                            .any(|argument| argument.name.is_some() || argument.is_spread)
                    {
                        return Err(format!(
                            "`{operation}` requires positional, non-spread arguments{}",
                            if is_about_target {
                                " and one argument"
                            } else {
                                ""
                            }
                        ));
                    }
                    for argument in &mut call.args {
                        visit_expression(
                            &mut argument.value,
                            target_binding,
                            payload_binding,
                            intrinsics,
                        )?;
                    }
                    let event_name = format!(
                        "$zirk.decorator.intrinsic.{operation}.{}",
                        (u64::from(call.span.file.0) << 32) | u64::from(call.span.start)
                    );
                    *call.callee = Expr::Path(Ident::new(&event_name, call.span));
                    let params = call
                        .args
                        .iter()
                        .enumerate()
                        .map(|(index, argument)| Param {
                            name: Ident::new(format!("argument_{index}"), argument.span),
                            decorators: Vec::new(),
                            ty: TypeRef::new(
                                if operation == "builder.require_that" {
                                    match index {
                                        0..=3 => "String",
                                        4 => "Boolean",
                                        _ => "Dynamic",
                                    }
                                } else if operation == "builder.validate_with" && index == 3 {
                                    "Boolean"
                                } else if matches!(
                                    operation.as_str(),
                                    "builder.validate_with" | "builder.data_option"
                                ) {
                                    "String"
                                } else if is_diagnostic
                                    || (operation == "builder.add_descriptor" && index == 0)
                                    || (operation == "builder.add_registry_entry" && index == 0)
                                    || (operation == "builder.emit_metadata" && index == 0)
                                    || (matches!(
                                        operation.as_str(),
                                        "builder.require_min_length" | "builder.require_max_length"
                                    ) && index == 0)
                                    || operation == "builder.apply_to_target"
                                    || operation == "wrapper.add"
                                {
                                    if matches!(
                                        operation.as_str(),
                                        "builder.require_min_length" | "builder.require_max_length"
                                    ) {
                                        "Int32"
                                    } else {
                                        "String"
                                    }
                                } else if matches!(
                                    operation.as_str(),
                                    "builder.require_at_least" | "builder.require_at_most"
                                ) {
                                    "Dynamic"
                                } else {
                                    "Object"
                                },
                                argument.span,
                            ),
                            promoted: None,
                            optional: false,
                            default: None,
                            variadic: false,
                            span: argument.span,
                        })
                        .collect();
                    intrinsics.push(FnDecl {
                        name: Ident::new(&event_name, call.span),
                        decorators: Vec::new(),
                        type_params: Vec::new(),
                        params,
                        return_type: Some(TypeRef::new("Void", call.span)),
                        throws: None,
                        body: Block {
                            statements: Vec::new(),
                            span: call.span,
                        },
                        shared: false,
                        is_unsafe: false,
                        is_const: false,
                        is_generator: false,
                        span: call.span,
                    });
                } else {
                    visit_expression(
                        &mut call.callee,
                        target_binding,
                        payload_binding,
                        intrinsics,
                    )?;
                    for argument in &mut call.args {
                        visit_expression(
                            &mut argument.value,
                            target_binding,
                            payload_binding,
                            intrinsics,
                        )?;
                    }
                }
            }
            Expr::Unary(value) => visit_expression(
                &mut value.operand,
                target_binding,
                payload_binding,
                intrinsics,
            )?,
            Expr::Binary(value) => {
                visit_expression(&mut value.left, target_binding, payload_binding, intrinsics)?;
                visit_expression(
                    &mut value.right,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
            }
            Expr::Range(value) => {
                visit_expression(
                    &mut value.start,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
                visit_expression(&mut value.end, target_binding, payload_binding, intrinsics)?;
                if let Some(step) = &mut value.step {
                    visit_expression(step, target_binding, payload_binding, intrinsics)?;
                }
            }
            Expr::Collection(value) => {
                for element in &mut value.elements {
                    match element {
                        CollectionElement::Scalar(expression) => {
                            visit_expression(
                                expression,
                                target_binding,
                                payload_binding,
                                intrinsics,
                            )?;
                        }
                        CollectionElement::Spread(spread) => {
                            visit_expression(
                                &mut spread.expr,
                                target_binding,
                                payload_binding,
                                intrinsics,
                            )?;
                        }
                    }
                }
            }
            Expr::Object(value) => {
                for element in &mut value.elements {
                    match element {
                        ObjectLiteralElement::Field(field) => {
                            if let Some(key) = &mut field.dynamic_key {
                                visit_expression(key, target_binding, payload_binding, intrinsics)?;
                            }
                            visit_expression(
                                &mut field.value,
                                target_binding,
                                payload_binding,
                                intrinsics,
                            )?;
                        }
                        ObjectLiteralElement::Spread(spread) => {
                            visit_expression(
                                &mut spread.expr,
                                target_binding,
                                payload_binding,
                                intrinsics,
                            )?;
                        }
                    }
                }
            }
            Expr::If(value) => visit_if(value, target_binding, payload_binding, intrinsics)?,
            Expr::Ternary(value) => {
                visit_expression(
                    &mut value.condition,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
                visit_expression(
                    &mut value.when_true,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
                visit_expression(
                    &mut value.when_false,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
            }
            Expr::Increment(value) => {
                visit_assignment_target(
                    &mut value.target,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
            }
            Expr::Field(value) => visit_expression(
                &mut value.object,
                target_binding,
                payload_binding,
                intrinsics,
            )?,
            Expr::Index(value) => {
                visit_expression(
                    &mut value.receiver,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
                visit_expression(
                    &mut value.index,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
            }
            Expr::Slice(value) => {
                visit_expression(
                    &mut value.receiver,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
                for part in [&mut value.start, &mut value.end, &mut value.step]
                    .into_iter()
                    .flatten()
                {
                    visit_expression(part, target_binding, payload_binding, intrinsics)?;
                }
            }
            Expr::Match(value) => {
                visit_expression(
                    &mut value.scrutinee,
                    target_binding,
                    payload_binding,
                    intrinsics,
                )?;
                for acquisition in &mut value.acquisitions {
                    visit_expression(
                        &mut acquisition.expr,
                        target_binding,
                        payload_binding,
                        intrinsics,
                    )?;
                }
                for arm in &mut value.arms {
                    if let Pattern::Constant(expression) = &mut arm.pattern {
                        visit_expression(expression, target_binding, payload_binding, intrinsics)?;
                    }
                    visit_arm_body(&mut arm.body, target_binding, payload_binding, intrinsics)?;
                }
                if let Some(body) = &mut value.body {
                    visit_arm_body(body, target_binding, payload_binding, intrinsics)?;
                }
                if let Some(error) = &mut value.error {
                    visit_arm_body(&mut error.body, target_binding, payload_binding, intrinsics)?;
                }
            }
            Expr::Lambda(value) => {
                for parameter in &mut value.params {
                    if let Some(default) = &mut parameter.default {
                        visit_expression(default, target_binding, payload_binding, intrinsics)?;
                    }
                }
                match value.body.as_mut() {
                    LambdaBody::Expr(expression) => {
                        visit_expression(expression, target_binding, payload_binding, intrinsics)?;
                    }
                    LambdaBody::Block(block) => {
                        visit_block(block, target_binding, payload_binding, intrinsics)?
                    }
                }
            }
            Expr::Println(value) => {
                for argument in &mut value.args {
                    visit_expression(argument, target_binding, payload_binding, intrinsics)?;
                }
            }
            Expr::Cast(value) => {
                visit_expression(&mut value.expr, target_binding, payload_binding, intrinsics)?
            }
            Expr::Satisfies(value) => {
                visit_expression(&mut value.expr, target_binding, payload_binding, intrinsics)?;
            }
            Expr::Interpolated(value) => {
                for part in &mut value.parts {
                    if let InterpolatedPart::Expr(expression) = part {
                        visit_expression(expression, target_binding, payload_binding, intrinsics)?;
                    }
                }
            }
            Expr::Unsafe(value) => {
                visit_block(&mut value.body, target_binding, payload_binding, intrinsics)?
            }
            Expr::Commit(value) => {
                visit_block(&mut value.body, target_binding, payload_binding, intrinsics)?
            }
            Expr::Parallel(value) => {
                for (_, option) in &mut value.options {
                    visit_expression(option, target_binding, payload_binding, intrinsics)?;
                }
                visit_block(&mut value.body, target_binding, payload_binding, intrinsics)?;
            }
            Expr::Transfer(value) => {
                visit_expression(&mut value.expr, target_binding, payload_binding, intrinsics)?
            }
            Expr::Tuple(value) => {
                for element in &mut value.elements {
                    visit_expression(element, target_binding, payload_binding, intrinsics)?;
                }
            }
            Expr::Spawn(value) => match &mut value.body {
                SpawnBody::Expr(expression) => {
                    visit_expression(expression, target_binding, payload_binding, intrinsics)?;
                }
                SpawnBody::Block(block) => {
                    visit_block(block, target_binding, payload_binding, intrinsics)?
                }
            },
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
        Ok(())
    }

    let mut intrinsics = Vec::new();
    visit_block(block, target_binding, payload_binding, &mut intrinsics)?;
    Ok(intrinsics)
}

/// Where the list of values of a decorator is, when other parameters follow.
fn variadic_before_the_end(parameters: &[Param]) -> Option<usize> {
    parameters
        .iter()
        .position(|parameter| parameter.variadic)
        .filter(|index| index + 1 < parameters.len())
}

/// The arguments of an application in the order of its function, where the
/// list of values that is at `values` comes last. The parameters after the
/// list are only given by name, so the others take their default.
fn with_values_last(parameters: &[Param], values: usize, given: Vec<Arg>) -> Vec<Arg> {
    let mut fixed: Vec<Option<Arg>> = parameters.iter().map(|_| None).collect();
    let mut listed = Vec::new();
    let mut next = 0;
    for mut argument in given {
        let index = match argument.name.take() {
            Some(name) => parameters
                .iter()
                .position(|parameter| parameter.name.name == name.name)
                .unwrap_or(values),
            None if argument.is_spread => values,
            None => {
                while next < values && fixed[next].is_some() {
                    next += 1;
                }
                next
            }
        };
        if index == values {
            listed.push(argument);
        } else {
            fixed[index] = Some(argument);
        }
    }
    parameters
        .iter()
        .zip(fixed)
        .filter(|(parameter, _)| !parameter.variadic)
        .filter_map(|(parameter, argument)| {
            argument
                .or_else(|| parameter.default.clone().map(Arg::positional))
                .or_else(|| {
                    parameter.optional.then(|| {
                        Arg::positional(Expr::Null(zirk_ast::NullLit {
                            span: parameter.span,
                        }))
                    })
                })
        })
        .chain(listed)
        .collect()
}

fn decorator_target_metadata_classes(name: &str, span: Span) -> Vec<ClassDecl> {
    let member_name = format!("{name}.member");
    let parameter_name = format!("{name}.parameter");
    let type_parameter_name = format!("{name}.type_parameter");
    let decorator_name = format!("{name}.decorator");
    let argument_name = format!("{name}.argument");
    let family_name = format!("{name}.family");
    let string_field = |name: &str| FieldDecl {
        name: Ident::new(name, span),
        decorators: Vec::new(),
        ty: TypeRef::new("String", span),
        visibility: Visibility::Public,
        mutability: Mutability::Immutable,
        explicit_modifiers: true,
        default: None,
        is_static: false,
        span,
    };
    let boolean_field = |name: &str| FieldDecl {
        name: Ident::new(name, span),
        decorators: Vec::new(),
        ty: TypeRef::new("Boolean", span),
        visibility: Visibility::Public,
        mutability: Mutability::Immutable,
        explicit_modifiers: true,
        default: None,
        is_static: false,
        span,
    };
    let list_field = |name: &str, element: &str| {
        let mut ty = TypeRef::new("List", span);
        ty.arguments.push(TypeRef::new(element, span));
        FieldDecl {
            name: Ident::new(name, span),
            decorators: Vec::new(),
            ty,
            visibility: Visibility::Public,
            mutability: Mutability::Strict,
            explicit_modifiers: true,
            default: None,
            is_static: false,
            span,
        }
    };
    let record_class = |record_name: &str, fields: Vec<FieldDecl>| ClassDecl {
        name: Ident::new(record_name, span),
        decorators: Vec::new(),
        kind: ClassKind::Class,
        type_params: Vec::new(),
        implements: Vec::new(),
        extends: None,
        fields,
        constructors: Vec::new(),
        methods: Vec::new(),
        nested: Vec::new(),
        is_final: true,
        is_inner: false,
        shared: false,
        span,
    };
    let strict_fields = |fields: Vec<FieldDecl>| {
        fields
            .into_iter()
            .map(|mut field| {
                field.mutability = Mutability::Strict;
                field.explicit_modifiers = true;
                field
            })
            .collect::<Vec<_>>()
    };
    let member = record_class(
        &member_name,
        strict_fields(
            [
                "name",
                "kind",
                "type_name",
                "signature",
                "visibility",
                "mutability",
            ]
            .into_iter()
            .map(string_field)
            .chain(["is_static", "has_body"].into_iter().map(boolean_field))
            .chain([
                list_field("decorators", &decorator_name),
                list_field("parameters", &parameter_name),
                // Last, because packages read the others by position.
                boolean_field("has_default"),
            ])
            .collect(),
        ),
    );
    let decorator = record_class(
        &decorator_name,
        strict_fields(vec![
            string_field("name"),
            string_field("package_name"),
            list_field("arguments", &argument_name),
            list_field("families", &family_name),
        ]),
    );
    let family = record_class(
        &family_name,
        strict_fields(["name", "package_name"].map(string_field).into()),
    );
    let argument = record_class(
        &argument_name,
        strict_fields(vec![
            string_field("name"),
            string_field("type_name"),
            string_field("value"),
            boolean_field("is_null"),
            list_field("values", "String"),
            string_field("package_name"),
            list_field("package_names", "String"),
        ]),
    );
    let parameter = record_class(
        &parameter_name,
        strict_fields(
            ["name", "type_name", "visibility", "mutability"]
                .into_iter()
                .map(string_field)
                .chain(["position"].into_iter().map(|field| FieldDecl {
                    name: Ident::new(field, span),
                    decorators: Vec::new(),
                    ty: TypeRef::new("Int64", span),
                    visibility: Visibility::Public,
                    mutability: Mutability::Strict,
                    explicit_modifiers: true,
                    default: None,
                    is_static: false,
                    span,
                }))
                .chain(
                    ["is_optional", "is_variadic", "has_default"]
                        .into_iter()
                        .map(boolean_field),
                )
                .chain(std::iter::once(list_field("decorators", &decorator_name)))
                .collect(),
        ),
    );
    let type_parameter = record_class(
        &type_parameter_name,
        strict_fields(
            ["name", "default_type", "variance"]
                .into_iter()
                .map(string_field)
                .chain(std::iter::once(list_field("constraints", "String")))
                .collect(),
        ),
    );
    let target = record_class(
        name,
        strict_fields(
            [
                "name",
                "kind",
                "type_name",
                "signature",
                "visibility",
                "mutability",
                "source_file",
                "source_start",
                "source_end",
                "position",
            ]
            .into_iter()
            .map(string_field)
            .chain(
                [
                    "is_static",
                    "is_abstract",
                    "has_body",
                    "is_optional",
                    "is_variadic",
                ]
                .into_iter()
                .map(boolean_field),
            )
            .chain([
                list_field("members", &member_name),
                list_field("parameters", &parameter_name),
                list_field("type_parameters", &type_parameter_name),
                list_field("contracts", "String"),
                // Last, because packages read the others by position.
                list_field("owner_decorators", &decorator_name),
                list_field("decorators", &decorator_name),
            ])
            .collect(),
        ),
    );
    vec![
        argument,
        family,
        decorator,
        member,
        parameter,
        type_parameter,
        target,
    ]
}

fn decorator_application_group_classes(
    parameters: &[Param],
    span: Span,
    identity: &str,
) -> (ClassDecl, ClassDecl) {
    let arguments_name = format!("{identity}.arguments");
    let application_name = format!("{identity}.application");
    let arguments_class_span = Span::empty_in(span.file, span.start.saturating_add(10));
    let application_class_span = Span::empty_in(span.file, span.start.saturating_add(11));
    let mut arguments_fields = Vec::with_capacity(parameters.len());
    let mut argument_constructor = parameters.to_vec();
    for parameter in &mut argument_constructor {
        parameter.decorators.clear();
        parameter.promoted = None;
    }
    for parameter in parameters {
        let mut ty = parameter.ty.clone();
        if parameter.variadic {
            let mut list_type = TypeRef::new("List", parameter.span);
            list_type.arguments.push(ty);
            ty = list_type;
        } else if parameter.optional {
            ty.nullable = true;
        }
        arguments_fields.push(FieldDecl {
            name: parameter.name.clone(),
            decorators: Vec::new(),
            ty,
            visibility: Visibility::Public,
            mutability: Mutability::Mutable,
            explicit_modifiers: true,
            default: None,
            is_static: false,
            span: parameter.span,
        });
    }
    let argument_assignments = parameters
        .iter()
        .map(|parameter| {
            let field_span = parameter.span;
            Stmt::Assign(AssignStmt {
                target: AssignTarget::Field(FieldExpr {
                    object: Box::new(Expr::This(ThisExpr { span: field_span })),
                    name: parameter.name.clone(),
                    safe: false,
                    access: FieldAccess::Dot,
                    span: field_span,
                }),
                value: Expr::Path(parameter.name.clone()),
                span: field_span,
            })
        })
        .collect();
    let arguments_class = ClassDecl {
        name: Ident::new(&arguments_name, arguments_class_span),
        decorators: Vec::new(),
        kind: ClassKind::Class,
        type_params: Vec::new(),
        implements: Vec::new(),
        extends: None,
        fields: arguments_fields,
        constructors: vec![ConstructDecl {
            params: argument_constructor,
            throws: None,
            body: Block {
                statements: argument_assignments,
                span,
            },
            visibility: Visibility::Public,
            span,
        }],
        methods: Vec::new(),
        nested: Vec::new(),
        is_final: true,
        is_inner: false,
        shared: false,
        span: arguments_class_span,
    };
    let application_argument = Param {
        name: Ident::new("arguments", span),
        decorators: Vec::new(),
        ty: TypeRef::new(&arguments_name, span),
        promoted: None,
        optional: false,
        default: None,
        variadic: false,
        span,
    };
    let application_class = ClassDecl {
        name: Ident::new(&application_name, application_class_span),
        decorators: Vec::new(),
        kind: ClassKind::Class,
        type_params: Vec::new(),
        implements: Vec::new(),
        extends: None,
        fields: vec![FieldDecl {
            name: application_argument.name.clone(),
            decorators: Vec::new(),
            ty: application_argument.ty.clone(),
            visibility: Visibility::Public,
            mutability: Mutability::Mutable,
            explicit_modifiers: true,
            default: None,
            is_static: false,
            span,
        }],
        constructors: vec![ConstructDecl {
            params: vec![application_argument.clone()],
            throws: None,
            body: Block {
                statements: vec![Stmt::Assign(AssignStmt {
                    target: AssignTarget::Field(FieldExpr {
                        object: Box::new(Expr::This(ThisExpr { span })),
                        name: application_argument.name.clone(),
                        safe: false,
                        access: FieldAccess::Dot,
                        span,
                    }),
                    value: Expr::Path(application_argument.name),
                    span,
                })],
                span,
            },
            visibility: Visibility::Public,
            span,
        }],
        methods: Vec::new(),
        nested: Vec::new(),
        is_final: true,
        is_inner: false,
        shared: false,
        span: application_class_span,
    };
    (arguments_class, application_class)
}

fn decorator_target_metadata_input(
    sources: &SourceMap,
    program: &Program,
    application: &zirk_sema::ResolvedDecoratorApplication,
) -> CompileTimeInput {
    let mut data = DecoratorTargetInputData::new(sources, application);
    find_decorator_target_data(program, application, &mut data);
    data.contracts = contracts_for_target_data(program, &data);
    CompileTimeInput::Record(vec![
        CompileTimeInput::String(data.name),
        CompileTimeInput::String(data.kind),
        CompileTimeInput::String(data.ty),
        CompileTimeInput::String(data.signature),
        CompileTimeInput::String(data.visibility),
        CompileTimeInput::String(data.mutability),
        CompileTimeInput::String(data.source_file),
        CompileTimeInput::String(data.source_start),
        CompileTimeInput::String(data.source_end),
        CompileTimeInput::String(data.position),
        CompileTimeInput::Value(Value::Boolean(data.is_static)),
        CompileTimeInput::Value(Value::Boolean(data.is_abstract)),
        CompileTimeInput::Value(Value::Boolean(data.has_body)),
        CompileTimeInput::Value(Value::Boolean(data.is_optional)),
        CompileTimeInput::Value(Value::Boolean(data.is_variadic)),
        CompileTimeInput::Sequence(
            data.members
                .into_iter()
                .map(|member| member.into_input(&application.member_decorators))
                .collect(),
        ),
        CompileTimeInput::Sequence(
            data.parameters
                .into_iter()
                .map(|parameter| parameter.into_input(&application.member_decorators))
                .collect(),
        ),
        CompileTimeInput::Sequence(
            data.type_parameters
                .into_iter()
                .map(TargetTypeParameterMetadata::into_input)
                .collect(),
        ),
        CompileTimeInput::Sequence(
            data.contracts
                .into_iter()
                .map(CompileTimeInput::String)
                .collect(),
        ),
        member_decorators::of_owner(program, application),
        member_decorators::of_target(application),
    ])
}

fn contracts_for_type_name(program: &Program, type_name: &str) -> Vec<String> {
    fn find_contracts<'a>(contracts: &'a [ContractDecl], name: &str) -> Option<&'a ContractDecl> {
        contracts.iter().find(|contract| contract.name.name == name)
    }

    fn find_contract_by_name<'a>(program: &'a Program, name: &str) -> Option<&'a ContractDecl> {
        find_contracts(&program.contracts, name).or_else(|| {
            program
                .modules
                .iter()
                .find_map(|module| find_contract_by_name(&module.body, name))
        })
    }

    fn add_contract(
        program: &Program,
        contract_name: &str,
        visited: &mut HashSet<String>,
        output: &mut Vec<String>,
    ) {
        if !visited.insert(format!("contract:{contract_name}")) {
            return;
        }
        if !output.iter().any(|name| name == contract_name) {
            output.push(contract_name.to_owned());
        }
        if let Some(contract) = find_contract_by_name(program, contract_name) {
            for parent in &contract.implements {
                add_contract(program, &parent.name, visited, output);
            }
        }
    }

    fn add_contracts(
        program: &Program,
        class: &ClassDecl,
        visited: &mut HashSet<String>,
        output: &mut Vec<String>,
    ) {
        if !visited.insert(format!("class:{}", class.name.name)) {
            return;
        }
        for contract in &class.implements {
            add_contract(program, &contract.name, visited, output);
        }
        if let Some(base_name) = &class.extends
            && let Some(base) = find_class_by_name(program, &base_name.name)
        {
            add_contracts(program, base, visited, output);
        }
    }

    fn find_in_classes<'a>(classes: &'a [ClassDecl], name: &str) -> Option<&'a ClassDecl> {
        classes.iter().find_map(|class| {
            (class.name.name == name)
                .then_some(class)
                .or_else(|| find_in_classes(&class.nested, name))
        })
    }

    fn find_class_by_name<'a>(program: &'a Program, name: &str) -> Option<&'a ClassDecl> {
        find_in_classes(&program.classes, name).or_else(|| {
            program
                .modules
                .iter()
                .find_map(|module| find_class_by_name(&module.body, name))
        })
    }

    let base_name = type_name
        .split_once('<')
        .map_or(type_name, |(base, _)| base)
        .trim_end_matches('?');
    let Some(class) = find_class_by_name(program, base_name) else {
        return Vec::new();
    };
    let mut output = Vec::new();
    add_contracts(program, class, &mut HashSet::new(), &mut output);
    output
}

fn contracts_for_target_data(program: &Program, data: &DecoratorTargetInputData) -> Vec<String> {
    fn find_contract<'a>(program: &'a Program, name: &str) -> Option<&'a ContractDecl> {
        program
            .contracts
            .iter()
            .find(|contract| contract.name.name == name)
            .or_else(|| {
                program
                    .modules
                    .iter()
                    .find_map(|module| find_contract(&module.body, name))
            })
    }

    fn append_contract_closure(
        program: &Program,
        name: &str,
        visited: &mut HashSet<String>,
        output: &mut Vec<String>,
    ) {
        if !visited.insert(name.to_owned()) {
            return;
        }
        if !output.iter().any(|existing| existing == name) {
            output.push(name.to_owned());
        }
        if let Some(contract) = find_contract(program, name) {
            for parent in &contract.implements {
                let parent_name = parent
                    .name
                    .split_once('<')
                    .map_or(parent.name.as_str(), |(name, _)| name);
                append_contract_closure(program, parent_name, visited, output);
            }
        }
    }

    let mut output = contracts_for_type_name(program, &data.ty);
    let type_name = data
        .ty
        .split_once('<')
        .map_or(data.ty.as_str(), |(name, _)| name)
        .trim_end_matches('?');
    for parameter in &data.type_parameters {
        if parameter.name != type_name {
            continue;
        }
        for constraint in &parameter.constraints {
            let contract_name = constraint
                .trim()
                .split_once('<')
                .map_or(constraint.trim(), |(name, _)| name)
                .trim_end_matches('?');
            append_contract_closure(program, contract_name, &mut HashSet::new(), &mut output);
        }
    }
    output
}

#[derive(Debug)]
struct DecoratorTargetInputData {
    name: String,
    kind: String,
    ty: String,
    signature: String,
    visibility: String,
    mutability: String,
    source_file: String,
    source_start: String,
    source_end: String,
    position: String,
    is_static: bool,
    is_abstract: bool,
    has_body: bool,
    is_optional: bool,
    is_variadic: bool,
    members: Vec<TargetMemberMetadata>,
    parameters: Vec<TargetParameterMetadata>,
    type_parameters: Vec<TargetTypeParameterMetadata>,
    contracts: Vec<String>,
}

#[derive(Debug, Clone)]
struct TargetMemberMetadata {
    name: String,
    kind: String,
    type_name: String,
    signature: String,
    visibility: String,
    mutability: String,
    is_static: bool,
    has_body: bool,
    /// Whether a field declares a value of its own.
    has_default: bool,
    parameters: Vec<TargetParameterMetadata>,
    span: Span,
}

impl TargetMemberMetadata {
    fn into_input(self, decorators: &[zirk_sema::MemberDecorator]) -> CompileTimeInput {
        let own = decorators
            .iter()
            .filter(|decorator| decorator.member == self.span)
            .collect::<Vec<_>>();
        CompileTimeInput::Record(vec![
            CompileTimeInput::String(self.name),
            CompileTimeInput::String(self.kind),
            CompileTimeInput::String(self.type_name),
            CompileTimeInput::String(self.signature),
            CompileTimeInput::String(self.visibility),
            CompileTimeInput::String(self.mutability),
            CompileTimeInput::Value(Value::Boolean(self.is_static)),
            CompileTimeInput::Value(Value::Boolean(self.has_body)),
            member_decorators::input(&own),
            CompileTimeInput::Sequence(
                self.parameters
                    .into_iter()
                    .map(|parameter| parameter.into_input(decorators))
                    .collect(),
            ),
            CompileTimeInput::Value(Value::Boolean(self.has_default)),
        ])
    }
}

#[derive(Debug, Clone)]
struct TargetParameterMetadata {
    name: String,
    type_name: String,
    visibility: String,
    mutability: String,
    position: usize,
    is_optional: bool,
    is_variadic: bool,
    has_default: bool,
    span: Span,
}

impl TargetParameterMetadata {
    fn from_parameter(parameter: &Param, position: usize) -> Self {
        Self {
            name: parameter.name.name.clone(),
            type_name: type_ref_display(&parameter.ty),
            visibility: parameter
                .promoted
                .map(|promoted| promoted.visibility.as_str().to_owned())
                .unwrap_or_default(),
            mutability: parameter
                .promoted
                .map(|promoted| mutability_name(promoted.mutability).to_owned())
                .unwrap_or_default(),
            position,
            is_optional: parameter.optional,
            is_variadic: parameter.variadic,
            has_default: parameter.default.is_some(),
            span: parameter.span,
        }
    }

    fn into_input(self, decorators: &[zirk_sema::MemberDecorator]) -> CompileTimeInput {
        let own = decorators
            .iter()
            .filter(|decorator| decorator.member == self.span)
            .collect::<Vec<_>>();
        CompileTimeInput::Record(vec![
            CompileTimeInput::String(self.name),
            CompileTimeInput::String(self.type_name),
            CompileTimeInput::String(self.visibility),
            CompileTimeInput::String(self.mutability),
            CompileTimeInput::Value(
                Value::integer(
                    i64::try_from(self.position).unwrap_or(i64::MAX) as i128,
                    zirk_ir::IntWidth::I64,
                )
                .expect("every i64 value is valid Int64 metadata"),
            ),
            CompileTimeInput::Value(Value::Boolean(self.is_optional)),
            CompileTimeInput::Value(Value::Boolean(self.is_variadic)),
            CompileTimeInput::Value(Value::Boolean(self.has_default)),
            member_decorators::input(&own),
        ])
    }
}

#[derive(Debug, Clone)]
struct TargetTypeParameterMetadata {
    name: String,
    constraints: Vec<String>,
    default_type: String,
    variance: String,
}

impl TargetTypeParameterMetadata {
    fn from_type_parameter(parameter: &TypeParam) -> Self {
        Self {
            name: parameter.name.name.clone(),
            constraints: parameter.constraints.iter().map(type_ref_display).collect(),
            default_type: parameter
                .default
                .as_ref()
                .map(type_ref_display)
                .unwrap_or_default(),
            variance: match parameter.variance {
                Variance::Invariant => "invariant",
                Variance::In => "in",
                Variance::Out => "out",
            }
            .into(),
        }
    }

    fn into_input(self) -> CompileTimeInput {
        CompileTimeInput::Record(vec![
            CompileTimeInput::String(self.name),
            CompileTimeInput::String(self.default_type),
            CompileTimeInput::String(self.variance),
            CompileTimeInput::Sequence(
                self.constraints
                    .into_iter()
                    .map(CompileTimeInput::String)
                    .collect(),
            ),
        ])
    }
}

impl DecoratorTargetInputData {
    fn new(sources: &SourceMap, application: &zirk_sema::ResolvedDecoratorApplication) -> Self {
        let location = sources.location(application.target_span);
        let source_file = sources
            .file(application.target_span.file)
            .identity()
            .map(|identity| {
                let source_path = std::path::Path::new(&identity.written_path)
                    .canonicalize()
                    .unwrap_or_else(|_| std::path::PathBuf::from(&identity.written_path));
                let package_root = std::path::Path::new(&identity.package_root)
                    .canonicalize()
                    .unwrap_or_else(|_| std::path::PathBuf::from(&identity.package_root));
                let relative = source_path
                    .strip_prefix(&package_root)
                    .map(|path| path.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| identity.canonical_module_path.replace('.', "/"));
                format!("{}/{relative}", identity.package)
            })
            .unwrap_or_else(|| {
                std::path::Path::new(&location.file)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(&location.file)
                    .to_owned()
            });
        Self {
            name: application.target_name.clone(),
            kind: decorator_target_name(application.target_kind).to_owned(),
            ty: String::new(),
            signature: String::new(),
            visibility: String::new(),
            mutability: String::new(),
            source_file,
            source_start: application.target_span.start.to_string(),
            source_end: application.target_span.end.to_string(),
            position: String::new(),
            is_static: false,
            is_abstract: false,
            has_body: false,
            is_optional: false,
            is_variadic: false,
            members: Vec::new(),
            parameters: Vec::new(),
            type_parameters: Vec::new(),
            contracts: Vec::new(),
        }
    }
}

fn find_decorator_target_data(
    program: &Program,
    application: &zirk_sema::ResolvedDecoratorApplication,
    data: &mut DecoratorTargetInputData,
) -> bool {
    fn parameters_metadata(parameters: &[Param]) -> Vec<TargetParameterMetadata> {
        parameters
            .iter()
            .enumerate()
            .map(|(position, parameter)| {
                TargetParameterMetadata::from_parameter(parameter, position)
            })
            .collect()
    }

    fn type_parameters_metadata(parameters: &[TypeParam]) -> Vec<TargetTypeParameterMetadata> {
        parameters
            .iter()
            .map(TargetTypeParameterMetadata::from_type_parameter)
            .collect()
    }

    fn extend_type_parameters(
        data: &mut DecoratorTargetInputData,
        parameters: impl IntoIterator<Item = TypeParam>,
    ) {
        data.type_parameters = parameters
            .into_iter()
            .map(|parameter| TargetTypeParameterMetadata::from_type_parameter(&parameter))
            .collect();
    }

    fn field_metadata(field: &FieldDecl) -> TargetMemberMetadata {
        TargetMemberMetadata {
            name: field.name.name.clone(),
            kind: "attribute".into(),
            type_name: type_ref_display(&field.ty),
            signature: format!("{}: {}", field.name.name, type_ref_display(&field.ty)),
            visibility: field.visibility.as_str().into(),
            mutability: mutability_name(field.mutability).into(),
            is_static: field.is_static,
            has_body: false,
            has_default: field.default.is_some(),
            parameters: Vec::new(),
            span: field.span,
        }
    }

    fn method_metadata(method: &MethodDecl) -> TargetMemberMetadata {
        TargetMemberMetadata {
            name: method.name.name.clone(),
            kind: "method".into(),
            type_name: method
                .return_type
                .as_ref()
                .map(type_ref_display)
                .unwrap_or_default(),
            signature: callable_signature(
                &method.params,
                method.return_type.as_ref(),
                method.throws.as_ref(),
                &method.type_params,
            ),
            visibility: method.visibility.as_str().into(),
            mutability: String::new(),
            is_static: method.is_static,
            has_body: method.body.is_some(),
            has_default: false,
            parameters: parameters_metadata(&method.params),
            span: method.span,
        }
    }

    fn constructor_metadata(constructor: &ConstructDecl) -> TargetMemberMetadata {
        TargetMemberMetadata {
            name: "construct".into(),
            kind: "constructor".into(),
            type_name: String::new(),
            signature: format!(
                "construct({})",
                constructor
                    .params
                    .iter()
                    .map(parameter_display)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            visibility: constructor.visibility.as_str().into(),
            mutability: String::new(),
            is_static: false,
            has_body: true,
            has_default: false,
            parameters: parameters_metadata(&constructor.params),
            span: constructor.span,
        }
    }

    fn fill_parameter(data: &mut DecoratorTargetInputData, parameter: &Param, position: usize) {
        data.ty = type_ref_display(&parameter.ty);
        data.position = position.to_string();
        data.is_optional = parameter.optional;
        data.is_variadic = parameter.variadic;
        data.parameters = vec![TargetParameterMetadata::from_parameter(parameter, position)];
        if let Some(promoted) = parameter.promoted {
            data.visibility = promoted.visibility.as_str().to_owned();
            data.mutability = mutability_name(promoted.mutability).to_owned();
        }
    }

    #[allow(clippy::too_many_arguments)] // One target callable is projected into a fixed metadata record.
    fn fill_callable(
        data: &mut DecoratorTargetInputData,
        params: &[Param],
        returns: Option<&TypeRef>,
        throws: Option<&TypeRef>,
        type_params: &[TypeParam],
        visibility: &str,
        is_static: bool,
        is_abstract: bool,
        has_body: bool,
    ) {
        data.ty = returns.map(type_ref_display).unwrap_or_default();
        data.signature = callable_signature(params, returns, throws, type_params);
        data.visibility = visibility.to_owned();
        data.is_static = is_static;
        data.is_abstract = is_abstract;
        data.has_body = has_body;
        data.parameters = parameters_metadata(params);
        data.type_parameters = type_parameters_metadata(type_params);
    }

    fn class_data(
        class: &ClassDecl,
        application: &zirk_sema::ResolvedDecoratorApplication,
        data: &mut DecoratorTargetInputData,
    ) -> bool {
        if application.target_kind == DecoratorTargetKind::Class
            && class.span == application.target_span
        {
            data.ty = class.name.name.clone();
            data.visibility = if class.shared { "public" } else { "private" }.into();
            data.is_abstract = class.kind == ClassKind::Abstract;
            data.type_parameters = type_parameters_metadata(&class.type_params);
            data.members.extend(
                class
                    .fields
                    .iter()
                    .filter(|field| field.visibility == Visibility::Public)
                    .map(field_metadata),
            );
            data.members.extend(
                class
                    .methods
                    .iter()
                    .filter(|method| method.visibility == Visibility::Public)
                    .map(method_metadata),
            );
            data.members.extend(
                class
                    .constructors
                    .iter()
                    .filter(|constructor| constructor.visibility == Visibility::Public)
                    .map(constructor_metadata),
            );
            return true;
        }
        for field in declared_fields(class) {
            if application.target_kind == DecoratorTargetKind::Attribute
                && field.span == application.target_span
            {
                data.ty = type_ref_display(field.ty);
                data.visibility = field.visibility.as_str().to_owned();
                data.mutability = mutability_name(field.mutability).to_owned();
                data.type_parameters = type_parameters_metadata(&class.type_params);
                return true;
            }
        }
        for constructor in &class.constructors {
            for (position, parameter) in constructor.params.iter().enumerate() {
                if application.target_kind == DecoratorTargetKind::Parameter
                    && parameter.span == application.target_span
                {
                    fill_parameter(data, parameter, position);
                    data.visibility = constructor.visibility.as_str().to_owned();
                    data.signature = format!(
                        "construct({})",
                        constructor
                            .params
                            .iter()
                            .map(parameter_display)
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    data.parameters = parameters_metadata(&constructor.params);
                    data.type_parameters = type_parameters_metadata(&class.type_params);
                    return true;
                }
            }
        }
        for method in &class.methods {
            if application.target_kind == DecoratorTargetKind::Method
                && method.span == application.target_span
            {
                fill_callable(
                    data,
                    &method.params,
                    method.return_type.as_ref(),
                    method.throws.as_ref(),
                    &method.type_params,
                    method.visibility.as_str(),
                    method.is_static,
                    method.is_abstract,
                    method.body.is_some(),
                );
                extend_type_parameters(
                    data,
                    class.type_params.iter().chain(&method.type_params).cloned(),
                );
                return true;
            }
            for (position, parameter) in method.params.iter().enumerate() {
                if application.target_kind == DecoratorTargetKind::Parameter
                    && parameter.span == application.target_span
                {
                    fill_parameter(data, parameter, position);
                    data.visibility = method.visibility.as_str().to_owned();
                    data.signature = callable_signature(
                        &method.params,
                        method.return_type.as_ref(),
                        method.throws.as_ref(),
                        &method.type_params,
                    );
                    data.parameters = parameters_metadata(&method.params);
                    data.has_body = method.body.is_some();
                    data.is_static = method.is_static;
                    extend_type_parameters(
                        data,
                        class.type_params.iter().chain(&method.type_params).cloned(),
                    );
                    return true;
                }
            }
        }
        class
            .nested
            .iter()
            .any(|nested| class_data(nested, application, data))
    }

    for class in &program.classes {
        if class_data(class, application, data) {
            return true;
        }
    }
    for contract in &program.contracts {
        for method in &contract.methods {
            if application.target_kind == DecoratorTargetKind::Method
                && method.span == application.target_span
            {
                fill_callable(
                    data,
                    &method.params,
                    method.return_type.as_ref(),
                    method.throws.as_ref(),
                    &method.type_params,
                    "public",
                    method.is_static,
                    method.is_abstract,
                    method.body.is_some(),
                );
                extend_type_parameters(
                    data,
                    contract
                        .type_params
                        .iter()
                        .chain(&method.type_params)
                        .cloned(),
                );
                return true;
            }
            for (position, parameter) in method.params.iter().enumerate() {
                if application.target_kind == DecoratorTargetKind::Parameter
                    && parameter.span == application.target_span
                {
                    fill_parameter(data, parameter, position);
                    data.signature = callable_signature(
                        &method.params,
                        method.return_type.as_ref(),
                        method.throws.as_ref(),
                        &method.type_params,
                    );
                    data.parameters = parameters_metadata(&method.params);
                    data.has_body = method.body.is_some();
                    data.is_static = method.is_static;
                    data.visibility = "public".into();
                    extend_type_parameters(
                        data,
                        contract
                            .type_params
                            .iter()
                            .chain(&method.type_params)
                            .cloned(),
                    );
                    return true;
                }
            }
        }
    }
    for function in &program.functions {
        if application.target_kind == DecoratorTargetKind::Function
            && function.span == application.target_span
        {
            fill_callable(
                data,
                &function.params,
                function.return_type.as_ref(),
                function.throws.as_ref(),
                &function.type_params,
                if function.shared { "public" } else { "private" },
                false,
                false,
                true,
            );
            return true;
        }
        for (position, parameter) in function.params.iter().enumerate() {
            if application.target_kind == DecoratorTargetKind::Parameter
                && parameter.span == application.target_span
            {
                fill_parameter(data, parameter, position);
                data.visibility = if function.shared { "public" } else { "private" }.into();
                data.signature = callable_signature(
                    &function.params,
                    function.return_type.as_ref(),
                    function.throws.as_ref(),
                    &function.type_params,
                );
                data.parameters = parameters_metadata(&function.params);
                data.has_body = true;
                data.type_parameters = type_parameters_metadata(&function.type_params);
                return true;
            }
        }
    }
    program
        .modules
        .iter()
        .any(|module| find_decorator_target_data(&module.body, application, data))
}

fn callable_signature(
    parameters: &[Param],
    returns: Option<&TypeRef>,
    throws: Option<&TypeRef>,
    type_parameters: &[TypeParam],
) -> String {
    let generic = if type_parameters.is_empty() {
        String::new()
    } else {
        format!(
            "<{}>",
            type_parameters
                .iter()
                .map(type_parameter_display)
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let mut signature = format!(
        "{generic}({}) -> {}",
        parameters
            .iter()
            .map(parameter_display)
            .collect::<Vec<_>>()
            .join(", "),
        returns
            .map(type_ref_display)
            .unwrap_or_else(|| "inferred".into())
    );
    if let Some(throws) = throws {
        signature.push_str(" throws ");
        signature.push_str(&type_ref_display(throws));
    }
    signature
}

fn parameter_display(parameter: &Param) -> String {
    format!(
        "{}{}{}: {}",
        if parameter.variadic { "..." } else { "" },
        parameter.name.name,
        if parameter.optional { "?" } else { "" },
        type_ref_display(&parameter.ty)
    )
}

fn type_parameter_display(parameter: &TypeParam) -> String {
    let mut text = parameter.name.name.clone();
    if !parameter.constraints.is_empty() {
        text.push_str(" from ");
        text.push_str(
            &parameter
                .constraints
                .iter()
                .map(type_ref_display)
                .collect::<Vec<_>>()
                .join(" & "),
        );
    }
    if let Some(default) = &parameter.default {
        text.push_str(" = ");
        text.push_str(&type_ref_display(default));
    }
    text
}

fn type_ref_display(ty: &TypeRef) -> String {
    if let Some(function) = &ty.function {
        let parameters = function
            .params
            .iter()
            .map(|parameter| {
                let label = parameter
                    .label
                    .as_ref()
                    .map(|label| format!("{}: ", label.name))
                    .unwrap_or_default();
                format!("{label}{}", type_ref_display(&parameter.ty))
            })
            .collect::<Vec<_>>()
            .join(", ");
        return format!(
            "Fn({parameters}) => {}",
            type_ref_display(&function.returns)
        );
    }
    let mut text = ty.name.clone();
    if !ty.arguments.is_empty() {
        text.push('<');
        text.push_str(
            &ty.arguments
                .iter()
                .map(type_ref_display)
                .collect::<Vec<_>>()
                .join(", "),
        );
        text.push('>');
    }
    if ty.nullable {
        text.push('?');
    }
    for member in &ty.union_with {
        text.push_str(" | ");
        text.push_str(&type_ref_display(member));
    }
    for member in &ty.intersection_with {
        text.push_str(" & ");
        text.push_str(&type_ref_display(member));
    }
    text
}

#[derive(Default)]
struct DecoratorPhaseBindings {
    context: Option<String>,
    applications: Option<String>,
}

/// Specializes a top-level `match target.transform` for one compile-time
/// phase. This removes the compile-time-only phase enum before lowering the
/// selected pure body to ordinary, verified IR.
fn specialize_decorator_transform_phase(
    block: &mut Block,
    target_binding: &str,
    phase: &str,
    repeatable: bool,
) -> Result<DecoratorPhaseBindings, String> {
    fn binding_name(pattern: &Pattern) -> Result<Option<String>, String> {
        match pattern {
            Pattern::Binding(binding) => Ok(Some(binding.name.clone())),
            Pattern::Wildcard(_) => Ok(None),
            _ => Err("decorator phase payloads accept only a binding or `_`".into()),
        }
    }

    fn phase_match(expression: &Expr, target_binding: &str) -> bool {
        matches!(expression, Expr::Field(field)
            if field.name.name == "transform"
                && !field.safe
                && matches!(field.object.as_ref(), Expr::Path(name) if name.name == target_binding))
    }

    fn selected_arm<'a>(value: &'a MatchExpr, phase: &str) -> Option<&'a MatchArm> {
        value
            .arms
            .iter()
            .find(|arm| {
                matches!(&arm.pattern, Pattern::Variant(pattern)
                if pattern.enum_name.name == "DecoratorTransform"
                    && pattern.variant.name == phase)
            })
            .or_else(|| {
                (phase == "Inspect").then(|| {
                    value.arms.iter().find(|arm| {
                        matches!(arm.pattern, Pattern::Wildcard(_) | Pattern::Binding(_))
                    })
                })?
            })
    }

    fn rewrite(
        block: &mut Block,
        target_binding: &str,
        phase: &str,
        repeatable: bool,
        bindings: &mut DecoratorPhaseBindings,
    ) -> Result<(), String> {
        let mut statements = Vec::with_capacity(block.statements.len());
        for mut statement in std::mem::take(&mut block.statements) {
            if let Stmt::Expr(expression) = &mut statement
                && let Expr::Match(value) = &expression.expr
                && phase_match(&value.scrutinee, target_binding)
            {
                if let Some(arm) = selected_arm(value, phase) {
                    if let Pattern::Variant(pattern) = &arm.pattern
                        && pattern.enum_name.name == "DecoratorTransform"
                        && pattern.variant.name == phase
                    {
                        if pattern.bindings.len() != if repeatable { 2 } else { 1 } {
                            return Err(format!(
                                "`{phase}` phase has {} payload(s), expected {} for this decorator",
                                pattern.bindings.len(),
                                if repeatable { 2 } else { 1 }
                            ));
                        }
                        bindings.context = binding_name(&pattern.bindings[0])?;
                        if repeatable {
                            bindings.applications = binding_name(&pattern.bindings[1])?;
                        }
                    }
                    let arm_span = arm.span;
                    match &arm.body {
                        ArmBody::Block(selected) => {
                            let mut selected = selected.clone();
                            if repeatable
                                && let Some(application_binding) = &bindings.applications
                                && application_binding != "applications"
                            {
                                let span = selected.span;
                                selected.statements.insert(
                                    0,
                                    Stmt::Let(LetStmt {
                                        mutability: Mutability::Strict,
                                        pattern: Pattern::Binding(Ident::new(
                                            application_binding,
                                            arm_span,
                                        )),
                                        ty: None,
                                        init: Some(Expr::Path(Ident::new(
                                            "applications",
                                            arm_span,
                                        ))),
                                        span,
                                    }),
                                );
                            }
                            rewrite(&mut selected, target_binding, phase, repeatable, bindings)?;
                            statements.extend(selected.statements);
                        }
                        ArmBody::Expr(expression) => {
                            statements.push(Stmt::Expr(ExprStmt {
                                expr: expression.clone(),
                                span: expression.span(),
                            }));
                        }
                    }
                }
                continue;
            }
            match &mut statement {
                Stmt::Block(nested) => {
                    rewrite(nested, target_binding, phase, repeatable, bindings)?
                }
                Stmt::If(branch) => {
                    rewrite(
                        &mut branch.then_branch,
                        target_binding,
                        phase,
                        repeatable,
                        bindings,
                    )?;
                    if let Some(ElseBranch::Block(nested)) = &mut branch.else_branch {
                        rewrite(nested, target_binding, phase, repeatable, bindings)?;
                    }
                }
                _ => {}
            }
            statements.push(statement);
        }
        block.statements = statements;
        Ok(())
    }

    let mut bindings = DecoratorPhaseBindings::default();
    rewrite(block, target_binding, phase, repeatable, &mut bindings)?;
    Ok(bindings)
}

/// Lowers the explicit inspection context to immutable target metadata and
/// the group's typed application list. The context itself is compile-time
/// syntax and never becomes a runtime object.
fn rewrite_decorator_context_accessors(
    target_block: &mut Block,
    target_binding: &str,
    context_binding: Option<&str>,
    applications_binding: Option<&str>,
    repeatable: bool,
) -> Result<(), String> {
    let Some(context_binding) = context_binding else {
        return Ok(());
    };

    fn expression(
        value: &mut Expr,
        target_binding: &str,
        context_binding: &str,
        applications_binding: Option<&str>,
        repeatable: bool,
    ) -> Result<(), String> {
        match value {
            Expr::Field(field) => {
                if let Expr::Path(receiver) = field.object.as_ref()
                    && receiver.name == context_binding
                {
                    let replacement = match field.name.name.as_str() {
                        "target" => Some(Expr::Path(Ident::new(target_binding, field.span))),
                        "phase" => Some(Expr::Str(StrLit {
                            value: "Inspect".into(),
                            span: field.span,
                        })),
                        "applications" if repeatable => Some(Expr::Path(Ident::new(
                            applications_binding.unwrap_or("applications"),
                            field.span,
                        ))),
                        "applications" => {
                            return Err(
                                "`context.applications` is available only to repeatable decorators"
                                    .into(),
                            );
                        }
                        _ => None,
                    };
                    if let Some(replacement) = replacement {
                        *value = replacement;
                        return Ok(());
                    }
                }
                expression(
                    &mut field.object,
                    target_binding,
                    context_binding,
                    applications_binding,
                    repeatable,
                )
            }
            Expr::Call(call) => {
                expression(
                    &mut call.callee,
                    target_binding,
                    context_binding,
                    applications_binding,
                    repeatable,
                )?;
                for argument in &mut call.args {
                    expression(
                        &mut argument.value,
                        target_binding,
                        context_binding,
                        applications_binding,
                        repeatable,
                    )?;
                }
                Ok(())
            }
            Expr::Binary(binary) => {
                expression(
                    &mut binary.left,
                    target_binding,
                    context_binding,
                    applications_binding,
                    repeatable,
                )?;
                expression(
                    &mut binary.right,
                    target_binding,
                    context_binding,
                    applications_binding,
                    repeatable,
                )
            }
            Expr::Unary(unary) => expression(
                &mut unary.operand,
                target_binding,
                context_binding,
                applications_binding,
                repeatable,
            ),
            Expr::Interpolated(interpolated) => {
                for part in &mut interpolated.parts {
                    if let InterpolatedPart::Expr(expression_value) = part {
                        expression(
                            expression_value,
                            target_binding,
                            context_binding,
                            applications_binding,
                            repeatable,
                        )?;
                    }
                }
                Ok(())
            }
            Expr::Match(value) => {
                expression(
                    &mut value.scrutinee,
                    target_binding,
                    context_binding,
                    applications_binding,
                    repeatable,
                )?;
                for arm in &mut value.arms {
                    match &mut arm.body {
                        ArmBody::Expr(value) => expression(
                            value,
                            target_binding,
                            context_binding,
                            applications_binding,
                            repeatable,
                        )?,
                        ArmBody::Block(value) => block(
                            value,
                            target_binding,
                            context_binding,
                            applications_binding,
                            repeatable,
                        )?,
                    }
                }
                Ok(())
            }
            Expr::Collection(collection) => {
                for element in &mut collection.elements {
                    match element {
                        CollectionElement::Scalar(value) => expression(
                            value,
                            target_binding,
                            context_binding,
                            applications_binding,
                            repeatable,
                        )?,
                        CollectionElement::Spread(value) => expression(
                            &mut value.expr,
                            target_binding,
                            context_binding,
                            applications_binding,
                            repeatable,
                        )?,
                    }
                }
                Ok(())
            }
            Expr::Path(_)
            | Expr::Int(_)
            | Expr::Float(_)
            | Expr::Duration(_)
            | Expr::Regex(_)
            | Expr::Char(_)
            | Expr::Str(_)
            | Expr::Bool(_)
            | Expr::Null(_)
            | Expr::This(_)
            | Expr::Super(_)
            | Expr::Variant(_) => Ok(()),
            _ => Ok(()),
        }
    }

    fn block(
        value: &mut Block,
        target_binding: &str,
        context_binding: &str,
        applications_binding: Option<&str>,
        repeatable: bool,
    ) -> Result<(), String> {
        for statement in &mut value.statements {
            match statement {
                Stmt::Let(statement) => {
                    if let Some(initializer) = &mut statement.init {
                        expression(
                            initializer,
                            target_binding,
                            context_binding,
                            applications_binding,
                            repeatable,
                        )?;
                    }
                }
                Stmt::Expr(statement) => expression(
                    &mut statement.expr,
                    target_binding,
                    context_binding,
                    applications_binding,
                    repeatable,
                )?,
                Stmt::Yield(statement) => expression(
                    &mut statement.value,
                    target_binding,
                    context_binding,
                    applications_binding,
                    repeatable,
                )?,
                Stmt::Return(statement) => {
                    if let Some(value) = &mut statement.value {
                        expression(
                            value,
                            target_binding,
                            context_binding,
                            applications_binding,
                            repeatable,
                        )?;
                    }
                }
                Stmt::Block(nested) => block(
                    nested,
                    target_binding,
                    context_binding,
                    applications_binding,
                    repeatable,
                )?,
                Stmt::If(branch) => {
                    expression(
                        &mut branch.condition,
                        target_binding,
                        context_binding,
                        applications_binding,
                        repeatable,
                    )?;
                    block(
                        &mut branch.then_branch,
                        target_binding,
                        context_binding,
                        applications_binding,
                        repeatable,
                    )?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    block(
        target_block,
        target_binding,
        context_binding,
        applications_binding,
        repeatable,
    )
}

fn rewrite_decorator_type_accessors(
    target_block: &mut Block,
    binding: &str,
    implemented_contracts: &[String],
) {
    fn is_target_type(expression: &Expr, binding: &str) -> bool {
        matches!(
            expression,
            Expr::Field(field)
                if field.name.name == "type"
                    && !field.safe
                    && matches!(field.object.as_ref(), Expr::Path(name) if name.name == binding)
        )
    }

    fn expression(value: &mut Expr, binding: &str, implemented_contracts: &[String]) {
        match value {
            Expr::Call(call) => {
                let implements = decorator_intrinsic_path(&call.callee)
                    .is_some_and(|path| path == format!("{binding}.type.implements"));
                if implements {
                    let contract_name = (call.args.len() == 1
                        && call.args[0].name.is_none()
                        && !call.args[0].is_spread)
                        .then(|| decorator_intrinsic_path(&call.args[0].value))
                        .flatten();
                    if let Some(contract_name) = contract_name {
                        *value = Expr::Bool(BoolLit {
                            value: implemented_contracts.contains(&contract_name),
                            span: call.span,
                        });
                    }
                } else {
                    expression(&mut call.callee, binding, implemented_contracts);
                    for argument in &mut call.args {
                        expression(&mut argument.value, binding, implemented_contracts);
                    }
                }
            }
            Expr::Field(field)
                if field.name.name == "name" && is_target_type(&field.object, binding) =>
            {
                let name_span = field.name.span;
                let span = field.span;
                let safe = field.safe;
                let access = field.access;
                let receiver = match field.object.as_ref() {
                    Expr::Field(type_field) => match type_field.object.as_ref() {
                        Expr::Path(target) => target.clone(),
                        _ => unreachable!("the target type accessor guard requires a path"),
                    },
                    _ => unreachable!("the target type accessor guard requires a field"),
                };
                *value = Expr::Field(FieldExpr {
                    object: Box::new(Expr::Path(receiver)),
                    name: Ident::new("type_name", name_span),
                    safe,
                    access,
                    span,
                });
            }
            Expr::Field(field) => expression(&mut field.object, binding, implemented_contracts),
            Expr::Binary(binary) => {
                expression(&mut binary.left, binding, implemented_contracts);
                expression(&mut binary.right, binding, implemented_contracts);
            }
            Expr::Unary(unary) => expression(&mut unary.operand, binding, implemented_contracts),
            Expr::Ternary(ternary) => {
                expression(&mut ternary.condition, binding, implemented_contracts);
                expression(&mut ternary.when_true, binding, implemented_contracts);
                expression(&mut ternary.when_false, binding, implemented_contracts);
            }
            Expr::If(if_expr) => if_statement(if_expr, binding, implemented_contracts),
            Expr::Interpolated(interpolated) => {
                for part in &mut interpolated.parts {
                    if let InterpolatedPart::Expr(value) = part {
                        expression(value, binding, implemented_contracts);
                    }
                }
            }
            Expr::Index(index) => {
                expression(&mut index.receiver, binding, implemented_contracts);
                expression(&mut index.index, binding, implemented_contracts);
            }
            Expr::Slice(slice) => {
                expression(&mut slice.receiver, binding, implemented_contracts);
                for value in [&mut slice.start, &mut slice.end, &mut slice.step]
                    .into_iter()
                    .flatten()
                {
                    expression(value, binding, implemented_contracts);
                }
            }
            Expr::Collection(collection) => {
                for item in &mut collection.elements {
                    match item {
                        CollectionElement::Scalar(value) => {
                            expression(value, binding, implemented_contracts)
                        }
                        CollectionElement::Spread(value) => {
                            expression(&mut value.expr, binding, implemented_contracts)
                        }
                    }
                }
            }
            Expr::Object(object) => {
                for element in &mut object.elements {
                    match element {
                        ObjectLiteralElement::Field(field) => {
                            if let Some(key) = &mut field.dynamic_key {
                                expression(key, binding, implemented_contracts);
                            }
                            expression(&mut field.value, binding, implemented_contracts);
                        }
                        ObjectLiteralElement::Spread(spread) => {
                            expression(&mut spread.expr, binding, implemented_contracts)
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn if_statement(value: &mut IfStmt, binding: &str, implemented_contracts: &[String]) {
        expression(&mut value.condition, binding, implemented_contracts);
        block(&mut value.then_branch, binding, implemented_contracts);
        if let Some(else_branch) = &mut value.else_branch {
            match else_branch {
                ElseBranch::Block(block_value) => {
                    block(block_value, binding, implemented_contracts)
                }
                ElseBranch::If(if_value) => if_statement(if_value, binding, implemented_contracts),
            }
        }
    }

    fn block(block_value: &mut Block, binding: &str, implemented_contracts: &[String]) {
        for statement in &mut block_value.statements {
            match statement {
                Stmt::Let(value) => {
                    if let Some(initializer) = &mut value.init {
                        expression(initializer, binding, implemented_contracts);
                    }
                }
                Stmt::MultiLet(value) => {
                    for initializer in &mut value.inits {
                        expression(initializer, binding, implemented_contracts);
                    }
                }
                Stmt::If(value) => if_statement(value, binding, implemented_contracts),
                Stmt::Yield(value) => {
                    expression(&mut value.value, binding, implemented_contracts);
                }
                Stmt::Return(value) => {
                    if let Some(result) = &mut value.value {
                        expression(result, binding, implemented_contracts);
                    }
                }
                Stmt::Expr(value) => expression(&mut value.expr, binding, implemented_contracts),
                Stmt::Block(value) => block(value, binding, implemented_contracts),
                _ => {}
            }
        }
    }

    block(target_block, binding, implemented_contracts);
}

fn mutability_name(mutability: Mutability) -> &'static str {
    match mutability {
        Mutability::Mutable => "mutable",
        Mutability::Immutable => "immutable",
        Mutability::Strict => "strict",
    }
}

/// Which functions of a module each of them calls. It is the same for every
/// entry of the module, so it is read once.
struct ModuleCalls<'a> {
    module: &'a zirk_ir::Module,
    functions: std::collections::HashMap<&'a str, usize>,
    called: Vec<Vec<usize>>,
}

impl<'a> ModuleCalls<'a> {
    fn new(module: &'a zirk_ir::Module) -> Self {
        let functions = (module.functions.iter().enumerate())
            .map(|(index, function)| (function.name.as_str(), index))
            .collect::<std::collections::HashMap<_, _>>();
        let instructions = |function: &'a zirk_ir::Function| {
            (function.blocks.iter()).flat_map(|block| &block.instructions)
        };
        let mut closure_targets = std::collections::HashMap::<u32, HashSet<&str>>::new();
        for instruction in module.functions.iter().flat_map(instructions) {
            if let zirk_ir::InstKind::MakeClosure { id, target, .. } = &instruction.kind {
                closure_targets
                    .entry(*id)
                    .or_default()
                    .insert(target.as_str());
            }
        }
        let called = |function| {
            instructions(function)
                .filter_map(|instruction| match &instruction.kind {
                    zirk_ir::InstKind::Call { callee, .. } => Some(callee.as_str()),
                    zirk_ir::InstKind::CallClosure { id, .. } => closure_targets
                        .get(id)
                        .filter(|targets| targets.len() == 1)
                        .and_then(|targets| targets.iter().next().copied()),
                    _ => None,
                })
                .filter_map(|name| functions.get(name).copied())
                .collect()
        };
        Self {
            module,
            called: module.functions.iter().map(called).collect(),
            functions,
        }
    }
}

fn compile_time_helper_dependencies(
    calls: &ModuleCalls<'_>,
    entry: &str,
) -> Result<Vec<CompileTimeFunctionIdentity>, Vec<CapabilityFailure>> {
    let module = calls.module;
    let Some(&entry_index) = calls.functions.get(entry) else {
        return Err(vec![CapabilityFailure {
            code: "ZCT002".into(),
            message: format!("compile-time entry function `{entry}` does not exist"),
            span: None,
        }]);
    };
    let mut reachable = HashSet::new();
    let mut pending = vec![entry_index];
    while let Some(index) = pending.pop() {
        if !reachable.insert(index) {
            continue;
        }
        pending.extend(&calls.called[index]);
    }
    let mut dependencies = reachable
        .into_iter()
        .filter(|index| *index != entry_index)
        // Built by the compiler, not a helper of the source.
        .filter(|index| !zirk_ir::is_native_raiser(&module.functions[*index].name))
        .map(|index| {
            let function = &module.functions[index];
            CompileTimeFunctionIdentity {
                name: function.name.clone(),
                span: function.span,
            }
        })
        .collect::<Vec<_>>();
    dependencies.sort_by_key(|dependency| {
        (
            dependency.span.file.0,
            dependency.span.start,
            dependency.name.clone(),
        )
    });
    Ok(dependencies)
}

/// Resolves decorators, validates the compile-time boundary, and erases
/// compile-time metadata before ordinary runtime checking.
pub fn expand(
    sources: &mut SourceMap,
    program: &Program,
    sink: &mut DiagnosticSink,
) -> Option<ExpansionResult> {
    expand_with_globals(sources, program, &[], sink)
}

/// Project-aware decorator entry point. Manifest-backed globals remain part
/// of normal type and effect checking before and after erasure.
pub fn expand_with_globals(
    sources: &mut SourceMap,
    program: &Program,
    globals: &[ProjectGlobalSpec],
    sink: &mut DiagnosticSink,
) -> Option<ExpansionResult> {
    expand_inner(sources, program, globals, None, sink)
}

/// Project-aware expansion with a persistent cache scoped to the supplied
/// project identity. Entries are published only after the complete expansion
/// passes ordinary semantic checking.
pub fn expand_with_project_cache(
    sources: &mut SourceMap,
    program: &Program,
    globals: &[ProjectGlobalSpec],
    cache_directory: impl Into<std::path::PathBuf>,
    project_identity: impl Into<String>,
    sink: &mut DiagnosticSink,
) -> Option<ExpansionResult> {
    expand_inner_with_cache(
        sources,
        program,
        globals,
        None,
        Some(cache::DecoratorExpansionCache::new(
            cache_directory,
            project_identity,
        )),
        sink,
    )
}

/// Expands without checking the bodies that decorators do not use, for a caller
/// that then checks the complete program: [`ExpansionResult::checked`] has
/// `declarations_only` set. `cache` is the directory and the project identity
/// of [`expand_with_project_cache`].
///
/// An error here may be reported differently, or later, than by a complete
/// expansion. A caller that shows errors expands again without this.
pub fn expand_before_checking_bodies(
    sources: &mut SourceMap,
    program: &Program,
    globals: &[ProjectGlobalSpec],
    cache: Option<(std::path::PathBuf, String)>,
    sink: &mut DiagnosticSink,
) -> Option<ExpansionResult> {
    expand_inner_with_limits_and_cache(
        sources,
        program,
        globals,
        None,
        ExpansionLimits::default(),
        cache.map(|(directory, identity)| cache::DecoratorExpansionCache::new(directory, identity)),
        true,
        sink,
    )
}

/// Cancellable expansion entry point for IDE snapshots. Cancellation is
/// observed at deterministic coordinator phase boundaries and inside semantic
/// checking; no partial program or checked snapshot is returned.
pub fn expand_with_globals_cancellable(
    sources: &mut SourceMap,
    program: &Program,
    globals: &[ProjectGlobalSpec],
    cancellation: Arc<AtomicBool>,
    sink: &mut DiagnosticSink,
) -> Option<ExpansionResult> {
    expand_inner(sources, program, globals, Some(cancellation), sink)
}

/// Cancellable project expansion with persistent caching. A cancelled
/// snapshot drops its staged entries without writing them.
pub fn expand_with_project_cache_cancellable(
    sources: &mut SourceMap,
    program: &Program,
    globals: &[ProjectGlobalSpec],
    cancellation: Arc<AtomicBool>,
    cache_directory: impl Into<std::path::PathBuf>,
    project_identity: impl Into<String>,
    sink: &mut DiagnosticSink,
) -> Option<ExpansionResult> {
    expand_inner_with_cache(
        sources,
        program,
        globals,
        Some(cancellation),
        Some(cache::DecoratorExpansionCache::new(
            cache_directory,
            project_identity,
        )),
        sink,
    )
}

fn expand_inner(
    sources: &mut SourceMap,
    program: &Program,
    globals: &[ProjectGlobalSpec],
    cancellation: Option<Arc<AtomicBool>>,
    sink: &mut DiagnosticSink,
) -> Option<ExpansionResult> {
    expand_inner_with_cache(sources, program, globals, cancellation, None, sink)
}

fn expand_inner_with_cache(
    sources: &mut SourceMap,
    program: &Program,
    globals: &[ProjectGlobalSpec],
    cancellation: Option<Arc<AtomicBool>>,
    cache: Option<cache::DecoratorExpansionCache>,
    sink: &mut DiagnosticSink,
) -> Option<ExpansionResult> {
    expand_inner_with_limits_and_cache(
        sources,
        program,
        globals,
        cancellation,
        ExpansionLimits::default(),
        cache,
        false,
        sink,
    )
}

#[cfg(test)]
fn expand_inner_with_limits(
    sources: &mut SourceMap,
    program: &Program,
    globals: &[ProjectGlobalSpec],
    cancellation: Option<Arc<AtomicBool>>,
    expansion_limits: ExpansionLimits,
    sink: &mut DiagnosticSink,
) -> Option<ExpansionResult> {
    expand_inner_with_limits_and_cache(
        sources,
        program,
        globals,
        cancellation,
        expansion_limits,
        None,
        false,
        sink,
    )
}

#[allow(clippy::too_many_arguments)] // The one entry point behind every form of expansion.
fn expand_inner_with_limits_and_cache(
    sources: &mut SourceMap,
    program: &Program,
    globals: &[ProjectGlobalSpec],
    cancellation: Option<Arc<AtomicBool>>,
    expansion_limits: ExpansionLimits,
    mut cache: Option<cache::DecoratorExpansionCache>,
    leave_bodies: bool,
    sink: &mut DiagnosticSink,
) -> Option<ExpansionResult> {
    let mut expansion_budget = ExpansionBudget::new(expansion_limits);
    let compile_time_budget = CompileTimeBudget::new(1_000_000, 32 * 1024 * 1024)
        .expect("the built-in aggregate compile-time limits are positive");
    let mut generated_application_shapes = HashSet::new();
    let mut generated_application_trace = Vec::new();
    let mut origins = Vec::new();
    let result = expand_inner_round(
        sources,
        program,
        globals,
        cancellation,
        &mut expansion_budget,
        &compile_time_budget,
        &mut generated_application_shapes,
        &mut generated_application_trace,
        &mut origins,
        &mut program_blocks::Attachments::default(),
        &mut cache,
        leave_bodies,
        sink,
    );
    attach_expansion_origins(sources, sink, &origins);
    result
}

#[allow(clippy::too_many_arguments)] // A round threads shared expansion state without copying it.
fn expand_inner_round(
    sources: &mut SourceMap,
    program: &Program,
    globals: &[ProjectGlobalSpec],
    cancellation: Option<Arc<AtomicBool>>,
    expansion_budget: &mut ExpansionBudget,
    compile_time_budget: &CompileTimeBudget,
    generated_application_shapes: &mut HashSet<String>,
    generated_application_trace: &mut Vec<String>,
    origins: &mut Vec<ExpansionOrigin>,
    attachments: &mut program_blocks::Attachments,
    cache: &mut Option<cache::DecoratorExpansionCache>,
    leave_bodies: bool,
    sink: &mut DiagnosticSink,
) -> Option<ExpansionResult> {
    if is_cancelled(&cancellation) {
        return None;
    }
    if program.decorator_syntax_spans.is_empty() && program.decorator_declarations.is_empty() {
        let mut checked = match &cancellation {
            _ if leave_bodies => check_declarations(
                sources,
                program,
                globals,
                false,
                Vec::new(),
                cancellation.clone(),
                sink,
            )?,
            Some(cancellation) => check_with_globals_cancellable(
                sources,
                program,
                globals,
                cancellation.clone(),
                sink,
            )?,
            None => check_with_globals(sources, program, globals, sink),
        };
        if sink.has_errors() || is_cancelled(&cancellation) {
            return None;
        }
        let cache_stats = cache.as_ref().map_or_else(
            DecoratorCacheStats::default,
            cache::DecoratorExpansionCache::stats,
        );
        if let Some(cache) = cache.take() {
            cache.commit();
        }
        return Some(ExpansionResult {
            program: (checked.expanded_program.take()).unwrap_or_else(|| program.clone()),
            checked,
            resolved: CheckedProgram::default(),
            cache_stats,
            origins: Vec::new(),
            framework_metadata: Vec::new(),
            used_by_decorators: Vec::new(),
            fields_with_rules: Vec::new(),
            rules_of_parameters: Vec::new(),
            used_by_blocks: Vec::new(),
        });
    }

    let used_by_decorators = if leave_bodies {
        needed::used_by_decorators(program)
    } else {
        Vec::new()
    };
    let mut resolved = match &cancellation {
        _ if leave_bodies => check_declarations(
            sources,
            program,
            globals,
            true,
            // Whether a decorator is pure depends on the bodies it uses.
            needed::used_by_applications(program),
            cancellation.clone(),
            sink,
        )?,
        Some(cancellation) => check_for_decorator_expansion_with_globals_cancellable(
            sources,
            program,
            globals,
            cancellation.clone(),
            sink,
        )?,
        None => check_for_decorator_expansion_with_globals(sources, program, globals, sink),
    };
    if sink.has_errors() || is_cancelled(&cancellation) {
        return None;
    }
    if let Err(failure) = expansion_budget.begin_round() {
        let (decorator_name, target_name, target_kind, span) = resolved
            .decorator_applications
            .first()
            .map(|application| {
                (
                    application.decorator_name.as_str(),
                    application.target_name.as_str(),
                    application.target_kind,
                    application.application_span,
                )
            })
            .unwrap_or((
                "<program>",
                "<program>",
                DecoratorTargetKind::Function,
                program.span,
            ));
        let mut diagnostic = expansion_limit_diagnostic(
            sources,
            decorator_name,
            target_name,
            target_kind,
            "Inspect",
            span,
            failure,
        );
        if !generated_application_trace.is_empty() {
            diagnostic.message.push_str(&format!(
                "; expansion trace: {}",
                generated_application_trace.join(" -> ")
            ));
        }
        sink.emit(diagnostic);
        return None;
    }
    if !member_decorators::attach(sources, program, &mut resolved, sink) {
        return None;
    }
    let mut staged_reports = Vec::new();
    let mut staged_generated_members = Vec::new();
    let mut staged_generated_methods = Vec::new();
    let mut staged_generated_contracts = Vec::new();
    let mut staged_registry_entries = Vec::new();
    let mut staged_field_initializers = Vec::new();
    let mut staged_data_options = Vec::new();
    let mut staged_attachments = Vec::new();
    let mut staged_framework_metadata = Vec::new();
    let mut staged_generated_applications = Vec::new();
    let mut staged_generated_validators = Vec::new();
    let mut staged_generated_wrappers = Vec::new();
    let mut prepared_together = together::prepare(
        sources,
        program,
        &resolved,
        globals,
        cache.as_mut().map(|cache| (cache, expansion_budget.rounds)),
        &cancellation,
        compile_time_budget,
    )?;
    let mut unsupported = false;
    for group in &resolved.decorator_application_groups {
        if is_cancelled(&cancellation) {
            return None;
        }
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
        let wrapper_arms = decorator_variant_arms(target, "DecoratorWrapper");
        let has_around = wrapper_arms.iter().any(|arm| arm.variant == "Around");
        let has_other_wrapper = wrapper_arms
            .iter()
            .any(|arm| matches!(arm.variant.as_str(), "Before" | "After" | "Catch"));
        let mut invalid_phase = false;
        if !wrapper_arms.is_empty()
            && !matches!(
                group.target_kind,
                DecoratorTargetKind::Function | DecoratorTargetKind::Method
            )
        {
            invalid_phase = true;
            sink.emit(source_error(
                sources,
                Code::new("E0499"),
                format!(
                    "decorator `@{}` cannot wrap {} `{}`",
                    declaration.name.name,
                    decorator_target_name(group.target_kind),
                    group.target_name
                ),
                wrapper_arms[0].span,
                "only executable function and method bodies can receive runtime wrappers",
                Some("move this `Wrap` phase to a function or concrete method"),
            ));
        }
        if group.target_kind == DecoratorTargetKind::Method
            && !wrapper_arms.is_empty()
            && method_has_body(program, group) == Some(false)
        {
            invalid_phase = true;
            sink.emit(source_error(
                sources,
                Code::new("E0499"),
                format!(
                    "decorator `@{}` wraps bodyless method `{}`",
                    declaration.name.name, group.target_name
                ),
                wrapper_arms[0].span,
                "a bodyless method exposes an inspectable signature but has no invocation to wrap",
                Some("remove the `Wrap` phase from this method decorator"),
            ));
        }
        if has_around && has_other_wrapper {
            invalid_phase = true;
            let span = wrapper_arms
                .iter()
                .find(|arm| arm.variant == "Around")
                .map(|arm| arm.span)
                .unwrap_or(target.span);
            sink.emit(source_error(
                sources,
                Code::new("E0499"),
                format!(
                    "decorator `@{}` combines `Around` with another wrapper form",
                    declaration.name.name
                ),
                span,
                "`Around` controls the complete invocation and cannot be composed with `Before`, `After`, or `Catch` in the same decorator",
                Some("use `Around(next)` alone, or compose `Before`, `After`, and `Catch` without `Around`"),
            ));
        }
        for arm in wrapper_arms.iter().filter(|arm| arm.variant == "Catch") {
            let valid_payload = arm.bindings.len() == 1
                && matches!(
                    arm.bindings.first(),
                    Some(Pattern::Binding(_) | Pattern::Wildcard(_))
                );
            if !valid_payload {
                invalid_phase = true;
                sink.emit(source_error(
                    sources,
                    Code::new("E0499"),
                    format!(
                        "decorator `@{}` uses an invalid `Catch` payload",
                        declaration.name.name
                    ),
                    arm.span,
                    "`Catch(error)` binds exactly one declared thrown error; `_` may consume it without binding",
                    Some("use one binding or `_` in the `Catch` pattern"),
                ));
            } else if target_throws_types(&resolved, group, arm.span).is_empty() {
                invalid_phase = true;
                sink.emit(source_error(
                    sources,
                    Code::new("E0499"),
                    format!(
                        "decorator `@{}` cannot catch errors from `{}` because its signature declares no thrown types",
                        declaration.name.name, group.target_name
                    ),
                    arm.span,
                    "Catch clauses are generated only for the target's checked `throws` contract",
                    Some("declare the thrown error types on the callable or remove the Catch arm"),
                ));
            }
        }
        if let Some(returns) = target_return_type(&resolved, group) {
            for arm in wrapper_arms.iter().filter(|arm| arm.variant == "After") {
                let arity = arm.bindings.len();
                let returns_void = returns == zirk_sema::Type::VOID;
                if (arity == 0) != returns_void {
                    invalid_phase = true;
                    sink.emit(source_error(
                        sources,
                        Code::new("E0499"),
                        format!(
                            "decorator `@{}` uses an `After` payload incompatible with `{}`",
                            declaration.name.name, group.target_name
                        ),
                        arm.span,
                        if returns_void {
                            "a `Void` callable has no result payload to observe or transform"
                        } else {
                            "a value-returning callable requires an explicit result payload"
                        },
                        Some(if returns_void {
                            "use `After()` for this target"
                        } else {
                            "bind the result with `After(result)` or `After(result, transform)`"
                        }),
                    ));
                }
            }
        }
        for arm in wrapper_arms.iter().filter(|arm| arm.variant == "After") {
            if arm.bindings.len() != 2 {
                continue;
            }
            let Pattern::Binding(transform) = &arm.bindings[1] else {
                continue;
            };
            let usage = one_shot_transform_usage(&arm.body, &transform.name);
            let issue = if let Some(span) = usage.escaped {
                Some((
                    span,
                    "the `After` transform capability cannot be stored, returned, passed, or captured",
                    "call it directly as `transform(value)` within this `After` arm",
                ))
            } else if let Some(span) = usage.repeated {
                Some((
                    span,
                    "the `After` transform capability can be called at most once on any execution path",
                    "keep one direct `transform(value)` call outside loops and repeated control-flow paths",
                ))
            } else if usage.calls.len() > 1 {
                Some((
                    usage.calls[1],
                    "the `After` transform capability can be called at most once on any execution path",
                    "keep one direct `transform(value)` call in this `After` arm",
                ))
            } else {
                None
            };
            if let Some((span, message, help)) = issue {
                invalid_phase = true;
                sink.emit(source_error(
                    sources,
                    Code::new("E0499"),
                    format!(
                        "decorator `@{}` has an invalid `After` transform",
                        declaration.name.name
                    ),
                    span,
                    message,
                    Some(help),
                ));
            }
        }
        if invalid_phase {
            unsupported = true;
            continue;
        }
        let has_wrapper_intrinsic = target_uses_wrapper_intrinsic(target);
        if target_block_uses_builder(target)
            && target_phase_payload_binding(target, "Augment", declaration.repeatable).is_none()
        {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` uses a typed builder operation outside an explicit `Augment(builder)` payload",
                    declaration.name.name
                ),
                group.target_span,
                "builder capabilities are available only from the matching phase payload",
                Some("bind the Augment payload and call its typed builder inside that arm"),
            ));
            unsupported = true;
            continue;
        }
        if has_wrapper_intrinsic
            && target_phase_payload_binding(target, "Wrap", declaration.repeatable).is_none()
        {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` uses a wrapper operation outside an explicit `Wrap(wrapper)` payload",
                    declaration.name.name
                ),
                group.target_span,
                "wrapper capabilities are available only from the matching phase payload",
                Some("bind the Wrap payload and call its typed wrapper API inside that arm"),
            ));
            unsupported = true;
            continue;
        }
        if has_wrapper_intrinsic {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` uses unsupported `wrapper.add` during Wrap",
                    declaration.name.name
                ),
                wrapper_arms
                    .first()
                    .map_or(target.span, |arm| arm.span),
                "runtime behavior is defined by `Before` and `After` payload bodies, not by an untyped string operation",
                Some("move executable code into a `target.wrap` arm"),
            ));
            unsupported = true;
            continue;
        }
        if !wrapper_arms.is_empty() {
            for application in &group.applications {
                let parameter_bindings = match runtime_wrapper_parameter_bindings(
                    sources,
                    &resolved,
                    program,
                    declaration,
                    application,
                    Variadics::Refused,
                ) {
                    Ok(bindings) => bindings,
                    Err(diagnostic) => {
                        sink.emit(diagnostic);
                        unsupported = true;
                        break;
                    }
                };
                for arm in wrapper_arms.iter().filter(|arm| {
                    matches!(
                        arm.variant.as_str(),
                        "Before" | "After" | "Around" | "Catch"
                    )
                }) {
                    register_expansion_origin(
                        sources,
                        origins,
                        arm.span,
                        application.application_span,
                        &declaration.name.name,
                        declaration.span,
                        group.target_kind,
                        &group.target_name,
                        group.target_span,
                        "Wrap",
                        &arm.variant,
                        expansion_budget.rounds as u32,
                        format!(
                            "generated by `@{}` Wrap for {} `{}`",
                            declaration.name.name,
                            decorator_target_name(group.target_kind),
                            group.target_name
                        ),
                    );
                    let (parameter_bindings, parameter_renames) =
                        hygienic_wrapper_parameter_bindings(
                            parameter_bindings.clone(),
                            group.target_span,
                            application.application_span,
                            arm.span,
                        );
                    staged_generated_wrappers.push(StagedGeneratedWrapper {
                        target_span: group.target_span,
                        target_kind: group.target_kind,
                        target_binding: target.binding.name.clone(),
                        target_name: group.target_name.clone(),
                        decorator_name: declaration.name.name.clone(),
                        application_span: application.application_span,
                        returns: target_return_type(&resolved, group),
                        returns_type_name: target_return_type(&resolved, group)
                            .map(|returns| resolved.describe_type(returns)),
                        throws_types: target_throws_types(&resolved, group, arm.span),
                        parameter_bindings,
                        parameter_renames,
                        arm: arm.clone(),
                    });
                }
                if unsupported {
                    break;
                }
            }
        }
        for phase in decorator_execution_phases(target) {
            let report_evaluation =
                phase_reports(sources, program, declaration, target, group, phase);
            match report_evaluation {
                Ok(reports) => {
                    for (_, _, _, span) in &reports {
                        for application in &group.applications {
                            register_expansion_origin(
                                sources,
                                origins,
                                *span,
                                application.application_span,
                                &declaration.name.name,
                                declaration.span,
                                group.target_kind,
                                &group.target_name,
                                group.target_span,
                                "Inspect",
                                "target.diagnostic",
                                expansion_budget.rounds as u32,
                                format!(
                                    "reported by `@{}` Inspect for {} `{}`",
                                    declaration.name.name,
                                    decorator_target_name(group.target_kind),
                                    group.target_name
                                ),
                            );
                        }
                    }
                    staged_reports.extend(reports);
                }
                Err(restricted_diagnostic_reason)
                    if restricted_diagnostic_reason.contains(
                        "target metadata and diagnostic intrinsics must use the declared target binding",
                    ) || restricted_diagnostic_reason.contains(
                        "target diagnostic messages may use only strings and immutable target metadata",
                    ) =>
                {
                    let application_span = group
                        .applications
                        .first()
                        .map(|application| application.application_span)
                        .unwrap_or(group.target_span);
                    sink.emit(source_error(
                        sources,
                        Code::new("E0497"),
                        format!(
                            "decorator `@{}` uses unsupported target metadata in its diagnostic",
                            declaration.name.name
                        ),
                        application_span,
                        restricted_diagnostic_reason,
                        Some("use only immutable metadata from the declared target binding"),
                    ));
                    unsupported = true;
                    break;
                }
                Err(_restricted_diagnostic_reason) => {
                    let token = cancellation
                        .clone()
                        .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
                    if declaration.repeatable {
                        if is_cancelled(&cancellation) {
                            return None;
                        }
                        let fallback_span = group
                            .applications
                            .first()
                            .map(|application| application.application_span)
                            .unwrap_or(group.target_span);
                        let known = prepared_together.take_known(group, None, phase);
                        let execution = if let Some(intrinsics) = known {
                            CompileTimeExecution::kept(intrinsics)
                        } else {
                        let prepared = prepared_together
                            .take(group, None, phase)
                            .map_or_else(
                                || {
                                    lower_decorator_application_group_callable_for_phase_with_budget(
                                        sources,
                                        program,
                                        group,
                                        phase,
                                        CompileTimeLimits::default(),
                                        compile_time_budget.clone(),
                                    )
                                },
                                Ok,
                            );
                        let prepared =
                            match prepared {
                                Ok(prepared) => prepared,
                                Err(failures) => {
                                    let failure = failures.first();
                                    let message = failure.map_or_else(
                                        || "the decorator body could not be lowered".to_owned(),
                                        |failure| failure.message.clone(),
                                    );
                                    sink.emit(source_error(
                                sources,
                                Code::new("E0497"),
                                format!(
                                    "decorator `@{}` cannot execute for target `{}`",
                                    declaration.name.name, group.target_name
                                ),
                                failure.and_then(|failure| failure.span).unwrap_or(fallback_span),
                                &message,
                                Some("use only typed decorator parameters and verified pure helpers until this target capability has a typed compile-time representation"),
                            ));
                                    unsupported = true;
                                    break;
                                }
                            };
                        let (cache_slot, cache_key) = cache.as_ref().map_or_else(
                            || (String::new(), String::new()),
                            |cache| {
                                (
                                    prepared_together.slot(group, None, phase).unwrap_or_default(),
                                    decorator_cache_key(
                                        sources, program, globals, group, target, phase, &prepared,
                                        cache,
                                    ),
                                )
                            },
                        );
                        let execution = execute_cached_application(
                            &prepared, token, sources, cache, cache_slot, cache_key.clone(),
                        );
                            if matches!(execution.result, ExecutionResult::Completed { .. }) {
                                prepared_together.has_result(group, None, phase, cache_key);
                            }
                            execution
                        };
                        if is_cancelled(&cancellation) {
                            return None;
                        }
                        register_execution_origins(
                            sources,
                            origins,
                            &execution.intrinsics,
                            &group.applications,
                            &declaration.name.name,
                            group.target_kind,
                            &group.target_name,
                            phase,
                            expansion_budget.rounds as u32,
                        );
                        let output_limit =
                            if matches!(&execution.result, ExecutionResult::Completed { .. }) {
                                expansion_budget
                                    .stage_generated_output(&execution.intrinsics, Some(program))
                                    .err()
                            } else {
                                None
                            };
                        if let Some(failure) = output_limit {
                            sink.emit(expansion_limit_diagnostic(
                                sources,
                                &declaration.name.name,
                                &group.target_name,
                                group.target_kind,
                                phase,
                                fallback_span,
                                failure,
                            ));
                            unsupported = true;
                        } else if let Some(diagnostic) = compile_time_execution_diagnostic(
                            sources,
                            &declaration.name.name,
                            &group.target_name,
                            group.target_kind,
                            phase,
                            fallback_span,
                            group.target_span,
                            fallback_span,
                            decorator_target_metadata_input(
                                sources,
                                program,
                                group
                                    .applications
                                    .first()
                                    .expect("resolved groups are non-empty"),
                            ),
                            execution,
                            &mut staged_reports,
                            &mut staged_generated_members,
                            &mut staged_generated_methods,
                            &mut staged_generated_contracts,
                            &mut staged_registry_entries,
                            &mut staged_field_initializers,
                            &mut staged_framework_metadata,
                            &mut staged_generated_applications,
                            &mut staged_generated_validators,
                            &mut staged_data_options,
                            &mut staged_attachments,
                        ) {
                            sink.emit(diagnostic);
                            unsupported = true;
                        }
                    } else {
                        for application in &group.applications {
                            if is_cancelled(&cancellation) {
                                return None;
                            }
                            let known = prepared_together.take_known(group, Some(application), phase);
                            let execution = if let Some(intrinsics) = known {
                                CompileTimeExecution::kept(intrinsics)
                            } else {
                            let prepared = prepared_together
                                .take(group, Some(application), phase)
                                .map_or_else(
                                    || {
                                        lower_decorator_application_callable_for_phase_with_budget(
                                            sources,
                                            program,
                                            application,
                                            phase,
                                            CompileTimeLimits::default(),
                                            compile_time_budget.clone(),
                                        )
                                    },
                                    Ok,
                                );
                            let prepared =
                                match prepared {
                                    Ok(prepared) => prepared,
                                    Err(failures) => {
                                        let failure = failures.first();
                                        let message = failure.map_or_else(
                                            || "the decorator body could not be lowered".to_owned(),
                                            |failure| failure.message.clone(),
                                        );
                                        sink.emit(source_error(
                                    sources,
                                    Code::new("E0497"),
                                    format!(
                                        "decorator `@{}` cannot execute for target `{}`",
                                        declaration.name.name, group.target_name
                                    ),
                                    failure
                                        .and_then(|failure| failure.span)
                                        .unwrap_or(application.application_span),
                                    &message,
                                    Some("use only typed decorator parameters and verified pure helpers until this target capability has a typed compile-time representation"),
                                ));
                                        unsupported = true;
                                        break;
                                    }
                                };
                            let (cache_slot, cache_key) = cache.as_ref().map_or_else(
                                || (String::new(), String::new()),
                                |cache| {
                                    (
                                        prepared_together.slot(group, Some(application), phase).unwrap_or_default(),
                                        decorator_cache_key(
                                            sources, program, globals, group, target, phase,
                                            &prepared, cache,
                                        ),
                                    )
                                },
                            );
                            let execution = execute_cached_application(
                                &prepared,
                                token.clone(),
                                sources,
                                cache,
                                cache_slot,
                                cache_key.clone(),
                            );
                                if matches!(execution.result, ExecutionResult::Completed { .. }) {
                                    prepared_together.has_result(group, Some(application), phase, cache_key);
                                }
                                execution
                            };
                            if is_cancelled(&cancellation) {
                                return None;
                            }
                            register_execution_origins(
                                sources,
                                origins,
                                &execution.intrinsics,
                                std::slice::from_ref(application),
                                &declaration.name.name,
                                group.target_kind,
                                &group.target_name,
                                phase,
                                expansion_budget.rounds as u32,
                            );
                            let output_limit =
                                if matches!(&execution.result, ExecutionResult::Completed { .. }) {
                                    expansion_budget
                                        .stage_generated_output(
                                            &execution.intrinsics,
                                            Some(program),
                                        )
                                        .err()
                                } else {
                                    None
                                };
                            if let Some(failure) = output_limit {
                                sink.emit(expansion_limit_diagnostic(
                                    sources,
                                    &declaration.name.name,
                                    &group.target_name,
                                    group.target_kind,
                                    phase,
                                    application.application_span,
                                    failure,
                                ));
                                unsupported = true;
                                break;
                            } else if let Some(diagnostic) = compile_time_execution_diagnostic(
                                sources,
                                &declaration.name.name,
                                &group.target_name,
                                group.target_kind,
                                phase,
                                application.application_span,
                                group.target_span,
                                application.application_span,
                                decorator_target_metadata_input(sources, program, application),
                                execution,
                                &mut staged_reports,
                                &mut staged_generated_members,
                                &mut staged_generated_methods,
                                &mut staged_generated_contracts,
                                &mut staged_registry_entries,
                                &mut staged_field_initializers,
                                &mut staged_framework_metadata,
                                &mut staged_generated_applications,
                                &mut staged_generated_validators,
                                &mut staged_data_options,
                                &mut staged_attachments,
                            ) {
                                sink.emit(diagnostic);
                                unsupported = true;
                                break;
                            }
                        }
                    }
                }
            }
            if unsupported {
                break;
            }
        }
    }
    if !unsupported
        && let Some(wrapper) = staged_generated_wrappers.first()
        && let Err(failure) =
            expansion_budget.stage_wrapper_output(sources, &staged_generated_wrappers)
    {
        sink.emit(expansion_limit_diagnostic(
            sources,
            &wrapper.decorator_name,
            &wrapper.target_name,
            wrapper.target_kind,
            "Wrap",
            wrapper.application_span,
            failure,
        ));
        unsupported = true;
    }
    if unsupported {
        return None;
    }
    if let Some(cache) = cache {
        prepared_together.keep(cache, expansion_budget.rounds);
    }
    if is_cancelled(&cancellation) {
        return None;
    }
    for (severity, code, message, span) in staged_reports {
        sink.emit(located_diagnostic(sources, severity, code, message, span));
    }
    if sink.has_errors() {
        return None;
    }

    member_decorators::assign_routes_to_methods(sources, program, &mut staged_framework_metadata);
    attachments.add(sources, program, &resolved, staged_attachments);
    let mut erased = program.clone();
    clear_program_decorator_applications(&mut erased);
    if !aggregate_registry_entries(
        sources,
        staged_registry_entries,
        &mut staged_generated_members,
        sink,
    ) || sink.has_errors()
    {
        return None;
    }
    if !apply_staged_generated_members(
        sources,
        &mut erased,
        &resolved,
        staged_generated_members,
        staged_generated_methods,
        staged_generated_contracts,
        sink,
    ) || sink.has_errors()
    {
        return None;
    }
    if !data_options::apply(sources, &mut erased, staged_data_options, sink) {
        return None;
    }
    if !field_initializers::apply(sources, &mut erased, staged_field_initializers, sink) {
        return None;
    }
    attachments.guard(
        (staged_generated_wrappers
            .iter()
            .map(|wrapper| wrapper.target_span))
        .chain((staged_generated_validators.iter()).map(|validator| validator.target_span)),
    );
    if !apply_staged_generated_wrappers(sources, &mut erased, staged_generated_wrappers, sink)
        || sink.has_errors()
    {
        return None;
    }
    // Rules look for the assignments of a field, which are in the bodies.
    let mut fields_with_rules = (staged_generated_validators.iter())
        .filter(|validator| validator.is_on_field())
        .filter_map(|validator| find_field(&program.classes, validator.target_span))
        .map(|field| field.name.to_owned())
        .collect::<Vec<_>>();
    let mut rules_of_parameters = Vec::new();
    let complete = (leave_bodies && !staged_generated_validators.is_empty())
        .then(|| check_for_decorator_expansion_with_globals(sources, program, globals, sink));
    let mut handlers = handlers_with_steps(&staged_framework_metadata);
    let keep_rules = !handlers.is_empty();
    let with_rules = (staged_generated_validators.iter())
        .filter(|validator| validator.is_on_parameter())
        .map(|validator| validator.target_span)
        .collect::<HashSet<_>>();
    handlers.extend(program_blocks::callables_with_rules(program, &with_rules));
    if !apply_staged_generated_validators(
        sources,
        &mut erased,
        complete.as_ref().unwrap_or(&resolved),
        staged_generated_validators,
        &handlers,
        &mut rules_of_parameters,
        sink,
    ) || sink.has_errors()
    {
        return None;
    }
    let has_generated_applications = !staged_generated_applications.is_empty();
    if !apply_staged_generated_applications(
        sources,
        &mut erased,
        staged_generated_applications,
        generated_application_shapes,
        generated_application_trace,
        origins,
        expansion_budget.rounds as u32,
        sink,
    ) || sink.has_errors()
    {
        return None;
    }
    synchronize_module_class_copies(&mut erased);
    if has_generated_applications {
        let mut next = expand_inner_round(
            sources,
            &erased,
            globals,
            cancellation,
            expansion_budget,
            compile_time_budget,
            generated_application_shapes,
            generated_application_trace,
            origins,
            attachments,
            cache,
            leave_bodies,
            sink,
        )?;
        for emission in staged_framework_metadata {
            let repeated_call = next.framework_metadata.iter().any(|existing| {
                existing.target_span == emission.target_span
                    && existing.application_span == emission.application_span
                    && existing.intrinsic_span == emission.intrinsic_span
                    && existing.target_kind == emission.target_kind
                    && existing.decorator_name == emission.decorator_name
                    && existing.schema == emission.schema
            });
            if !repeated_call {
                next.framework_metadata.push(emission);
            }
        }
        next.framework_metadata.sort_by(|left, right| {
            left.target_reference
                .package()
                .cmp(right.target_reference.package())
                .then_with(|| {
                    left.target_reference
                        .module()
                        .cmp(right.target_reference.module())
                })
                .then_with(|| {
                    left.target_reference
                        .stable_id()
                        .cmp(right.target_reference.stable_id())
                })
                .then_with(|| left.schema.cmp(&right.schema))
                .then_with(|| {
                    left.application_span
                        .start
                        .cmp(&right.application_span.start)
                })
                .then_with(|| left.intrinsic_span.start.cmp(&right.intrinsic_span.start))
        });
        if !validate_framework_metadata_collisions(sources, &next.framework_metadata, sink) {
            return None;
        }
        merge_resolved_decorator_applications(&mut resolved, &next.resolved);
        next.resolved = resolved;
        next.used_by_decorators.extend(used_by_decorators);
        next.fields_with_rules.append(&mut fields_with_rules);
        next.rules_of_parameters.append(&mut rules_of_parameters);
        return Some(next);
    }
    let used_by_blocks = program_blocks::run(
        sources,
        program,
        &mut erased,
        globals,
        attachments,
        origins,
        keep_rules,
        &cancellation,
        cache,
        sink,
    )?;
    if sink.has_errors() {
        return None;
    }
    erase_program_decorators(&mut erased);
    let mut checked = match &cancellation {
        _ if leave_bodies => check_declarations(
            sources,
            &erased,
            globals,
            false,
            Vec::new(),
            cancellation.clone(),
            sink,
        )?,
        Some(cancellation) => {
            check_with_globals_cancellable(sources, &erased, globals, cancellation.clone(), sink)?
        }
        None => check_with_globals(sources, &erased, globals, sink),
    };
    if sink.has_errors() || is_cancelled(&cancellation) {
        return None;
    }
    let cache_stats = cache.as_ref().map_or_else(
        DecoratorCacheStats::default,
        cache::DecoratorExpansionCache::stats,
    );
    staged_framework_metadata.sort_by(|left, right| {
        left.target_reference
            .package()
            .cmp(right.target_reference.package())
            .then_with(|| {
                left.target_reference
                    .module()
                    .cmp(right.target_reference.module())
            })
            .then_with(|| {
                left.target_reference
                    .stable_id()
                    .cmp(right.target_reference.stable_id())
            })
            .then_with(|| left.schema.cmp(&right.schema))
            .then_with(|| {
                left.application_span
                    .start
                    .cmp(&right.application_span.start)
            })
    });
    if !validate_framework_metadata_collisions(sources, &staged_framework_metadata, sink) {
        return None;
    }
    if let Some(cache) = cache.take() {
        cache.commit();
    }
    Some(ExpansionResult {
        program: checked.expanded_program.take().unwrap_or(erased),
        checked,
        resolved,
        cache_stats,
        origins: origins.clone(),
        framework_metadata: staged_framework_metadata,
        used_by_decorators,
        fields_with_rules,
        rules_of_parameters,
        used_by_blocks,
    })
}

fn metadata_record_field<'a>(
    emission: &'a TargetMetadataEmission,
    name: &str,
) -> Option<&'a CompileTimeInput> {
    let CompileTimeInput::TypedRecord { fields, .. } = &emission.value else {
        return None;
    };
    fields
        .iter()
        .find(|(field, _)| field == name)
        .map(|(_, value)| value)
}

fn metadata_string_field<'a>(emission: &'a TargetMetadataEmission, name: &str) -> Option<&'a str> {
    match metadata_record_field(emission, name)? {
        CompileTimeInput::String(value) => Some(value),
        _ => None,
    }
}

fn validate_framework_metadata_collisions(
    sources: &SourceMap,
    emissions: &[TargetMetadataEmission],
    sink: &mut DiagnosticSink,
) -> bool {
    let mut route_keys = HashMap::<String, &TargetMetadataEmission>::new();
    let mut registry_keys = HashMap::<String, &TargetMetadataEmission>::new();
    let mut valid = true;
    for emission in emissions
        .iter()
        .filter(|emission| emission.schema == "route")
    {
        let (Some(method), Some(path)) = (
            metadata_string_field(emission, "method"),
            metadata_string_field(emission, "path"),
        ) else {
            continue;
        };
        let method = method.to_ascii_uppercase();
        if !ROUTE_METHODS.contains(&method.as_str()) {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` emitted unsupported HTTP method `{method}`",
                    emission.decorator_name
                ),
                emission.application_span,
                "route method must be one of the supported HTTP methods",
                Some("use GET, POST, PUT, PATCH, DELETE, OPTIONS, HEAD, or QUERY"),
            ));
            valid = false;
            continue;
        }
        let Some(normalized_path) = normalize_framework_route_path(path) else {
            let braced = path.contains(['{', '}']);
            let colon = path.replace('{', ":").replace('}', "");
            let help = match normalize_framework_route_path(&colon) {
                Some(colon) if braced => format!("write `{colon}`"),
                _ => "move query and fragment data into separate typed binding metadata".into(),
            };
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` emitted an invalid route path `{path}`",
                    emission.decorator_name
                ),
                emission.application_span,
                if braced {
                    "a route parameter is written `:name`, as `HTTPRouter` reads it"
                } else {
                    "route paths must be absolute normalized paths without query or fragment text"
                },
                Some(&help),
            ));
            valid = false;
            continue;
        };
        let Some(route_pattern) = framework_route_pattern_key(&normalized_path) else {
            continue;
        };
        let key = format!("{method} {route_pattern}");
        if let Some(first) = route_keys.get(&key) {
            let mut diagnostic = source_error(
                sources,
                Code::new("E0497"),
                format!("duplicate framework route `{key}`"),
                emission.application_span,
                &format!(
                    "`{}` from decorator `@{}` already claims this normalized route",
                    first.target_name, first.decorator_name
                ),
                Some("change the method or normalized path so each route key is unique"),
            );
            diagnostic.related.push(zirk_diagnostics::RelatedLocation {
                message: format!(
                    "first route declaration `{}` from `@{}`",
                    first.target_name, first.decorator_name
                ),
                location: sources.location(first.application_span),
                snippet: Some(
                    sources
                        .file(first.application_span.file)
                        .snippet(first.application_span),
                ),
            });
            sink.emit(diagnostic);
            valid = false;
        } else {
            route_keys.insert(key, emission);
        }
    }
    for emission in emissions
        .iter()
        .filter(|emission| emission.schema == "provider")
    {
        let key = match emission.schema.as_str() {
            "provider" => metadata_string_field(emission, "token").map(|token| {
                format!(
                    "provider {token} qualifier {}",
                    metadata_string_field(emission, "qualifier").unwrap_or("")
                )
            }),
            _ => None,
        };
        let Some(key) = key else {
            continue;
        };
        if let Some(first) = registry_keys.get(&key) {
            emit_metadata_duplicate(sources, sink, emission, first, &key);
            valid = false;
        } else {
            registry_keys.insert(key, emission);
        }
    }
    valid
}

pub fn normalize_framework_route_path(path: &str) -> Option<String> {
    if !path.starts_with('/')
        || path.contains("//")
        || path.contains(['?', '#', '\\', '{', '}'])
        || path.chars().any(char::is_control)
        || path.chars().any(char::is_whitespace)
    {
        return None;
    }
    let canonical = if path.len() > 1 {
        path.trim_end_matches('/')
    } else {
        path
    };
    if canonical == "/" {
        return Some(canonical.to_owned());
    }
    for segment in canonical.split('/').skip(1) {
        if segment.is_empty() || matches!(segment, "." | "..") {
            return None;
        }
        if let Some(name) = framework_route_parameter(segment) {
            if name.is_empty() {
                return None;
            }
            if !name.chars().enumerate().all(|(index, character)| {
                character == '_'
                    || character.is_alphanumeric() && (index > 0 || !character.is_numeric())
            }) {
                return None;
            }
        }
    }
    Some(canonical.to_owned())
}

/// The name a segment of a route path captures: `id` for `:id`.
pub fn framework_route_parameter(segment: &str) -> Option<&str> {
    segment.strip_prefix(':')
}

/// Returns the dispatch-equivalence key for a normalized route path. Parameter
/// labels are handler-local names and do not distinguish two route patterns.
pub fn framework_route_pattern_key(path: &str) -> Option<String> {
    let normalized = normalize_framework_route_path(path)?;
    if normalized == "/" {
        return Some(normalized);
    }
    Some(
        normalized
            .split('/')
            .map(|segment| {
                if framework_route_parameter(segment).is_some() {
                    ":"
                } else {
                    segment
                }
            })
            .collect::<Vec<_>>()
            .join("/"),
    )
}

fn emit_metadata_duplicate(
    sources: &SourceMap,
    sink: &mut DiagnosticSink,
    emission: &TargetMetadataEmission,
    first: &TargetMetadataEmission,
    key: &str,
) {
    // The records go in the order of their identities, not of the source.
    let (at, first_at) = (emission.application_span, first.application_span);
    let (first, emission) = if at.file == first_at.file && at.start < first_at.start {
        (emission, first)
    } else {
        (first, emission)
    };
    let mut diagnostic = source_error(
        sources,
        Code::new("E0497"),
        format!("duplicate framework metadata key `{key}`"),
        emission.application_span,
        &format!(
            "`{}` from decorator `@{}` already declares this key",
            first.target_name, first.decorator_name
        ),
        Some("use a unique typed key for each framework declaration"),
    );
    diagnostic.related.push(zirk_diagnostics::RelatedLocation {
        message: format!(
            "first declaration `{}` from `@{}`",
            first.target_name, first.decorator_name
        ),
        location: sources.location(first.application_span),
        snippet: Some(
            sources
                .file(first.application_span.file)
                .snippet(first.application_span),
        ),
    });
    sink.emit(diagnostic);
}

fn target_block_uses_builder(target: &DecoratorTargetBlock) -> bool {
    fn assignment_target_uses_builder(target: &AssignTarget) -> bool {
        match target {
            AssignTarget::Name(_) => false,
            AssignTarget::Field(field) => expression_uses_builder(&field.object),
            AssignTarget::Slice(slice) => {
                expression_uses_builder(&slice.receiver)
                    || [&slice.start, &slice.end, &slice.step]
                        .into_iter()
                        .flatten()
                        .any(|part| expression_uses_builder(part))
            }
            AssignTarget::Index(index) => {
                expression_uses_builder(&index.receiver) || expression_uses_builder(&index.index)
            }
        }
    }

    fn statement_uses_builder(statement: &Stmt) -> bool {
        match statement {
            Stmt::Let(statement) => statement.init.as_ref().is_some_and(expression_uses_builder),
            Stmt::MultiLet(statement) => statement.inits.iter().any(expression_uses_builder),
            Stmt::Assign(statement) => {
                assignment_target_uses_builder(&statement.target)
                    || expression_uses_builder(&statement.value)
            }
            Stmt::MultiAssign(statement) => {
                statement.targets.iter().any(assignment_target_uses_builder)
                    || statement.values.iter().any(expression_uses_builder)
            }
            Stmt::If(branch) => {
                expression_uses_builder(&branch.condition)
                    || block_uses_builder(&branch.then_branch)
                    || match &branch.else_branch {
                        Some(ElseBranch::Block(block)) => block_uses_builder(block),
                        Some(ElseBranch::If(branch)) => {
                            expression_uses_builder(&branch.condition)
                                || block_uses_builder(&branch.then_branch)
                        }
                        None => false,
                    }
            }
            Stmt::Loop(statement) => {
                statement
                    .init
                    .as_deref()
                    .is_some_and(statement_uses_builder)
                    || statement
                        .condition
                        .as_ref()
                        .is_some_and(expression_uses_builder)
                    || statement
                        .step
                        .as_deref()
                        .is_some_and(statement_uses_builder)
                    || block_uses_builder(&statement.body)
            }
            Stmt::ForIn(statement) => {
                expression_uses_builder(&statement.iterable) || block_uses_builder(&statement.body)
            }
            Stmt::Return(statement) => statement
                .value
                .as_ref()
                .is_some_and(expression_uses_builder),
            Stmt::Expr(statement) => expression_uses_builder(&statement.expr),
            Stmt::Yield(statement) => expression_uses_builder(&statement.value),
            Stmt::Block(block) => block_uses_builder(block),
            Stmt::Concurrent(statement) => block_uses_builder(&statement.body),
            Stmt::Parallel(statement) => {
                statement
                    .options
                    .iter()
                    .any(|(_, value)| expression_uses_builder(value))
                    || block_uses_builder(&statement.body)
            }
            Stmt::Throw(statement) => statement
                .value
                .as_ref()
                .is_some_and(expression_uses_builder),
            Stmt::Try(statement) => {
                block_uses_builder(&statement.body)
                    || statement
                        .catches
                        .iter()
                        .any(|clause| block_uses_builder(&clause.body))
                    || statement.finally.as_ref().is_some_and(block_uses_builder)
            }
            Stmt::Unsafe(statement) => block_uses_builder(&statement.body),
            Stmt::Commit(statement) => block_uses_builder(&statement.body),
            Stmt::Break(_) | Stmt::Continue(_) => false,
            Stmt::LocalClass(class) => class_uses_builder(class),
        }
    }

    fn block_uses_builder(block: &Block) -> bool {
        block.statements.iter().any(statement_uses_builder)
    }

    fn class_uses_builder(class: &ClassDecl) -> bool {
        class
            .fields
            .iter()
            .any(|field| field.default.as_ref().is_some_and(expression_uses_builder))
            || class.constructors.iter().any(|constructor| {
                block_uses_builder(&constructor.body)
                    || constructor.params.iter().any(|parameter| {
                        parameter
                            .default
                            .as_ref()
                            .is_some_and(expression_uses_builder)
                    })
            })
            || class.methods.iter().any(|method| {
                method.body.as_ref().is_some_and(block_uses_builder)
                    || method.params.iter().any(|parameter| {
                        parameter
                            .default
                            .as_ref()
                            .is_some_and(expression_uses_builder)
                    })
            })
            || class.nested.iter().any(class_uses_builder)
    }

    fn arm_body_uses_builder(body: &ArmBody) -> bool {
        match body {
            ArmBody::Expr(value) => expression_uses_builder(value),
            ArmBody::Block(block) => block_uses_builder(block),
        }
    }

    fn expression_uses_builder(expression: &Expr) -> bool {
        match expression {
            Expr::Call(call) => {
                decorator_intrinsic_path(&call.callee)
                    .is_some_and(|path| path.starts_with("builder."))
                    || expression_uses_builder(&call.callee)
                    || call
                        .args
                        .iter()
                        .any(|argument| expression_uses_builder(&argument.value))
            }
            Expr::Binary(value) => {
                expression_uses_builder(&value.left) || expression_uses_builder(&value.right)
            }
            Expr::Unary(value) => expression_uses_builder(&value.operand),
            Expr::Range(value) => {
                expression_uses_builder(&value.start)
                    || expression_uses_builder(&value.end)
                    || value
                        .step
                        .as_ref()
                        .is_some_and(|step| expression_uses_builder(step))
            }
            Expr::Collection(value) => value.elements.iter().any(|element| match element {
                CollectionElement::Scalar(value) => expression_uses_builder(value),
                CollectionElement::Spread(value) => expression_uses_builder(&value.expr),
            }),
            Expr::Object(value) => value.elements.iter().any(|element| match element {
                ObjectLiteralElement::Field(field) => {
                    field
                        .dynamic_key
                        .as_ref()
                        .is_some_and(expression_uses_builder)
                        || expression_uses_builder(&field.value)
                }
                ObjectLiteralElement::Spread(value) => expression_uses_builder(&value.expr),
            }),
            Expr::If(value) => {
                expression_uses_builder(&value.condition)
                    || block_uses_builder(&value.then_branch)
                    || match &value.else_branch {
                        Some(ElseBranch::Block(block)) => block_uses_builder(block),
                        Some(ElseBranch::If(branch)) => {
                            expression_uses_builder(&branch.condition)
                                || block_uses_builder(&branch.then_branch)
                        }
                        None => false,
                    }
            }
            Expr::Ternary(value) => {
                expression_uses_builder(&value.condition)
                    || expression_uses_builder(&value.when_true)
                    || expression_uses_builder(&value.when_false)
            }
            Expr::Increment(value) => assignment_target_uses_builder(&value.target),
            Expr::Field(value) => expression_uses_builder(&value.object),
            Expr::Index(value) => {
                expression_uses_builder(&value.receiver) || expression_uses_builder(&value.index)
            }
            Expr::Slice(value) => {
                expression_uses_builder(&value.receiver)
                    || [&value.start, &value.end, &value.step]
                        .into_iter()
                        .flatten()
                        .any(|part| expression_uses_builder(part))
            }
            Expr::Match(value) => {
                expression_uses_builder(&value.scrutinee)
                    || value
                        .acquisitions
                        .iter()
                        .any(|item| expression_uses_builder(&item.expr))
                    || value
                        .arms
                        .iter()
                        .any(|arm| arm_body_uses_builder(&arm.body))
                    || value.body.as_deref().is_some_and(arm_body_uses_builder)
                    || value
                        .error
                        .as_ref()
                        .is_some_and(|error| arm_body_uses_builder(&error.body))
            }
            Expr::Lambda(value) => match value.body.as_ref() {
                LambdaBody::Expr(value) => expression_uses_builder(value),
                LambdaBody::Block(block) => block_uses_builder(block),
            },
            Expr::Println(value) => value.args.iter().any(expression_uses_builder),
            Expr::Cast(value) => expression_uses_builder(&value.expr),
            Expr::Satisfies(value) => expression_uses_builder(&value.expr),
            Expr::Interpolated(value) => value.parts.iter().any(|part| match part {
                InterpolatedPart::Literal(_) => false,
                InterpolatedPart::Expr(value) => expression_uses_builder(value),
            }),
            Expr::Unsafe(value) => block_uses_builder(&value.body),
            Expr::Commit(value) => block_uses_builder(&value.body),
            Expr::Parallel(value) => {
                value
                    .options
                    .iter()
                    .any(|(_, value)| expression_uses_builder(value))
                    || block_uses_builder(&value.body)
            }
            Expr::Transfer(value) => expression_uses_builder(&value.expr),
            Expr::Tuple(value) => value.elements.iter().any(expression_uses_builder),
            Expr::Spawn(value) => match &value.body {
                SpawnBody::Expr(value) => expression_uses_builder(value),
                SpawnBody::Block(block) => block_uses_builder(block),
            },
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
            | Expr::Variant(_) => false,
        }
    }

    block_uses_builder(&target.body)
}

#[allow(unreachable_patterns)]
fn decorator_execution_phase(target: &DecoratorTargetBlock) -> &'static str {
    decorator_execution_phases(target)[0]
}

fn decorator_execution_phases(target: &DecoratorTargetBlock) -> Vec<&'static str> {
    let arms = decorator_variant_arms(target, "DecoratorTransform");
    let phases = ["Inspect", "Augment", "Wrap"]
        .into_iter()
        .filter(|phase| arms.iter().any(|arm| arm.variant == *phase))
        .collect::<Vec<_>>();
    if phases.is_empty() {
        vec!["Inspect"]
    } else {
        phases
    }
}

fn target_phase_payload_binding(
    target: &DecoratorTargetBlock,
    phase: &str,
    repeatable: bool,
) -> Option<String> {
    let mut body = target.body.clone();
    specialize_decorator_transform_phase(&mut body, &target.binding.name, phase, repeatable)
        .ok()?
        .context
}

fn erase_target_wrapper_payload_matches(block: &mut Block, target_binding: &str) {
    fn is_wrapper_payload(expression: &Expr, target_binding: &str) -> bool {
        matches!(
            expression,
            Expr::Match(value)
                if matches!(value.scrutinee.as_ref(), Expr::Field(field)
                    if field.name.name == "wrap"
                        && matches!(field.object.as_ref(), Expr::Path(name)
                            if name.name == target_binding))
        )
    }

    fn nested_block(block: &mut Block, target_binding: &str) {
        let mut retained = Vec::with_capacity(block.statements.len());
        for mut statement in std::mem::take(&mut block.statements) {
            if matches!(&statement, Stmt::Expr(expression) if is_wrapper_payload(&expression.expr, target_binding))
            {
                continue;
            }
            match &mut statement {
                Stmt::Block(block) => nested_block(block, target_binding),
                Stmt::If(branch) => {
                    nested_block(&mut branch.then_branch, target_binding);
                    if let Some(alternative) = &mut branch.else_branch {
                        match alternative {
                            ElseBranch::Block(block) => nested_block(block, target_binding),
                            ElseBranch::If(branch) => {
                                nested_block(&mut branch.then_branch, target_binding)
                            }
                        }
                    }
                }
                Stmt::Loop(loop_statement) => {
                    nested_block(&mut loop_statement.body, target_binding)
                }
                Stmt::ForIn(loop_statement) => {
                    nested_block(&mut loop_statement.body, target_binding)
                }
                Stmt::Try(try_statement) => {
                    nested_block(&mut try_statement.body, target_binding);
                    for clause in &mut try_statement.catches {
                        nested_block(&mut clause.body, target_binding);
                    }
                    if let Some(finally) = &mut try_statement.finally {
                        nested_block(finally, target_binding);
                    }
                }
                Stmt::Concurrent(value) => nested_block(&mut value.body, target_binding),
                Stmt::Parallel(value) => nested_block(&mut value.body, target_binding),
                Stmt::Unsafe(value) => nested_block(&mut value.body, target_binding),
                Stmt::Commit(value) => nested_block(&mut value.body, target_binding),
                Stmt::Expr(_)
                | Stmt::Let(_)
                | Stmt::MultiLet(_)
                | Stmt::Assign(_)
                | Stmt::MultiAssign(_)
                | Stmt::Break(_)
                | Stmt::Continue(_)
                | Stmt::Return(_)
                | Stmt::Yield(_)
                | Stmt::Throw(_)
                | Stmt::LocalClass(_) => {}
            }
            retained.push(statement);
        }
        block.statements = retained;
    }

    nested_block(block, target_binding);
}

fn target_uses_wrapper_intrinsic(target: &DecoratorTargetBlock) -> bool {
    let mut body = target.body.clone();
    rewrite_compile_time_diagnostics(&mut body, &target.binding.name, Some("wrapper")).is_ok_and(
        |functions| {
            functions
                .iter()
                .any(|function| function.name.name.contains("intrinsic.wrapper.add."))
        },
    )
}

#[allow(unreachable_patterns)]
fn compile_time_result_diagnostic(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    phase: &str,
    fallback_span: Span,
    result: ExecutionResult,
) -> Option<Diagnostic> {
    // `zirk-interpreter` is normally built without HTTP support here, but the
    // workspace may unify optional features for another dependent crate.
    let (code, message, span, cause) = match result {
        ExecutionResult::Completed { .. } => return None,
        ExecutionResult::RuntimeFailure(failure) => (
            "ZCT006",
            format!(
                "compile-time decorator `@{decorator_name}` failed during {phase} for {} `{target_name}`: {}: {}",
                decorator_target_name(target_kind),
                failure.category,
                failure.message
            ),
            failure.span.unwrap_or(fallback_span),
            "the verified decorator body failed during deterministic compile-time execution",
        ),
        ExecutionResult::LimitFailure(failure) => (
            "ZCT007",
            format!(
                "compile-time decorator `@{decorator_name}` exceeded or cancelled its {phase} execution for {} `{target_name}`: {failure:?}",
                decorator_target_name(target_kind)
            ),
            fallback_span,
            "compile-time execution has deterministic fuel, allocation, and call-depth limits",
        ),
        ExecutionResult::CapabilityFailure(failure) => (
            "ZCT005",
            format!(
                "compile-time decorator `@{decorator_name}` cannot use this operation during {phase} for {} `{target_name}`: {}",
                decorator_target_name(target_kind),
                failure.message
            ),
            failure.span.unwrap_or(fallback_span),
            "decorators cannot access host capabilities or unclassified operations",
        ),
        ExecutionResult::InternalFailure(failure) => (
            "ZCT008",
            format!(
                "compile-time decorator `@{decorator_name}` could not complete: {}",
                failure.message
            ),
            failure.span.unwrap_or(fallback_span),
            "the compiler discards failed compile-time execution output",
        ),
        ExecutionResult::Yielded => (
            "ZCT008",
            format!(
                "compile-time decorator `@{decorator_name}` suspended unexpectedly for `{target_name}`"
            ),
            fallback_span,
            "compile-time decorator execution must finish synchronously",
        ),
        _ => (
            "ZCT005",
            format!(
                "compile-time decorator `@{decorator_name}` attempted an unsupported host operation for `{target_name}`"
            ),
            fallback_span,
            "decorator execution cannot perform host operations",
        ),
    };
    Some(source_error(
        sources,
        Code::new(code),
        message,
        span,
        cause,
        Some("fix the compile-time failure; no partial expansion is committed"),
    ))
}

fn descriptor_string_field<'a>(
    fields: &'a [(String, CompileTimeInput)],
    name: &str,
) -> Option<&'a str> {
    let mut matches = fields.iter().filter(|(field_name, _)| field_name == name);
    let (_, CompileTimeInput::String(value)) = matches.next()? else {
        return None;
    };
    matches.next().is_none().then_some(value.as_str())
}

fn descriptor_boolean_field(fields: &[(String, CompileTimeInput)], name: &str) -> Option<bool> {
    let mut matches = fields.iter().filter(|(field_name, _)| field_name == name);
    let (_, CompileTimeInput::Value(Value::Boolean(value))) = matches.next()? else {
        return None;
    };
    matches.next().is_none().then_some(*value)
}

fn valid_generated_identifier(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first == '_' || first.is_alphabetic())
        && characters.all(|character| character == '_' || character.is_alphanumeric())
        && !matches!(name, "construct" | "this" | "super" | "self")
}

#[allow(clippy::result_large_err)] // Staging returns diagnostics by value and boxes only at external boundaries.
fn decode_generated_member(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    target_span: Span,
    application_span: Span,
    intrinsic: &CompileTimeIntrinsicEvent,
) -> Result<StagedGeneratedMember, Diagnostic> {
    let [
        CompileTimeInput::TypedRecord {
            identity: zirk_interpreter::CompileTimeRecordIdentity::Object(_),
            type_name,
            fields,
            ..
        },
    ] = intrinsic.arguments.as_slice()
    else {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` requires a typed `MemberDescriptor` for `builder.add_member`"
            ),
            intrinsic.span,
            "builder arguments retain their nominal Zirk type and named fields",
            Some(
                "pass a pure, field-only `MemberDescriptor` value with the documented member fields",
            ),
        ));
    };
    let legacy_fields = ["name", "type_name", "visibility", "mutability", "is_static"];
    let initialized_fields = [
        "name",
        "type_name",
        "visibility",
        "mutability",
        "is_static",
        "initializer",
    ];
    let has_exact_fields = |expected: &[&str]| {
        fields.len() == expected.len()
            && expected
                .iter()
                .all(|name| fields.iter().filter(|(field, _)| field == name).count() == 1)
    };
    let has_initializer =
        type_name == "InitializedMemberDescriptor" && has_exact_fields(&initialized_fields);
    let fields_are_exact =
        (type_name == "MemberDescriptor" && has_exact_fields(&legacy_fields)) || has_initializer;
    let name = descriptor_string_field(fields, "name");
    let type_name_value = descriptor_string_field(fields, "type_name");
    let visibility = descriptor_string_field(fields, "visibility");
    let mutability = descriptor_string_field(fields, "mutability");
    let is_static = descriptor_boolean_field(fields, "is_static");
    if !fields_are_exact
        || name.is_none()
        || type_name_value.is_none()
        || visibility.is_none()
        || mutability.is_none()
        || is_static.is_none()
    {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` supplied a malformed member descriptor for `{target_name}`"
            ),
            intrinsic.span,
            "`MemberDescriptor` requires the five legacy fields; `InitializedMemberDescriptor` adds one detached `initializer` value",
            Some("construct an exact typed descriptor and use a bare declared type name"),
        ));
    }
    if target_kind != DecoratorTargetKind::Class {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` cannot add a class member to {} `{target_name}`",
                decorator_target_name(target_kind)
            ),
            intrinsic.span,
            "`builder.add_member` currently stages additive class fields only",
            Some("use `builder.add_member` from a class decorator"),
        ));
    }
    if !valid_generated_identifier(name.unwrap())
        || !valid_generated_identifier(type_name_value.unwrap())
    {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` supplied an invalid generated member or type name"
            ),
            intrinsic.span,
            "generated identifiers and the initial type descriptor are simple Zirk identifiers",
            Some("use a public identifier and a declared non-generic type name"),
        ));
    }
    let visibility = match visibility.unwrap() {
        "public" => Visibility::Public,
        "private" | "protected" => {
            return Err(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{decorator_name}` cannot expose a source-spellable private generated member"
                ),
                intrinsic.span,
                "private generated identities are compiler-minted and are not addressable through this descriptor form",
                Some(
                    "use `public` or wait for a member descriptor that returns a generated private handle",
                ),
            ));
        }
        _ => {
            return Err(source_error(
                sources,
                Code::new("E0497"),
                format!("decorator `@{decorator_name}` supplied an invalid member visibility"),
                intrinsic.span,
                "visibility must be `public`, `private`, or `protected`",
                Some("use one of the documented visibility values"),
            ));
        }
    };
    let mutability = match mutability.unwrap() {
        "mutable" => Mutability::Mutable,
        "immutable" => Mutability::Immutable,
        "strict" => Mutability::Strict,
        _ => {
            return Err(source_error(
                sources,
                Code::new("E0497"),
                format!("decorator `@{decorator_name}` supplied invalid member mutability"),
                intrinsic.span,
                "mutability must be `mutable`, `immutable`, or `strict`",
                Some("use one of the documented mutability values"),
            ));
        }
    };
    let name = name.unwrap();
    let type_name = type_name_value.unwrap();
    let default = if has_initializer {
        let Some(initializer) = fields
            .iter()
            .find_map(|(field, value)| (field == "initializer").then_some(value))
            .and_then(|value| compile_time_input_expression(value, intrinsic.span))
        else {
            return Err(source_error(
                sources,
                Code::new("E0497"),
                format!("decorator `@{decorator_name}` supplied an unsupported member initializer"),
                intrinsic.span,
                "initialized members accept detached scalar, sequence, or typed-record values",
                Some(
                    "use a deterministic literal initializer that matches the declared member type",
                ),
            ));
        };
        Some(initializer)
    } else {
        None
    };
    Ok(StagedGeneratedMember {
        target_span,
        target_name: target_name.to_owned(),
        decorator_name: decorator_name.to_owned(),
        application_span,
        member: FieldDecl {
            name: Ident::new(name, intrinsic.span),
            decorators: Vec::new(),
            ty: TypeRef::new(type_name, intrinsic.span),
            visibility,
            mutability,
            explicit_modifiers: true,
            default,
            is_static: is_static.unwrap(),
            span: intrinsic.span,
        },
    })
}

#[allow(clippy::result_large_err)]
fn decode_generated_method(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    target_span: Span,
    application_span: Span,
    intrinsic: &CompileTimeIntrinsicEvent,
) -> Result<StagedGeneratedMethod, Diagnostic> {
    let [
        CompileTimeInput::TypedRecord {
            identity: zirk_interpreter::CompileTimeRecordIdentity::Object(_),
            type_name,
            fields,
            ..
        },
    ] = intrinsic.arguments.as_slice()
    else {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!("decorator `@{decorator_name}` requires a typed `MethodDescriptor`"),
            intrinsic.span,
            "`builder.add_method` accepts one detached typed method descriptor",
            Some("pass `MethodDescriptor(name, function_name)`"),
        ));
    };
    let legacy_fields = ["name", "function_name"];
    let visible_fields = ["name", "function_name", "visibility"];
    let fields_are_exact = |expected: &[&str]| {
        fields.len() == expected.len()
            && expected
                .iter()
                .all(|field| fields.iter().filter(|(name, _)| name == field).count() == 1)
    };
    let legacy_descriptor = type_name == "MethodDescriptor" && fields_are_exact(&legacy_fields);
    let visible_descriptor =
        type_name == "VisibleMethodDescriptor" && fields_are_exact(&visible_fields);
    let name = descriptor_string_field(fields, "name");
    let helper_name = descriptor_string_field(fields, "function_name");
    let visibility = if legacy_descriptor {
        Some(Visibility::Public)
    } else if visible_descriptor {
        match descriptor_string_field(fields, "visibility") {
            Some("public") => Some(Visibility::Public),
            Some("private" | "protected") => {
                return Err(source_error(
                    sources,
                    Code::new("E0497"),
                    format!(
                        "decorator `@{decorator_name}` cannot generate a non-public method identity"
                    ),
                    intrinsic.span,
                    "generated methods currently have public source-spellable identities",
                    Some("use `VisibleMethodDescriptor(..., \"public\")`"),
                ));
            }
            _ => None,
        }
    } else {
        None
    };
    if (!legacy_descriptor && !visible_descriptor)
        || name.is_none()
        || helper_name.is_none()
        || visibility.is_none()
    {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!("decorator `@{decorator_name}` supplied a malformed MethodDescriptor"),
            intrinsic.span,
            "`MethodDescriptor` requires two String fields; `VisibleMethodDescriptor` adds public visibility",
            Some("construct an exact typed descriptor using a top-level helper function"),
        ));
    }
    if target_kind != DecoratorTargetKind::Class {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!("decorator `@{decorator_name}` can add methods only to classes"),
            intrinsic.span,
            "`builder.add_method` is a class augmentation operation",
            Some("use it from a class decorator"),
        ));
    }
    let name = name.unwrap();
    let helper_name = helper_name.unwrap();
    if !valid_generated_identifier(name) || !valid_generated_identifier(helper_name) {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` supplied an invalid generated method descriptor"
            ),
            intrinsic.span,
            "generated method and helper names must be simple Zirk identifiers",
            Some("use declared top-level function names and a public method identifier"),
        ));
    }
    Ok(StagedGeneratedMethod {
        target_span,
        target_name: target_name.to_owned(),
        decorator_name: decorator_name.to_owned(),
        application_span,
        name: name.to_owned(),
        helper_name: helper_name.to_owned(),
        visibility: visibility.unwrap(),
        intrinsic_span: intrinsic.span,
    })
}

#[allow(clippy::result_large_err)] // Staging returns diagnostics by value and boxes only at external boundaries.
fn decode_generated_contract(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    target_span: Span,
    application_span: Span,
    intrinsic: &CompileTimeIntrinsicEvent,
) -> Result<StagedGeneratedContract, Diagnostic> {
    let [
        CompileTimeInput::TypedRecord {
            identity: zirk_interpreter::CompileTimeRecordIdentity::Object(_),
            type_name,
            fields,
            ..
        },
    ] = intrinsic.arguments.as_slice()
    else {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` requires a typed `ContractDescriptor` for `builder.add_contract`"
            ),
            intrinsic.span,
            "builder arguments retain their nominal Zirk type and named fields",
            Some("pass `ContractDescriptor(name: String)` from a class decorator"),
        ));
    };
    if target_kind != DecoratorTargetKind::Class {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` cannot add a contract to {} `{target_name}`",
                decorator_target_name(target_kind)
            ),
            intrinsic.span,
            "compatible contracts can currently be added to class targets",
            Some("use `builder.add_contract` from a class decorator"),
        ));
    }
    let valid_shape = type_name == "ContractDescriptor"
        && fields.len() == 1
        && fields.iter().filter(|(name, _)| name == "name").count() == 1;
    let contract_name = descriptor_string_field(fields, "name");
    if !valid_shape
        || contract_name.is_none()
        || !valid_generated_identifier(contract_name.unwrap())
    {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` supplied a malformed contract descriptor for `{target_name}`"
            ),
            intrinsic.span,
            "`ContractDescriptor` has exactly one String field named `name` with a simple declared contract identifier",
            Some("construct `ContractDescriptor(contract_name)` using a declared contract"),
        ));
    }
    let contract_name = contract_name.unwrap();
    Ok(StagedGeneratedContract {
        target_span,
        target_name: target_name.to_owned(),
        decorator_name: decorator_name.to_owned(),
        application_span,
        contract: TypeRef::new(contract_name, intrinsic.span),
    })
}

fn compile_time_input_expression(value: &CompileTimeInput, span: Span) -> Option<Expr> {
    match value {
        CompileTimeInput::String(value) => Some(Expr::Str(StrLit {
            value: value.clone(),
            span,
        })),
        CompileTimeInput::Value(Value::Boolean(value)) => Some(Expr::Bool(BoolLit {
            value: *value,
            span,
        })),
        CompileTimeInput::Value(value @ Value::Int(_)) => {
            let integer = value
                .as_signed_integer()
                .map(|(_, value)| value)
                .or_else(|| {
                    value
                        .as_unsigned_integer()
                        .and_then(|(_, value)| i128::try_from(value).ok())
                })?;
            Some(Expr::Int(IntLit {
                value: integer,
                span,
            }))
        }
        CompileTimeInput::Value(Value::Nullable(None)) => Some(Expr::Null(NullLit { span })),
        CompileTimeInput::Value(Value::Nullable(Some(value))) => {
            compile_time_input_expression(&CompileTimeInput::Value((**value).clone()), span)
        }
        CompileTimeInput::Sequence(values) => Some(Expr::Collection(CollectionLiteralExpr {
            elements: values
                .iter()
                .map(|value| {
                    compile_time_input_expression(value, span).map(CollectionElement::Scalar)
                })
                .collect::<Option<Vec<_>>>()?,
            span,
        })),
        CompileTimeInput::TypedRecord {
            type_name, fields, ..
        } if valid_generated_identifier(type_name) => Some(Expr::Call(CallExpr {
            callee: Box::new(Expr::Path(Ident::new(type_name, span))),
            type_args: Vec::new(),
            args: fields
                .iter()
                .map(|(_, value)| compile_time_input_expression(value, span).map(Arg::positional))
                .collect::<Option<Vec<_>>>()?,
            span,
        })),
        _ => None,
    }
}

/// What to do with a `...values` parameter: a wrapper has no form for it, and
/// whoever only reads the arguments gets a list.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Variadics {
    Refused,
    Listed,
}

/// Converts one checked application into immutable, source-independent
/// bindings for a generated runtime wrapper. The checker interns evaluable
/// scalar constants as singleton types, so a non-singleton expression fails
/// closed instead of being copied into runtime code and re-evaluated.
#[allow(clippy::result_large_err)] // Staging returns diagnostics by value and boxes only at external boundaries.
fn runtime_wrapper_parameter_bindings(
    sources: &SourceMap,
    checked: &CheckedProgram,
    program: &Program,
    declaration: &DecoratorDecl,
    application: &zirk_sema::ResolvedDecoratorApplication,
    variadics: Variadics,
) -> Result<Vec<(Param, Expr)>, Diagnostic> {
    let const_functions = wrapper_const_functions(program);
    let fail = |span, message: &str, cause: &str| {
        source_error(
            sources,
            Code::new("E0497"),
            format!(
                "runtime wrapper `@{}` cannot bind its application values",
                declaration.name.name
            ),
            span,
            cause,
            Some(message),
        )
    };
    if variadics == Variadics::Refused
        && declaration
            .parameters
            .iter()
            .any(|parameter| parameter.variadic)
    {
        return Err(fail(
            application.application_span,
            "use fixed scalar decorator parameters for runtime wrapper layers",
            "variadic decorator parameters do not yet have a source-level runtime literal form",
        ));
    }

    let mut values = vec![None; declaration.parameters.len()];
    let mut repeated = Vec::new();
    // `CheckedProgram::expr_types` is indexed by source span. Give the
    // materialized nodes distinct spans so nested collection and object
    // literals cannot overwrite one another's checked type during rechecking.
    let mut next_literal_span = application.application_span.start;
    let mut next_positional = 0usize;
    for argument in &application.arguments {
        if argument.is_spread {
            return Err(fail(
                argument.span,
                "pass wrapper values as ordinary positional or named constants",
                "spread application values cannot be materialized as scalar wrapper bindings",
            ));
        }
        let index = if let Some(name) = &argument.name {
            declaration
                .parameters
                .iter()
                .position(|parameter| parameter.name.name == *name)
        } else {
            while next_positional < values.len() && values[next_positional].is_some() {
                next_positional += 1;
            }
            let index = (next_positional < values.len()).then_some(next_positional);
            if !index.is_some_and(|index| declaration.parameters[index].variadic) {
                next_positional = next_positional.saturating_add(1);
            }
            index
        };
        let Some(index) = index else {
            return Err(fail(
                argument.span,
                "match every supplied value to a declared decorator parameter",
                "the resolved application argument has no decorator parameter slot",
            ));
        };
        if values[index].is_some() {
            return Err(fail(
                argument.span,
                "supply each runtime wrapper parameter once",
                "the decorator parameter receives multiple values",
            ));
        }
        // Who reads another decorator receives the text of a case, so the
        // case itself is enough.
        if zirk_sema::decorators::takes_classes(&declaration.parameters[index].ty)
            || (variadics == Variadics::Listed
                && member_decorators::names_enum_case(program, &argument.expression))
        {
            let value = argument.expression.clone();
            if declaration.parameters[index].variadic {
                repeated.push(CollectionElement::Scalar(value));
            } else {
                values[index] = Some(value);
            }
            continue;
        }
        let evaluated;
        let value = match argument.ty.base {
            zirk_sema::Base::Singleton(id) => checked.singleton_values.get(id as usize),
            _ => {
                let mut budget = zirk_sema::type_budget::TypeComputationBudget::default();
                evaluated = match evaluate_wrapper_constant(
                    &argument.expression,
                    &declaration.parameters[index].ty,
                    &mut budget,
                    &const_functions,
                ) {
                    Ok(value) => Some(value),
                    Err(error)
                        if matches!(
                            error.kind,
                            zirk_sema::const_eval::ConstEvalErrorKind::BudgetExceeded(_)
                        ) =>
                    {
                        return Err(fail(
                            argument.span,
                            "pure compile-time aggregate evaluation exceeds its deterministic fuel or value-size limit",
                            "reduce the aggregate or the work needed to construct it",
                        ));
                    }
                    Err(_) => None,
                };
                evaluated.as_ref()
            }
        };
        let expression = if let Some(value) = value {
            if let Err(limit) = validate_wrapper_aggregate(value) {
                return Err(fail(
                    argument.span,
                    limit,
                    "the detached constant exceeds the deterministic wrapper aggregate budget",
                ));
            }
            wrapper_literal_from_constant(value, argument.span, &mut next_literal_span)
        } else {
            wrapper_literal_from_source(&argument.expression)
        };
        let Some(expression) = expression else {
            return Err(fail(
                argument.span,
                "use a detached immutable scalar, tuple, or typed record constant",
                "runtime wrappers receive detached constants only; handles, capabilities, and dynamic expressions are not captured",
            ));
        };
        if declaration.parameters[index].variadic {
            repeated.push(CollectionElement::Scalar(expression));
        } else {
            values[index] = Some(expression);
        }
    }

    declaration
        .parameters
        .iter()
        .zip(values)
        .map(|(parameter, value)| {
            let expression = match value {
                Some(expression) => expression,
                None if parameter.variadic => Expr::Collection(CollectionLiteralExpr {
                    elements: std::mem::take(&mut repeated),
                    span: application.application_span,
                }),
                None => match parameter.default.as_ref() {
                    Some(default)
                        if zirk_sema::decorators::takes_classes(&parameter.ty)
                            || (variadics == Variadics::Listed
                                && member_decorators::names_enum_case(program, default)) =>
                    {
                        default.clone()
                    }
                    Some(default) => {
                        let mut budget =
                            zirk_sema::type_budget::TypeComputationBudget::default();
                        let evaluated = evaluate_wrapper_constant(
                            default,
                            &parameter.ty,
                            &mut budget,
                            &const_functions,
                        );
                        match evaluated {
                            Ok(value) => {
                                if let Err(limit) = validate_wrapper_aggregate(&value) {
                                    return Err(fail(
                                        default.span(),
                                        limit,
                                        "the detached default exceeds the deterministic wrapper aggregate budget",
                                    ));
                                }
                                wrapper_literal_from_constant(
                                    &value,
                                    default.span(),
                                    &mut next_literal_span,
                                ).ok_or_else(
                                    || {
                                        fail(
                                            default.span(),
                                            "use a supported immutable literal default for parameters captured by runtime wrappers",
                                            "the default cannot be represented as a detached runtime literal",
                                        )
                                    },
                                )?
                            }
                            Err(error)
                                if matches!(
                                    error.kind,
                                    zirk_sema::const_eval::ConstEvalErrorKind::BudgetExceeded(_)
                                ) =>
                            {
                                return Err(fail(
                                    default.span(),
                                    "pure compile-time evaluation of the wrapper default exceeds its deterministic fuel or value-size limit",
                                    "reduce the default aggregate or the work needed to construct it",
                                ));
                            }
                            Err(_) => {
                                return Err(fail(
                                    default.span(),
                                    "use a supported immutable literal default for parameters captured by runtime wrappers",
                                    "a default expression cannot be re-evaluated by generated runtime code",
                                ));
                            }
                        }
                    }
                    None if parameter.optional => Expr::Null(NullLit {
                        span: application.application_span,
                    }),
                    None => {
                        return Err(fail(
                            application.application_span,
                            "supply every required decorator parameter",
                            "a required wrapper parameter has no value in this application",
                        ));
                    }
                },
            };
            let mut parameter = parameter.clone();
            parameter.decorators.clear();
            if parameter.variadic {
                let mut list = TypeRef::new("List", parameter.span);
                list.arguments.push(parameter.ty);
                parameter.ty = list;
            }
            Ok((parameter, expression))
        })
        .collect()
}

fn wrapper_literal_from_source(expression: &Expr) -> Option<Expr> {
    match expression {
        Expr::Int(value) => Some(Expr::Int(value.clone())),
        Expr::Duration(value) => Some(Expr::Duration(value.clone())),
        Expr::Char(value) => Some(Expr::Char(value.clone())),
        Expr::Str(value) => Some(Expr::Str(value.clone())),
        Expr::Bool(value) => Some(Expr::Bool(value.clone())),
        Expr::Null(value) => Some(Expr::Null(value.clone())),
        _ => None,
    }
}

fn wrapper_const_functions(
    program: &Program,
) -> HashMap<String, zirk_sema::const_eval::ConstFunction> {
    let evaluator_type = |name: &str| {
        if program.type_aliases.iter().any(|alias| {
            alias.name.name == name
                && alias.type_params.is_empty()
                && matches!(
                    alias.target.expression.as_deref(),
                    Some(zirk_ast::TypeExpr::Object { .. })
                )
        }) {
            "Object".to_owned()
        } else {
            name.to_owned()
        }
    };
    let evaluator_type_ref = |ty: &TypeRef| {
        if matches!(ty.name.as_str(), "Map" | "List") {
            type_ref_display(ty)
        } else {
            evaluator_type(&ty.name)
        }
    };
    program
        .functions
        .iter()
        .filter(|function| function.is_const)
        .filter_map(|function| {
            let return_type = function.return_type.as_ref()?;
            let [
                Stmt::Return(ReturnStmt {
                    value: Some(body), ..
                }),
            ] = function.body.statements.as_slice()
            else {
                return None;
            };
            Some((
                function.name.name.clone(),
                zirk_sema::const_eval::ConstFunction {
                    parameter_names: function
                        .params
                        .iter()
                        .map(|parameter| parameter.name.name.clone())
                        .collect(),
                    parameter_types: function
                        .params
                        .iter()
                        .map(|parameter| evaluator_type_ref(&parameter.ty))
                        .collect(),
                    return_type: evaluator_type_ref(return_type),
                    body: body.clone(),
                },
            ))
        })
        .collect()
}

fn evaluate_wrapper_constant(
    expression: &Expr,
    expected_type: &TypeRef,
    budget: &mut zirk_sema::type_budget::TypeComputationBudget,
    functions: &HashMap<String, zirk_sema::const_eval::ConstFunction>,
) -> Result<zirk_sema::CanonicalConst, zirk_sema::const_eval::ConstEvalError> {
    if expected_type.name == "Map"
        && matches!(
            expression,
            Expr::Call(call)
                if matches!(call.callee.as_ref(), Expr::Path(name) if name.name == "Map")
                    && call.args.is_empty()
        )
    {
        return zirk_sema::const_eval::empty_map_constant(&type_ref_display(expected_type)).ok_or(
            zirk_sema::const_eval::ConstEvalError {
                span: expression.span(),
                kind: zirk_sema::const_eval::ConstEvalErrorKind::TypeMismatch,
            },
        );
    }
    if expected_type.name == "List"
        && (matches!(expression, Expr::Collection(collection) if collection.elements.is_empty())
            || matches!(expression, Expr::Call(call)
                if matches!(call.callee.as_ref(), Expr::Path(name) if name.name == "List")
                    && call.args.is_empty()))
    {
        return zirk_sema::const_eval::empty_list_constant(&type_ref_display(expected_type)).ok_or(
            zirk_sema::const_eval::ConstEvalError {
                span: expression.span(),
                kind: zirk_sema::const_eval::ConstEvalErrorKind::TypeMismatch,
            },
        );
    }
    zirk_sema::const_eval::evaluate_with_functions(expression, budget, functions)
}

fn wrapper_literal_from_constant(
    value: &zirk_sema::CanonicalConst,
    source_span: Span,
    next_span: &mut u32,
) -> Option<Expr> {
    use zirk_sema::ConstValue;
    let start = *next_span;
    *next_span = next_span.checked_add(1)?;
    let span = Span::in_file(source_span.file, start, start.checked_add(1)?);
    Some(match &value.value {
        ConstValue::Boolean(value) => Expr::Bool(BoolLit {
            value: *value,
            span,
        }),
        ConstValue::Float { width, bits } => {
            let text = match width {
                zirk_sema::FloatWidth::F16 => {
                    zirk_runtime_core::scalar::float16_to_f64(*bits as u16).to_string()
                }
                zirk_sema::FloatWidth::F32 => f32::from_bits(*bits as u32).to_string(),
                zirk_sema::FloatWidth::F64 => f64::from_bits(*bits as u64).to_string(),
                zirk_sema::FloatWidth::F128 => {
                    zirk_runtime_core::binary_float::Float128::from_bits(*bits)
                        .to_decimal_string()
                        .ok()?
                }
            };
            if text == "inf" || text == "-inf" || text == "NaN" {
                return None;
            }
            Expr::Float(FloatLit {
                text,
                width: Some(
                    match width {
                        zirk_sema::FloatWidth::F16 => "f16",
                        zirk_sema::FloatWidth::F32 => "f32",
                        zirk_sema::FloatWidth::F64 => "f64",
                        zirk_sema::FloatWidth::F128 => "f128",
                    }
                    .into(),
                ),
                span,
            })
        }
        ConstValue::Decimal { coefficient, scale } => Expr::Call(CallExpr {
            callee: Box::new(Expr::Path(Ident::new("Decimal", span))),
            type_args: Vec::new(),
            args: vec![Arg::positional(Expr::Float(FloatLit {
                text: decimal_literal_text(*coefficient, *scale),
                width: None,
                span,
            }))],
            span,
        }),
        ConstValue::Integer { value, .. } => Expr::Int(IntLit {
            value: *value,
            span,
        }),
        ConstValue::BigUnsigned { value, .. } => Expr::Int(IntLit {
            value: i128::try_from(*value).ok()?,
            span,
        }),
        ConstValue::String(value) => Expr::Str(StrLit {
            value: value.clone(),
            span,
        }),
        ConstValue::Char(value) => Expr::Char(CharLit {
            value: value.clone(),
            span,
        }),
        ConstValue::Duration(nanos) => Expr::Duration(DurationLit {
            nanos: *nanos,
            span,
        }),
        ConstValue::Null => Expr::Null(NullLit { span }),
        ConstValue::Tuple { elements, .. } => Expr::Tuple(TupleExpr {
            elements: elements
                .iter()
                .map(|element| wrapper_literal_from_constant(element, source_span, next_span))
                .collect::<Option<Vec<_>>>()?,
            span,
        }),
        ConstValue::List { elements, .. } => Expr::Collection(CollectionLiteralExpr {
            elements: elements
                .iter()
                .map(|element| {
                    wrapper_literal_from_constant(element, source_span, next_span)
                        .map(CollectionElement::Scalar)
                })
                .collect::<Option<Vec<_>>>()?,
            span,
        }),
        ConstValue::Map { entries, .. } => Expr::Call(CallExpr {
            callee: Box::new(Expr::Path(Ident::new("Map", span))),
            type_args: Vec::new(),
            args: entries
                .iter()
                .map(|(key, value)| {
                    Some(Arg::positional(Expr::Tuple(TupleExpr {
                        elements: vec![
                            wrapper_literal_from_constant(key, source_span, next_span)?,
                            wrapper_literal_from_constant(value, source_span, next_span)?,
                        ],
                        span,
                    })))
                })
                .collect::<Option<Vec<_>>>()?,
            span,
        }),
        ConstValue::Aggregate { fields, .. } => Expr::Object(ObjectLiteralExpr {
            elements: fields
                .iter()
                .map(|(name, value)| {
                    Some(ObjectLiteralElement::Field(ObjectLiteralField {
                        name: Ident::new(name, span),
                        dynamic_key: None,
                        value: wrapper_literal_from_constant(value, source_span, next_span)?,
                        span,
                    }))
                })
                .collect::<Option<Vec<_>>>()?,
            span,
        }),
        _ => return None,
    })
}

fn decimal_literal_text(coefficient: i128, scale: u8) -> String {
    let negative = coefficient < 0;
    let mut digits = coefficient.unsigned_abs().to_string();
    let scale = scale as usize;
    if scale > 0 {
        if digits.len() <= scale {
            digits.insert_str(0, &"0".repeat(scale + 1 - digits.len()));
        }
        digits.insert(digits.len() - scale, '.');
    }
    if negative {
        digits.insert(0, '-');
    }
    digits
}

fn validate_wrapper_aggregate(value: &zirk_sema::CanonicalConst) -> Result<(), &'static str> {
    value
        .verify_immutable_value()
        .map_err(|_| "wrapper aggregate is not a canonical recursively immutable value")?;
    if value
        .encoded_len_limited(zirk_sema::type_budget::BudgetKind::CanonicalValueBytes.limit())
        .is_none()
    {
        return Err("aggregate wrapper arguments exceed the semantic constant-value byte limit");
    }
    let Some(bytes) = cache::canonical_constant_bytes(value) else {
        return Err("aggregate wrapper argument contains a value outside the portable schema");
    };
    if bytes.len() as u64 > MAX_WRAPPER_AGGREGATE_BYTES {
        return Err("aggregate wrapper arguments exceed the 262144-byte canonical encoding limit");
    }
    let mut elements = 0usize;
    validate_wrapper_aggregate_node(value, 0, &mut elements)
}

fn validate_wrapper_aggregate_node(
    value: &zirk_sema::CanonicalConst,
    depth: usize,
    elements: &mut usize,
) -> Result<(), &'static str> {
    use zirk_sema::ConstValue;
    let (children, is_aggregate) = match &value.value {
        ConstValue::Tuple {
            elements: values, ..
        }
        | ConstValue::List {
            elements: values, ..
        } => (values.iter().collect::<Vec<_>>(), true),
        ConstValue::Map { entries, .. } => (
            entries
                .iter()
                .flat_map(|(key, value)| [key, value])
                .collect::<Vec<_>>(),
            true,
        ),
        ConstValue::Aggregate { fields, .. } => (
            fields.iter().map(|(_, value)| value).collect::<Vec<_>>(),
            true,
        ),
        _ => (Vec::new(), false),
    };
    if !is_aggregate {
        return Ok(());
    }
    let next_depth = depth + 1;
    if next_depth > MAX_WRAPPER_AGGREGATE_DEPTH {
        return Err("aggregate wrapper arguments exceed the nesting limit of 16");
    }
    *elements = (*elements).saturating_add(children.len());
    if *elements > MAX_WRAPPER_AGGREGATE_ELEMENTS {
        return Err("aggregate wrapper arguments exceed the element limit of 4096");
    }
    for child in children {
        validate_wrapper_aggregate_node(child, next_depth, elements)?;
    }
    Ok(())
}

#[allow(clippy::result_large_err)] // Diagnostics carry multiple source labels and related expansion context.
fn decode_generated_descriptor(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    target_span: Span,
    application_span: Span,
    intrinsic: &CompileTimeIntrinsicEvent,
) -> Result<StagedGeneratedMember, Diagnostic> {
    let [
        CompileTimeInput::String(name),
        descriptor @ CompileTimeInput::TypedRecord { type_name, .. },
    ] = intrinsic.arguments.as_slice()
    else {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` requires a generated name and typed value for `builder.add_descriptor`"
            ),
            intrinsic.span,
            "descriptor generation accepts `(name: String, value: typed-record)`",
            Some("pass a public field name and a pure record value with literal, detached fields"),
        ));
    };
    if target_kind != DecoratorTargetKind::Class {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` cannot add a runtime descriptor to {} `{target_name}`",
                decorator_target_name(target_kind)
            ),
            intrinsic.span,
            "runtime descriptors are emitted as immutable static fields on class targets",
            Some("use `builder.add_descriptor` from a class decorator"),
        ));
    }
    if !valid_generated_identifier(name) || !valid_generated_identifier(type_name) {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` supplied an invalid runtime descriptor for `{target_name}`"
            ),
            intrinsic.span,
            "the public field and nominal record type must be simple Zirk identifiers",
            Some(
                "use `builder.add_descriptor(\"route\", RouteDescriptor(...))` with a declared type",
            ),
        ));
    }
    let Some(default) = compile_time_input_expression(descriptor, intrinsic.span) else {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` supplied a descriptor that cannot be materialized as an ordinary value"
            ),
            intrinsic.span,
            "runtime descriptors may contain only detached literals, sequences, and typed records",
            Some("do not include closures, host handles, or invocation-local heap values"),
        ));
    };
    Ok(StagedGeneratedMember {
        target_span,
        target_name: target_name.to_owned(),
        decorator_name: decorator_name.to_owned(),
        application_span,
        member: FieldDecl {
            name: Ident::new(name, intrinsic.span),
            decorators: Vec::new(),
            ty: TypeRef::new(type_name, intrinsic.span),
            visibility: Visibility::Public,
            mutability: Mutability::Immutable,
            explicit_modifiers: true,
            default: Some(default),
            is_static: true,
            span: intrinsic.span,
        },
    })
}

// The metadata decoder needs the declaration and both source origins to emit
// complete, actionable diagnostics without dropping provenance.
#[allow(clippy::result_large_err, clippy::too_many_arguments)]
fn decode_framework_metadata_emission(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    target_span: Span,
    application_span: Span,
    target_metadata: CompileTimeInput,
    intrinsic: &CompileTimeIntrinsicEvent,
) -> Result<TargetMetadataEmission, Diagnostic> {
    let [
        CompileTimeInput::String(schema),
        value @ CompileTimeInput::TypedRecord {
            type_name, fields, ..
        },
    ] = intrinsic.arguments.as_slice()
    else {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` requires a schema name and typed record for `builder.emit_metadata`"
            ),
            intrinsic.span,
            "framework metadata emission accepts `(schema: String, descriptor: typed-record)`",
            Some("use `route` or `provider` with its matching descriptor record"),
        ));
    };
    if framework_metadata_schema_record_type(schema) != Some(type_name.as_str()) {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` emitted an unsupported framework metadata schema `{schema}`"
            ),
            intrinsic.span,
            "framework metadata uses closed version-1 schemas and each schema has one matching nominal descriptor type",
            Some("match `route` with `RouteDescriptor`, or `provider` with `ProviderDescriptor`"),
        ));
    }
    if !framework_metadata_record_matches_schema(value, schema) {
        let actual = match value {
            CompileTimeInput::TypedRecord {
                type_name,
                field_types,
                ..
            } => format!("{type_name} {field_types:?}"),
            _ => "non-record value".into(),
        };
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` emitted `{schema}` metadata with incompatible declared field types: {actual}"
            ),
            intrinsic.span,
            "framework metadata fields must match the closed schema's declared Zirk types, including generic element types",
            Some("use the exact field types documented for this metadata schema"),
        ));
    }
    if schema == "route_parameter" && target_kind != DecoratorTargetKind::Parameter {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` can emit route parameter metadata only for a parameter target"
            ),
            intrinsic.span,
            "route parameter bindings are attached to one declared parameter",
            Some("apply the decorator to a function or method parameter"),
        ));
    }
    if schema == "route_error"
        && !matches!(
            target_kind,
            DecoratorTargetKind::Function | DecoratorTargetKind::Method
        )
    {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` can emit route error metadata only for a function or method target"
            ),
            intrinsic.span,
            "declared HTTP error mappings belong to the route handler that declares the effect",
            Some("apply the error mapping decorator to the route handler"),
        ));
    }
    let misplaced = match schema.as_str() {
        "route_step" | "route_metadata"
            if !matches!(
                target_kind,
                DecoratorTargetKind::Function
                    | DecoratorTargetKind::Method
                    | DecoratorTargetKind::Class
            ) =>
        {
            Some((
                "it belongs to the routes of a function, a method or a class",
                "apply the decorator to a route handler or to the class that declares the routes",
            ))
        }
        "route_group" | "route_document" if target_kind != DecoratorTargetKind::Class => Some((
            "a group of routes is named by the class that declares it",
            "apply the decorator to a class",
        )),
        _ => None,
    };
    if let Some((cause, help)) = misplaced {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!("decorator `@{decorator_name}` cannot emit `{schema}` metadata here"),
            intrinsic.span,
            cause,
            Some(help),
        ));
    }
    let actual_fields = fields
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<std::collections::HashSet<_>>();
    if actual_fields.len() != fields.len()
        || fields
            .iter()
            .any(|(_, value)| compile_time_input_expression(value, intrinsic.span).is_none())
    {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` emitted malformed `{schema}` metadata for `{target_name}`"
            ),
            intrinsic.span,
            "metadata descriptors require every declared field exactly once and only detached scalar, sequence, or record values",
            Some(
                "check the closed descriptor field list and remove duplicate, unknown, or non-detached fields",
            ),
        ));
    }
    if schema == "route_parameter" {
        let field = |name: &str| {
            fields
                .iter()
                .find(|(field, _)| field == name)
                .map(|(_, value)| value)
        };
        let string_field = |name: &str| match field(name) {
            Some(CompileTimeInput::String(value)) => Some(value.as_str()),
            _ => None,
        };
        let binding = string_field("binding");
        let position = string_field("position").and_then(|value| value.parse::<u32>().ok());
        let validators = match field("validators") {
            Some(CompileTimeInput::Sequence(values)) => values.iter().all(|value| {
                matches!(value, CompileTimeInput::String(name) if parse_route_validator(name).is_ok())
            }),
            _ => false,
        };
        if binding.and_then(RouteParameterBinding::from_name).is_none()
            || position.is_none()
            || !validators
        {
            return Err(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{decorator_name}` emitted an invalid route parameter binding for `{target_name}`"
                ),
                intrinsic.span,
                "route bindings require a supported source, a non-negative parameter position, and closed validators",
                Some(
                    "use path, query, header, cookie, json_body, form_body, form_file, form_file_on_disk, form_file_live, body, dependency, request, client_address, or created with required, non_empty, min, max, min_length, or max_length validators",
                ),
            ));
        }
    }
    if schema == "route_step"
        && !fields.iter().any(|(name, value)| {
            name == "stage"
                && matches!(value, CompileTimeInput::String(stage) if matches!(stage.as_str(), "before" | "around"))
        })
    {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` emitted a route step with an unknown stage for `{target_name}`"
            ),
            intrinsic.span,
            "a step runs before the parameters are read, or around the call to the handler",
            Some("use `before` or `around` as the stage"),
        ));
    }
    if schema == "route_error" {
        let field = |name: &str| {
            fields
                .iter()
                .find(|(field, _)| field == name)
                .map(|(_, value)| value)
        };
        let error_type = matches!(field("error_type"), Some(CompileTimeInput::String(value)) if !value.is_empty());
        let status = matches!(field("status"), Some(CompileTimeInput::Value(value)) if value.as_signed_integer().is_some_and(|(_, status)| (400..=599).contains(&status)));
        let public_message = matches!(field("public_message"), Some(CompileTimeInput::String(value)) if !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control));
        if !error_type || !status || !public_message {
            return Err(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{decorator_name}` emitted an invalid route error mapping for `{target_name}`"
                ),
                intrinsic.span,
                "route error mappings require a declared error type, an HTTP status from 400 through 599, and a safe public message of at most 256 characters",
                Some(
                    "use RouteErrorDescriptor(error_type, status, public_message) with a valid declared error",
                ),
            ));
        }
    }
    let target_reference = compiler_declaration_reference(
        sources,
        target_span,
        target_name,
        target_kind,
        &target_metadata,
    );
    if schema == "route"
        && matches!(
            target_kind,
            DecoratorTargetKind::Function | DecoratorTargetKind::Method
        )
        && target_reference.visibility() != "public"
    {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` cannot export inaccessible route target `{target_name}`"
            ),
            intrinsic.span,
            "route handlers must be publicly visible to the generated router",
            Some(
                "make the route handler public or emit a framework descriptor that does not expose it as an HTTP handler",
            ),
        ));
    }
    Ok(TargetMetadataEmission {
        schema: schema.clone(),
        record_type: type_name.clone(),
        value: value.clone(),
        target_metadata,
        target_reference,
        target_kind,
        target_name: target_name.to_owned(),
        target_span,
        intrinsic_span: intrinsic.span,
        decorator_name: decorator_name.to_owned(),
        application_span,
    })
}

fn framework_metadata_record_matches_schema(record: &CompileTimeInput, schema: &str) -> bool {
    let CompileTimeInput::TypedRecord { type_name, .. } = record else {
        return false;
    };
    if framework_metadata_schema_record_type(schema) != Some(type_name.as_str()) {
        return false;
    }
    typed_record_matches_closed_schema(record, type_name)
}

fn typed_record_matches_closed_schema(record: &CompileTimeInput, expected_type: &str) -> bool {
    let CompileTimeInput::TypedRecord {
        type_name,
        field_types,
        fields,
        ..
    } = record
    else {
        return false;
    };
    if type_name != expected_type {
        return false;
    }
    let Some(expected_fields) = framework_metadata_record_fields(expected_type, field_types.len())
    else {
        return false;
    };
    if field_types.len() != expected_fields.len() || fields.len() != expected_fields.len() {
        return false;
    }
    let declared_types = field_types
        .iter()
        .map(|(name, ty)| (name.as_str(), ty.as_str()))
        .collect::<HashMap<_, _>>();
    let values = fields
        .iter()
        .map(|(name, value)| (name.as_str(), value))
        .collect::<HashMap<_, _>>();
    if declared_types.len() != field_types.len() || values.len() != fields.len() {
        return false;
    }
    expected_fields.iter().all(|(name, expected_type)| {
        declared_types
            .get(name)
            .is_some_and(|actual_type| **actual_type == **expected_type)
            && values
                .get(name)
                .is_some_and(|value| compile_time_value_matches_metadata_type(value, expected_type))
    })
}

fn compile_time_value_matches_metadata_type(value: &CompileTimeInput, expected_type: &str) -> bool {
    if expected_type == "String" {
        return matches!(value, CompileTimeInput::String(_));
    }
    if expected_type == "Boolean" {
        return matches!(value, CompileTimeInput::Value(Value::Boolean(_)));
    }
    if expected_type == "Int32" {
        return matches!(
            value,
            CompileTimeInput::Value(Value::Int(value))
                if Value::Int(*value)
                    .as_signed_integer()
                    .is_some_and(|(width, _)| width.as_str() == "Int32")
        );
    }
    for collection in ["Array<", "List<"] {
        if let Some(element_type) = expected_type
            .strip_prefix(collection)
            .and_then(|rest| rest.strip_suffix('>'))
        {
            return matches!(value, CompileTimeInput::Sequence(values)
                if values.iter().all(|item| compile_time_value_matches_metadata_type(item, element_type)));
        }
    }
    if framework_metadata_record_schema(expected_type).is_some() {
        return typed_record_matches_closed_schema(value, expected_type);
    }
    false
}

fn compiler_declaration_reference(
    sources: &SourceMap,
    target_span: Span,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    target_metadata: &CompileTimeInput,
) -> DeclarationReference {
    use sha2::{Digest, Sha256};

    let source = sources.file(target_span.file);
    let (package, module) = source.identity().map_or_else(
        || {
            let module = std::path::Path::new(source.name())
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(source.name())
                .to_owned();
            ("<local>".to_owned(), module)
        },
        |identity| {
            (
                identity.package.clone(),
                identity.canonical_module_path.clone(),
            )
        },
    );
    let visibility = match target_metadata {
        CompileTimeInput::Record(values) => match values.get(4) {
            Some(CompileTimeInput::String(value)) => value.clone(),
            _ => "internal".to_owned(),
        },
        _ => "internal".to_owned(),
    };
    let mut contract_digest = Sha256::new();
    contract_digest.update(b"zirk-framework-target-contract-v1\0");
    contract_digest.update(format!("{target_metadata:?}").as_bytes());
    let contract_fingerprint = format!("sha256:{:x}", contract_digest.finalize());
    let source_anchor = format!(
        "{}:{}:{}:{}:{}",
        package,
        module,
        decorator_target_name(target_kind),
        target_span.start,
        target_span.end
    );
    DeclarationReference::compiler_generated(
        package,
        module,
        target_name,
        source_anchor,
        visibility,
        contract_fingerprint,
    )
}

#[allow(clippy::result_large_err)] // Staging returns diagnostics by value and boxes only at external boundaries.
fn decode_registry_entry(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    target_span: Span,
    application_span: Span,
    intrinsic: &CompileTimeIntrinsicEvent,
) -> Result<StagedRegistryEntry, Diagnostic> {
    let [
        CompileTimeInput::String(registry_name),
        value @ CompileTimeInput::TypedRecord { type_name, .. },
    ] = intrinsic.arguments.as_slice()
    else {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` requires a registry name and typed entry for `builder.add_registry_entry`"
            ),
            intrinsic.span,
            "registry entries accept `(name: String, value: typed-record)`",
            Some("pass a public registry field name and a detached typed record"),
        ));
    };
    if target_kind != DecoratorTargetKind::Class {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` cannot add a registry to {} `{target_name}`",
                decorator_target_name(target_kind)
            ),
            intrinsic.span,
            "runtime registries are emitted as immutable static class fields",
            Some("use `builder.add_registry_entry` from a class decorator"),
        ));
    }
    if !valid_generated_identifier(registry_name) || !valid_generated_identifier(type_name) {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` supplied an invalid registry entry for `{target_name}`"
            ),
            intrinsic.span,
            "the registry field and nominal entry type must be simple Zirk identifiers",
            Some("use a declared record type and a public registry field name"),
        ));
    }
    if compile_time_input_expression(value, intrinsic.span).is_none() {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` supplied a registry value that cannot become ordinary runtime data"
            ),
            intrinsic.span,
            "registry entries may contain only detached literals, sequences, and typed records",
            Some("do not include closures, host handles, or invocation-local heap values"),
        ));
    }
    Ok(StagedRegistryEntry {
        target_span,
        target_name: target_name.to_owned(),
        decorator_name: decorator_name.to_owned(),
        application_span,
        registry_name: registry_name.clone(),
        element_type: type_name.clone(),
        value: value.clone(),
        intrinsic_span: intrinsic.span,
    })
}

#[allow(clippy::too_many_arguments, clippy::result_large_err)] // Staging carries application provenance with its diagnostic.
fn decode_generated_application(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    phase: &str,
    target_span: Span,
    application_span: Span,
    intrinsic: &CompileTimeIntrinsicEvent,
) -> Result<StagedDecoratorApplication, Diagnostic> {
    let [CompileTimeInput::String(generated_decorator)] = intrinsic.arguments.as_slice() else {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` supplied an invalid generated application for `{target_name}`"
            ),
            intrinsic.span,
            "`builder.apply_to_target` accepts one decorator name as a string",
            Some("use `builder.apply_to_target(\"AnotherDecorator\")` during class Augment"),
        ));
    };
    if target_kind != DecoratorTargetKind::Class || phase != "Augment" {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{decorator_name}` cannot generate an application from {} `{target_name}` during {phase}",
                decorator_target_name(target_kind)
            ),
            intrinsic.span,
            "generated applications are explicit class applications staged during Augment",
            Some("use `builder.apply_to_target` from a class decorator's Augment arm"),
        ));
    }
    if !valid_generated_identifier(generated_decorator) {
        return Err(source_error(
            sources,
            Code::new("E0497"),
            format!("decorator `@{decorator_name}` supplied an invalid generated decorator name"),
            intrinsic.span,
            "a generated application names one declared decorator with no arguments",
            Some("pass a simple decorator identifier as a string"),
        ));
    }
    Ok(StagedDecoratorApplication {
        target_span,
        target_name: target_name.to_owned(),
        source_decorator_name: decorator_name.to_owned(),
        decorator_name: generated_decorator.clone(),
        application_span,
        intrinsic_span: intrinsic.span,
    })
}

#[allow(clippy::too_many_arguments, clippy::result_large_err)] // Staging carries application provenance with its diagnostic.
fn decode_generated_validator(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    target_span: Span,
    application_span: Span,
    phase: &str,
    intrinsic: &CompileTimeIntrinsicEvent,
) -> Result<StagedGeneratedValidator, Diagnostic> {
    fn decode_numeric_bound(value: &Value) -> Option<NumericBound> {
        if let Some((_, integer)) = value.as_signed_integer() {
            return Some(NumericBound::Integer(integer));
        }
        if let Some((_, integer)) = value.as_unsigned_integer() {
            return i128::try_from(integer).ok().map(NumericBound::Integer);
        }
        match value {
            Value::Float { width, text } => {
                if *width != zirk_ir::FloatWidth::F128 && !text.parse::<f64>().ok()?.is_finite() {
                    return None;
                }
                let suffix = match width {
                    zirk_ir::FloatWidth::F16 => "f16",
                    zirk_ir::FloatWidth::F32 => "f32",
                    zirk_ir::FloatWidth::F64 => "f64",
                    zirk_ir::FloatWidth::F128 => {
                        let decimal =
                            zirk_runtime_core::binary_float::Float128::from_wire_or_decimal(text)
                                .ok()?
                                .to_decimal_string()
                                .ok()?;
                        return Some(NumericBound::Float {
                            text: decimal,
                            suffix: "f128".to_owned(),
                        });
                    }
                };
                Some(NumericBound::Float {
                    text: text.clone(),
                    suffix: suffix.to_owned(),
                })
            }
            Value::Decimal(text) => Some(NumericBound::Decimal(text.clone())),
            _ => None,
        }
    }

    let rule = match intrinsic.operation.as_str() {
        "builder.require_nonempty"
            if target_kind == DecoratorTargetKind::Attribute
                && phase == "Augment"
                && intrinsic.arguments.is_empty() =>
        {
            GeneratedValidationRule::NonEmptyString
        }
        "builder.require_that"
            if matches!(
                target_kind,
                DecoratorTargetKind::Parameter | DecoratorTargetKind::Attribute
            ) && phase == "Augment" =>
        {
            GeneratedValidationRule::That(written_rule::decode(sources, decorator_name, intrinsic)?)
        }
        "builder.validate_with"
            if matches!(
                target_kind,
                DecoratorTargetKind::Parameter
                    | DecoratorTargetKind::Attribute
                    | DecoratorTargetKind::Class
            ) && phase == "Augment" =>
        {
            GeneratedValidationRule::That(written_rule::decode_class(
                sources,
                decorator_name,
                intrinsic,
            )?)
        }
        "builder.require_min_length"
            if target_kind == DecoratorTargetKind::Attribute && phase == "Augment" =>
        {
            let [CompileTimeInput::Value(value)] = intrinsic.arguments.as_slice() else {
                return Err(source_error(
                    sources,
                    Code::new("E0497"),
                    format!(
                        "decorator `@{decorator_name}` supplied an invalid String length bound"
                    ),
                    intrinsic.span,
                    "`builder.require_min_length` accepts one non-negative Int32 grapheme count",
                    Some("pass a non-negative constant Int32 bound"),
                ));
            };
            let Some((_, minimum)) = value
                .as_signed_integer()
                .filter(|(_, value)| *value >= 0)
                .and_then(|(_, value)| usize::try_from(value).ok())
                .map(|value| ((), value))
            else {
                return Err(source_error(
                    sources,
                    Code::new("E0497"),
                    format!(
                        "decorator `@{decorator_name}` supplied an invalid String length bound"
                    ),
                    intrinsic.span,
                    "`builder.require_min_length` accepts one non-negative Int32 grapheme count",
                    Some("pass a non-negative constant Int32 bound"),
                ));
            };
            GeneratedValidationRule::MinimumStringLength(minimum)
        }
        "builder.require_max_length"
            if target_kind == DecoratorTargetKind::Attribute && phase == "Augment" =>
        {
            let [CompileTimeInput::Value(value)] = intrinsic.arguments.as_slice() else {
                return Err(source_error(
                    sources,
                    Code::new("E0497"),
                    format!(
                        "decorator `@{decorator_name}` supplied an invalid String length bound"
                    ),
                    intrinsic.span,
                    "`builder.require_max_length` accepts one non-negative Int32 grapheme count",
                    Some("pass a non-negative constant Int32 bound"),
                ));
            };
            let Some((_, maximum)) = value
                .as_signed_integer()
                .filter(|(_, value)| *value >= 0)
                .and_then(|(_, value)| usize::try_from(value).ok())
                .map(|value| ((), value))
            else {
                return Err(source_error(
                    sources,
                    Code::new("E0497"),
                    format!(
                        "decorator `@{decorator_name}` supplied an invalid String length bound"
                    ),
                    intrinsic.span,
                    "`builder.require_max_length` accepts one non-negative Int32 grapheme count",
                    Some("pass a non-negative constant Int32 bound"),
                ));
            };
            GeneratedValidationRule::MaximumStringLength(maximum)
        }
        "builder.require_at_least"
            if matches!(
                target_kind,
                DecoratorTargetKind::Parameter | DecoratorTargetKind::Attribute
            ) && phase == "Augment" =>
        {
            let [CompileTimeInput::Value(value)] = intrinsic.arguments.as_slice() else {
                return Err(source_error(
                    sources,
                    Code::new("E0497"),
                    format!(
                        "decorator `@{decorator_name}` supplied an invalid numeric validation bound"
                    ),
                    intrinsic.span,
                    "`builder.require_at_least` accepts one finite integer, binary-float, or Decimal bound",
                    Some(
                        "pass a detached numeric lower bound from a parameter or attribute decorator",
                    ),
                ));
            };
            let Some(minimum) = decode_numeric_bound(value) else {
                return Err(source_error(
                    sources,
                    Code::new("E0497"),
                    format!(
                        "decorator `@{decorator_name}` supplied an invalid numeric validation bound"
                    ),
                    intrinsic.span,
                    "`builder.require_at_least` accepts one finite numeric scalar bound",
                    Some("pass a compile-time integer, binary float, or Decimal lower bound"),
                ));
            };
            GeneratedValidationRule::MinimumNumeric(minimum)
        }
        "builder.require_at_most"
            if matches!(
                target_kind,
                DecoratorTargetKind::Parameter | DecoratorTargetKind::Attribute
            ) && phase == "Augment" =>
        {
            let [CompileTimeInput::Value(value)] = intrinsic.arguments.as_slice() else {
                return Err(source_error(
                    sources,
                    Code::new("E0497"),
                    format!(
                        "decorator `@{decorator_name}` supplied an invalid numeric validation bound"
                    ),
                    intrinsic.span,
                    "`builder.require_at_most` accepts one finite integer, binary-float, or Decimal bound",
                    Some(
                        "pass a detached numeric upper bound from a parameter or attribute decorator",
                    ),
                ));
            };
            let Some(maximum) = decode_numeric_bound(value) else {
                return Err(source_error(
                    sources,
                    Code::new("E0497"),
                    format!(
                        "decorator `@{decorator_name}` supplied an invalid numeric validation bound"
                    ),
                    intrinsic.span,
                    "`builder.require_at_most` accepts one finite numeric scalar bound",
                    Some("pass a compile-time integer, binary float, or Decimal upper bound"),
                ));
            };
            GeneratedValidationRule::MaximumNumeric(maximum)
        }
        _ => {
            return Err(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{decorator_name}` cannot apply `{}` to {} `{target_name}`",
                    intrinsic.operation,
                    decorator_target_name(target_kind)
                ),
                intrinsic.span,
                "runtime validation builders are target-specific and available only during Augment",
                Some(
                    "use `builder.require_nonempty()` on a String attribute, or `builder.require_at_least(minimum)` on a numeric attribute or parameter",
                ),
            ));
        }
    };
    Ok(StagedGeneratedValidator {
        target_span,
        target_kind,
        target_name: target_name.to_owned(),
        decorator_name: decorator_name.to_owned(),
        application_span,
        rule,
        issues: None,
        ty: None,
    })
}

fn aggregate_registry_entries(
    sources: &SourceMap,
    entries: Vec<StagedRegistryEntry>,
    staged_members: &mut Vec<StagedGeneratedMember>,
    sink: &mut DiagnosticSink,
) -> bool {
    struct Registry {
        target_span: Span,
        target_name: String,
        decorator_name: String,
        application_span: Span,
        registry_name: String,
        element_type: String,
        entries: Vec<(CompileTimeInput, Span)>,
    }

    let mut registries = Vec::<Registry>::new();
    let mut indices = HashMap::<(u32, u32, String), usize>::new();
    let mut valid = true;
    for entry in entries {
        let key = (
            entry.target_span.file.0,
            entry.target_span.start,
            entry.registry_name.clone(),
        );
        if let Some(index) = indices.get(&key).copied() {
            let registry = &mut registries[index];
            if registry.element_type != entry.element_type {
                sink.emit(source_error(
                    sources,
                    Code::new("E0497"),
                    format!(
                        "decorator `@{}` adds `{}` to registry `{}` with incompatible type `{}`",
                        entry.decorator_name,
                        entry.target_name,
                        entry.registry_name,
                        entry.element_type
                    ),
                    entry.intrinsic_span,
                    &format!(
                        "the registry was first declared with element type `{}` by `@{}` at {}:{}",
                        registry.element_type,
                        registry.decorator_name,
                        registry.application_span.file.0,
                        registry.application_span.start
                    ),
                    Some("use one element record type for every entry in a named registry"),
                ));
                valid = false;
                continue;
            }
            registry.entries.push((entry.value, entry.intrinsic_span));
        } else {
            indices.insert(key, registries.len());
            registries.push(Registry {
                target_span: entry.target_span,
                target_name: entry.target_name,
                decorator_name: entry.decorator_name,
                application_span: entry.application_span,
                registry_name: entry.registry_name,
                element_type: entry.element_type,
                entries: vec![(entry.value, entry.intrinsic_span)],
            });
        }
    }
    if !valid {
        return false;
    }

    for registry in registries {
        let span = registry
            .entries
            .first()
            .map_or(registry.application_span, |(_, span)| *span);
        let Some(elements) = registry
            .entries
            .iter()
            .map(|(value, value_span)| {
                compile_time_input_expression(value, *value_span).map(CollectionElement::Scalar)
            })
            .collect::<Option<Vec<_>>>()
        else {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` could not materialize registry `{}`",
                    registry.decorator_name, registry.registry_name
                ),
                span,
                "registry values must be detached literals, sequences, or typed records",
                Some("remove unsupported values from the registry"),
            ));
            return false;
        };
        let mut ty = TypeRef::new("List", span);
        ty.arguments
            .push(TypeRef::new(&registry.element_type, span));
        staged_members.push(StagedGeneratedMember {
            target_span: registry.target_span,
            target_name: registry.target_name,
            decorator_name: registry.decorator_name,
            application_span: registry.application_span,
            member: FieldDecl {
                name: Ident::new(registry.registry_name, span),
                decorators: Vec::new(),
                ty,
                visibility: Visibility::Public,
                mutability: Mutability::Immutable,
                explicit_modifiers: true,
                default: Some(Expr::Collection(CollectionLiteralExpr { elements, span })),
                is_static: true,
                span,
            },
        });
    }
    true
}

fn find_nested_class_at_span(classes: &[ClassDecl], span: Span) -> Option<&ClassDecl> {
    classes.iter().find_map(|class| {
        (class.span == span)
            .then_some(class)
            .or_else(|| find_nested_class_at_span(&class.nested, span))
    })
}

fn collect_classes_by_span<'a>(
    classes: &'a [ClassDecl],
    output: &mut HashMap<Span, &'a ClassDecl>,
) {
    for class in classes {
        output.insert(class.span, class);
        collect_classes_by_span(&class.nested, output);
    }
}

/// Project package loaders keep a flattened declaration set for checking and
/// a module tree for qualified imports. Decorator deltas are committed to the
/// flattened classes, so copy those validated declarations into the module
/// tree before the final recheck and API lookup.
fn synchronize_module_class_copies(program: &mut Program) {
    fn sync(
        modules: &mut [zirk_ast::ModuleDecl],
        canonical: &HashMap<Span, &ClassDecl>,
        of_modules: &HashMap<Span, ClassDecl>,
    ) {
        for module in modules.iter_mut() {
            for class in &mut module.body.classes {
                if let Some(expanded) = canonical.get(&class.span) {
                    class.clone_from(expanded);
                } else if let Some(first) = of_modules.get(&class.span) {
                    class.clone_from(first);
                }
            }
            sync(&mut module.body.modules, canonical, of_modules);
        }
    }

    let mut canonical = HashMap::new();
    collect_classes_by_span(&program.classes, &mut canonical);
    // A program that is not flattened has them only in its modules.
    let mut of_modules = HashMap::new();
    for class in program
        .modules
        .iter()
        .flat_map(|module| &module.body.classes)
    {
        if !canonical.contains_key(&class.span) {
            (of_modules.entry(class.span)).or_insert_with(|| class.clone());
        }
    }
    sync(&mut program.modules, &canonical, &of_modules);
}

fn find_class_at_span(program: &Program, span: Span) -> Option<&ClassDecl> {
    find_nested_class_at_span(&program.classes, span).or_else(|| {
        program
            .modules
            .iter()
            .find_map(|module| find_class_at_span(&module.body, span))
    })
}

fn find_nested_class_at_span_mut(classes: &mut [ClassDecl], span: Span) -> Option<&mut ClassDecl> {
    for class in classes {
        if class.span == span {
            return Some(class);
        }
        if let Some(nested) = find_nested_class_at_span_mut(&mut class.nested, span) {
            return Some(nested);
        }
    }
    None
}

fn find_class_at_span_mut(program: &mut Program, span: Span) -> Option<&mut ClassDecl> {
    if let Some(class) = find_nested_class_at_span_mut(&mut program.classes, span) {
        return Some(class);
    }
    for module in &mut program.modules {
        if let Some(class) = find_class_at_span_mut(&mut module.body, span) {
            return Some(class);
        }
    }
    None
}

fn find_function_at_span_mut(program: &mut Program, span: Span) -> Option<&mut FnDecl> {
    if let Some(function) = program
        .functions
        .iter_mut()
        .find(|function| function.span == span)
    {
        return Some(function);
    }
    for module in &mut program.modules {
        if let Some(function) = find_function_at_span_mut(&mut module.body, span) {
            return Some(function);
        }
    }
    None
}

fn find_method_in_classes_mut(classes: &mut [ClassDecl], span: Span) -> Option<&mut MethodDecl> {
    for class in classes {
        if let Some(method) = class.methods.iter_mut().find(|method| method.span == span) {
            return Some(method);
        }
        if let Some(method) = find_method_in_classes_mut(&mut class.nested, span) {
            return Some(method);
        }
    }
    None
}

fn find_method_at_span_mut(program: &mut Program, span: Span) -> Option<&mut MethodDecl> {
    if let Some(method) = find_method_in_classes_mut(&mut program.classes, span) {
        return Some(method);
    }
    for module in &mut program.modules {
        if let Some(method) = find_method_at_span_mut(&mut module.body, span) {
            return Some(method);
        }
    }
    None
}

fn wrapper_arm_block(arm: &DecoratorArm) -> Block {
    match &arm.body {
        ArmBody::Block(block) => block.clone(),
        ArmBody::Expr(expression) => Block {
            statements: vec![Stmt::Expr(ExprStmt {
                expr: expression.clone(),
                span: expression.span(),
            })],
            span: expression.span(),
        },
    }
}

fn wrapper_template_file(
    sources: &mut SourceMap,
    application_span: Span,
    template_span: Span,
    files: &mut HashMap<Span, FileId>,
) -> FileId {
    if let Some(file) = files.get(&application_span) {
        return *file;
    }
    let source = sources.file(template_span.file);
    let source_name = source.name().to_owned();
    let source_text = source.text().to_owned();
    let identity = source.identity().cloned();
    // Keep the original name and text so diagnostics retain the template's
    // source line and expansion-origin lookup can still find its declaration.
    // A distinct FileId gives semantic maps a per-application key.
    let mut file = SourceFile::new(source_name, source_text);
    // The template stays the code of the package that wrote it, so it runs
    // with that package's authority in every target it is applied to.
    if let Some(identity) = identity {
        file.set_identity(identity);
    }
    // It also keeps reaching the private declarations of the original file.
    file.set_generated_for(template_span.file);
    let generated = sources.add(file);
    files.insert(application_span, generated);
    generated
}

fn import_for_wrapper_file(import: &ImportDecl, file: FileId) -> ImportDecl {
    let mut import = import.clone();
    import.span = Span::in_file(file, import.span.start, import.span.end);
    for name in &mut import.names {
        name.span = Span::in_file(file, name.span.start, name.span.end);
        name.name.span = Span::in_file(file, name.name.span.start, name.name.span.end);
        if let Some(alias) = &mut name.alias {
            alias.span = Span::in_file(file, alias.span.start, alias.span.end);
        }
    }
    match &mut import.source {
        ImportSource::Local { span, .. } | ImportSource::Package { span, .. } => {
            *span = Span::in_file(file, span.start, span.end);
        }
    }
    import
}

fn use_for_wrapper_file(use_decl: &UseDecl, file: FileId) -> UseDecl {
    let mut use_decl = use_decl.clone();
    use_decl.span = Span::in_file(file, use_decl.span.start, use_decl.span.end);
    use_decl.name.span = Span::in_file(file, use_decl.name.span.start, use_decl.name.span.end);
    use_decl
}

fn renamed_wrapper_params(
    params: &[Param],
    target_span: Span,
    scope: usize,
) -> (Vec<Param>, HashMap<String, String>) {
    let mut renames = HashMap::new();
    let renamed = params
        .iter()
        .enumerate()
        .map(|(index, parameter)| {
            let name = format!(
                "__zirk_internal_decorator_param_{}_{}_{}_{}",
                target_span.file.0, target_span.start, scope, index
            );
            renames.insert(parameter.name.name.clone(), name.clone());
            let mut parameter = parameter.clone();
            parameter.name = Ident::new(name, parameter.name.span);
            parameter.decorators.clear();
            parameter
        })
        .collect();
    (renamed, renames)
}

/// One callable of a wrapped target: the original body, or one wrapper.
struct WrapperLayer {
    name: String,
    params: Vec<Param>,
    body: Block,
    span: Span,
}

/// How the layers of a wrapped target reach each other.
enum LayerForm {
    /// Each layer is a closure bound inside the target. It works for every
    /// use of `next`, and allocates the closures on each call.
    Lambdas,
    /// Each layer is a function beside the target, called by name.
    Functions { type_args: Vec<TypeRef>, span: Span },
    /// Each layer is a private method of the target's class.
    Methods { span: Span },
}

impl LayerForm {
    /// Declared layers have scopes of their own and keep the parameter names
    /// of the target. Closures nest inside it, so theirs must be unique.
    fn layer_params(
        &self,
        params: &[Param],
        target_span: Span,
        scope: usize,
    ) -> (Vec<Param>, HashMap<String, String>) {
        if matches!(self, Self::Lambdas) {
            return renamed_wrapper_params(params, target_span, scope);
        }
        let params = params
            .iter()
            .cloned()
            .map(|mut parameter| {
                parameter.decorators.clear();
                parameter
            })
            .collect();
        (params, HashMap::new())
    }

    fn callee(&self, name: &str, span: Span) -> (Expr, Vec<TypeRef>) {
        // Keep the callee identity at an empty span distinct from the call
        // expression span. Semantic expression types are keyed by spans; if
        // both nodes share one, the call result type can overwrite the
        // callable type when IR lowering inspects the callee.
        let at = |span: Span| Span::empty_in(span.file, span.start);
        match self {
            Self::Lambdas => (Expr::Path(Ident::new(name, at(span))), Vec::new()),
            // A declared layer is private to the target's file, so the name
            // is looked up from there and not from the wrapper's template.
            Self::Functions { type_args, span } => {
                (Expr::Path(Ident::new(name, at(*span))), type_args.clone())
            }
            Self::Methods { span } => (
                Expr::Field(FieldExpr {
                    // The receiver and the member access have different
                    // types, so they need different spans as well.
                    object: Box::new(Expr::This(ThisExpr { span: at(*span) })),
                    name: Ident::new(name, at(*span)),
                    safe: false,
                    access: FieldAccess::Dot,
                    span: Span::in_file(span.file, span.start, span.start + 1),
                }),
                Vec::new(),
            ),
        }
    }

    fn call(&self, name: &str, params: &[Param], span: Span) -> Expr {
        let (callee, type_args) = self.callee(name, span);
        Expr::Call(CallExpr {
            callee: Box::new(callee),
            type_args,
            args: params
                .iter()
                .map(|parameter| {
                    let mut argument = Arg::positional(Expr::Path(parameter.name.clone()));
                    argument.is_spread = parameter.variadic;
                    argument
                })
                .collect(),
            span,
        })
    }
}

/// The form that avoids closures for this target, where there is one.
///
/// Exported generic code is published as a template that must stand alone, so
/// its layers stay inside it. A static method has no receiver to call its
/// layers through, and a function in a nested module is resolved by a
/// qualified name; both keep the closure form as well.
fn declared_layer_form(program: &Program, wrapper: &StagedGeneratedWrapper) -> LayerForm {
    let span = wrapper.target_span;
    match wrapper.target_kind {
        DecoratorTargetKind::Function => {
            let Some(function) = program
                .functions
                .iter()
                .find(|function| function.span == span)
            else {
                return LayerForm::Lambdas;
            };
            if function.is_const || (function.shared && !function.type_params.is_empty()) {
                return LayerForm::Lambdas;
            }
            LayerForm::Functions {
                type_args: function
                    .type_params
                    .iter()
                    .map(|parameter| TypeRef::new(&parameter.name.name, parameter.span))
                    .collect(),
                span,
            }
        }
        DecoratorTargetKind::Method => {
            match find_class_with_method(&program.classes, span)
                .and_then(|class| class.methods.iter().find(|method| method.span == span))
            {
                Some(method) if !method.is_static && method.type_params.is_empty() => {
                    LayerForm::Methods { span }
                }
                _ => LayerForm::Lambdas,
            }
        }
        _ => LayerForm::Lambdas,
    }
}

fn find_class_with_method(classes: &[ClassDecl], span: Span) -> Option<&ClassDecl> {
    classes.iter().find_map(|class| {
        if class.methods.iter().any(|method| method.span == span) {
            Some(class)
        } else {
            find_class_with_method(&class.nested, span)
        }
    })
}

/// Adds the layers that are functions or methods next to their target, with
/// the target's own signature.
fn declare_wrapper_layers(
    program: &mut Program,
    wrapper: &StagedGeneratedWrapper,
    layers: Vec<WrapperLayer>,
) {
    let target = wrapper.target_span;
    let returns = |declared: &Option<TypeRef>| {
        declared.clone().or_else(|| {
            wrapper
                .returns_type_name
                .as_ref()
                .map(|name| TypeRef::new(name, target))
        })
    };
    // Every declaration needs a span of its own, inside the target's file. It
    // is not empty: the span of a function names the package that asks for its
    // permissions, and an empty one would leave the target's own code asking
    // as the package of the decorator that called it.
    let span = |index: usize| {
        let start = target.start + index as u32 + 1;
        Span::in_file(target.file, start, target.end.max(start + 1))
    };
    if wrapper.target_kind == DecoratorTargetKind::Function {
        let Some(function) = program
            .functions
            .iter()
            .find(|function| function.span == target)
            .cloned()
        else {
            return;
        };
        program
            .functions
            .extend(layers.into_iter().enumerate().map(|(index, layer)| FnDecl {
                name: Ident::new(&layer.name, span(index)),
                decorators: Vec::new(),
                params: layer.params,
                return_type: returns(&function.return_type),
                body: layer.body,
                shared: false,
                span: span(index),
                ..function.clone()
            }));
    } else if let Some(class) = find_class_with_method_mut(&mut program.classes, target) {
        let Some(method) = class
            .methods
            .iter()
            .find(|method| method.span == target)
            .cloned()
        else {
            return;
        };
        class.methods.extend(
            layers
                .into_iter()
                .enumerate()
                .map(|(index, layer)| MethodDecl {
                    name: Ident::new(&layer.name, span(index)),
                    decorators: Vec::new(),
                    is_override: false,
                    is_final: false,
                    params: layer.params,
                    return_type: returns(&method.return_type),
                    body: Some(layer.body),
                    visibility: Visibility::Private,
                    span: span(index),
                    ..method.clone()
                }),
        );
    }
}

fn find_class_with_method_mut(classes: &mut [ClassDecl], span: Span) -> Option<&mut ClassDecl> {
    for class in classes {
        if class.methods.iter().any(|method| method.span == span) {
            return Some(class);
        }
        if let Some(nested) = find_class_with_method_mut(&mut class.nested, span) {
            return Some(nested);
        }
    }
    None
}

/// Prepares a wrapper that calls `next(...)` for a target whose parameters it
/// does not know, and writes out the arguments.
///
/// The wrapper's own variables, and `next` itself, get a new name where one of
/// the parameters has the same one. A parameter hidden by a parameter of the
/// decorator cannot be named here, so that call stays as written until
/// [`compose_wrapper_layers`] has renamed the decorator's parameters.
fn expand_forwarded_arguments(wrapper: &mut StagedGeneratedWrapper, params: &[Param]) {
    if wrapper.arm.variant != "Around" {
        return;
    }
    let Some(Pattern::Binding(next)) = wrapper.arm.bindings.first().cloned() else {
        return;
    };
    let mut body = wrapper_arm_block(&wrapper.arm);
    if !wrapper_body::forwards_arguments(&body, &next.name) {
        return;
    }
    let names = params
        .iter()
        .map(|parameter| {
            let name = &parameter.name.name;
            (
                name.clone(),
                format!("__zirk_internal_decorator_local_{name}"),
            )
        })
        .collect::<HashMap<_, _>>();
    // `next` is declared by the arm, so a block that starts with it is
    // renamed as a whole.
    body.statements.insert(
        0,
        Stmt::Let(LetStmt {
            mutability: Mutability::Immutable,
            pattern: Pattern::Binding(next),
            ty: None,
            init: None,
            span: wrapper.arm.span,
        }),
    );
    wrapper_body::rename_declared(&mut body, &names);
    let Stmt::Let(LetStmt {
        pattern: Pattern::Binding(next),
        ..
    }) = body.statements.remove(0)
    else {
        unreachable!("the binding was inserted above");
    };
    let hidden = names
        .keys()
        .any(|name| wrapper.parameter_renames.contains_key(name));
    if !hidden {
        wrapper_body::expand_forwarding(&mut body, &next.name, params);
    }
    wrapper.arm.bindings[0] = Pattern::Binding(next);
    wrapper.arm.body = ArmBody::Block(body);
}

/// Whether no wrapper needs `next` as a value.
fn wrappers_call_next_directly(wrappers: &[StagedGeneratedWrapper], params: &[Param]) -> bool {
    wrappers.iter().all(|wrapper| {
        let next = match wrapper.arm.bindings.first() {
            Some(Pattern::Binding(next)) if wrapper.arm.variant == "Around" => next,
            _ => return true,
        };
        let mut body = wrapper_arm_block(&wrapper.arm);
        wrapper_body::rewrite_direct_calls(&mut body, &next.name, params, &|| {
            (Expr::Path(Ident::new("", next.span)), Vec::new())
        })
    })
}

#[allow(clippy::too_many_arguments)] // Wrapper composition consumes a complete target expansion context.
fn compose_wrapper_layers(
    target_body: &mut Block,
    target_params: &[Param],
    form: &LayerForm,
    returns: Option<zirk_sema::Type>,
    returns_type_name: Option<&str>,
    wrappers: &[StagedGeneratedWrapper],
    target_name: &str,
    target_span: Span,
    target_number: usize,
    sources: &SourceMap,
    template_files: &HashMap<Span, FileId>,
    sink: &mut DiagnosticSink,
) -> Option<Vec<WrapperLayer>> {
    let Some(returns_type_name) = returns_type_name else {
        let wrapper = &wrappers[0];
        sink.emit(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{}` cannot preserve the signature of `{}`",
                wrapper.decorator_name, wrapper.target_name
            ),
            wrapper.application_span,
            "the target return type is required to synthesize a typed callable layer",
            Some("give the decorated callable an explicit return type"),
        ));
        return None;
    };
    let returns = returns?;
    let is_void = returns == zirk_sema::Type::VOID;
    let callable_name = |index: usize| {
        format!(
            "__zirk_internal_decorator_callable_{}_{target_number}_{index}",
            target_span.file.0
        )
    };
    let mut layers = Vec::with_capacity(wrappers.len() + 1);
    let base_name = callable_name(0);
    let mut original_body = std::mem::replace(
        target_body,
        Block {
            statements: Vec::new(),
            span: target_span,
        },
    );
    let (base_params, base_renames) = form.layer_params(target_params, target_span, 0);
    replace_target_name_in_block(&mut original_body, "", "", Some(&base_renames));
    layers.push(WrapperLayer {
        name: base_name.clone(),
        params: base_params,
        body: original_body,
        span: target_span,
    });

    let mut current_callable = base_name;
    for (layer_index, wrapper) in wrappers.iter().rev().enumerate() {
        let template_file = *template_files
            .get(&wrapper.application_span)
            .expect("each staged wrapper has a unique template source file");
        let mut arm = wrapper.arm.clone();
        arm.span = Span::in_file(template_file, arm.span.start, arm.span.end);
        for binding in &mut arm.bindings {
            wrapper_spans::pattern(binding, template_file);
        }
        wrapper_spans::arm_body(&mut arm.body, template_file);
        let (layer_params, mut layer_renames) =
            form.layer_params(target_params, target_span, layer_index + 1);
        // Captures and target parameters receive separate generated locals.
        // If source names collide, the decorator's declared parameter keeps
        // lexical precedence inside its own wrapper template.
        layer_renames.extend(wrapper.parameter_renames.clone());
        let mut layer_statements = Vec::new();
        match arm.variant.as_str() {
            "Around" => {
                if let Some(Pattern::Binding(next)) = arm.bindings.first() {
                    let mut body = wrapper_arm_block(&arm);
                    replace_target_name_in_block(
                        &mut body,
                        &wrapper.target_binding,
                        target_name,
                        Some(&layer_renames),
                    );
                    wrapper_body::expand_forwarding(&mut body, &next.name, &layer_params);
                    if matches!(form, LayerForm::Lambdas) {
                        body.statements.insert(
                            0,
                            Stmt::Let(LetStmt {
                                mutability: Mutability::Immutable,
                                pattern: Pattern::Binding(next.clone()),
                                ty: None,
                                init: Some(Expr::Path(Ident::new(&current_callable, arm.span))),
                                span: arm.span,
                            }),
                        );
                    } else {
                        let direct = wrapper_body::rewrite_direct_calls(
                            &mut body,
                            &next.name,
                            target_params,
                            &|| form.callee(&current_callable, arm.span),
                        );
                        debug_assert!(direct, "the form was chosen from the same bodies");
                    }
                    append_runtime_wrapper_body(&mut layer_statements, body, wrapper);
                } else {
                    let mut body = wrapper_arm_block(&arm);
                    replace_target_name_in_block(
                        &mut body,
                        &wrapper.target_binding,
                        target_name,
                        Some(&layer_renames),
                    );
                    append_runtime_wrapper_body(&mut layer_statements, body, wrapper);
                }
            }
            "Before" => {
                let mut body = wrapper_arm_block(&arm);
                replace_target_name_in_block(
                    &mut body,
                    &wrapper.target_binding,
                    target_name,
                    Some(&layer_renames),
                );
                append_runtime_wrapper_body(&mut layer_statements, body, wrapper);
                let call = form.call(&current_callable, &layer_params, arm.span);
                if is_void {
                    layer_statements.push(Stmt::Expr(ExprStmt {
                        expr: call,
                        span: arm.span,
                    }));
                } else {
                    layer_statements.push(Stmt::Return(ReturnStmt {
                        value: Some(call),
                        span: arm.span,
                    }));
                }
            }
            "After" => {
                let call = form.call(&current_callable, &layer_params, arm.span);
                if is_void {
                    layer_statements.push(Stmt::Expr(ExprStmt {
                        expr: call,
                        span: arm.span,
                    }));
                    let mut body = wrapper_arm_block(&arm);
                    replace_target_name_in_block(
                        &mut body,
                        &wrapper.target_binding,
                        target_name,
                        Some(&layer_renames),
                    );
                    append_runtime_wrapper_body(&mut layer_statements, body, wrapper);
                } else {
                    let result_name = format!(
                        "__zirk_internal_decorator_result_{}_{}_{}",
                        target_span.file.0, target_span.start, layer_index
                    );
                    layer_statements.push(Stmt::Let(LetStmt {
                        mutability: Mutability::Mutable,
                        pattern: Pattern::Binding(Ident::new(&result_name, arm.span)),
                        ty: None,
                        init: Some(call),
                        span: arm.span,
                    }));
                    let mut body = wrapper_arm_block(&arm);
                    replace_target_name_in_block(
                        &mut body,
                        &wrapper.target_binding,
                        target_name,
                        Some(&layer_renames),
                    );
                    if let Some(Pattern::Binding(result_binding)) = arm.bindings.first() {
                        body.statements.insert(
                            0,
                            Stmt::Let(LetStmt {
                                mutability: Mutability::Immutable,
                                pattern: Pattern::Binding(result_binding.clone()),
                                ty: None,
                                init: Some(Expr::Path(Ident::new(&result_name, arm.span))),
                                span: arm.span,
                            }),
                        );
                    }
                    if let Some(Pattern::Binding(transform)) = arm.bindings.get(1)
                        && !rewrite_after_transform_calls(&mut body, &transform.name, &result_name)
                    {
                        sink.emit(source_error(
                            sources,
                            Code::new("E0497"),
                            format!(
                                "decorator `@{}` uses its `After` transform outside a direct statement call",
                                wrapper.decorator_name
                            ),
                            transform.span,
                            "the one-shot transform is materialized as assignment to the invocation result",
                            Some("write `transform(value);` as a direct statement in the `After` arm"),
                        ));
                        return None;
                    }
                    append_runtime_wrapper_body(&mut layer_statements, body, wrapper);
                    layer_statements.push(Stmt::Return(ReturnStmt {
                        value: Some(Expr::Path(Ident::new(&result_name, arm.span))),
                        span: arm.span,
                    }));
                }
            }
            "Catch" => {
                let call = form.call(&current_callable, &layer_params, arm.span);
                let statement = if is_void {
                    Stmt::Expr(ExprStmt {
                        expr: call,
                        span: arm.span,
                    })
                } else {
                    Stmt::Return(ReturnStmt {
                        value: Some(call),
                        span: arm.span,
                    })
                };
                let mut body = Block {
                    statements: vec![statement],
                    span: arm.span,
                };
                let mut handler = wrapper.clone();
                handler.arm = arm.clone();
                handler.parameter_renames = layer_renames;
                if !wrap_target_with_catches(&mut body, &[handler], target_name, sources, sink) {
                    return None;
                }
                layer_statements = body.statements;
            }
            variant => unreachable!("`{variant}` was rejected with the wrapper's arms"),
        }
        let layer_name = callable_name(layer_index + 1);
        layers.push(WrapperLayer {
            name: layer_name.clone(),
            params: layer_params,
            // The arm's span is only its pattern. Generic specialization
            // finds the calls of a function inside the span of its body.
            body: Block {
                statements: layer_statements,
                span: Span::in_file(
                    template_file,
                    arm.span.start,
                    wrapper_arm_block(&arm).span.end,
                ),
            },
            span: arm.span,
        });
        current_callable = layer_name;
    }

    let mut statements = Vec::with_capacity(layers.len() + 1);
    if matches!(form, LayerForm::Lambdas) {
        statements.extend(layers.drain(..).map(|layer| {
            Stmt::Let(LetStmt {
                mutability: Mutability::Immutable,
                pattern: Pattern::Binding(Ident::new(&layer.name, layer.span)),
                ty: None,
                init: Some(Expr::Lambda(LambdaExpr {
                    params: layer.params,
                    return_type: TypeRef::new(returns_type_name, target_span),
                    body: Box::new(LambdaBody::Block(layer.body)),
                    span: layer.span,
                })),
                span: layer.span,
            })
        }));
    }
    let call = form.call(&current_callable, target_params, target_span);
    if is_void {
        statements.push(Stmt::Expr(ExprStmt {
            expr: call,
            span: target_span,
        }));
    } else {
        statements.push(Stmt::Return(ReturnStmt {
            value: Some(call),
            span: target_span,
        }));
    }
    target_body.statements = statements;
    Some(layers)
}

/// A wrapper that does nothing except forward the exact target arguments has
/// no runtime effect. Removing that layer avoids allocating its boxed
/// `next` callable on every invocation while preserving the checked target
/// contract, including generic and variadic argument shape.
fn is_transparent_around_layer(wrapper: &StagedGeneratedWrapper, params: &[Param]) -> bool {
    if params
        .iter()
        .any(|parameter| wrapper.parameter_renames.contains_key(&parameter.name.name))
    {
        return false;
    }
    let Some(Pattern::Binding(next)) = wrapper.arm.bindings.first() else {
        return false;
    };
    if wrapper.arm.variant != "Around" || wrapper.arm.bindings.len() != 1 {
        return false;
    }
    let ArmBody::Block(block) = &wrapper.arm.body else {
        return false;
    };
    if block.statements.len() != 1 {
        return false;
    }
    let Stmt::Return(return_stmt) = &block.statements[0] else {
        return false;
    };
    let Some(Expr::Call(call)) = return_stmt.value.as_ref() else {
        return false;
    };
    let Expr::Path(callee) = call.callee.as_ref() else {
        return false;
    };
    if callee.name != next.name || !call.type_args.is_empty() || call.args.len() != params.len() {
        return false;
    }
    call.args.iter().zip(params).all(|(argument, parameter)| {
        if argument.name.is_some() || argument.is_spread != parameter.variadic {
            return false;
        }
        matches!(
            &argument.value,
            Expr::Path(value) if value.name == parameter.name.name
        )
    })
}

/// Inlines a checked `Around` chain when each layer forwards the complete
/// target signature exactly once and returns an expression around that call.
/// The common path then becomes one ordinary target body instead of building
/// one captured callable per layer on every invocation. More dynamic wrapper
/// bodies keep the general callable implementation below.
fn inline_forwarding_around_layers(
    target_body: &mut Block,
    target_params: &[Param],
    wrappers: &[StagedGeneratedWrapper],
    target_name: &str,
    sources: &SourceMap,
    template_files: &HashMap<Span, FileId>,
) -> bool {
    let [
        Stmt::Return(ReturnStmt {
            value: Some(target_expression),
            span: return_span,
        }),
    ] = target_body.statements.as_slice()
    else {
        return false;
    };
    if wrappers.is_empty()
        || wrappers
            .iter()
            .any(|wrapper| wrapper.arm.variant != "Around")
    {
        return false;
    }

    let next_names = wrappers
        .iter()
        .filter_map(|wrapper| match wrapper.arm.bindings.first() {
            Some(Pattern::Binding(binding)) => Some(binding.name.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    if next_names.len() != wrappers.len()
        || target_params
            .iter()
            .any(|parameter| next_names.contains(&parameter.name.name.as_str()))
    {
        return false;
    }
    let target_source = sources.slice(target_body.span);
    if target_source
        .split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
        .any(|word| next_names.contains(&word))
    {
        return false;
    }

    let mut expression = target_expression.clone();
    for wrapper in wrappers.iter().rev() {
        let template_file = *template_files
            .get(&wrapper.application_span)
            .expect("each staged wrapper has a unique template source file");
        let mut arm = wrapper.arm.clone();
        arm.span = Span::in_file(template_file, arm.span.start, arm.span.end);
        for binding in &mut arm.bindings {
            wrapper_spans::pattern(binding, template_file);
        }
        wrapper_spans::arm_body(&mut arm.body, template_file);
        let Some(Pattern::Binding(next)) = arm.bindings.first() else {
            return false;
        };
        let mut wrapper_body = wrapper_arm_block(&arm);
        if wrapper_body.statements.len() != 1 {
            return false;
        }
        replace_target_name_in_block(
            &mut wrapper_body,
            &wrapper.target_binding,
            target_name,
            Some(&wrapper.parameter_renames),
        );
        let Stmt::Return(ReturnStmt {
            value: Some(mut wrapper_expression),
            ..
        }) = wrapper_body.statements.pop().expect("one wrapper return")
        else {
            return false;
        };
        let mut next_calls = 0;
        if !replace_forwarded_next_call(
            &mut wrapper_expression,
            &next.name,
            target_params,
            &expression,
            &mut next_calls,
        ) || next_calls != 1
        {
            return false;
        }
        expression = wrapper_expression;
    }

    // Decorator arguments are compile-time-validated scalar expressions. The
    // generated names are scoped in one block so they cannot collide with
    // user locals in the target body.
    let mut statements = Vec::new();
    for wrapper in wrappers {
        for (parameter, value) in &wrapper.parameter_bindings {
            statements.push(Stmt::Let(LetStmt {
                mutability: Mutability::Immutable,
                pattern: Pattern::Binding(parameter.name.clone()),
                ty: Some(parameter.ty.clone()),
                init: Some(value.clone()),
                span: wrapper.application_span,
            }));
        }
    }
    statements.push(Stmt::Return(ReturnStmt {
        value: Some(expression),
        span: *return_span,
    }));
    target_body.statements = vec![Stmt::Block(Block {
        statements,
        span: target_body.span,
    })];
    true
}

fn replace_forwarded_next_call(
    expression: &mut Expr,
    next_name: &str,
    target_params: &[Param],
    replacement: &Expr,
    count: &mut usize,
) -> bool {
    match expression {
        Expr::Call(call) if matches!(call.callee.as_ref(), Expr::Path(path) if path.name == next_name) =>
        {
            let forwards_target_arguments = call.type_args.is_empty()
                && call.args.len() == target_params.len()
                && call
                    .args
                    .iter()
                    .zip(target_params)
                    .all(|(argument, parameter)| {
                        argument.name.is_none()
                            && argument.is_spread == parameter.variadic
                            && matches!(
                                &argument.value,
                                Expr::Path(path) if path.name == parameter.name.name
                            )
                    });
            if !forwards_target_arguments {
                return false;
            }
            *expression = replacement.clone();
            *count += 1;
            true
        }
        Expr::Binary(binary) => {
            replace_forwarded_next_call(
                &mut binary.left,
                next_name,
                target_params,
                replacement,
                count,
            ) && replace_forwarded_next_call(
                &mut binary.right,
                next_name,
                target_params,
                replacement,
                count,
            )
        }
        Expr::Path(path) => path.name != next_name,
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Duration(_)
        | Expr::Regex(_)
        | Expr::Char(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Null(_) => true,
        _ => false,
    }
}

fn hygienic_wrapper_parameter_bindings(
    mut bindings: Vec<(Param, Expr)>,
    target_span: Span,
    application_span: Span,
    arm_span: Span,
) -> (Vec<(Param, Expr)>, HashMap<String, String>) {
    let mut renames = HashMap::new();
    for (index, (parameter, _)) in bindings.iter_mut().enumerate() {
        let source_name = parameter.name.name.clone();
        let generated_name = format!(
            "__zirk_internal_decorator_capture_{}_{}_{}_{}_{}",
            target_span.file.0, target_span.start, application_span.start, arm_span.start, index
        );
        renames.insert(source_name, generated_name.clone());
        parameter.name = Ident::new(generated_name, parameter.name.span);
        parameter.decorators.clear();
    }
    (bindings, renames)
}

fn apply_staged_generated_wrappers(
    sources: &mut SourceMap,
    program: &mut Program,
    staged: Vec<StagedGeneratedWrapper>,
    sink: &mut DiagnosticSink,
) -> bool {
    let mut targets = Vec::<(Span, Vec<StagedGeneratedWrapper>)>::new();
    for wrapper in staged {
        if let Some((_, wrappers)) = targets
            .iter_mut()
            .find(|(span, _)| *span == wrapper.target_span)
        {
            wrappers.push(wrapper);
        } else {
            targets.push((wrapper.target_span, vec![wrapper]));
        }
    }
    targets.sort_by_key(|(span, _)| (span.file.0, span.start));

    let mut valid = true;
    let mut template_files = HashMap::new();
    for (number, (_, mut wrappers)) in targets.into_iter().enumerate() {
        wrappers.sort_by_key(|wrapper| {
            (
                wrapper.application_span.file.0,
                wrapper.application_span.start,
                wrapper.arm.span.start,
            )
        });
        let target_kind = wrappers[0].target_kind;
        let target_name = wrappers[0].target_name.clone();
        let returns = wrappers.iter().find_map(|wrapper| wrapper.returns);
        for wrapper in &wrappers {
            if template_files.contains_key(&wrapper.application_span) {
                continue;
            }
            let template_file = wrapper_template_file(
                sources,
                wrapper.application_span,
                wrapper.arm.span,
                &mut template_files,
            );
            let imports = program
                .imports
                .iter()
                .filter(|import| import.span.file == wrapper.arm.span.file)
                .map(|import| import_for_wrapper_file(import, template_file))
                .collect::<Vec<_>>();
            program.imports.extend(imports);
            let uses = program
                .uses
                .iter()
                .filter(|use_decl| use_decl.span.file == wrapper.arm.span.file)
                .map(|use_decl| use_for_wrapper_file(use_decl, template_file))
                .collect::<Vec<_>>();
            program.uses.extend(uses);
        }
        let declared_form = declared_layer_form(program, &wrappers[0]);
        let target_parts = match target_kind {
            DecoratorTargetKind::Function => {
                find_function_at_span_mut(program, wrappers[0].target_span)
                    .map(|function| (function.params.clone(), &mut function.body))
            }
            DecoratorTargetKind::Method => {
                find_method_at_span_mut(program, wrappers[0].target_span).and_then(|method| {
                    method
                        .body
                        .as_mut()
                        .map(|body| (method.params.clone(), body))
                })
            }
            _ => None,
        };
        let Some((params, body)) = target_parts else {
            let wrapper = &wrappers[0];
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` lost executable target `{}` before wrapper materialization",
                    wrapper.decorator_name, wrapper.target_name
                ),
                wrapper.application_span,
                "a staged wrapper must resolve to a function or concrete method body",
                None,
            ));
            valid = false;
            continue;
        };

        for wrapper in &mut wrappers {
            expand_forwarded_arguments(wrapper, &params);
        }
        // Keep provenance and compile-time expansion events, but omit a
        // per-call callable allocation for layers that only forward `next`.
        wrappers.retain(|wrapper| !is_transparent_around_layer(wrapper, &params));
        if wrappers.is_empty() {
            continue;
        }

        if wrappers.len() > MAX_RUNTIME_WRAPPER_LAYERS {
            let overflowing = &wrappers[MAX_RUNTIME_WRAPPER_LAYERS];
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorated target `{target_name}` exceeds the maximum of {MAX_RUNTIME_WRAPPER_LAYERS} runtime wrapper layers"
                ),
                overflowing.application_span,
                "remove a runtime wrapper or combine its behavior with another layer",
                None,
            ));
            valid = false;
            continue;
        }

        if wrappers
            .iter()
            .any(|wrapper| wrapper.arm.variant == "Around")
        {
            if inline_forwarding_around_layers(
                body,
                &params,
                &wrappers,
                &target_name,
                sources,
                &template_files,
            ) {
                continue;
            }
            let form = if wrappers_call_next_directly(&wrappers, &params) {
                declared_form
            } else {
                LayerForm::Lambdas
            };
            let layers = compose_wrapper_layers(
                body,
                &params,
                &form,
                returns,
                wrappers[0].returns_type_name.as_deref(),
                &wrappers,
                &target_name,
                wrappers[0].target_span,
                number,
                sources,
                &template_files,
                sink,
            );
            match layers {
                Some(layers) => declare_wrapper_layers(program, &wrappers[0], layers),
                None => valid = false,
            }
            continue;
        }

        let before = wrappers
            .iter()
            .filter(|wrapper| wrapper.arm.variant == "Before")
            .cloned()
            .collect::<Vec<_>>();
        let mut after = wrappers
            .iter()
            .filter(|wrapper| wrapper.arm.variant == "After")
            .cloned()
            .collect::<Vec<_>>();
        let catches = wrappers
            .iter()
            .filter(|wrapper| wrapper.arm.variant == "Catch")
            .cloned()
            .collect::<Vec<_>>();
        after.reverse();

        let before_blocks = before
            .iter()
            .map(|wrapper| {
                let mut block = wrapper_arm_block(&wrapper.arm);
                replace_target_name_in_block(
                    &mut block,
                    &wrapper.target_binding,
                    &target_name,
                    Some(&wrapper.parameter_renames),
                );
                prepend_runtime_parameter_bindings(&mut block, wrapper);
                block
            })
            .collect::<Vec<_>>();
        let after_blocks = after
            .iter()
            .map(|wrapper| {
                let mut block = wrapper_arm_block(&wrapper.arm);
                replace_target_name_in_block(
                    &mut block,
                    &wrapper.target_binding,
                    &target_name,
                    Some(&wrapper.parameter_renames),
                );
                prepend_runtime_parameter_bindings(&mut block, wrapper);
                block
            })
            .collect::<Vec<_>>();

        let is_void = returns == Some(zirk_sema::Type::VOID);
        let temp = format!(
            "__zirk_internal_decorator_result_{}_{}",
            wrappers[0].target_span.file.0, wrappers[0].target_span.start
        );
        if !catches.is_empty()
            && !wrap_target_with_catches(body, &catches, &target_name, sources, sink)
        {
            valid = false;
            continue;
        }
        rewrite_target_returns(
            body,
            &after,
            is_void,
            &temp,
            &target_name,
            sources,
            sink,
            &mut valid,
        );
        let mut prefix = before_blocks
            .into_iter()
            .map(|block| Stmt::Block(block.clone()))
            .collect::<Vec<_>>();
        prefix.append(&mut body.statements);
        body.statements = prefix;
        if is_void {
            body.statements.extend(
                after_blocks
                    .into_iter()
                    .map(|block| Stmt::Block(block.clone())),
            );
        }
    }
    valid
}

fn wrap_target_with_catches(
    target_body: &mut Block,
    wrappers: &[StagedGeneratedWrapper],
    target_name: &str,
    sources: &SourceMap,
    sink: &mut DiagnosticSink,
) -> bool {
    let original_span = target_body.span;
    let mut inner = std::mem::replace(
        target_body,
        Block {
            statements: Vec::new(),
            span: original_span,
        },
    );
    for wrapper in wrappers.iter().rev() {
        if wrapper.throws_types.is_empty() {
            sink.emit(source_error(
                sources,
                Code::new("E0499"),
                format!(
                    "decorator `@{}` cannot materialize `Catch` without a checked thrown type",
                    wrapper.decorator_name
                ),
                wrapper.application_span,
                "a catch wrapper must name the target's checked error contract",
                Some("declare `throws ErrorType` on the target"),
            ));
            return false;
        }
        let mut handler = wrapper_arm_block(&wrapper.arm);
        replace_target_name_in_block(
            &mut handler,
            &wrapper.target_binding,
            target_name,
            Some(&wrapper.parameter_renames),
        );
        let mut scoped_handler = Vec::new();
        append_runtime_wrapper_body(&mut scoped_handler, handler, wrapper);
        handler = Block {
            statements: scoped_handler,
            span: wrapper.arm.span,
        };
        let binding_name = match wrapper.arm.bindings.first() {
            Some(Pattern::Binding(binding)) => binding.name.clone(),
            Some(Pattern::Wildcard(_)) => format!(
                "__zirk_internal_decorator_caught_{}_{}",
                wrapper.target_span.file.0, wrapper.target_span.start
            ),
            _ => {
                sink.emit(source_error(
                    sources,
                    Code::new("E0499"),
                    format!(
                        "decorator `@{}` has an invalid `Catch` binding",
                        wrapper.decorator_name
                    ),
                    wrapper.arm.span,
                    "Catch requires one binding or wildcard pattern",
                    Some("write `Catch(error)` or `Catch(_)`"),
                ));
                return false;
            }
        };
        let catches = wrapper
            .throws_types
            .iter()
            .map(|ty| CatchClause {
                ty: ty.clone(),
                binding: Ident::new(binding_name.clone(), wrapper.arm.span),
                body: handler.clone(),
                span: wrapper.arm.span,
            })
            .collect();
        inner = Block {
            statements: vec![Stmt::Try(TryStmt {
                body: inner,
                catches,
                finally: None,
                span: wrapper.arm.span,
            })],
            span: wrapper.arm.span,
        };
    }
    *target_body = inner;
    true
}

fn prepend_runtime_parameter_bindings(block: &mut Block, wrapper: &StagedGeneratedWrapper) {
    if wrapper.parameter_bindings.is_empty() {
        return;
    }
    let mut bindings = wrapper
        .parameter_bindings
        .iter()
        .map(|(parameter, value)| {
            Stmt::Let(LetStmt {
                mutability: Mutability::Immutable,
                pattern: Pattern::Binding(parameter.name.clone()),
                ty: Some(parameter.ty.clone()),
                init: Some(value.clone()),
                span: wrapper.application_span,
            })
        })
        .collect::<Vec<_>>();
    bindings.append(&mut block.statements);
    block.statements = bindings;
}

fn append_runtime_wrapper_body(
    output: &mut Vec<Stmt>,
    body: Block,
    wrapper: &StagedGeneratedWrapper,
) {
    if wrapper.parameter_bindings.is_empty() {
        output.push(Stmt::Block(body));
        return;
    }
    // Captured decorator values live in a separate lexical scope from both
    // target parameters and locals declared by the wrapper template. This
    // keeps a parameter such as `value` from colliding with a target argument
    // or changing the meaning of a same-named local inside the template.
    let mut captures = Block {
        statements: vec![Stmt::Block(body)],
        span: wrapper.application_span,
    };
    prepend_runtime_parameter_bindings(&mut captures, wrapper);
    output.push(Stmt::Block(captures));
}

fn apply_staged_generated_validators(
    sources: &mut SourceMap,
    program: &mut Program,
    checked: &CheckedProgram,
    mut validators: Vec<StagedGeneratedValidator>,
    handlers: &[Span],
    checked_parameters: &mut Vec<Span>,
    sink: &mut DiagnosticSink,
) -> bool {
    // A parameter that is also a field has the rule once, as a field: the
    // failures of all the fields are told together.
    let on_fields = validators
        .iter()
        .filter(|validator| validator.is_on_field())
        .map(|validator| (validator.target_span, validator.application_span))
        .collect::<HashSet<_>>();
    validators.retain(|validator| {
        !validator.is_on_parameter()
            || !matches!(validator.rule, GeneratedValidationRule::That(_))
            || !on_fields.contains(&(validator.target_span, validator.application_span))
    });
    let mut valid = true;
    for validator in &mut validators {
        validator.ty = written_rule::target_type(program, validator);
        if let GeneratedValidationRule::That(rule) = &mut validator.rule {
            rule.find_class(sources, program);
        }
    }
    for validator in &validators {
        let supported = match &validator.rule {
            GeneratedValidationRule::NonEmptyString => {
                find_field(&program.classes, validator.target_span).is_some_and(|field| {
                    field.ty.name == "String" && field.ty.arguments.is_empty() && !field.is_static
                })
            }
            GeneratedValidationRule::MinimumStringLength(_)
            | GeneratedValidationRule::MaximumStringLength(_) => {
                find_field(&program.classes, validator.target_span).is_some_and(|field| {
                    field.ty.name == "String" && field.ty.arguments.is_empty() && !field.is_static
                })
            }
            GeneratedValidationRule::MinimumNumeric(bound)
            | GeneratedValidationRule::MaximumNumeric(bound) => {
                let type_name = if validator.is_on_field() {
                    numeric_field_type(program, validator.target_span)
                } else {
                    parameter_validation_type(program, validator.target_span)
                };
                type_name.is_some_and(|name| numeric_bound_matches_parameter(bound, &name))
            }
            GeneratedValidationRule::That(rule) => {
                validator.ty.as_ref().is_some_and(|ty| rule.accepts(ty))
            }
        };
        if !supported {
            let requirement = match &validator.rule {
                GeneratedValidationRule::That(rule) => rule.accepted(),
                GeneratedValidationRule::NonEmptyString => {
                    "`builder.require_nonempty()` requires a non-static String attribute".to_owned()
                }
                GeneratedValidationRule::MinimumStringLength(_) => {
                    "`builder.require_min_length(minimum)` requires a non-static String attribute".to_owned()
                }
                GeneratedValidationRule::MaximumStringLength(_) => {
                    "`builder.require_max_length(maximum)` requires a non-static String attribute".to_owned()
                }
                GeneratedValidationRule::MinimumNumeric(_) => {
                    "`builder.require_at_least(minimum)` requires an integer, binary-float, or Decimal attribute or non-variadic parameter that cannot be null, and a comparable bound of the same numeric family".to_owned()
                }
                GeneratedValidationRule::MaximumNumeric(_) => {
                    "`builder.require_at_most(maximum)` requires an integer, binary-float, or Decimal attribute or non-variadic parameter that cannot be null, and a comparable bound of the same numeric family".to_owned()
                }
            };
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` cannot generate validation for {} `{}`",
                    validator.decorator_name,
                    decorator_target_name(validator.target_kind),
                    validator.target_name
                ),
                validator.application_span,
                &requirement,
                Some("inspect the declared target type and choose a supported validation builder"),
            ));
            valid = false;
        }
    }
    if !valid {
        return false;
    }

    let issues = IssueClasses::of(sources, program).map(Arc::new);
    if issues.is_none()
        && let Some(validator) = (validators.iter())
            .find(|validator| matches!(validator.rule, GeneratedValidationRule::That(_)))
    {
        sink.emit(source_error(
            sources,
            Code::new("E0497"),
            format!(
                "decorator `@{}` needs `std.data` to report its rule",
                validator.decorator_name
            ),
            validator.application_span,
            "`builder.require_that` and `builder.validate_with` throw a `ValidationError`",
            Some("write `import { ValidationError } from std.data::validate;` in the file of the decorator"),
        ));
        return false;
    }
    for validator in &mut validators {
        validator.issues.clone_from(&issues);
    }
    if !apply_field_assignment_validators(sources, program, checked, &validators, sink) {
        return false;
    }

    // Before the rules go into the bodies, and with expressions of their own.
    if let Some(issues) = &issues
        && !add_parameter_rules(sources, program, &validators, handlers, issues)
    {
        return false;
    }

    // Prefix operations are inserted in reverse so their runtime order stays
    // identical to source order. Constructor rules run after constructor
    // assignments, immediately before every normal exit.
    for rules in rules_by_parameter(&validators, issues.is_some())
        .iter()
        .rev()
    {
        let validator = rules[0];
        let Some(statement) = parameter_check(sources, program, rules, issues.as_deref()) else {
            return false;
        };
        if !insert_parameter_validation(
            program,
            validator.target_span,
            validator.error(),
            validator.application_span,
            statement,
        ) {
            return false;
        }
        checked_parameters.push(validator.target_span);
    }
    apply_constructor_field_validators(sources, program, &validators, issues.as_deref())
}

/// The rules on parameters, in order. The ones of a parameter go `together` when
/// one error can tell all its failures.
fn rules_by_parameter<'a>(
    validators: impl IntoIterator<Item = &'a StagedGeneratedValidator>,
    together: bool,
) -> Vec<Vec<&'a StagedGeneratedValidator>> {
    let mut groups: Vec<Vec<&StagedGeneratedValidator>> = Vec::new();
    for validator in validators {
        if !validator.is_on_parameter() {
            continue;
        }
        let known = (groups.iter_mut())
            .find(|group| together && group[0].target_span == validator.target_span);
        match known {
            Some(group) => group.push(validator),
            None => groups.push(vec![validator]),
        }
    }
    groups
}

/// The statement that throws when a parameter does not follow its rules.
fn parameter_check(
    sources: &mut SourceMap,
    program: &mut Program,
    rules: &[&StagedGeneratedValidator],
    issues: Option<&IssueClasses>,
) -> Option<Stmt> {
    let Some(issues) = issues else {
        let [validator] = rules else { return None };
        return collected_check(sources, program, validator, None);
    };
    let checks = (rules.iter())
        .map(|validator| collected_check(sources, program, validator, Some(issues)))
        .collect::<Option<Vec<_>>>()?;
    let at = rules[0].application_span;
    let thrown = issues.throw_of_parameter(issues.found(at), rules[0]);
    Some(issues.report_with(checks, thrown, at))
}

/// The statement that checks one rule of a parameter. With `issues` it adds the
/// failure to the list of them, and otherwise it throws.
fn collected_check(
    sources: &mut SourceMap,
    program: &mut Program,
    validator: &StagedGeneratedValidator,
    issues: Option<&IssueClasses>,
) -> Option<Stmt> {
    let name = &validator.target_name;
    match &validator.rule {
        GeneratedValidationRule::That(rule) => {
            let (issues, ty) = (issues?, validator.ty.as_ref()?);
            rule.check(sources, validator, issues, name, name, ty)
        }
        GeneratedValidationRule::MinimumNumeric(bound)
        | GeneratedValidationRule::MaximumNumeric(bound) => {
            let parameter_type = parameter_validation_type(program, validator.target_span)?;
            let mut statement = numeric_check(
                name,
                name,
                &parameter_type,
                bound,
                matches!(validator.rule, GeneratedValidationRule::MinimumNumeric(_)),
                &validator.decorator_name,
                validator.application_span,
            );
            if let Some(issues) = issues {
                issues.collect(&mut statement, validator, name);
            }
            Some(statement)
        }
        // Decoding accepts the other rules only for a field.
        _ => None,
    }
}

/// Adds, next to each of `handlers` whose parameters have rules, the function
/// that only runs them: see [`parameter_rules_name`].
fn add_parameter_rules(
    sources: &mut SourceMap,
    program: &mut Program,
    validators: &[StagedGeneratedValidator],
    handlers: &[Span],
    issues: &IssueClasses,
) -> bool {
    fn plain(params: &[Param], issues: &IssueClasses, at: Span) -> Vec<Param> {
        (params.iter())
            .map(|param| Param {
                name: Ident::new(&param.name.name, issues.place(at)),
                decorators: Vec::new(),
                default: None,
                span: issues.place(at),
                ..param.clone()
            })
            .collect()
    }

    let mut done = HashSet::new();
    for handler in handlers {
        let of_handler = (validators.iter())
            .filter(|rule| rule.is_on_parameter())
            .filter(|rule| {
                handler.file == rule.target_span.file
                    && handler.start <= rule.target_span.start
                    && rule.target_span.end <= handler.end
            })
            .collect::<Vec<_>>();
        let Some(first) = of_handler.first() else {
            continue;
        };
        if !done.insert((handler.file, handler.start)) {
            continue;
        }
        let at = first.application_span;
        let mut statements = Vec::new();
        for rules in rules_by_parameter(of_handler.iter().copied(), true) {
            let Some(check) = parameter_check(sources, program, &rules, Some(issues)) else {
                return false;
            };
            statements.push(check);
        }
        let body = Block {
            statements,
            span: at,
        };
        let mut throws = None;
        include_throw_type(&mut throws, &issues.parameter_error, at);
        if let Some(function) = (program.functions.iter()).find(|item| item.span == *handler) {
            let all = (program.functions.iter()).map(|item| (item.name.name.as_str(), item.span));
            let name = parameter_rules_name(&function.name.name, *handler, all);
            let mut rules = function.clone();
            // Who can use the function is known by the file of its name.
            let named = Span::in_file(handler.file, handler.start, handler.start);
            rules.name = Ident::new(name, named);
            rules.params = plain(&function.params, issues, at);
            rules.return_type = Some(TypeRef::new("Void", at));
            rules.throws = throws;
            rules.body = body;
            rules.decorators = Vec::new();
            rules.span = at;
            program.functions.push(rules);
            continue;
        }
        let Some(class) = (program.classes.iter_mut())
            .find(|class| class.methods.iter().any(|method| method.span == *handler))
        else {
            continue;
        };
        let Some(method) = class.methods.iter().find(|method| method.span == *handler) else {
            continue;
        };
        let all = (class.methods.iter()).map(|item| (item.name.name.as_str(), item.span));
        let name = parameter_rules_name(&method.name.name, *handler, all);
        let mut rules = method.clone();
        rules.name = Ident::new(name, issues.place(at));
        rules.params = plain(&method.params, issues, at);
        rules.return_type = Some(TypeRef::new("Void", at));
        rules.throws = throws;
        rules.body = Some(body);
        rules.decorators = Vec::new();
        rules.is_override = false;
        rules.span = at;
        class.methods.push(rules);
    }
    true
}

/// Checks the fields that have rules at the end of each constructor of their
/// class. With `std.data`, one error has all the failures; without it, the
/// first one is thrown.
fn apply_constructor_field_validators(
    sources: &mut SourceMap,
    program: &mut Program,
    validators: &[StagedGeneratedValidator],
    issues: Option<&IssueClasses>,
) -> bool {
    let mut by_class: Vec<(Span, Span, Vec<Stmt>)> = Vec::new();
    for validator in validators.iter().filter(|item| item.is_on_field()) {
        let numeric_type = numeric_field_type(program, validator.target_span);
        let Some(field_name) =
            find_field(&program.classes, validator.target_span).map(|field| field.name.to_owned())
        else {
            return false;
        };
        let Some(class) = find_class_with_field_mut(&mut program.classes, validator.target_span)
        else {
            return false;
        };
        let class = class.span;
        if let GeneratedValidationRule::That(rule) = &validator.rule {
            let (Some(issues), Some(ty)) = (issues, &validator.ty) else {
                return false;
            };
            let value = format!("this.{field_name}");
            let Some(check) = rule.check(sources, validator, issues, &value, &field_name, ty)
            else {
                return false;
            };
            match by_class.iter_mut().find(|(span, _, _)| *span == class) {
                Some((_, _, known)) => known.push(check),
                None => by_class.push((class, validator.application_span, vec![check])),
            }
            continue;
        }
        let check = match &validator.rule {
            GeneratedValidationRule::That(_) => unreachable!("checked above"),
            GeneratedValidationRule::NonEmptyString => nonempty_field_check(
                &field_name,
                &validator.decorator_name,
                validator.application_span,
            ),
            GeneratedValidationRule::MinimumStringLength(minimum) => string_length_field_check(
                &field_name,
                *minimum,
                true,
                &validator.decorator_name,
                validator.application_span,
            ),
            GeneratedValidationRule::MaximumStringLength(maximum) => string_length_field_check(
                &field_name,
                *maximum,
                false,
                &validator.decorator_name,
                validator.application_span,
            ),
            GeneratedValidationRule::MinimumNumeric(bound)
            | GeneratedValidationRule::MaximumNumeric(bound) => {
                let Some(type_name) = numeric_type else {
                    return false;
                };
                numeric_field_check(
                    &field_name,
                    &type_name,
                    bound,
                    matches!(validator.rule, GeneratedValidationRule::MinimumNumeric(_)),
                    &validator.decorator_name,
                    validator.application_span,
                )
            }
        };
        let mut check = check;
        if let Some(issues) = issues {
            issues.collect(&mut check, validator, &field_name);
        }
        match by_class.iter_mut().find(|(span, _, _)| *span == class) {
            Some((_, _, known)) => known.push(check),
            None => by_class.push((class, validator.application_span, vec![check])),
        }
    }
    // A rule on the whole class compares fields, so it runs when each of them
    // follows its own.
    let mut on_class: Vec<(Span, Vec<Stmt>)> = Vec::new();
    for validator in validators
        .iter()
        .filter(|item| item.target_kind == DecoratorTargetKind::Class)
    {
        let GeneratedValidationRule::That(rule) = &validator.rule else {
            return false;
        };
        let (Some(issues), Some(ty)) = (issues, &validator.ty) else {
            return false;
        };
        let Some(check) = rule.check(sources, validator, issues, "this", "", ty) else {
            return false;
        };
        let at = validator.application_span;
        match on_class
            .iter_mut()
            .find(|(span, _)| *span == validator.target_span)
        {
            Some((_, known)) => known.push(check),
            None => on_class.push((validator.target_span, vec![check])),
        }
        if !by_class
            .iter()
            .any(|(span, _, _)| *span == validator.target_span)
        {
            by_class.push((validator.target_span, at, Vec::new()));
        }
    }
    let mut known = Vec::new();
    for (class, at, mut checks) in by_class {
        let on_class = on_class
            .iter()
            .find(|(span, _)| *span == class)
            .map_or_else(Vec::new, |(_, checks)| checks.clone());
        known.push((class, checks.clone(), on_class.clone()));
        let Some(class) = find_class_at_span_mut(program, class) else {
            return false;
        };
        let validations = match issues {
            Some(issues) => [checks, on_class]
                .into_iter()
                .filter(|checks| !checks.is_empty())
                .map(|checks| issues.report_all(checks, at))
                .collect(),
            None => {
                // The last rule goes first, as it always did.
                checks.reverse();
                checks
            }
        };
        let error = issues.map_or("InvalidArgumentError", |issues| issues.error.as_str());
        if class.constructors.is_empty() {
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
            include_throw_type(&mut constructor.throws, error, at);
            for validation in &validations {
                insert_validation_before_returns_and_at_end(
                    &mut constructor.body,
                    validation.clone(),
                );
            }
        }
    }
    issues.is_none_or(|issues| failures::add(sources, program, issues, known))
}

/// The classes of `std.data` that report the rules a value does not follow,
/// under the names that the program knows them by.
#[derive(Debug)]
struct IssueClasses {
    error: String,
    parameter_error: String,
    issue: String,
    /// A file without text, whose places the generated expressions take.
    file: FileId,
    places: std::sync::atomic::AtomicU32,
}

impl IssueClasses {
    /// `None` when the program does not use `std.data`.
    fn of(sources: &mut SourceMap, program: &Program) -> Option<Self> {
        let named = |name: &str| {
            program
                .classes
                .iter()
                .find(|class| {
                    zirk_ast::declared_name(&class.name.name) == name
                        && sources
                            .file(class.span.file)
                            .identity()
                            .is_some_and(|identity| identity.package == "std.data")
                })
                .map(|class| class.name.name.clone())
        };
        let (error, issue) = (named("ValidationError")?, named("ValidationIssue")?);
        Some(Self {
            error,
            parameter_error: named("ParameterError")?,
            issue,
            file: sources.add(SourceFile::new("<rules>", String::new())),
            places: std::sync::atomic::AtomicU32::new(0),
        })
    }

    /// A place that no other expression has. The type of an expression is kept
    /// by its place, so two of them cannot share one. Those of a decorator are
    /// not enough for all that one application generates.
    fn place(&self, at: Span) -> Span {
        let used = self
            .places
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (size, start) = (used / GENERATED_PLACES, used % GENERATED_PLACES);
        if start + size > GENERATED_PLACES {
            return at;
        }
        Span::in_file(self.file, start, start + size)
    }

    fn path(&self, name: &str, at: Span) -> Expr {
        Expr::Path(Ident::new(name, self.place(at)))
    }

    fn call(&self, callee: Expr, args: Vec<Expr>, at: Span) -> Expr {
        Expr::Call(CallExpr {
            callee: Box::new(callee),
            type_args: Vec::new(),
            args: args.into_iter().map(Arg::positional).collect(),
            span: self.place(at),
        })
    }

    fn member(&self, object: Expr, name: &str, at: Span) -> Expr {
        Expr::Field(FieldExpr {
            object: Box::new(object),
            name: Ident::new(name, self.place(at)),
            safe: false,
            access: FieldAccess::Dot,
            span: self.place(at),
        })
    }

    fn found(&self, at: Span) -> Expr {
        self.path(zirk_ast::VALIDATION_ISSUES, at)
    }

    fn text(&self, text: &str, at: Span) -> Expr {
        Expr::Str(StrLit {
            value: text.to_owned(),
            span: self.place(at),
        })
    }

    fn issue(&self, validator: &StagedGeneratedValidator, path: &str) -> Expr {
        let path = self.text(path, validator.application_span);
        self.issue_at(validator, path)
    }

    fn issue_at(&self, validator: &StagedGeneratedValidator, path: Expr) -> Expr {
        let requirement = self.text(&validator.rule.requirement(), validator.application_span);
        self.issue_saying(validator, path, requirement)
    }

    fn issue_saying(
        &self,
        validator: &StagedGeneratedValidator,
        path: Expr,
        requirement: Expr,
    ) -> Expr {
        let at = validator.application_span;
        let rule = zirk_ast::declared_name(&validator.decorator_name);
        let rule = self.text(rule, at);
        self.call(
            self.path(&self.issue, at),
            vec![path, rule, requirement],
            at,
        )
    }

    fn throw(&self, issues: Expr, at: Span) -> Stmt {
        Stmt::Throw(ThrowStmt {
            value: Some(self.call(self.path(&self.error, at), vec![issues], at)),
            span: at,
        })
    }

    /// Throws the failures of a parameter, with the place of it.
    fn throw_of_parameter(&self, issues: Expr, validator: &StagedGeneratedValidator) -> Stmt {
        let at = validator.application_span;
        let place = parameter_place(&validator.target_name, validator.target_span.start);
        let arguments = vec![issues, self.text(&place, at)];
        Stmt::Throw(ThrowStmt {
            value: Some(self.call(self.path(&self.parameter_error, at), arguments, at)),
            span: at,
        })
    }

    /// Makes a check of a parameter throw its failure.
    fn report_one(&self, check: &mut Stmt, validator: &StagedGeneratedValidator, path: &str) {
        let at = validator.application_span;
        let issues = Expr::Collection(CollectionLiteralExpr {
            elements: vec![CollectionElement::Scalar(self.issue(validator, path))],
            span: self.place(at),
        });
        replace_throw(check, &self.throw_of_parameter(issues, validator));
    }

    /// Makes a check add its failure to the list of [`Self::report_all`].
    fn collect(&self, check: &mut Stmt, validator: &StagedGeneratedValidator, path: &str) {
        let issue = self.issue(validator, path);
        self.collect_issue(check, validator, issue);
    }

    fn collect_issue(&self, check: &mut Stmt, validator: &StagedGeneratedValidator, issue: Expr) {
        let at = validator.application_span;
        let add = self.member(self.found(at), "add", at);
        replace_throw(
            check,
            &Stmt::Expr(ExprStmt {
                expr: self.call(add, vec![issue], at),
                span: at,
            }),
        );
    }

    /// Runs every check and throws once, with what they found.
    fn report_all(&self, checks: Vec<Stmt>, at: Span) -> Stmt {
        let thrown = self.throw(self.found(at), at);
        self.report_with(checks, thrown, at)
    }

    fn report_with(&self, checks: Vec<Stmt>, thrown: Stmt, at: Span) -> Stmt {
        let mut list = TypeRef::new("List", at);
        list.arguments.push(TypeRef::new(&self.issue, at));
        let mut statements = vec![Stmt::Let(LetStmt {
            mutability: Mutability::Mutable,
            pattern: Pattern::Binding(Ident::new(zirk_ast::VALIDATION_ISSUES, self.place(at))),
            ty: Some(list),
            init: Some(self.call(self.path("List", at), Vec::new(), at)),
            span: at,
        })];
        statements.extend(checks);
        statements.push(Stmt::If(IfStmt {
            condition: Expr::Binary(BinaryExpr {
                op: BinaryOp::Gt,
                left: Box::new(self.member(self.found(at), "length", at)),
                right: Box::new(Expr::Int(IntLit {
                    value: 0,
                    span: self.place(at),
                })),
                op_span: at,
                span: self.place(at),
            }),
            then_branch: Block {
                statements: vec![thrown],
                span: at,
            },
            else_branch: None,
            span: at,
        }));
        Stmt::Block(Block {
            statements,
            span: at,
        })
    }
}

/// Replaces what a generated check does when it fails.
fn replace_throw(check: &mut Stmt, replacement: &Stmt) {
    match check {
        Stmt::Throw(_) => *check = replacement.clone(),
        Stmt::Block(block) => {
            for statement in &mut block.statements {
                replace_throw(statement, replacement);
            }
        }
        Stmt::If(branch) => {
            for statement in &mut branch.then_branch.statements {
                replace_throw(statement, replacement);
            }
        }
        Stmt::ForIn(each) => {
            for statement in &mut each.body.statements {
                replace_throw(statement, replacement);
            }
        }
        _ => {}
    }
}

/// Whether a `catch` of `ty` receives every error of a field that has rules.
fn catches_failed_rule(ty: &TypeRef, validators: &[StagedGeneratedValidator]) -> bool {
    std::iter::once(ty).chain(&ty.union_with).any(|ty| {
        matches!(
            ty.name.as_str(),
            "InvalidArgumentError" | "RuntimeError" | "Throwable"
        ) || validators.iter().any(|rule| rule.error() == ty.name)
    })
}

/// Checks each assignment to a field that has rules. The blocks report whether
/// a check can throw out of them, which is what their function declares.
fn apply_field_assignment_validators(
    sources: &mut SourceMap,
    program: &mut Program,
    checked: &CheckedProgram,
    validators: &[StagedGeneratedValidator],
    sink: &mut DiagnosticSink,
) -> bool {
    /// The field that is written, when its class is known.
    fn declared_field<'a>(
        checked: &'a CheckedProgram,
        field: &FieldExpr,
    ) -> Option<&'a zirk_sema::FieldInfo> {
        let zirk_sema::Base::Class(class) = checked.expr_types.get(&field.object.span())?.base
        else {
            return None;
        };
        checked
            .classes
            .get(class as usize)?
            .fields
            .iter()
            .find(|declared| declared.name == field.name.name && !declared.is_static)
    }

    fn matching_validators<'a>(
        checked: &CheckedProgram,
        validators: &'a [StagedGeneratedValidator],
        field: &FieldExpr,
    ) -> Vec<&'a StagedGeneratedValidator> {
        let Some(declared) = declared_field(checked, field) else {
            return Vec::new();
        };
        validators
            .iter()
            .filter(|validator| validator.is_on_field())
            .filter(|validator| {
                validator.target_span.file == declared.span.file
                    && validator.target_span.start <= declared.span.start
                    && declared.span.end <= validator.target_span.end
            })
            .collect()
    }

    fn value_check(
        value_name: &str,
        value_type: &str,
        field_name: &str,
        validator: &StagedGeneratedValidator,
    ) -> Stmt {
        let span = validator.application_span;
        let length = Expr::Field(FieldExpr {
            object: Box::new(Expr::Path(Ident::new(value_name, span))),
            name: Ident::new("length", span),
            safe: false,
            access: FieldAccess::Dot,
            span,
        });
        let (condition, message) = match validator.rule {
            GeneratedValidationRule::That(_) => unreachable!("written as source"),
            GeneratedValidationRule::NonEmptyString => (
                Expr::Binary(BinaryExpr {
                    op: BinaryOp::Eq,
                    left: Box::new(length),
                    right: Box::new(Expr::Int(IntLit { value: 0, span })),
                    op_span: span,
                    span,
                }),
                format!(
                    "@{} requires `{field_name}` to be non-empty",
                    validator.decorator_name
                ),
            ),
            GeneratedValidationRule::MinimumStringLength(minimum) => (
                Expr::Binary(BinaryExpr {
                    op: BinaryOp::Lt,
                    left: Box::new(length),
                    right: Box::new(Expr::Int(IntLit {
                        value: minimum as i128,
                        span,
                    })),
                    op_span: span,
                    span,
                }),
                format!(
                    "@{} requires `{field_name}` to have at least {minimum} graphemes",
                    validator.decorator_name
                ),
            ),
            GeneratedValidationRule::MaximumStringLength(maximum) => (
                Expr::Binary(BinaryExpr {
                    op: BinaryOp::Gt,
                    left: Box::new(length),
                    right: Box::new(Expr::Int(IntLit {
                        value: maximum as i128,
                        span,
                    })),
                    op_span: span,
                    span,
                }),
                format!(
                    "@{} requires `{field_name}` to have at most {maximum} graphemes",
                    validator.decorator_name
                ),
            ),
            GeneratedValidationRule::MinimumNumeric(ref bound)
            | GeneratedValidationRule::MaximumNumeric(ref bound) => {
                return numeric_check(
                    value_name,
                    field_name,
                    value_type,
                    bound,
                    matches!(validator.rule, GeneratedValidationRule::MinimumNumeric(_)),
                    &validator.decorator_name,
                    span,
                );
            }
        };
        validation_if(condition, message, span)
    }

    /// `this.count++;` written as the assignment it is, when a rule guards
    /// the field.
    fn checked_increment(
        statement: &Stmt,
        checked: &CheckedProgram,
        validators: &[StagedGeneratedValidator],
    ) -> Option<Stmt> {
        let Stmt::Expr(ExprStmt {
            expr: Expr::Increment(increment),
            ..
        }) = statement
        else {
            return None;
        };
        let AssignTarget::Field(field) = &increment.target else {
            return None;
        };
        if matching_validators(checked, validators, field).is_empty() {
            return None;
        }
        let value_type = checked.describe_type(declared_field(checked, field)?.ty);
        let span = increment.span;
        Some(Stmt::Assign(AssignStmt {
            target: increment.target.clone(),
            value: Expr::Binary(BinaryExpr {
                op: match increment.op {
                    IncrementOp::Increment => BinaryOp::Add,
                    IncrementOp::Decrement => BinaryOp::Sub,
                },
                left: Box::new(Expr::Field(field.clone())),
                right: Box::new(numeric_bound_expression(
                    &NumericBound::Integer(1),
                    &value_type,
                    span,
                )),
                op_span: increment.op_span,
                span,
            }),
            span,
        }))
    }

    fn rewrite_block(
        block: &mut Block,
        checked: &CheckedProgram,
        validators: &[StagedGeneratedValidator],
        sources: &mut SourceMap,
        sink: &mut DiagnosticSink,
    ) -> Result<bool, ()> {
        fn rewrite_expression_blocks(
            expression: &mut Expr,
            checked: &CheckedProgram,
            validators: &[StagedGeneratedValidator],
            sources: &mut SourceMap,
            sink: &mut DiagnosticSink,
        ) -> Result<bool, ()> {
            fn rewrite_arm_body(
                body: &mut ArmBody,
                checked: &CheckedProgram,
                validators: &[StagedGeneratedValidator],
                sources: &mut SourceMap,
                sink: &mut DiagnosticSink,
            ) -> Result<bool, ()> {
                match body {
                    ArmBody::Expr(value) => {
                        rewrite_expression_blocks(value, checked, validators, sources, sink)
                    }
                    ArmBody::Block(block) => {
                        rewrite_block(block, checked, validators, sources, sink)
                    }
                }
            }
            fn rewrite_else(
                branch: &mut ElseBranch,
                checked: &CheckedProgram,
                validators: &[StagedGeneratedValidator],
                sources: &mut SourceMap,
                sink: &mut DiagnosticSink,
            ) -> Result<bool, ()> {
                match branch {
                    ElseBranch::Block(block) => {
                        rewrite_block(block, checked, validators, sources, sink)
                    }
                    ElseBranch::If(branch) => {
                        let mut changed = rewrite_expression_blocks(
                            &mut branch.condition,
                            checked,
                            validators,
                            sources,
                            sink,
                        )?;
                        changed |= rewrite_block(
                            &mut branch.then_branch,
                            checked,
                            validators,
                            sources,
                            sink,
                        )?;
                        if let Some(alternative) = &mut branch.else_branch {
                            changed |=
                                rewrite_else(alternative, checked, validators, sources, sink)?;
                        }
                        Ok(changed)
                    }
                }
            }

            let mut changed = false;
            match expression {
                Expr::Unary(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.operand,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?
                }
                Expr::Binary(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.left,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    changed |= rewrite_expression_blocks(
                        &mut value.right,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                }
                Expr::Call(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.callee,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    for argument in &mut value.args {
                        changed |= rewrite_expression_blocks(
                            &mut argument.value,
                            checked,
                            validators,
                            sources,
                            sink,
                        )?;
                    }
                }
                Expr::Range(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.start,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    changed |= rewrite_expression_blocks(
                        &mut value.end,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    if let Some(step) = &mut value.step {
                        changed |=
                            rewrite_expression_blocks(step, checked, validators, sources, sink)?;
                    }
                }
                Expr::Collection(value) => {
                    for element in &mut value.elements {
                        match element {
                            CollectionElement::Scalar(item) => {
                                changed |= rewrite_expression_blocks(
                                    item, checked, validators, sources, sink,
                                )?
                            }
                            CollectionElement::Spread(item) => {
                                changed |= rewrite_expression_blocks(
                                    &mut item.expr,
                                    checked,
                                    validators,
                                    sources,
                                    sink,
                                )?
                            }
                        }
                    }
                }
                Expr::Object(value) => {
                    for element in &mut value.elements {
                        match element {
                            ObjectLiteralElement::Field(field) => {
                                if let Some(key) = &mut field.dynamic_key {
                                    changed |= rewrite_expression_blocks(
                                        key, checked, validators, sources, sink,
                                    )?;
                                }
                                changed |= rewrite_expression_blocks(
                                    &mut field.value,
                                    checked,
                                    validators,
                                    sources,
                                    sink,
                                )?;
                            }
                            ObjectLiteralElement::Spread(item) => {
                                changed |= rewrite_expression_blocks(
                                    &mut item.expr,
                                    checked,
                                    validators,
                                    sources,
                                    sink,
                                )?
                            }
                        }
                    }
                }
                Expr::If(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.condition,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    changed |=
                        rewrite_block(&mut value.then_branch, checked, validators, sources, sink)?;
                    if let Some(alternative) = &mut value.else_branch {
                        changed |= rewrite_else(alternative, checked, validators, sources, sink)?;
                    }
                }
                Expr::Ternary(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.condition,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    changed |= rewrite_expression_blocks(
                        &mut value.when_true,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    changed |= rewrite_expression_blocks(
                        &mut value.when_false,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                }
                Expr::Increment(value) => {
                    if let AssignTarget::Field(field) = &mut value.target {
                        if let Some(validator) =
                            matching_validators(checked, validators, field).first()
                        {
                            sink.emit(source_error(
                                sources,
                                Code::new("E0497"),
                                format!(
                                    "decorator `@{}` cannot guard a change of `{}` inside an expression",
                                    validator.decorator_name, field.name.name
                                ),
                                value.span,
                                "the new value is checked before it is stored, which needs a statement of its own",
                                Some("change the field in a separate statement"),
                            ));
                            return Err(());
                        }
                        changed |= rewrite_expression_blocks(
                            &mut field.object,
                            checked,
                            validators,
                            sources,
                            sink,
                        )?;
                    }
                }
                Expr::Field(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.object,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?
                }
                Expr::Index(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.receiver,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    changed |= rewrite_expression_blocks(
                        &mut value.index,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                }
                Expr::Slice(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.receiver,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    for part in [&mut value.start, &mut value.end, &mut value.step]
                        .into_iter()
                        .flatten()
                    {
                        changed |=
                            rewrite_expression_blocks(part, checked, validators, sources, sink)?;
                    }
                }
                Expr::Match(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.scrutinee,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    for acquisition in &mut value.acquisitions {
                        changed |= rewrite_expression_blocks(
                            &mut acquisition.expr,
                            checked,
                            validators,
                            sources,
                            sink,
                        )?;
                    }
                    for arm in &mut value.arms {
                        if let Pattern::Constant(item) = &mut arm.pattern {
                            changed |= rewrite_expression_blocks(
                                item, checked, validators, sources, sink,
                            )?;
                        }
                        changed |=
                            rewrite_arm_body(&mut arm.body, checked, validators, sources, sink)?;
                    }
                    if let Some(body) = &mut value.body {
                        changed |= rewrite_arm_body(body, checked, validators, sources, sink)?;
                    }
                    if let Some(error) = &mut value.error {
                        changed |=
                            rewrite_arm_body(&mut error.body, checked, validators, sources, sink)?;
                    }
                }
                // Lambda bodies are visited independently after their containing
                // declaration has been rewritten.
                Expr::Lambda(_) => {}
                Expr::Println(value) => {
                    for argument in &mut value.args {
                        changed |= rewrite_expression_blocks(
                            argument, checked, validators, sources, sink,
                        )?;
                    }
                }
                Expr::Cast(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.expr,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?
                }
                Expr::Satisfies(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.expr,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?
                }
                Expr::Interpolated(value) => {
                    for part in &mut value.parts {
                        if let InterpolatedPart::Expr(item) = part {
                            changed |= rewrite_expression_blocks(
                                item, checked, validators, sources, sink,
                            )?;
                        }
                    }
                }
                Expr::Unsafe(value) => {
                    changed |= rewrite_block(&mut value.body, checked, validators, sources, sink)?
                }
                Expr::Commit(value) => {
                    changed |= rewrite_block(&mut value.body, checked, validators, sources, sink)?
                }
                Expr::Parallel(value) => {
                    for (_, option) in &mut value.options {
                        changed |=
                            rewrite_expression_blocks(option, checked, validators, sources, sink)?;
                    }
                    changed |= rewrite_block(&mut value.body, checked, validators, sources, sink)?;
                }
                Expr::Transfer(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.expr,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?
                }
                Expr::Tuple(value) => {
                    for item in &mut value.elements {
                        changed |=
                            rewrite_expression_blocks(item, checked, validators, sources, sink)?;
                    }
                }
                Expr::Spawn(value) => match &mut value.body {
                    SpawnBody::Expr(body) => {
                        changed |=
                            rewrite_expression_blocks(body, checked, validators, sources, sink)?
                    }
                    SpawnBody::Block(body) => {
                        changed |= rewrite_block(body, checked, validators, sources, sink)?
                    }
                },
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
            Ok(changed)
        }

        let mut changed = false;
        let mut output = Vec::with_capacity(block.statements.len());
        for mut statement in std::mem::take(&mut block.statements) {
            if let Some(assignment) = checked_increment(&statement, checked, validators) {
                statement = assignment;
            }
            match &mut statement {
                Stmt::Assign(assign) => {
                    if let AssignTarget::Field(field) = &mut assign.target {
                        changed |= rewrite_expression_blocks(
                            &mut field.object,
                            checked,
                            validators,
                            sources,
                            sink,
                        )?;
                    }
                    changed |= rewrite_expression_blocks(
                        &mut assign.value,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    if let AssignTarget::Field(field) = &assign.target {
                        let matching = matching_validators(checked, validators, field);
                        if !matching.is_empty() {
                            let field_name = field.name.name.clone();
                            let span = assign.span;
                            // It has a block of its own. Without its place,
                            // it is the same after a change before it.
                            let value_name =
                                format!("__zirk_internal_validator_assigned_value_{field_name}");
                            if !matches!(field.object.as_ref(), Expr::Path(_) | Expr::This(_)) {
                                let validator = matching[0];
                                sink.emit(source_error(
                                    sources,
                                    Code::new("E0497"),
                                    format!(
                                        "decorator `@{}` cannot preserve evaluation order while validating `{field_name}`",
                                        validator.decorator_name
                                    ),
                                    span,
                                    "validated field assignment requires a simple local or `this` receiver",
                                    Some("store the receiver in a local variable before assigning the field"),
                                ));
                                return Err(());
                            }
                            let Some(declared) = declared_field(checked, field) else {
                                return Err(());
                            };
                            let value_type = checked.describe_type(declared.ty);
                            let original_field = field.clone();
                            let generated_span = matching
                                .first()
                                .map_or(span, |validator| validator.application_span);
                            let original_value = std::mem::replace(
                                &mut assign.value,
                                Expr::Path(Ident::new(&value_name, generated_span)),
                            );
                            let mut statements = vec![Stmt::Let(LetStmt {
                                mutability: Mutability::Immutable,
                                pattern: Pattern::Binding(Ident::new(&value_name, generated_span)),
                                ty: matching
                                    .iter()
                                    .find_map(|validator| validator.ty.clone())
                                    .or_else(|| Some(TypeRef::new(&value_type, generated_span))),
                                init: Some(original_value),
                                span,
                            })];
                            for validator in matching {
                                if let GeneratedValidationRule::That(rule) = &validator.rule {
                                    let Some(issues) = &validator.issues else {
                                        return Err(());
                                    };
                                    let Some(ty) = &validator.ty else {
                                        return Err(());
                                    };
                                    let Some(check) = rule.check(
                                        sources,
                                        validator,
                                        issues,
                                        &value_name,
                                        &field_name,
                                        ty,
                                    ) else {
                                        return Err(());
                                    };
                                    statements.push(
                                        issues.report_all(vec![check], validator.application_span),
                                    );
                                    continue;
                                }
                                let mut check =
                                    value_check(&value_name, &value_type, &field_name, validator);
                                if let Some(issues) = &validator.issues {
                                    issues.report_one(&mut check, validator, &field_name);
                                }
                                statements.push(check);
                            }
                            statements.push(Stmt::Assign(AssignStmt {
                                target: AssignTarget::Field(original_field),
                                value: Expr::Path(Ident::new(&value_name, generated_span)),
                                span,
                            }));
                            output.push(Stmt::Block(Block { statements, span }));
                            changed = true;
                            continue;
                        }
                    }
                }
                Stmt::Let(value) => {
                    if let Some(init) = &mut value.init {
                        changed |=
                            rewrite_expression_blocks(init, checked, validators, sources, sink)?;
                    }
                }
                Stmt::MultiLet(value) => {
                    for init in &mut value.inits {
                        changed |=
                            rewrite_expression_blocks(init, checked, validators, sources, sink)?;
                    }
                }
                Stmt::Expr(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.expr,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?
                }
                Stmt::Yield(value) => {
                    changed |= rewrite_expression_blocks(
                        &mut value.value,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                }
                Stmt::Return(value) => {
                    if let Some(item) = &mut value.value {
                        changed |=
                            rewrite_expression_blocks(item, checked, validators, sources, sink)?;
                    }
                }
                Stmt::Throw(value) => {
                    if let Some(item) = &mut value.value {
                        changed |=
                            rewrite_expression_blocks(item, checked, validators, sources, sink)?;
                    }
                }
                Stmt::If(branch) => {
                    changed |= rewrite_expression_blocks(
                        &mut branch.condition,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    changed |=
                        rewrite_block(&mut branch.then_branch, checked, validators, sources, sink)?;
                    if let Some(alternative) = &mut branch.else_branch {
                        changed |= match alternative {
                            ElseBranch::Block(nested) => {
                                rewrite_block(nested, checked, validators, sources, sink)?
                            }
                            ElseBranch::If(nested) => rewrite_block(
                                &mut nested.then_branch,
                                checked,
                                validators,
                                sources,
                                sink,
                            )?,
                        };
                    }
                }
                Stmt::Loop(loop_statement) => {
                    if let Some(condition) = &mut loop_statement.condition {
                        changed |= rewrite_expression_blocks(
                            condition, checked, validators, sources, sink,
                        )?;
                    }
                    if let Some(init) = &mut loop_statement.init {
                        changed |= rewrite_statement(init, checked, validators, sources, sink)?;
                    }
                    if let Some(step) = &mut loop_statement.step {
                        changed |= rewrite_statement(step, checked, validators, sources, sink)?;
                    }
                    changed |= rewrite_block(
                        &mut loop_statement.body,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                }
                Stmt::ForIn(loop_statement) => {
                    changed |= rewrite_expression_blocks(
                        &mut loop_statement.iterable,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                    changed |= rewrite_block(
                        &mut loop_statement.body,
                        checked,
                        validators,
                        sources,
                        sink,
                    )?;
                }
                Stmt::Block(nested) => {
                    changed |= rewrite_block(nested, checked, validators, sources, sink)?;
                }
                Stmt::Concurrent(value) => {
                    changed |= rewrite_block(&mut value.body, checked, validators, sources, sink)?;
                }
                Stmt::Parallel(value) => {
                    for (_, option) in &mut value.options {
                        changed |=
                            rewrite_expression_blocks(option, checked, validators, sources, sink)?;
                    }
                    changed |= rewrite_block(&mut value.body, checked, validators, sources, sink)?;
                }
                Stmt::Try(value) => {
                    let guarded =
                        rewrite_block(&mut value.body, checked, validators, sources, sink)?;
                    changed |= guarded
                        && !value
                            .catches
                            .iter()
                            .any(|clause| catches_failed_rule(&clause.ty, validators));
                    for clause in &mut value.catches {
                        changed |=
                            rewrite_block(&mut clause.body, checked, validators, sources, sink)?;
                    }
                    if let Some(finally) = &mut value.finally {
                        changed |= rewrite_block(finally, checked, validators, sources, sink)?;
                    }
                }
                Stmt::Unsafe(value) => {
                    changed |= rewrite_block(&mut value.body, checked, validators, sources, sink)?;
                }
                Stmt::Commit(value) => {
                    changed |= rewrite_block(&mut value.body, checked, validators, sources, sink)?;
                }
                // Its methods declare what they throw themselves.
                Stmt::LocalClass(class) => {
                    rewrite_class(class, checked, validators, sources, sink)?;
                }
                Stmt::MultiAssign(value) => {
                    for item in &mut value.values {
                        changed |=
                            rewrite_expression_blocks(item, checked, validators, sources, sink)?;
                    }
                    for target in &value.targets {
                        if let AssignTarget::Field(field) = target
                            && let Some(validator) =
                                matching_validators(checked, validators, field).first()
                        {
                            sink.emit(source_error(
                                sources,
                                Code::new("E0497"),
                                format!(
                                    "decorator `@{}` cannot guard a simultaneous write to `{}`",
                                    validator.decorator_name, field.name.name
                                ),
                                value.span,
                                "validation currently supports one stored-field assignment at a time",
                                Some("split the simultaneous assignment into checked single-field writes"),
                            ));
                            return Err(());
                        }
                    }
                }
                Stmt::Break(_) | Stmt::Continue(_) => {}
            }
            output.push(statement);
        }
        block.statements = output;
        let _ = (sources, sink);
        Ok(changed)
    }

    fn rewrite_statement(
        statement: &mut Stmt,
        checked: &CheckedProgram,
        validators: &[StagedGeneratedValidator],
        sources: &mut SourceMap,
        sink: &mut DiagnosticSink,
    ) -> Result<bool, ()> {
        let span = statement.span();
        let original = std::mem::replace(
            statement,
            Stmt::Block(Block {
                statements: Vec::new(),
                span,
            }),
        );
        let mut temporary = Block {
            statements: vec![original],
            span,
        };
        let changed = rewrite_block(&mut temporary, checked, validators, sources, sink)?;
        if temporary.statements.len() == 1 {
            *statement = temporary.statements.remove(0);
        } else {
            *statement = Stmt::Block(temporary);
        }
        Ok(changed)
    }

    fn rewrite_class(
        class: &mut ClassDecl,
        checked: &CheckedProgram,
        validators: &[StagedGeneratedValidator],
        sources: &mut SourceMap,
        sink: &mut DiagnosticSink,
    ) -> Result<bool, ()> {
        let mut changed = false;
        for method in &mut class.methods {
            if let Some(body) = &mut method.body
                && rewrite_block(body, checked, validators, sources, sink)?
            {
                if let Some(validator) = validators.iter().find(|validator| validator.is_on_field())
                {
                    include_throw_type(
                        &mut method.throws,
                        validator.error(),
                        validator.application_span,
                    );
                }
                changed = true;
            }
        }
        for nested in &mut class.nested {
            changed |= rewrite_class(nested, checked, validators, sources, sink)?;
        }
        Ok(changed)
    }

    let mut top_level = Block {
        statements: std::mem::take(&mut program.body),
        span: program.span,
    };
    if rewrite_block(&mut top_level, checked, validators, sources, sink).is_err() {
        return false;
    }
    program.body = top_level.statements;

    for function in &mut program.functions {
        match rewrite_block(&mut function.body, checked, validators, sources, sink) {
            Ok(true) => {
                if let Some(validator) = validators.iter().find(|validator| validator.is_on_field())
                {
                    include_throw_type(
                        &mut function.throws,
                        validator.error(),
                        validator.application_span,
                    );
                }
            }
            Ok(false) => {}
            Err(()) => return false,
        }
    }
    for class in &mut program.classes {
        if rewrite_class(class, checked, validators, sources, sink).is_err() {
            return false;
        }
    }

    let mut lambdas_valid = true;
    let _ = visit_program_lambdas_mut(program, &mut |lambda| {
        if let LambdaBody::Block(body) = lambda.body.as_mut()
            && rewrite_block(body, checked, validators, sources, sink).is_err()
        {
            lambdas_valid = false;
        }
        false
    });
    lambdas_valid
}

/// A field, however its class declares it.
struct DeclaredField<'a> {
    name: &'a str,
    ty: &'a TypeRef,
    visibility: Visibility,
    mutability: Mutability,
    is_static: bool,
    span: Span,
}

/// The fields of a class, with the ones that `construct` declares.
fn declared_fields(class: &ClassDecl) -> impl Iterator<Item = DeclaredField<'_>> {
    let written = class.fields.iter().map(|field| DeclaredField {
        name: &field.name.name,
        ty: &field.ty,
        visibility: field.visibility,
        mutability: field.mutability,
        is_static: field.is_static,
        span: field.span,
    });
    let parameters = class.constructors.iter().flat_map(|item| &item.params);
    written.chain(parameters.filter_map(|parameter| {
        let promoted = parameter.promoted?;
        Some(DeclaredField {
            name: &parameter.name.name,
            ty: &parameter.ty,
            visibility: promoted.visibility,
            mutability: promoted.mutability,
            is_static: false,
            span: parameter.span,
        })
    }))
}

fn find_field(classes: &[ClassDecl], span: Span) -> Option<DeclaredField<'_>> {
    classes.iter().find_map(|class| {
        declared_fields(class)
            .find(|field| field.span == span)
            .or_else(|| find_field(&class.nested, span))
    })
}

fn find_class_with_field_mut(classes: &mut [ClassDecl], span: Span) -> Option<&mut ClassDecl> {
    for class in classes {
        if declared_fields(class).any(|field| field.span == span) {
            return Some(class);
        }
        if let Some(nested) = find_class_with_field_mut(&mut class.nested, span) {
            return Some(nested);
        }
    }
    None
}

fn visit_program_lambdas_mut(
    program: &mut Program,
    visitor: &mut impl FnMut(&mut LambdaExpr) -> bool,
) -> bool {
    fn block(block: &mut Block, visitor: &mut impl FnMut(&mut LambdaExpr) -> bool) -> bool {
        block
            .statements
            .iter_mut()
            .any(|statement| stmt(statement, visitor))
    }

    fn assign_target(
        target: &mut AssignTarget,
        visitor: &mut impl FnMut(&mut LambdaExpr) -> bool,
    ) -> bool {
        match target {
            AssignTarget::Name(_) => false,
            AssignTarget::Field(field) => expression(&mut field.object, visitor),
            AssignTarget::Slice(slice) => {
                expression(&mut slice.receiver, visitor)
                    || [&mut slice.start, &mut slice.end, &mut slice.step]
                        .into_iter()
                        .flatten()
                        .any(|part| expression(part, visitor))
            }
            AssignTarget::Index(index) => {
                expression(&mut index.receiver, visitor) || expression(&mut index.index, visitor)
            }
        }
    }

    fn arm_body(body: &mut ArmBody, visitor: &mut impl FnMut(&mut LambdaExpr) -> bool) -> bool {
        match body {
            ArmBody::Expr(value) => expression(value, visitor),
            ArmBody::Block(value) => block(value, visitor),
        }
    }

    fn class(value: &mut ClassDecl, visitor: &mut impl FnMut(&mut LambdaExpr) -> bool) -> bool {
        for field in &mut value.fields {
            if field
                .default
                .as_mut()
                .is_some_and(|default| expression(default, visitor))
            {
                return true;
            }
        }
        for constructor in &mut value.constructors {
            if constructor.params.iter_mut().any(|parameter| {
                parameter
                    .default
                    .as_mut()
                    .is_some_and(|default| expression(default, visitor))
            }) || block(&mut constructor.body, visitor)
            {
                return true;
            }
        }
        for method in &mut value.methods {
            if method.params.iter_mut().any(|parameter| {
                parameter
                    .default
                    .as_mut()
                    .is_some_and(|default| expression(default, visitor))
            }) || method
                .body
                .as_mut()
                .is_some_and(|body| block(body, visitor))
            {
                return true;
            }
        }
        value.nested.iter_mut().any(|nested| class(nested, visitor))
    }

    fn stmt(value: &mut Stmt, visitor: &mut impl FnMut(&mut LambdaExpr) -> bool) -> bool {
        match value {
            Stmt::Let(value) => value
                .init
                .as_mut()
                .is_some_and(|init| expression(init, visitor)),
            Stmt::MultiLet(value) => value.inits.iter_mut().any(|init| expression(init, visitor)),
            Stmt::Assign(value) => {
                assign_target(&mut value.target, visitor) || expression(&mut value.value, visitor)
            }
            Stmt::MultiAssign(value) => {
                value
                    .targets
                    .iter_mut()
                    .any(|target| assign_target(target, visitor))
                    || value
                        .values
                        .iter_mut()
                        .any(|item| expression(item, visitor))
            }
            Stmt::If(value) => {
                expression(&mut value.condition, visitor)
                    || block(&mut value.then_branch, visitor)
                    || value
                        .else_branch
                        .as_mut()
                        .is_some_and(|alternative| match alternative {
                            ElseBranch::Block(block_value) => block(block_value, visitor),
                            ElseBranch::If(branch) => {
                                expression(&mut branch.condition, visitor)
                                    || block(&mut branch.then_branch, visitor)
                            }
                        })
            }
            Stmt::Loop(value) => {
                value.init.as_mut().is_some_and(|init| stmt(init, visitor))
                    || value
                        .condition
                        .as_mut()
                        .is_some_and(|condition| expression(condition, visitor))
                    || value.step.as_mut().is_some_and(|step| stmt(step, visitor))
                    || block(&mut value.body, visitor)
            }
            Stmt::ForIn(value) => {
                expression(&mut value.iterable, visitor) || block(&mut value.body, visitor)
            }
            Stmt::Return(value) => value
                .value
                .as_mut()
                .is_some_and(|item| expression(item, visitor)),
            Stmt::Expr(value) => expression(&mut value.expr, visitor),
            Stmt::Yield(value) => expression(&mut value.value, visitor),
            Stmt::Block(value) => block(value, visitor),
            Stmt::Concurrent(value) => block(&mut value.body, visitor),
            Stmt::Parallel(value) => {
                value
                    .options
                    .iter_mut()
                    .any(|(_, option)| expression(option, visitor))
                    || block(&mut value.body, visitor)
            }
            Stmt::Throw(value) => value
                .value
                .as_mut()
                .is_some_and(|item| expression(item, visitor)),
            Stmt::Try(value) => {
                block(&mut value.body, visitor)
                    || value
                        .catches
                        .iter_mut()
                        .any(|clause| block(&mut clause.body, visitor))
                    || value
                        .finally
                        .as_mut()
                        .is_some_and(|finally| block(finally, visitor))
            }
            Stmt::Unsafe(value) => block(&mut value.body, visitor),
            Stmt::Commit(value) => block(&mut value.body, visitor),
            Stmt::LocalClass(value) => class(value, visitor),
            Stmt::Break(_) | Stmt::Continue(_) => false,
        }
    }

    fn expression(value: &mut Expr, visitor: &mut impl FnMut(&mut LambdaExpr) -> bool) -> bool {
        match value {
            Expr::Unary(value) => expression(&mut value.operand, visitor),
            Expr::Binary(value) => {
                expression(&mut value.left, visitor) || expression(&mut value.right, visitor)
            }
            Expr::Call(value) => {
                expression(&mut value.callee, visitor)
                    || value
                        .args
                        .iter_mut()
                        .any(|argument| expression(&mut argument.value, visitor))
            }
            Expr::Range(value) => {
                expression(&mut value.start, visitor)
                    || expression(&mut value.end, visitor)
                    || value
                        .step
                        .as_mut()
                        .is_some_and(|step| expression(step, visitor))
            }
            Expr::Collection(value) => value.elements.iter_mut().any(|element| match element {
                CollectionElement::Scalar(item) => expression(item, visitor),
                CollectionElement::Spread(item) => expression(&mut item.expr, visitor),
            }),
            Expr::Object(value) => value.elements.iter_mut().any(|element| match element {
                ObjectLiteralElement::Field(field) => {
                    field
                        .dynamic_key
                        .as_mut()
                        .is_some_and(|key| expression(key, visitor))
                        || expression(&mut field.value, visitor)
                }
                ObjectLiteralElement::Spread(item) => expression(&mut item.expr, visitor),
            }),
            Expr::If(value) => {
                expression(&mut value.condition, visitor)
                    || block(&mut value.then_branch, visitor)
                    || value
                        .else_branch
                        .as_mut()
                        .is_some_and(|alternative| match alternative {
                            ElseBranch::Block(block_value) => block(block_value, visitor),
                            ElseBranch::If(branch) => {
                                expression(&mut branch.condition, visitor)
                                    || block(&mut branch.then_branch, visitor)
                            }
                        })
            }
            Expr::Ternary(value) => {
                expression(&mut value.condition, visitor)
                    || expression(&mut value.when_true, visitor)
                    || expression(&mut value.when_false, visitor)
            }
            Expr::Increment(value) => assign_target(&mut value.target, visitor),
            Expr::Field(value) => expression(&mut value.object, visitor),
            Expr::Index(value) => {
                expression(&mut value.receiver, visitor) || expression(&mut value.index, visitor)
            }
            Expr::Slice(value) => {
                expression(&mut value.receiver, visitor)
                    || value
                        .start
                        .as_mut()
                        .is_some_and(|part| expression(part, visitor))
                    || value
                        .end
                        .as_mut()
                        .is_some_and(|part| expression(part, visitor))
                    || value
                        .step
                        .as_mut()
                        .is_some_and(|part| expression(part, visitor))
            }
            Expr::Match(value) => {
                expression(&mut value.scrutinee, visitor)
                    || value
                        .acquisitions
                        .iter_mut()
                        .any(|item| expression(&mut item.expr, visitor))
                    || value.arms.iter_mut().any(|arm| {
                        let pattern_contains_lambda =
                            if let Pattern::Constant(item) = &mut arm.pattern {
                                expression(item, visitor)
                            } else {
                                false
                            };
                        pattern_contains_lambda || arm_body(&mut arm.body, visitor)
                    })
                    || value
                        .body
                        .as_mut()
                        .is_some_and(|body| arm_body(body, visitor))
                    || value
                        .error
                        .as_mut()
                        .is_some_and(|arm| arm_body(&mut arm.body, visitor))
            }
            Expr::Lambda(lambda) => {
                if visitor(lambda) {
                    return true;
                }
                lambda.params.iter_mut().any(|parameter| {
                    parameter
                        .default
                        .as_mut()
                        .is_some_and(|default| expression(default, visitor))
                }) || match lambda.body.as_mut() {
                    LambdaBody::Expr(body) => expression(body, visitor),
                    LambdaBody::Block(body) => block(body, visitor),
                }
            }
            Expr::Println(value) => value
                .args
                .iter_mut()
                .any(|argument| expression(argument, visitor)),
            Expr::Cast(value) => expression(&mut value.expr, visitor),
            Expr::Satisfies(value) => expression(&mut value.expr, visitor),
            Expr::Interpolated(value) => value.parts.iter_mut().any(|part| match part {
                InterpolatedPart::Expr(item) => expression(item, visitor),
                InterpolatedPart::Literal(_) => false,
            }),
            Expr::Unsafe(value) => block(&mut value.body, visitor),
            Expr::Commit(value) => block(&mut value.body, visitor),
            Expr::Parallel(value) => {
                value
                    .options
                    .iter_mut()
                    .any(|(_, option)| expression(option, visitor))
                    || block(&mut value.body, visitor)
            }
            Expr::Transfer(value) => expression(&mut value.expr, visitor),
            Expr::Tuple(value) => value
                .elements
                .iter_mut()
                .any(|item| expression(item, visitor)),
            Expr::Spawn(value) => match &mut value.body {
                SpawnBody::Expr(body) => expression(body, visitor),
                SpawnBody::Block(body) => block(body, visitor),
            },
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
            | Expr::Variant(_) => false,
        }
    }

    fn module(program: &mut Program, visitor: &mut impl FnMut(&mut LambdaExpr) -> bool) -> bool {
        for function in &mut program.functions {
            if function.params.iter_mut().any(|parameter| {
                parameter
                    .default
                    .as_mut()
                    .is_some_and(|default| expression(default, visitor))
            }) || block(&mut function.body, visitor)
            {
                return true;
            }
        }
        if program
            .classes
            .iter_mut()
            .any(|class_value| class(class_value, visitor))
            || program.contracts.iter_mut().any(|contract| {
                contract.methods.iter_mut().any(|method| {
                    method.params.iter_mut().any(|parameter| {
                        parameter
                            .default
                            .as_mut()
                            .is_some_and(|default| expression(default, visitor))
                    }) || method
                        .body
                        .as_mut()
                        .is_some_and(|body| block(body, visitor))
                })
            })
            || program
                .body
                .iter_mut()
                .any(|statement| stmt(statement, visitor))
        {
            return true;
        }
        program
            .modules
            .iter_mut()
            .any(|child| module(&mut child.body, visitor))
    }

    module(program, visitor)
}

/// The type of a field that can hold numeric rules.
fn numeric_field_type(program: &Program, span: Span) -> Option<String> {
    find_field(&program.classes, span)
        .filter(|field| {
            !field.is_static
                && field.ty.arguments.is_empty()
                && !field.ty.nullable
                && field.ty.union_with.is_empty()
                && field.ty.intersection_with.is_empty()
        })
        .map(|field| field.ty.name.clone())
}

fn parameter_validation_type(program: &mut Program, span: Span) -> Option<String> {
    fn find(params: &[Param], span: Span, has_body: bool) -> Option<String> {
        params.iter().find_map(|parameter| {
            (parameter.span == span
                && parameter.ty.arguments.is_empty()
                && !parameter.ty.nullable
                && parameter.ty.union_with.is_empty()
                && parameter.ty.intersection_with.is_empty()
                && !parameter.variadic
                && !parameter.optional
                && has_body)
                .then(|| parameter.ty.name.clone())
        })
    }
    fn in_classes(classes: &[ClassDecl], span: Span) -> Option<String> {
        for class in classes {
            for constructor in &class.constructors {
                if let Some(name) = find(&constructor.params, span, true) {
                    return Some(name);
                }
            }
            for method in &class.methods {
                if let Some(name) = find(&method.params, span, method.body.is_some()) {
                    return Some(name);
                }
            }
            if let Some(name) = in_classes(&class.nested, span) {
                return Some(name);
            }
        }
        None
    }
    program
        .functions
        .iter()
        .find_map(|function| find(&function.params, span, true))
        .or_else(|| in_classes(&program.classes, span))
        .or_else(|| {
            let mut target_type = None;
            let _ = visit_program_lambdas_mut(program, &mut |lambda| {
                target_type = find(&lambda.params, span, true);
                target_type.is_some()
            });
            target_type
        })
}

fn include_throw_type(throws: &mut Option<TypeRef>, name: &str, span: Span) {
    let Some(throws) = throws else {
        *throws = Some(TypeRef::new(name, span));
        return;
    };
    if throws.name != name && !throws.union_with.iter().any(|ty| ty.name == name) {
        throws.union_with.push(TypeRef::new(name, span));
    }
}

fn insert_parameter_validation(
    program: &mut Program,
    span: Span,
    throw_type: &str,
    generated_span: Span,
    statement: Stmt,
) -> bool {
    fn in_classes(
        classes: &mut [ClassDecl],
        span: Span,
        throw_type: &str,
        generated_span: Span,
        statement: &Stmt,
    ) -> bool {
        for class in classes {
            for constructor in &mut class.constructors {
                if constructor
                    .params
                    .iter()
                    .any(|parameter| parameter.span == span)
                {
                    include_throw_type(&mut constructor.throws, throw_type, generated_span);
                    constructor.body.statements.insert(0, statement.clone());
                    return true;
                }
            }
            for method in &mut class.methods {
                if method.params.iter().any(|parameter| parameter.span == span)
                    && let Some(body) = &mut method.body
                {
                    include_throw_type(&mut method.throws, throw_type, generated_span);
                    body.statements.insert(0, statement.clone());
                    return true;
                }
            }
            if in_classes(
                &mut class.nested,
                span,
                throw_type,
                generated_span,
                statement,
            ) {
                return true;
            }
        }
        false
    }
    for function in &mut program.functions {
        if function
            .params
            .iter()
            .any(|parameter| parameter.span == span)
        {
            include_throw_type(&mut function.throws, throw_type, generated_span);
            function.body.statements.insert(0, statement);
            return true;
        }
    }
    if in_classes(
        &mut program.classes,
        span,
        throw_type,
        generated_span,
        &statement,
    ) {
        return true;
    }
    visit_program_lambdas_mut(program, &mut |lambda| {
        if !lambda.params.iter().any(|parameter| parameter.span == span) {
            return false;
        }
        match lambda.body.as_mut() {
            LambdaBody::Block(body) => body.statements.insert(0, statement.clone()),
            LambdaBody::Expr(_) => {
                let body = std::mem::replace(
                    lambda.body.as_mut(),
                    LambdaBody::Block(Block {
                        statements: Vec::new(),
                        span: lambda.span,
                    }),
                );
                let LambdaBody::Expr(expression) = body else {
                    unreachable!("the lambda body was matched as an expression")
                };
                *lambda.body = LambdaBody::Block(Block {
                    statements: vec![
                        statement.clone(),
                        Stmt::Return(ReturnStmt {
                            value: Some(expression),
                            span: generated_span,
                        }),
                    ],
                    span: lambda.span,
                });
            }
        }
        true
    })
}

fn nonempty_field_check(field_name: &str, decorator_name: &str, span: Span) -> Stmt {
    let value_name = format!("__zirk_internal_validator_value_{field_name}");
    let field_value = Expr::Field(FieldExpr {
        object: Box::new(Expr::This(ThisExpr { span })),
        name: Ident::new(field_name, span),
        safe: false,
        access: FieldAccess::Dot,
        span,
    });
    let length = Expr::Field(FieldExpr {
        object: Box::new(Expr::Path(Ident::new(&value_name, span))),
        name: Ident::new("length", span),
        safe: false,
        access: FieldAccess::Dot,
        span,
    });
    let failure = validation_if(
        Expr::Binary(BinaryExpr {
            op: BinaryOp::Eq,
            left: Box::new(length),
            right: Box::new(Expr::Int(IntLit { value: 0, span })),
            op_span: span,
            span,
        }),
        format!("@{decorator_name} requires `{field_name}` to be non-empty"),
        span,
    );
    Stmt::Block(Block {
        statements: vec![
            Stmt::Let(LetStmt {
                mutability: Mutability::Immutable,
                pattern: Pattern::Binding(Ident::new(&value_name, span)),
                ty: Some(TypeRef::new("String", span)),
                init: Some(field_value),
                span,
            }),
            failure,
        ],
        span,
    })
}

fn string_length_field_check(
    field_name: &str,
    bound: usize,
    minimum: bool,
    decorator_name: &str,
    span: Span,
) -> Stmt {
    let value_name = format!("__zirk_internal_validator_value_{field_name}");
    let field_value = Expr::Field(FieldExpr {
        object: Box::new(Expr::This(ThisExpr { span })),
        name: Ident::new(field_name, span),
        safe: false,
        access: FieldAccess::Dot,
        span,
    });
    let length = Expr::Field(FieldExpr {
        object: Box::new(Expr::Path(Ident::new(&value_name, span))),
        name: Ident::new("length", span),
        safe: false,
        access: FieldAccess::Dot,
        span,
    });
    let operator = if minimum { BinaryOp::Lt } else { BinaryOp::Gt };
    let relation = if minimum { "at least" } else { "at most" };
    let failure = validation_if(
        Expr::Binary(BinaryExpr {
            op: operator,
            left: Box::new(length),
            right: Box::new(Expr::Int(IntLit {
                value: bound as i128,
                span,
            })),
            op_span: span,
            span,
        }),
        format!("@{decorator_name} requires `{field_name}` to have {relation} {bound} graphemes"),
        span,
    );
    Stmt::Block(Block {
        statements: vec![
            Stmt::Let(LetStmt {
                mutability: Mutability::Immutable,
                pattern: Pattern::Binding(Ident::new(&value_name, span)),
                ty: Some(TypeRef::new("String", span)),
                init: Some(field_value),
                span,
            }),
            failure,
        ],
        span,
    })
}

fn numeric_bound_matches_parameter(bound: &NumericBound, type_name: &str) -> bool {
    match bound {
        NumericBound::Integer(value) => {
            let Some(ty) = zirk_sema::Type::from_name(type_name) else {
                return false;
            };
            if ty.nullable {
                return false;
            }
            match ty.base {
                zirk_sema::Base::Int(width) => {
                    let (minimum, maximum) = width.literal_range();
                    (*value >= minimum) && (*value <= maximum)
                }
                zirk_sema::Base::Float(width) => {
                    let magnitude = value.unsigned_abs();
                    let significant_bits = u128::BITS - magnitude.leading_zeros();
                    magnitude == 0 || significant_bits <= width.mantissa_bits() + 1
                }
                zirk_sema::Base::Decimal => true,
                _ => false,
            }
        }
        NumericBound::Float { suffix, .. } => {
            let target_suffix = match type_name {
                "Float16" => "f16",
                "Float32" => "f32",
                "Float64" | "Float" => "f64",
                "Float128" => "f128",
                _ => return false,
            };
            suffix == target_suffix
        }
        NumericBound::Decimal(_) => matches!(type_name, "Decimal" | "Dec"),
    }
}

fn numeric_bound_expression(bound: &NumericBound, type_name: &str, span: Span) -> Expr {
    match bound {
        NumericBound::Integer(value) => {
            match zirk_sema::Type::from_name(type_name).map(|ty| ty.base) {
                Some(zirk_sema::Base::Int(_)) => Expr::Cast(CastExpr {
                    expr: Box::new(Expr::Int(IntLit {
                        value: *value,
                        span,
                    })),
                    target: TypeRef::new(type_name, span),
                    optional: false,
                    span,
                }),
                Some(zirk_sema::Base::Float(width)) => Expr::Float(FloatLit {
                    text: value.to_string(),
                    width: Some(
                        match width {
                            zirk_sema::FloatWidth::F16 => "f16",
                            zirk_sema::FloatWidth::F32 => "f32",
                            zirk_sema::FloatWidth::F64 => "f64",
                            zirk_sema::FloatWidth::F128 => "f128",
                        }
                        .to_owned(),
                    ),
                    span,
                }),
                Some(zirk_sema::Base::Decimal) => Expr::Cast(CastExpr {
                    expr: Box::new(Expr::Float(FloatLit {
                        text: value.to_string(),
                        width: None,
                        span,
                    })),
                    target: TypeRef::new(type_name, span),
                    optional: false,
                    span,
                }),
                _ => Expr::Int(IntLit {
                    value: *value,
                    span,
                }),
            }
        }
        NumericBound::Float { text, suffix } => Expr::Float(FloatLit {
            text: text.clone(),
            width: Some(suffix.clone()),
            span,
        }),
        NumericBound::Decimal(text) => Expr::Cast(CastExpr {
            expr: Box::new(Expr::Float(FloatLit {
                text: text.clone(),
                width: None,
                span,
            })),
            target: TypeRef::new(type_name, span),
            optional: false,
            span,
        }),
    }
}

fn numeric_bound_text(bound: &NumericBound) -> String {
    match bound {
        NumericBound::Integer(value) => value.to_string(),
        NumericBound::Float { text, .. } | NumericBound::Decimal(text) => text.clone(),
    }
}

/// Throws when the value called `value_name` is outside `bound`. The message
/// calls it `shown_name`.
fn numeric_check(
    value_name: &str,
    shown_name: &str,
    type_name: &str,
    bound: &NumericBound,
    minimum: bool,
    decorator_name: &str,
    span: Span,
) -> Stmt {
    let relation = if minimum { "at least" } else { "at most" };
    let shown = numeric_bound_text(bound);
    validation_if(
        Expr::Binary(BinaryExpr {
            op: if minimum { BinaryOp::Lt } else { BinaryOp::Gt },
            left: Box::new(Expr::Path(Ident::new(value_name, span))),
            right: Box::new(numeric_bound_expression(bound, type_name, span)),
            op_span: span,
            span,
        }),
        format!("@{decorator_name} requires `{shown_name}` to be {relation} {shown}"),
        span,
    )
}

fn numeric_field_check(
    field_name: &str,
    type_name: &str,
    bound: &NumericBound,
    minimum: bool,
    decorator_name: &str,
    span: Span,
) -> Stmt {
    let value_name = format!("__zirk_internal_validator_value_{field_name}");
    let field_value = Expr::Field(FieldExpr {
        object: Box::new(Expr::This(ThisExpr { span })),
        name: Ident::new(field_name, span),
        safe: false,
        access: FieldAccess::Dot,
        span,
    });
    Stmt::Block(Block {
        statements: vec![
            Stmt::Let(LetStmt {
                mutability: Mutability::Immutable,
                pattern: Pattern::Binding(Ident::new(&value_name, span)),
                ty: Some(TypeRef::new(type_name, span)),
                init: Some(field_value),
                span,
            }),
            numeric_check(
                &value_name,
                field_name,
                type_name,
                bound,
                minimum,
                decorator_name,
                span,
            ),
        ],
        span,
    })
}

fn validation_if(condition: Expr, message: String, span: Span) -> Stmt {
    let thrown = Expr::Call(CallExpr {
        callee: Box::new(Expr::Path(Ident::new("InvalidArgumentError", span))),
        type_args: Vec::new(),
        args: vec![Arg::positional(Expr::Str(StrLit {
            value: message,
            span,
        }))],
        span,
    });
    Stmt::If(IfStmt {
        condition,
        then_branch: Block {
            statements: vec![Stmt::Throw(ThrowStmt {
                value: Some(thrown),
                span,
            })],
            span,
        },
        else_branch: None,
        span,
    })
}

fn insert_validation_before_returns_and_at_end(block: &mut Block, statement: Stmt) {
    fn visit_if(branch: &mut IfStmt, statement: &Stmt) {
        visit(&mut branch.then_branch, statement, false);
        if let Some(else_branch) = &mut branch.else_branch {
            match else_branch {
                ElseBranch::Block(nested) => visit(nested, statement, false),
                ElseBranch::If(nested) => visit_if(nested, statement),
            }
        }
    }

    fn visit(block: &mut Block, statement: &Stmt, append_at_end: bool) {
        let mut updated = Vec::with_capacity(block.statements.len() + 1);
        for mut current in std::mem::take(&mut block.statements) {
            if matches!(current, Stmt::Return(_)) {
                updated.push(statement.clone());
            }
            match &mut current {
                Stmt::Block(nested) => visit(nested, statement, false),
                Stmt::If(branch) => visit_if(branch, statement),
                Stmt::Loop(loop_statement) => visit(&mut loop_statement.body, statement, false),
                Stmt::ForIn(loop_statement) => visit(&mut loop_statement.body, statement, false),
                Stmt::Try(try_statement) => {
                    visit(&mut try_statement.body, statement, false);
                    for clause in &mut try_statement.catches {
                        visit(&mut clause.body, statement, false);
                    }
                    if let Some(finally) = &mut try_statement.finally {
                        visit(finally, statement, false);
                    }
                }
                Stmt::Concurrent(value) => visit(&mut value.body, statement, false),
                Stmt::Parallel(value) => visit(&mut value.body, statement, false),
                Stmt::Unsafe(value) => visit(&mut value.body, statement, false),
                Stmt::Commit(value) => visit(&mut value.body, statement, false),
                _ => {}
            }
            updated.push(current);
        }
        if append_at_end {
            updated.push(statement.clone());
        }
        block.statements = updated;
    }
    visit(block, &statement, true);
}

#[allow(clippy::too_many_arguments)] // Return rewriting shares one target and wrapper validation context.
fn rewrite_target_returns(
    block: &mut Block,
    wrappers: &[StagedGeneratedWrapper],
    is_void: bool,
    result_name: &str,
    target_name: &str,
    sources: &SourceMap,
    sink: &mut DiagnosticSink,
    valid: &mut bool,
) {
    fn make_after_body(
        wrapper: &StagedGeneratedWrapper,
        value_name: Option<&str>,
        result_name: &str,
        target_name: &str,
        sources: &SourceMap,
        sink: &mut DiagnosticSink,
        valid: &mut bool,
    ) -> Block {
        let mut block = wrapper_arm_block(&wrapper.arm);
        replace_target_name_in_block(
            &mut block,
            &wrapper.target_binding,
            target_name,
            Some(&wrapper.parameter_renames),
        );
        if let Some(value_name) = value_name {
            let result_pattern = wrapper.arm.bindings.first();
            if let Some(Pattern::Binding(binding)) = result_pattern {
                block.statements.insert(
                    0,
                    Stmt::Let(LetStmt {
                        mutability: Mutability::Immutable,
                        pattern: Pattern::Binding(binding.clone()),
                        ty: None,
                        init: Some(Expr::Path(Ident::new(value_name, wrapper.arm.span))),
                        span: wrapper.arm.span,
                    }),
                );
            }
        }
        if wrapper.arm.bindings.len() == 2
            && let Some(Pattern::Binding(transform)) = wrapper.arm.bindings.get(1)
            && value_name.is_some()
            && !rewrite_after_transform_calls(&mut block, &transform.name, result_name)
        {
            *valid = false;
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` uses its `After` transform outside a direct statement call",
                    wrapper.decorator_name
                ),
                transform.span,
                "the one-shot transform is materialized as assignment to the invocation result",
                Some("write `transform(value);` as a direct statement in the `After` arm"),
            ));
        }
        let mut scoped = Vec::new();
        append_runtime_wrapper_body(&mut scoped, block, wrapper);
        Block {
            statements: scoped,
            span: wrapper.arm.span,
        }
    }

    #[allow(clippy::too_many_arguments)] // Recursive rewriting shares the same validation and diagnostic state.
    fn wrap_return(
        statement: ReturnStmt,
        wrappers: &[StagedGeneratedWrapper],
        is_void: bool,
        result_name: &str,
        target_name: &str,
        sources: &SourceMap,
        sink: &mut DiagnosticSink,
        valid: &mut bool,
    ) -> Vec<Stmt> {
        if wrappers.is_empty() {
            return vec![Stmt::Return(statement)];
        }
        let mut output = Vec::new();
        let result = statement.value;
        let value_name = if !is_void {
            if let Some(result) = result {
                output.push(Stmt::Let(LetStmt {
                    mutability: Mutability::Mutable,
                    pattern: Pattern::Binding(Ident::new(result_name, statement.span)),
                    ty: None,
                    init: Some(result),
                    span: statement.span,
                }));
                Some(result_name)
            } else {
                None
            }
        } else {
            None
        };
        for wrapper in wrappers {
            let after = make_after_body(
                wrapper,
                value_name,
                result_name,
                target_name,
                sources,
                sink,
                valid,
            );
            output.push(Stmt::Block(after));
        }
        output.push(Stmt::Return(ReturnStmt {
            value: value_name.map(|name| Expr::Path(Ident::new(name, statement.span))),
            span: statement.span,
        }));
        output
    }

    #[allow(clippy::too_many_arguments)] // Recursive rewriting shares the same validation and diagnostic state.
    fn visit_block(
        block: &mut Block,
        wrappers: &[StagedGeneratedWrapper],
        is_void: bool,
        result_name: &str,
        target_name: &str,
        sources: &SourceMap,
        sink: &mut DiagnosticSink,
        valid: &mut bool,
    ) {
        let mut rewritten = Vec::with_capacity(block.statements.len());
        for mut statement in std::mem::take(&mut block.statements) {
            match &mut statement {
                Stmt::Return(value) => {
                    rewritten.extend(wrap_return(
                        std::mem::replace(
                            value,
                            ReturnStmt {
                                value: None,
                                span: block.span,
                            },
                        ),
                        wrappers,
                        is_void,
                        result_name,
                        target_name,
                        sources,
                        sink,
                        valid,
                    ));
                    continue;
                }
                Stmt::Block(nested) => visit_block(
                    nested,
                    wrappers,
                    is_void,
                    result_name,
                    target_name,
                    sources,
                    sink,
                    valid,
                ),
                Stmt::If(branch) => {
                    visit_block(
                        &mut branch.then_branch,
                        wrappers,
                        is_void,
                        result_name,
                        target_name,
                        sources,
                        sink,
                        valid,
                    );
                    if let Some(alternative) = &mut branch.else_branch {
                        match alternative {
                            ElseBranch::Block(block) => visit_block(
                                block,
                                wrappers,
                                is_void,
                                result_name,
                                target_name,
                                sources,
                                sink,
                                valid,
                            ),
                            ElseBranch::If(branch) => visit_block(
                                &mut branch.then_branch,
                                wrappers,
                                is_void,
                                result_name,
                                target_name,
                                sources,
                                sink,
                                valid,
                            ),
                        }
                    }
                }
                Stmt::Loop(loop_statement) => visit_block(
                    &mut loop_statement.body,
                    wrappers,
                    is_void,
                    result_name,
                    target_name,
                    sources,
                    sink,
                    valid,
                ),
                Stmt::ForIn(loop_statement) => visit_block(
                    &mut loop_statement.body,
                    wrappers,
                    is_void,
                    result_name,
                    target_name,
                    sources,
                    sink,
                    valid,
                ),
                Stmt::Try(try_statement) => {
                    visit_block(
                        &mut try_statement.body,
                        wrappers,
                        is_void,
                        result_name,
                        target_name,
                        sources,
                        sink,
                        valid,
                    );
                    for clause in &mut try_statement.catches {
                        visit_block(
                            &mut clause.body,
                            wrappers,
                            is_void,
                            result_name,
                            target_name,
                            sources,
                            sink,
                            valid,
                        );
                    }
                    if let Some(finally) = &mut try_statement.finally {
                        visit_block(
                            finally,
                            wrappers,
                            is_void,
                            result_name,
                            target_name,
                            sources,
                            sink,
                            valid,
                        );
                    }
                }
                Stmt::Concurrent(value) => visit_block(
                    &mut value.body,
                    wrappers,
                    is_void,
                    result_name,
                    target_name,
                    sources,
                    sink,
                    valid,
                ),
                Stmt::Parallel(value) => visit_block(
                    &mut value.body,
                    wrappers,
                    is_void,
                    result_name,
                    target_name,
                    sources,
                    sink,
                    valid,
                ),
                Stmt::Unsafe(value) => visit_block(
                    &mut value.body,
                    wrappers,
                    is_void,
                    result_name,
                    target_name,
                    sources,
                    sink,
                    valid,
                ),
                Stmt::Commit(value) => visit_block(
                    &mut value.body,
                    wrappers,
                    is_void,
                    result_name,
                    target_name,
                    sources,
                    sink,
                    valid,
                ),
                _ => {}
            }
            rewritten.push(statement);
        }
        block.statements = rewritten;
    }

    visit_block(
        block,
        wrappers,
        is_void,
        result_name,
        target_name,
        sources,
        sink,
        valid,
    );
}

fn rewrite_after_transform_calls(
    block: &mut Block,
    transform_name: &str,
    result_name: &str,
) -> bool {
    let mut valid = true;
    let mut statements = Vec::with_capacity(block.statements.len());
    for mut statement in std::mem::take(&mut block.statements) {
        match &mut statement {
            Stmt::Expr(expression)
                if matches!(expression.expr, Expr::Call(ref call)
                    if matches!(call.callee.as_ref(), Expr::Path(name) if name.name == transform_name)) =>
            {
                let Expr::Call(call) = &mut expression.expr else {
                    unreachable!()
                };
                if call.args.len() != 1 || call.args[0].name.is_some() || call.args[0].is_spread {
                    valid = false;
                } else {
                    let span = call.span;
                    let value = call.args.pop().expect("the one argument was checked").value;
                    statement = Stmt::Assign(AssignStmt {
                        target: AssignTarget::Name(Ident::new(result_name, span)),
                        value,
                        span,
                    });
                }
            }
            Stmt::Block(nested) => {
                valid &= rewrite_after_transform_calls(nested, transform_name, result_name)
            }
            Stmt::If(branch) => {
                valid &= rewrite_after_transform_calls(
                    &mut branch.then_branch,
                    transform_name,
                    result_name,
                );
                if let Some(alternative) = &mut branch.else_branch {
                    match alternative {
                        ElseBranch::Block(block) => {
                            valid &=
                                rewrite_after_transform_calls(block, transform_name, result_name)
                        }
                        ElseBranch::If(branch) => {
                            valid &= rewrite_after_transform_calls(
                                &mut branch.then_branch,
                                transform_name,
                                result_name,
                            )
                        }
                    }
                }
            }
            _ => {}
        }
        statements.push(statement);
    }
    block.statements = statements;
    valid
}

fn replace_target_name_in_block(
    root_block: &mut Block,
    target_binding: &str,
    target_name: &str,
    parameter_renames: Option<&HashMap<String, String>>,
) {
    let none = HashMap::new();
    wrapper_body::substitute(
        root_block,
        target_binding,
        target_name,
        parameter_renames.unwrap_or(&none),
    );
}

fn apply_staged_generated_members(
    sources: &SourceMap,
    program: &mut Program,
    resolved: &CheckedProgram,
    staged: Vec<StagedGeneratedMember>,
    staged_methods: Vec<StagedGeneratedMethod>,
    staged_contracts: Vec<StagedGeneratedContract>,
    sink: &mut DiagnosticSink,
) -> bool {
    let mut valid = true;
    let mut staged_names: HashMap<_, usize> = HashMap::new();
    for (index, generated) in staged.iter().enumerate() {
        let Some(class) = find_class_at_span(program, generated.target_span) else {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` lost class target `{}` before generated members were staged",
                    generated.decorator_name, generated.target_name
                ),
                generated.application_span,
                "a staged member must still name its original class declaration",
                Some("refresh the target snapshot and rerun expansion"),
            ));
            valid = false;
            continue;
        };
        let name = &generated.member.name.name;
        let key = (
            generated.target_span.file.0,
            generated.target_span.start,
            name.clone(),
        );
        let exists = class.fields.iter().any(|field| field.name.name == *name)
            || class.methods.iter().any(|method| method.name.name == *name)
            || resolved.classes.iter().any(|resolved_class| {
                resolved_class.span == class.name.span
                    && (resolved_class
                        .fields
                        .iter()
                        .any(|field| field.name == *name)
                        || resolved_class
                            .methods
                            .iter()
                            .any(|method| method.name == *name))
            });
        if exists {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` generated public member `{name}` that conflicts on class `{}`",
                    generated.decorator_name, generated.target_name
                ),
                generated.member.span,
                "generated public names cannot replace a user declaration, inherited member, or method",
                Some("choose a distinct public member name"),
            ));
            valid = false;
        } else if let Some(previous_index) = staged_names.get(&key).copied() {
            let previous = &staged[previous_index];
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` generated public member `{name}` that conflicts on class `{}`",
                    previous.decorator_name, previous.target_name
                ),
                previous.member.span,
                &format!(
                    "a second application from `@{}` also generates `{name}` at {}:{}",
                    generated.decorator_name,
                    generated.application_span.file.0,
                    generated.application_span.start
                ),
                Some("give each generated declaration a unique public name"),
            ));
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` generated public member `{name}` that conflicts on class `{}`",
                    generated.decorator_name, generated.target_name
                ),
                generated.member.span,
                &format!(
                    "an earlier application from `@{}` also generates `{name}` at {}:{}",
                    previous.decorator_name,
                    previous.application_span.file.0,
                    previous.application_span.start
                ),
                Some("give each generated declaration a unique public name"),
            ));
            valid = false;
        } else {
            staged_names.insert(key, index);
        }
    }
    for (index, generated) in staged_methods.iter().enumerate() {
        let Some(class) = find_class_at_span(program, generated.target_span) else {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` lost class target `{}` before generated methods were staged",
                    generated.decorator_name, generated.target_name
                ),
                generated.application_span,
                "a staged method must still name its original class declaration",
                Some("refresh the target snapshot and rerun expansion"),
            ));
            valid = false;
            continue;
        };
        let name = &generated.name;
        let exists = class.fields.iter().any(|field| field.name.name == *name)
            || class.methods.iter().any(|method| method.name.name == *name)
            || resolved.classes.iter().any(|resolved_class| {
                resolved_class.span == class.name.span
                    && (resolved_class
                        .fields
                        .iter()
                        .any(|field| field.name == *name)
                        || resolved_class
                            .methods
                            .iter()
                            .any(|method| method.name == *name))
            })
            || staged.iter().any(|member| {
                member.target_span == generated.target_span && member.member.name.name == *name
            });
        if exists
            || staged_methods[..index]
                .iter()
                .any(|prior| prior.target_span == generated.target_span && prior.name == *name)
        {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` generated public method `{name}` that conflicts on class `{}`",
                    generated.decorator_name, generated.target_name
                ),
                generated.intrinsic_span,
                "generated public names cannot replace or duplicate a user or generated declaration",
                Some("choose a distinct public method name"),
            ));
            valid = false;
        }
        let helper = program
            .functions
            .iter()
            .find(|function| function.name.name == generated.helper_name);
        if helper.is_none() {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` cannot generate method `{name}` because helper function `{}` does not exist",
                    generated.decorator_name, generated.helper_name
                ),
                generated.intrinsic_span,
                "`MethodDescriptor.function_name` must name one declared top-level function",
                Some("declare the helper function before compiling the decorated class"),
            ));
            valid = false;
        } else if helper.is_some_and(|helper| {
            !helper.decorators.is_empty()
                || helper
                    .params
                    .iter()
                    .any(|parameter| !parameter.decorators.is_empty())
        }) {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` cannot copy decorated helper `{}` into method `{name}`",
                    generated.decorator_name, generated.helper_name
                ),
                generated.intrinsic_span,
                "copying a helper body must not bypass wrapper or parameter decorator semantics",
                Some("use an undecorated top-level helper for the generated method body"),
            ));
            valid = false;
        }
    }
    let mut staged_contract_names: HashMap<_, usize> = HashMap::new();
    for (index, generated) in staged_contracts.iter().enumerate() {
        let Some(class) = find_class_at_span(program, generated.target_span) else {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` lost class target `{}` before contracts were staged",
                    generated.decorator_name, generated.target_name
                ),
                generated.application_span,
                "a staged contract must still name its original class declaration",
                Some("refresh the target snapshot and rerun expansion"),
            ));
            valid = false;
            continue;
        };
        let name = &generated.contract.name;
        let key = (
            generated.target_span.file.0,
            generated.target_span.start,
            name.clone(),
        );
        if class
            .implements
            .iter()
            .any(|implemented| implemented.name == *name)
        {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` adds contract `{name}` to `{}` more than once",
                    generated.decorator_name, generated.target_name
                ),
                generated.contract.span,
                "the class already declares this contract",
                Some("remove the duplicate contract operation"),
            ));
            valid = false;
        } else if let Some(previous_index) = staged_contract_names.get(&key).copied() {
            let previous = &staged_contracts[previous_index];
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` generated duplicate contract `{name}` for `{}`",
                    previous.decorator_name, previous.target_name
                ),
                previous.contract.span,
                &format!(
                    "another application from `@{}` adds the same contract at {}:{}",
                    generated.decorator_name,
                    generated.application_span.file.0,
                    generated.application_span.start
                ),
                Some("stage each compatible contract once"),
            ));
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` generated duplicate contract `{name}` for `{}`",
                    generated.decorator_name, generated.target_name
                ),
                generated.contract.span,
                &format!(
                    "an earlier application from `@{}` adds the same contract at {}:{}",
                    previous.decorator_name,
                    previous.application_span.file.0,
                    previous.application_span.start
                ),
                Some("stage each compatible contract once"),
            ));
            valid = false;
        } else {
            staged_contract_names.insert(key, index);
        }
    }
    if !valid {
        return false;
    }
    for generated in staged_contracts {
        let Some(class) = find_class_at_span_mut(program, generated.target_span) else {
            return false;
        };
        class.implements.push(generated.contract);
    }
    for generated in staged {
        let Some(class) = find_class_at_span_mut(program, generated.target_span) else {
            return false;
        };
        class.fields.push(generated.member);
    }
    let mut methods = Vec::with_capacity(staged_methods.len());
    for generated in &staged_methods {
        let Some(helper) = program
            .functions
            .iter()
            .find(|function| function.name.name == generated.helper_name)
        else {
            return false;
        };
        methods.push(generated_method_from_helper(generated, helper));
    }
    for (generated, method) in staged_methods.into_iter().zip(methods) {
        let Some(class) = find_class_at_span_mut(program, generated.target_span) else {
            return false;
        };
        class.methods.push(method);
    }
    true
}

fn generated_method_from_helper(generated: &StagedGeneratedMethod, helper: &FnDecl) -> MethodDecl {
    MethodDecl {
        name: Ident::new(&generated.name, generated.intrinsic_span),
        decorators: Vec::new(),
        type_params: helper.type_params.clone(),
        is_override: false,
        is_final: false,
        is_static: false,
        params: helper
            .params
            .iter()
            .cloned()
            .map(|mut parameter| {
                parameter.decorators.clear();
                parameter
            })
            .collect(),
        return_type: helper.return_type.clone(),
        throws: helper.throws.clone(),
        body: Some(helper.body.clone()),
        visibility: generated.visibility,
        is_abstract: false,
        span: generated.intrinsic_span,
    }
}

#[allow(clippy::too_many_arguments)] // Expansion state is shared across bounded transactional rounds.
fn apply_staged_generated_applications(
    sources: &SourceMap,
    program: &mut Program,
    staged: Vec<StagedDecoratorApplication>,
    generated_application_shapes: &mut HashSet<String>,
    generated_application_trace: &mut Vec<String>,
    origins: &mut Vec<ExpansionOrigin>,
    expansion_round: u32,
    sink: &mut DiagnosticSink,
) -> bool {
    for generated in staged {
        let shape = format!(
            "{}:{}:{}:{}:{}:{}:{}:{}",
            generated.source_decorator_name,
            generated.decorator_name,
            generated.target_name,
            generated.target_span.file.0,
            generated.target_span.start,
            generated.application_span.file.0,
            generated.application_span.start,
            generated.intrinsic_span.start,
        );
        if !generated_application_shapes.insert(shape) {
            let trace = generated_application_trace
                .iter()
                .cloned()
                .chain(std::iter::once(format!(
                    "@{} on class `{}`",
                    generated.decorator_name, generated.target_name
                )))
                .collect::<Vec<_>>()
                .join(" -> ");
            sink.emit(source_error(
                sources,
                Code::new("ZCT010"),
                format!(
                    "generated decorator application cycle repeats `@{} -> @{}` on class `{}`; expansion trace: {trace}",
                    generated.source_decorator_name, generated.decorator_name, generated.target_name
                ),
                generated.intrinsic_span,
                "the same generated application structure has already appeared in this expansion chain",
                Some("break the recursive builder path or generate a distinct finite target"),
            ));
            return false;
        }
        generated_application_trace.push(format!(
            "@{} -> @{} on class `{}`",
            generated.source_decorator_name, generated.decorator_name, generated.target_name
        ));
        let decorator_declaration_span = program
            .decorator_declarations
            .iter()
            .find(|declaration| declaration.name.name == generated.decorator_name)
            .map_or(generated.intrinsic_span, |declaration| declaration.span);
        register_expansion_origin(
            sources,
            origins,
            generated.intrinsic_span,
            generated.application_span,
            &generated.decorator_name,
            decorator_declaration_span,
            DecoratorTargetKind::Class,
            &generated.target_name,
            generated.target_span,
            "GeneratedApplication",
            "builder.apply_to_target",
            expansion_round,
            format!(
                "`@{}` generated `@{}` on class `{}`",
                generated.source_decorator_name, generated.decorator_name, generated.target_name
            ),
        );
        let Some(class) = find_class_at_span_mut(program, generated.target_span) else {
            sink.emit(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{}` lost class target `{}` before its generated application was staged",
                    generated.source_decorator_name, generated.target_name
                ),
                generated.intrinsic_span,
                "a generated application must still name its original class declaration",
                None,
            ));
            return false;
        };
        class.decorators.push(DecoratorApplication {
            name: Ident::new(&generated.decorator_name, generated.intrinsic_span),
            arguments: Vec::new(),
            span: generated.intrinsic_span,
        });
        program
            .decorator_syntax_spans
            .push(generated.intrinsic_span);
    }
    true
}

fn clear_program_decorator_applications(program: &mut Program) {
    program.decorator_syntax_spans.clear();
    for class in &mut program.classes {
        erase_class_decorators(class);
    }
    for contract in &mut program.contracts {
        for property in &mut contract.properties {
            property.decorators.clear();
            if let Some(default) = &mut property.default {
                erase_expr(default);
            }
        }
        for method in &mut contract.methods {
            erase_method_decorators(method);
        }
    }
    for function in &mut program.functions {
        function.decorators.clear();
        erase_parameters(&mut function.params);
        erase_block(&mut function.body);
    }
    for module in &mut program.modules {
        clear_program_decorator_applications(&mut module.body);
    }
    for statement in &mut program.body {
        erase_statement(statement);
    }
}

fn merge_resolved_decorator_applications(
    destination: &mut CheckedProgram,
    source: &CheckedProgram,
) {
    destination
        .decorator_applications
        .extend(source.decorator_applications.iter().cloned());
    destination
        .decorator_application_groups
        .extend(source.decorator_application_groups.iter().cloned());
}

#[allow(clippy::too_many_arguments)] // This staging boundary needs every output collection to remain transaction-local.
fn compile_time_execution_diagnostic(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    phase: &str,
    fallback_span: Span,
    target_span: Span,
    application_span: Span,
    target_metadata: CompileTimeInput,
    execution: CompileTimeExecution,
    reports: &mut Vec<TargetReport>,
    staged_members: &mut Vec<StagedGeneratedMember>,
    staged_methods: &mut Vec<StagedGeneratedMethod>,
    staged_contracts: &mut Vec<StagedGeneratedContract>,
    staged_registry_entries: &mut Vec<StagedRegistryEntry>,
    staged_field_initializers: &mut Vec<field_initializers::StagedFieldInitializer>,
    staged_framework_metadata: &mut Vec<TargetMetadataEmission>,
    staged_applications: &mut Vec<StagedDecoratorApplication>,
    staged_validators: &mut Vec<StagedGeneratedValidator>,
    staged_data_options: &mut Vec<data_options::StagedDataOption>,
    staged_attachments: &mut Vec<program_blocks::StagedAttachment>,
) -> Option<Diagnostic> {
    if let Some(diagnostic) = compile_time_result_diagnostic(
        sources,
        decorator_name,
        target_name,
        target_kind,
        phase,
        fallback_span,
        execution.result,
    ) {
        return Some(diagnostic);
    }

    for intrinsic in execution.intrinsics {
        if intrinsic.operation.starts_with("builder.")
            || intrinsic.operation.starts_with("wrapper.")
        {
            if intrinsic.operation == "builder.add_method" {
                match decode_generated_method(
                    sources,
                    decorator_name,
                    target_name,
                    target_kind,
                    target_span,
                    application_span,
                    &intrinsic,
                ) {
                    Ok(method) => {
                        staged_methods.push(method);
                        continue;
                    }
                    Err(diagnostic) => return Some(diagnostic),
                }
            }
            if intrinsic.operation == "builder.add_member" {
                match decode_generated_member(
                    sources,
                    decorator_name,
                    target_name,
                    target_kind,
                    target_span,
                    application_span,
                    &intrinsic,
                ) {
                    Ok(member) => {
                        staged_members.push(member);
                        continue;
                    }
                    Err(diagnostic) => return Some(diagnostic),
                }
            }
            if intrinsic.operation == "builder.add_contract" {
                match decode_generated_contract(
                    sources,
                    decorator_name,
                    target_name,
                    target_kind,
                    target_span,
                    application_span,
                    &intrinsic,
                ) {
                    Ok(contract) => {
                        staged_contracts.push(contract);
                        continue;
                    }
                    Err(diagnostic) => return Some(diagnostic),
                }
            }
            if intrinsic.operation == "builder.add_descriptor" {
                match decode_generated_descriptor(
                    sources,
                    decorator_name,
                    target_name,
                    target_kind,
                    target_span,
                    application_span,
                    &intrinsic,
                ) {
                    Ok(descriptor) => {
                        staged_members.push(descriptor);
                        continue;
                    }
                    Err(diagnostic) => return Some(diagnostic),
                }
            }
            if intrinsic.operation == "builder.add_registry_entry" {
                match decode_registry_entry(
                    sources,
                    decorator_name,
                    target_name,
                    target_kind,
                    target_span,
                    application_span,
                    &intrinsic,
                ) {
                    Ok(entry) => {
                        staged_registry_entries.push(entry);
                        continue;
                    }
                    Err(diagnostic) => return Some(diagnostic),
                }
            }
            if intrinsic.operation == "builder.initialize_field" {
                match field_initializers::decode(
                    sources,
                    decorator_name,
                    target_name,
                    target_kind,
                    target_span,
                    application_span,
                    &intrinsic,
                ) {
                    Ok(initializer) => {
                        staged_field_initializers.push(initializer);
                        continue;
                    }
                    Err(diagnostic) => return Some(diagnostic),
                }
            }
            if intrinsic.operation == "builder.emit_metadata" {
                match decode_framework_metadata_emission(
                    sources,
                    decorator_name,
                    target_name,
                    target_kind,
                    target_span,
                    application_span,
                    target_metadata.clone(),
                    &intrinsic,
                ) {
                    Ok(emission) => {
                        staged_framework_metadata.push(emission);
                        continue;
                    }
                    Err(diagnostic) => return Some(diagnostic),
                }
            }
            if intrinsic.operation == "builder.apply_to_target" {
                match decode_generated_application(
                    sources,
                    decorator_name,
                    target_name,
                    target_kind,
                    phase,
                    target_span,
                    application_span,
                    &intrinsic,
                ) {
                    Ok(application) => {
                        staged_applications.push(application);
                        continue;
                    }
                    Err(diagnostic) => return Some(diagnostic),
                }
            }
            if matches!(
                intrinsic.operation.as_str(),
                "builder.require_nonempty"
                    | "builder.require_min_length"
                    | "builder.require_max_length"
                    | "builder.require_at_least"
                    | "builder.require_at_most"
                    | "builder.require_that"
                    | "builder.validate_with"
            ) {
                match decode_generated_validator(
                    sources,
                    decorator_name,
                    target_name,
                    target_kind,
                    target_span,
                    application_span,
                    phase,
                    &intrinsic,
                ) {
                    Ok(validator) => {
                        staged_validators.push(validator);
                        continue;
                    }
                    Err(diagnostic) => return Some(diagnostic),
                }
            }
            if intrinsic.operation == "builder.data_option" {
                match data_options::decode(
                    sources,
                    decorator_name,
                    target_name,
                    target_kind,
                    target_span,
                    application_span,
                    &intrinsic,
                ) {
                    Ok(option) => {
                        staged_data_options.push(option);
                        continue;
                    }
                    Err(diagnostic) => return Some(diagnostic),
                }
            }
            let operation = if intrinsic.operation.starts_with("wrapper.") {
                "wrapper composition"
            } else {
                "typed builder operation"
            };
            return Some(source_error(
                sources,
                Code::new("E0497"),
                format!(
                    "decorator `@{decorator_name}` cannot commit {operation} during {phase} for {} `{target_name}`",
                    decorator_target_name(target_kind)
                ),
                intrinsic.span,
                "the compile-time operation was captured, but this coordinator does not yet materialize its typed delta",
                Some("no generated output is committed until the typed delta is validated"),
            ));
        }
        if intrinsic.operation == "target.attach" {
            match program_blocks::decode(
                sources,
                decorator_name,
                target_kind,
                target_span,
                application_span,
                &intrinsic,
            ) {
                Ok(attachment) => {
                    staged_attachments.push(attachment);
                    continue;
                }
                Err(diagnostic) => return Some(diagnostic),
            }
        }
        let (severity, code) = match intrinsic.operation.as_str() {
            "target.error" => (Severity::Error, "E0498"),
            "target.warning" => (Severity::Warning, "W0498"),
            "target.note" => (Severity::Note, "N0498"),
            _ => {
                return Some(source_error(
                    sources,
                    Code::new("ZCT005"),
                    format!(
                        "compile-time decorator `@{decorator_name}` emitted an unknown intrinsic `{}`",
                        intrinsic.operation
                    ),
                    intrinsic.span,
                    "only compiler-defined decorator diagnostics are available during expansion",
                    Some("use target.error, target.warning, or target.note"),
                ));
            }
        };
        let [CompileTimeInput::String(message)] = intrinsic.arguments.as_slice() else {
            return Some(source_error(
                sources,
                Code::new("ZCT005"),
                format!(
                    "compile-time decorator `@{decorator_name}` emitted an invalid `{}` diagnostic",
                    intrinsic.operation
                ),
                intrinsic.span,
                "diagnostic intrinsics require one detached String argument",
                Some("pass one string expression to the diagnostic intrinsic"),
            ));
        };
        reports.push((
            severity,
            Code::new(code),
            format!(
                "decorator `@{decorator_name}` reports for {} `{target_name}`: {message}",
                decorator_target_name(target_kind)
            ),
            if severity == Severity::Error {
                application_span
            } else {
                intrinsic.span
            },
        ));
    }
    None
}

fn is_cancelled(cancellation: &Option<Arc<AtomicBool>>) -> bool {
    cancellation
        .as_ref()
        .is_some_and(|token| token.load(Ordering::Relaxed))
}

fn expansion_limit_diagnostic(
    sources: &SourceMap,
    decorator_name: &str,
    target_name: &str,
    target_kind: DecoratorTargetKind,
    phase: &str,
    span: Span,
    failure: ExpansionLimitFailure,
) -> Diagnostic {
    let (category, limit) = match failure {
        ExpansionLimitFailure::Rounds { limit } => ("expansion rounds", limit),
        ExpansionLimitFailure::GeneratedNodes { limit } => ("generated nodes", limit),
        ExpansionLimitFailure::GeneratedBytes { limit } => ("generated bytes", limit),
    };
    source_error(
        sources,
        Code::new("ZCT009"),
        format!(
            "compile-time decorator `@{decorator_name}` exceeded the {category} limit of {limit} during {phase} for {} `{target_name}`",
            decorator_target_name(target_kind)
        ),
        span,
        "generated output is measured deterministically before it is staged for semantic rechecking",
        Some(
            "reduce generated output or split the declarations across smaller decorator applications",
        ),
    )
}

fn source_error(
    sources: &SourceMap,
    code: Code,
    message: String,
    span: Span,
    cause: &str,
    help: Option<&str>,
) -> Diagnostic {
    let mut diagnostic = Diagnostic::error(code, message)
        .at(sources.location(span))
        .with_snippet(sources.file(span.file).snippet(span))
        .with_cause(cause);
    if let Some(help) = help {
        diagnostic = diagnostic.with_help(help);
    }
    diagnostic
}

fn located_diagnostic(
    sources: &SourceMap,
    severity: Severity,
    code: Code,
    message: String,
    span: Span,
) -> Diagnostic {
    Diagnostic::new(severity, code, message)
        .at(sources.location(span))
        .with_snippet(sources.file(span.file).snippet(span))
}

type TargetReport = (Severity, Code, String, Span);

/// What an `Inspect` phase reports, when it can be told without running the
/// decorator.
fn phase_reports(
    sources: &SourceMap,
    program: &Program,
    declaration: &zirk_ast::DecoratorDecl,
    target: &DecoratorTargetBlock,
    group: &zirk_sema::DecoratorApplicationGroup,
    phase: &str,
) -> Result<Vec<TargetReport>, &'static str> {
    if phase != "Inspect"
        || target_block_uses_builder(target)
        || target_uses_wrapper_intrinsic(target)
        || !decorator_variant_arms(target, "DecoratorWrapper").is_empty()
    {
        return Err("phase requires isolated compile-time execution");
    }
    target_reports(
        sources,
        program,
        group.applications.first(),
        target,
        &declaration.parameters,
        &declaration.name.name,
        group.target_name.as_str(),
    )
}

fn target_reports(
    sources: &SourceMap,
    program: &Program,
    application: Option<&zirk_sema::ResolvedDecoratorApplication>,
    target: &DecoratorTargetBlock,
    parameters: &[Param],
    decorator_name: &str,
    target_name: &str,
) -> Result<Vec<TargetReport>, &'static str> {
    let mut metadata = application.map(|application| {
        let mut data = DecoratorTargetInputData::new(sources, application);
        find_decorator_target_data(program, application, &mut data);
        data
    });
    if let Some(metadata) = &mut metadata {
        metadata.contracts = contracts_for_target_data(program, metadata);
    }
    let kind = match target.kind {
        DecoratorTargetKind::Class => "class",
        DecoratorTargetKind::Attribute => "attribute",
        DecoratorTargetKind::Function => "function",
        DecoratorTargetKind::Method => "method",
        DecoratorTargetKind::Parameter => "parameter",
    };
    let context = TargetDiagnosticContext {
        binding: &target.binding.name,
        parameters,
        decorator_name,
        target_name,
        target_kind: kind,
        type_name: metadata
            .as_ref()
            .map_or("", |metadata| metadata.ty.as_str()),
        contracts: metadata
            .as_ref()
            .map_or(&[][..], |metadata| metadata.contracts.as_slice()),
        visibility: metadata
            .as_ref()
            .map_or("", |metadata| metadata.visibility.as_str()),
        mutability: metadata
            .as_ref()
            .map_or("", |metadata| metadata.mutability.as_str()),
        application_span: application.map(|application| application.application_span),
    };
    let mut reports = Vec::new();
    target_diagnostic_block(&target.body, &context, &mut reports)?;
    Ok(reports)
}

struct TargetDiagnosticContext<'a> {
    binding: &'a str,
    parameters: &'a [Param],
    decorator_name: &'a str,
    target_name: &'a str,
    target_kind: &'a str,
    type_name: &'a str,
    contracts: &'a [String],
    visibility: &'a str,
    mutability: &'a str,
    application_span: Option<Span>,
}

fn target_diagnostic_block(
    block: &Block,
    context: &TargetDiagnosticContext<'_>,
    reports: &mut Vec<TargetReport>,
) -> Result<(), &'static str> {
    for statement in &block.statements {
        match statement {
            Stmt::Block(block) => target_diagnostic_block(block, context, reports)?,
            Stmt::If(branch) => {
                if target_diagnostic_condition(&branch.condition, context)
                    .ok_or("target diagnostics support only deterministic metadata conditions")?
                {
                    target_diagnostic_block(&branch.then_branch, context, reports)?;
                } else if let Some(alternative) = &branch.else_branch {
                    match alternative {
                        ElseBranch::Block(block) => {
                            target_diagnostic_block(block, context, reports)?
                        }
                        ElseBranch::If(branch) => {
                            let branch_block = Block {
                                statements: vec![Stmt::If((**branch).clone())],
                                span: branch.span,
                            };
                            target_diagnostic_block(&branch_block, context, reports)?;
                        }
                    }
                }
            }
            Stmt::Expr(statement) => match &statement.expr {
                Expr::Match(value)
                    if is_target_phase_match(&value.scrutinee, context, "transform") =>
                {
                    let selected = value
                        .arms
                        .iter()
                        .find(|arm| {
                            matches!(&arm.pattern, Pattern::Variant(pattern)
                                if pattern.enum_name.name == "DecoratorTransform"
                                    && pattern.variant.name == "Inspect")
                        })
                        .or_else(|| {
                            value.arms.iter().find(|arm| {
                                matches!(arm.pattern, Pattern::Wildcard(_) | Pattern::Binding(_))
                            })
                        });
                    if let Some(arm) = selected {
                        match &arm.body {
                            ArmBody::Block(block) => {
                                target_diagnostic_block(block, context, reports)?
                            }
                            ArmBody::Expr(expression) => {
                                target_diagnostic_expression(expression, context, reports)?
                            }
                        }
                    }
                }
                Expr::Match(value) if is_target_phase_match(&value.scrutinee, context, "wrap") => {
                    // A wrap-only match cannot emit inspection diagnostics.
                }
                expression => target_diagnostic_expression(expression, context, reports)?,
            },
            _ => {
                return Err(
                    "target diagnostic evaluation supports blocks, metadata conditions, and phase matches only",
                );
            }
        }
    }
    Ok(())
}

fn is_target_phase_match(
    expression: &Expr,
    context: &TargetDiagnosticContext<'_>,
    phase: &str,
) -> bool {
    matches!(expression, Expr::Field(field)
        if field.name.name == phase
            && !field.safe
            && matches!(field.object.as_ref(), Expr::Path(name) if name.name == context.binding))
}

fn target_diagnostic_expression(
    expression: &Expr,
    context: &TargetDiagnosticContext<'_>,
    reports: &mut Vec<TargetReport>,
) -> Result<(), &'static str> {
    let Expr::Call(call) = expression else {
        return Err(
            "target diagnostic blocks support only diagnostic calls in expression position",
        );
    };
    let Some(intrinsic) = decorator_intrinsic_path(&call.callee) else {
        return Err("the target call is not a recognized compile-time diagnostic intrinsic");
    };
    let prefix = format!("{}.", context.binding);
    let Some(operation) = intrinsic.strip_prefix(&prefix) else {
        return Err(
            "target metadata and diagnostic intrinsics must use the declared target binding",
        );
    };
    let (severity, code) = match operation {
        "error" => (Severity::Error, "E0498"),
        "warning" => (Severity::Warning, "W0498"),
        "note" => (Severity::Note, "N0498"),
        _ => return Err("the target call requires a typed builder or wrapper executor"),
    };
    if call.args.len() != 1 || call.args[0].name.is_some() || call.args[0].is_spread {
        return Err("target diagnostic intrinsics require one positional string expression");
    }
    let Some(message) = target_message(&call.args[0].value, context) else {
        if reads_a_parameter(&call.args[0].value, context.parameters) {
            return Err("the message needs the arguments of the application");
        }
        return Err(
            "target diagnostic messages may use only strings and immutable target metadata",
        );
    };
    reports.push((
        severity,
        Code::new(code),
        format!(
            "decorator `@{}` reports for {} `{}`: {message}",
            context.decorator_name, context.target_kind, context.target_name
        ),
        context
            .application_span
            .unwrap_or_else(|| call.args[0].value.span()),
    ));
    Ok(())
}

fn target_diagnostic_condition(
    expression: &Expr,
    context: &TargetDiagnosticContext<'_>,
) -> Option<bool> {
    match expression {
        Expr::Bool(value) => Some(value.value),
        Expr::Unary(unary) if unary.op == UnaryOp::Not => {
            Some(!target_diagnostic_condition(&unary.operand, context)?)
        }
        Expr::Binary(binary) => match binary.op {
            BinaryOp::And => Some(
                target_diagnostic_condition(&binary.left, context)?
                    && target_diagnostic_condition(&binary.right, context)?,
            ),
            BinaryOp::Or => Some(
                target_diagnostic_condition(&binary.left, context)?
                    || target_diagnostic_condition(&binary.right, context)?,
            ),
            BinaryOp::Eq | BinaryOp::NotEq => {
                let left = target_message(&binary.left, context)?;
                let right = target_message(&binary.right, context)?;
                Some(if binary.op == BinaryOp::Eq {
                    left == right
                } else {
                    left != right
                })
            }
            _ => None,
        },
        Expr::Call(call)
            if decorator_intrinsic_path(&call.callee)
                .as_deref()
                .is_some_and(|path| path == format!("{}.type.implements", context.binding)) =>
        {
            if call.args.len() != 1 || call.args[0].name.is_some() || call.args[0].is_spread {
                return None;
            }
            let contract = decorator_intrinsic_path(&call.args[0].value)?;
            Some(context.contracts.iter().any(|name| name == &contract))
        }
        _ => None,
    }
}

/// Whether the text of a message comes from a parameter of the decorator, which
/// only its execution can tell.
fn reads_a_parameter(expression: &Expr, parameters: &[Param]) -> bool {
    match expression {
        Expr::Path(name) => parameters
            .iter()
            .any(|parameter| parameter.name.name == name.name),
        Expr::Field(field) => reads_a_parameter(&field.object, parameters),
        Expr::Binary(binary) => {
            reads_a_parameter(&binary.left, parameters)
                || reads_a_parameter(&binary.right, parameters)
        }
        Expr::Interpolated(value) => value.parts.iter().any(|part| {
            matches!(part, InterpolatedPart::Expr(expression)
                if reads_a_parameter(expression, parameters))
        }),
        _ => false,
    }
}

/// Evaluates the closed string subset available to target diagnostics. This
/// intentionally exposes only immutable metadata from the element being
/// decorated and does not evaluate arbitrary compile-time expressions.
fn target_message(expression: &Expr, context: &TargetDiagnosticContext<'_>) -> Option<String> {
    match expression {
        Expr::Str(value) => Some(value.value.clone()),
        Expr::Field(field)
            if field.access == FieldAccess::Dot
                && !field.safe
                && matches!(field.object.as_ref(), Expr::Path(_)) =>
        {
            let Expr::Path(receiver) = field.object.as_ref() else {
                return None;
            };
            if receiver.name != context.binding {
                return None;
            }
            match field.name.name.as_str() {
                "name" => Some(context.target_name.to_owned()),
                "kind" => Some(context.target_kind.to_owned()),
                "visibility" => Some(context.visibility.to_owned()),
                "mutability" => Some(context.mutability.to_owned()),
                _ => None,
            }
        }
        Expr::Field(field) if field.access == FieldAccess::Dot && !field.safe => {
            let Expr::Field(type_field) = field.object.as_ref() else {
                return None;
            };
            let Expr::Path(receiver) = type_field.object.as_ref() else {
                return None;
            };
            if receiver.name != context.binding || type_field.name.name != "type" {
                return None;
            }
            match field.name.name.as_str() {
                "name" => Some(context.type_name.to_owned()),
                _ => None,
            }
        }
        Expr::Binary(binary) if binary.op == BinaryOp::Add => Some(format!(
            "{}{}",
            target_message(&binary.left, context)?,
            target_message(&binary.right, context)?
        )),
        Expr::Interpolated(value) => {
            let mut result = String::new();
            for part in &value.parts {
                match part {
                    InterpolatedPart::Literal(value) => result.push_str(value),
                    InterpolatedPart::Expr(expression) => {
                        result.push_str(&target_message(expression, context)?);
                    }
                }
            }
            Some(result)
        }
        _ => None,
    }
}

fn target_return_type(
    checked: &CheckedProgram,
    group: &zirk_sema::DecoratorApplicationGroup,
) -> Option<zirk_sema::Type> {
    match group.target_kind {
        DecoratorTargetKind::Function => checked
            .functions
            .values()
            .find(|signature| {
                signature.name == group.target_name && signature.span.file == group.target_span.file
            })
            .map(|signature| signature.returns),
        DecoratorTargetKind::Method => checked
            .classes
            .iter()
            .flat_map(|class| &class.methods)
            .find(|method| {
                method.name == group.target_name
                    && method.span.file == group.target_span.file
                    && group.target_span.start <= method.span.start
                    && method.span.start <= group.target_span.end
            })
            .map(|method| method.returns)
            .or_else(|| {
                checked
                    .contracts
                    .iter()
                    .flat_map(|contract| &contract.methods)
                    .find(|method| {
                        method.name == group.target_name
                            && method.span.file == group.target_span.file
                            && group.target_span.start <= method.span.start
                            && method.span.start <= group.target_span.end
                    })
                    .map(|method| method.returns)
            }),
        DecoratorTargetKind::Class
        | DecoratorTargetKind::Attribute
        | DecoratorTargetKind::Parameter => None,
    }
}

fn target_throws_types(
    checked: &CheckedProgram,
    group: &zirk_sema::DecoratorApplicationGroup,
    span: Span,
) -> Vec<TypeRef> {
    let types = match group.target_kind {
        DecoratorTargetKind::Function => checked
            .functions
            .values()
            .find(|signature| {
                signature.name == group.target_name
                    && signature.span.file == group.target_span.file
                    && group.target_span.start <= signature.span.start
                    && signature.span.start <= group.target_span.end
            })
            .map(|signature| signature.throws.as_slice())
            .unwrap_or_default(),
        DecoratorTargetKind::Method => checked
            .classes
            .iter()
            .flat_map(|class| &class.methods)
            .find(|method| {
                method.name == group.target_name
                    && method.span.file == group.target_span.file
                    && group.target_span.start <= method.span.start
                    && method.span.start <= group.target_span.end
            })
            .map(|method| method.throws.as_slice())
            .or_else(|| {
                checked
                    .contracts
                    .iter()
                    .flat_map(|contract| &contract.methods)
                    .find(|method| {
                        method.name == group.target_name
                            && method.span.file == group.target_span.file
                            && group.target_span.start <= method.span.start
                            && method.span.start <= group.target_span.end
                    })
                    .map(|method| method.throws.as_slice())
            })
            .unwrap_or_default(),
        _ => &[],
    };
    types
        .iter()
        .map(|ty| TypeRef::new(checked.describe_type(*ty), span))
        .collect()
}

fn method_has_body(
    program: &Program,
    group: &zirk_sema::DecoratorApplicationGroup,
) -> Option<bool> {
    fn matches_method(method: &MethodDecl, group: &zirk_sema::DecoratorApplicationGroup) -> bool {
        method.name.name == group.target_name
            && method.span.file == group.target_span.file
            && group.target_span.start <= method.span.start
            && method.span.start <= group.target_span.end
    }

    fn in_class(class: &ClassDecl, group: &zirk_sema::DecoratorApplicationGroup) -> Option<bool> {
        class
            .methods
            .iter()
            .find(|method| matches_method(method, group))
            .map(|method| method.body.is_some())
            .or_else(|| {
                class
                    .nested
                    .iter()
                    .find_map(|nested| in_class(nested, group))
            })
    }

    fn in_program(program: &Program, group: &zirk_sema::DecoratorApplicationGroup) -> Option<bool> {
        program
            .classes
            .iter()
            .find_map(|class| in_class(class, group))
            .or_else(|| {
                program
                    .contracts
                    .iter()
                    .flat_map(|contract| &contract.methods)
                    .find(|method| matches_method(method, group))
                    .map(|method| method.body.is_some())
            })
            .or_else(|| {
                program
                    .modules
                    .iter()
                    .find_map(|module| in_program(&module.body, group))
            })
    }

    in_program(program, group)
}

#[derive(Debug, Clone)]
struct DecoratorArm {
    variant: String,
    bindings: Vec<Pattern>,
    span: Span,
    body: ArmBody,
}

fn decorator_variant_arms(target: &DecoratorTargetBlock, enum_name: &str) -> Vec<DecoratorArm> {
    fn scan_block(block: &Block, enum_name: &str, found: &mut Vec<DecoratorArm>) {
        for statement in &block.statements {
            scan_statement(statement, enum_name, found);
        }
    }

    fn scan_statement(statement: &Stmt, enum_name: &str, found: &mut Vec<DecoratorArm>) {
        match statement {
            Stmt::Let(statement) => {
                if let Some(initializer) = &statement.init {
                    scan_expression(initializer, enum_name, found);
                }
            }
            Stmt::MultiLet(statement) => {
                for initializer in &statement.inits {
                    scan_expression(initializer, enum_name, found);
                }
            }
            Stmt::Assign(statement) => {
                scan_assignment_target(&statement.target, enum_name, found);
                scan_expression(&statement.value, enum_name, found);
            }
            Stmt::MultiAssign(statement) => {
                for target in &statement.targets {
                    scan_assignment_target(target, enum_name, found);
                }
                for value in &statement.values {
                    scan_expression(value, enum_name, found);
                }
            }
            Stmt::Expr(statement) => scan_expression(&statement.expr, enum_name, found),
            Stmt::Block(block) => scan_block(block, enum_name, found),
            Stmt::If(branch) => scan_if(branch, enum_name, found),
            Stmt::Loop(loop_statement) => {
                if let Some(initializer) = &loop_statement.init {
                    scan_statement(initializer, enum_name, found);
                }
                if let Some(condition) = &loop_statement.condition {
                    scan_expression(condition, enum_name, found);
                }
                if let Some(step) = &loop_statement.step {
                    scan_statement(step, enum_name, found);
                }
                scan_block(&loop_statement.body, enum_name, found);
            }
            Stmt::ForIn(loop_statement) => {
                scan_expression(&loop_statement.iterable, enum_name, found);
                scan_block(&loop_statement.body, enum_name, found);
            }
            Stmt::Yield(statement) => scan_expression(&statement.value, enum_name, found),
            Stmt::Return(statement) => {
                if let Some(value) = &statement.value {
                    scan_expression(value, enum_name, found);
                }
            }
            Stmt::Throw(statement) => {
                if let Some(value) = &statement.value {
                    scan_expression(value, enum_name, found);
                }
            }
            Stmt::Try(statement) => {
                scan_block(&statement.body, enum_name, found);
                for clause in &statement.catches {
                    scan_block(&clause.body, enum_name, found);
                }
                if let Some(block) = &statement.finally {
                    scan_block(block, enum_name, found);
                }
            }
            Stmt::Concurrent(statement) => scan_block(&statement.body, enum_name, found),
            Stmt::Parallel(statement) => scan_block(&statement.body, enum_name, found),
            Stmt::Unsafe(statement) => scan_block(&statement.body, enum_name, found),
            Stmt::Commit(statement) => scan_block(&statement.body, enum_name, found),
            Stmt::Break(_) | Stmt::Continue(_) | Stmt::LocalClass(_) => {}
        }
    }

    fn scan_if(branch: &IfStmt, enum_name: &str, found: &mut Vec<DecoratorArm>) {
        scan_expression(&branch.condition, enum_name, found);
        scan_block(&branch.then_branch, enum_name, found);
        if let Some(alternative) = &branch.else_branch {
            match alternative {
                ElseBranch::Block(block) => scan_block(block, enum_name, found),
                ElseBranch::If(branch) => scan_if(branch, enum_name, found),
            }
        }
    }

    fn scan_assignment_target(
        target: &AssignTarget,
        enum_name: &str,
        found: &mut Vec<DecoratorArm>,
    ) {
        match target {
            AssignTarget::Name(_) => {}
            AssignTarget::Field(field) => scan_expression(&field.object, enum_name, found),
            AssignTarget::Slice(slice) => {
                scan_expression(&slice.receiver, enum_name, found);
                for part in [&slice.start, &slice.end, &slice.step]
                    .into_iter()
                    .flatten()
                {
                    scan_expression(part, enum_name, found);
                }
            }
            AssignTarget::Index(index) => {
                scan_expression(&index.receiver, enum_name, found);
                scan_expression(&index.index, enum_name, found);
            }
        }
    }

    fn scan_arm_body(body: &ArmBody, enum_name: &str, found: &mut Vec<DecoratorArm>) {
        match body {
            ArmBody::Expr(expression) => scan_expression(expression, enum_name, found),
            ArmBody::Block(block) => scan_block(block, enum_name, found),
        }
    }

    fn scan_expression(expression: &Expr, enum_name: &str, found: &mut Vec<DecoratorArm>) {
        match expression {
            Expr::Match(value) => {
                scan_expression(&value.scrutinee, enum_name, found);
                for acquisition in &value.acquisitions {
                    scan_expression(&acquisition.expr, enum_name, found);
                }
                for arm in &value.arms {
                    if let Pattern::Variant(pattern) = &arm.pattern
                        && pattern.enum_name.name == enum_name
                    {
                        found.push(DecoratorArm {
                            variant: pattern.variant.name.clone(),
                            bindings: pattern.bindings.clone(),
                            span: pattern.span,
                            body: arm.body.clone(),
                        });
                    }
                    scan_arm_body(&arm.body, enum_name, found);
                }
                if let Some(body) = &value.body {
                    scan_arm_body(body, enum_name, found);
                }
                if let Some(error) = &value.error {
                    scan_arm_body(&error.body, enum_name, found);
                }
            }
            Expr::Call(value) => {
                scan_expression(&value.callee, enum_name, found);
                for argument in &value.args {
                    scan_expression(&argument.value, enum_name, found);
                }
            }
            Expr::Binary(value) => {
                scan_expression(&value.left, enum_name, found);
                scan_expression(&value.right, enum_name, found);
            }
            Expr::Unary(value) => scan_expression(&value.operand, enum_name, found),
            Expr::Field(value) => scan_expression(&value.object, enum_name, found),
            Expr::Index(value) => {
                scan_expression(&value.receiver, enum_name, found);
                scan_expression(&value.index, enum_name, found);
            }
            Expr::Slice(value) => {
                scan_expression(&value.receiver, enum_name, found);
                for part in [&value.start, &value.end, &value.step]
                    .into_iter()
                    .flatten()
                {
                    scan_expression(part, enum_name, found);
                }
            }
            Expr::If(value) => {
                scan_if(value, enum_name, found);
            }
            Expr::Ternary(value) => {
                scan_expression(&value.condition, enum_name, found);
                scan_expression(&value.when_true, enum_name, found);
                scan_expression(&value.when_false, enum_name, found);
            }
            Expr::Collection(value) => {
                for element in &value.elements {
                    match element {
                        CollectionElement::Scalar(value) => {
                            scan_expression(value, enum_name, found)
                        }
                        CollectionElement::Spread(value) => {
                            scan_expression(&value.expr, enum_name, found)
                        }
                    }
                }
            }
            Expr::Interpolated(value) => {
                for part in &value.parts {
                    if let InterpolatedPart::Expr(expression) = part {
                        scan_expression(expression, enum_name, found);
                    }
                }
            }
            Expr::Tuple(value) => {
                for element in &value.elements {
                    scan_expression(element, enum_name, found);
                }
            }
            Expr::Transfer(value) => scan_expression(&value.expr, enum_name, found),
            Expr::Cast(value) => scan_expression(&value.expr, enum_name, found),
            Expr::Satisfies(value) => scan_expression(&value.expr, enum_name, found),
            Expr::Spawn(value) => match &value.body {
                SpawnBody::Expr(expression) => scan_expression(expression, enum_name, found),
                SpawnBody::Block(block) => scan_block(block, enum_name, found),
            },
            Expr::Unsafe(value) => scan_block(&value.body, enum_name, found),
            Expr::Commit(value) => scan_block(&value.body, enum_name, found),
            Expr::Parallel(value) => scan_block(&value.body, enum_name, found),
            Expr::Lambda(value) => match value.body.as_ref() {
                LambdaBody::Expr(expression) => scan_expression(expression, enum_name, found),
                LambdaBody::Block(block) => scan_block(block, enum_name, found),
            },
            Expr::Object(value) => {
                for element in &value.elements {
                    match element {
                        ObjectLiteralElement::Field(field) => {
                            if let Some(key) = &field.dynamic_key {
                                scan_expression(key, enum_name, found);
                            }
                            scan_expression(&field.value, enum_name, found);
                        }
                        ObjectLiteralElement::Spread(value) => {
                            scan_expression(&value.expr, enum_name, found);
                        }
                    }
                }
            }
            Expr::Range(value) => {
                scan_expression(&value.start, enum_name, found);
                scan_expression(&value.end, enum_name, found);
                if let Some(step) = &value.step {
                    scan_expression(step, enum_name, found);
                }
            }
            Expr::Increment(value) => {
                scan_assignment_target(&value.target, enum_name, found);
            }
            Expr::Println(value) => {
                for argument in &value.args {
                    scan_expression(argument, enum_name, found);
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

    let mut found: Vec<DecoratorArm> = Vec::new();
    scan_block(&target.body, enum_name, &mut found);
    found
}

#[derive(Default)]
struct TransformUsage {
    calls: Vec<Span>,
    escaped: Option<Span>,
    repeated: Option<Span>,
}

fn one_shot_transform_usage(body: &ArmBody, name: &str) -> TransformUsage {
    fn scan_block(
        block: &Block,
        name: &str,
        deferred: bool,
        repeated: bool,
        usage: &mut TransformUsage,
    ) {
        for statement in &block.statements {
            scan_statement(statement, name, deferred, repeated, usage);
        }
    }

    fn scan_statement(
        statement: &Stmt,
        name: &str,
        deferred: bool,
        repeated: bool,
        usage: &mut TransformUsage,
    ) {
        match statement {
            Stmt::Let(statement) => {
                if pattern_binds_name(&statement.pattern, name) {
                    usage.escaped.get_or_insert(statement.pattern.span());
                }
                if let Some(value) = &statement.init {
                    scan_expression(value, name, false, deferred, repeated, usage);
                }
            }
            Stmt::MultiLet(statement) => {
                if let Some(binding) = statement.names.iter().find(|binding| binding.name == name) {
                    usage.escaped.get_or_insert(binding.span);
                }
                for value in &statement.inits {
                    scan_expression(value, name, false, deferred, repeated, usage);
                }
            }
            Stmt::Assign(statement) => {
                scan_assignment_target(&statement.target, name, deferred, repeated, usage);
                scan_expression(&statement.value, name, false, deferred, repeated, usage);
            }
            Stmt::MultiAssign(statement) => {
                for target in &statement.targets {
                    scan_assignment_target(target, name, deferred, repeated, usage);
                }
                for value in &statement.values {
                    scan_expression(value, name, false, deferred, repeated, usage);
                }
            }
            Stmt::If(branch) => scan_if(branch, name, deferred, repeated, usage),
            Stmt::Loop(loop_statement) => {
                if let Some(initializer) = &loop_statement.init {
                    scan_statement(initializer, name, deferred, true, usage);
                }
                if let Some(condition) = &loop_statement.condition {
                    scan_expression(condition, name, false, deferred, true, usage);
                }
                if let Some(step) = &loop_statement.step {
                    scan_statement(step, name, deferred, true, usage);
                }
                scan_block(&loop_statement.body, name, deferred, true, usage);
            }
            Stmt::ForIn(loop_statement) => {
                scan_expression(
                    &loop_statement.iterable,
                    name,
                    false,
                    deferred,
                    repeated,
                    usage,
                );
                scan_block(&loop_statement.body, name, deferred, true, usage);
            }
            Stmt::Yield(statement) => {
                scan_expression(&statement.value, name, false, deferred, repeated, usage)
            }
            Stmt::Return(statement) => {
                if let Some(value) = &statement.value {
                    scan_expression(value, name, false, deferred, repeated, usage);
                }
            }
            Stmt::Expr(statement) => {
                scan_expression(&statement.expr, name, false, deferred, repeated, usage)
            }
            Stmt::Block(block) => scan_block(block, name, deferred, repeated, usage),
            Stmt::Concurrent(statement) => scan_block(&statement.body, name, true, repeated, usage),
            Stmt::Parallel(statement) => scan_block(&statement.body, name, true, repeated, usage),
            Stmt::Throw(statement) => {
                if let Some(value) = &statement.value {
                    scan_expression(value, name, false, deferred, repeated, usage);
                }
            }
            Stmt::Try(statement) => {
                let branch_start = usage.calls.len();
                let mut longest_path = Vec::new();
                scan_block(&statement.body, name, deferred, repeated, usage);
                keep_longer_path(&mut longest_path, usage.calls.split_off(branch_start));
                for clause in &statement.catches {
                    scan_block(&clause.body, name, deferred, repeated, usage);
                    keep_longer_path(&mut longest_path, usage.calls.split_off(branch_start));
                }
                usage.calls.extend(longest_path);
                if let Some(block) = &statement.finally {
                    scan_block(block, name, deferred, repeated, usage);
                }
            }
            Stmt::Unsafe(statement) => scan_block(&statement.body, name, deferred, repeated, usage),
            Stmt::Commit(statement) => scan_block(&statement.body, name, deferred, repeated, usage),
            Stmt::Break(_) | Stmt::Continue(_) | Stmt::LocalClass(_) => {}
        }
    }

    fn scan_if(
        branch: &IfStmt,
        name: &str,
        deferred: bool,
        repeated: bool,
        usage: &mut TransformUsage,
    ) {
        scan_expression(&branch.condition, name, false, deferred, repeated, usage);
        let branch_start = usage.calls.len();
        let mut longest_path = Vec::new();
        scan_block(&branch.then_branch, name, deferred, repeated, usage);
        keep_longer_path(&mut longest_path, usage.calls.split_off(branch_start));
        if let Some(alternative) = &branch.else_branch {
            match alternative {
                ElseBranch::Block(block) => scan_block(block, name, deferred, repeated, usage),
                ElseBranch::If(branch) => scan_if(branch, name, deferred, repeated, usage),
            }
            keep_longer_path(&mut longest_path, usage.calls.split_off(branch_start));
        }
        usage.calls.extend(longest_path);
    }

    fn keep_longer_path(longest: &mut Vec<Span>, candidate: Vec<Span>) {
        if candidate.len() > longest.len() {
            *longest = candidate;
        }
    }

    fn scan_assignment_target(
        target: &AssignTarget,
        name: &str,
        deferred: bool,
        repeated: bool,
        usage: &mut TransformUsage,
    ) {
        match target {
            AssignTarget::Name(binding) if binding.name == name => {
                usage.escaped.get_or_insert(binding.span);
            }
            AssignTarget::Name(_) => {}
            AssignTarget::Field(field) => {
                scan_expression(&field.object, name, false, deferred, repeated, usage)
            }
            AssignTarget::Slice(slice) => {
                scan_expression(&slice.receiver, name, false, deferred, repeated, usage);
                for part in [&slice.start, &slice.end, &slice.step]
                    .into_iter()
                    .flatten()
                {
                    scan_expression(part, name, false, deferred, repeated, usage);
                }
            }
            AssignTarget::Index(index) => {
                scan_expression(&index.receiver, name, false, deferred, repeated, usage);
                scan_expression(&index.index, name, false, deferred, repeated, usage);
            }
        }
    }

    fn scan_arm_body(
        body: &ArmBody,
        name: &str,
        deferred: bool,
        repeated: bool,
        usage: &mut TransformUsage,
    ) {
        match body {
            ArmBody::Expr(expression) => {
                scan_expression(expression, name, false, deferred, repeated, usage)
            }
            ArmBody::Block(block) => scan_block(block, name, deferred, repeated, usage),
        }
    }

    fn scan_expression(
        expression: &Expr,
        name: &str,
        direct_callee: bool,
        deferred: bool,
        repeated: bool,
        usage: &mut TransformUsage,
    ) {
        match expression {
            Expr::Path(binding) if binding.name == name => {
                if deferred {
                    usage.escaped.get_or_insert(binding.span);
                } else if repeated {
                    usage.repeated.get_or_insert(binding.span);
                } else if direct_callee {
                    usage.calls.push(binding.span);
                } else {
                    usage.escaped.get_or_insert(binding.span);
                }
            }
            Expr::Call(call) => {
                if let Expr::Path(binding) = call.callee.as_ref()
                    && binding.name == name
                {
                    scan_expression(&call.callee, name, true, deferred, repeated, usage);
                } else {
                    scan_expression(&call.callee, name, false, deferred, repeated, usage);
                }
                for argument in &call.args {
                    scan_expression(&argument.value, name, false, deferred, repeated, usage);
                }
            }
            Expr::Unary(value) => {
                scan_expression(&value.operand, name, false, deferred, repeated, usage)
            }
            Expr::Binary(value) => {
                scan_expression(&value.left, name, false, deferred, repeated, usage);
                scan_expression(&value.right, name, false, deferred, repeated, usage);
            }
            Expr::Range(value) => {
                scan_expression(&value.start, name, false, deferred, repeated, usage);
                scan_expression(&value.end, name, false, deferred, repeated, usage);
                if let Some(step) = &value.step {
                    scan_expression(step, name, false, deferred, repeated, usage);
                }
            }
            Expr::Collection(value) => {
                for element in &value.elements {
                    match element {
                        CollectionElement::Scalar(value) => {
                            scan_expression(value, name, false, deferred, repeated, usage)
                        }
                        CollectionElement::Spread(value) => {
                            scan_expression(&value.expr, name, false, deferred, repeated, usage)
                        }
                    }
                }
            }
            Expr::Object(value) => {
                for element in &value.elements {
                    match element {
                        ObjectLiteralElement::Field(field) => {
                            if let Some(key) = &field.dynamic_key {
                                scan_expression(key, name, false, deferred, repeated, usage);
                            }
                            scan_expression(&field.value, name, false, deferred, repeated, usage);
                        }
                        ObjectLiteralElement::Spread(value) => {
                            scan_expression(&value.expr, name, false, deferred, repeated, usage)
                        }
                    }
                }
            }
            Expr::If(branch) => scan_if(branch, name, deferred, repeated, usage),
            Expr::Ternary(value) => {
                scan_expression(&value.condition, name, false, deferred, repeated, usage);
                let branch_start = usage.calls.len();
                scan_expression(&value.when_true, name, false, deferred, repeated, usage);
                let mut longest_path = usage.calls.split_off(branch_start);
                scan_expression(&value.when_false, name, false, deferred, repeated, usage);
                keep_longer_path(&mut longest_path, usage.calls.split_off(branch_start));
                usage.calls.extend(longest_path);
            }
            Expr::Increment(value) => {
                scan_assignment_target(&value.target, name, deferred, repeated, usage)
            }
            Expr::Field(value) => {
                scan_expression(&value.object, name, false, deferred, repeated, usage)
            }
            Expr::Index(value) => {
                scan_expression(&value.receiver, name, false, deferred, repeated, usage);
                scan_expression(&value.index, name, false, deferred, repeated, usage);
            }
            Expr::Slice(value) => {
                scan_expression(&value.receiver, name, false, deferred, repeated, usage);
                for part in [&value.start, &value.end, &value.step]
                    .into_iter()
                    .flatten()
                {
                    scan_expression(part, name, false, deferred, repeated, usage);
                }
            }
            Expr::Match(value) => {
                scan_expression(&value.scrutinee, name, false, deferred, repeated, usage);
                for acquisition in &value.acquisitions {
                    scan_expression(&acquisition.expr, name, false, deferred, repeated, usage);
                    if acquisition.binding.name == name {
                        usage.escaped.get_or_insert(acquisition.binding.span);
                    }
                }
                let branch_start = usage.calls.len();
                let mut longest_path = Vec::new();
                for arm in &value.arms {
                    if pattern_binds_name(&arm.pattern, name) {
                        usage.escaped.get_or_insert(arm.pattern.span());
                    }
                    scan_arm_body(&arm.body, name, deferred, repeated, usage);
                    keep_longer_path(&mut longest_path, usage.calls.split_off(branch_start));
                }
                if let Some(body) = &value.body {
                    scan_arm_body(body, name, deferred, repeated, usage);
                    keep_longer_path(&mut longest_path, usage.calls.split_off(branch_start));
                }
                if let Some(error) = &value.error {
                    scan_arm_body(&error.body, name, deferred, repeated, usage);
                    keep_longer_path(&mut longest_path, usage.calls.split_off(branch_start));
                }
                usage.calls.extend(longest_path);
            }
            Expr::Lambda(value) => match value.body.as_ref() {
                LambdaBody::Expr(expression) => {
                    scan_expression(expression, name, false, true, repeated, usage)
                }
                LambdaBody::Block(block) => scan_block(block, name, true, repeated, usage),
            },
            Expr::Println(value) => {
                for argument in &value.args {
                    scan_expression(argument, name, false, deferred, repeated, usage);
                }
            }
            Expr::Cast(value) => {
                scan_expression(&value.expr, name, false, deferred, repeated, usage)
            }
            Expr::Satisfies(value) => {
                scan_expression(&value.expr, name, false, deferred, repeated, usage)
            }
            Expr::Interpolated(value) => {
                for part in &value.parts {
                    if let InterpolatedPart::Expr(expression) = part {
                        scan_expression(expression, name, false, deferred, repeated, usage);
                    }
                }
            }
            Expr::Unsafe(value) => scan_block(&value.body, name, deferred, repeated, usage),
            Expr::Commit(value) => scan_block(&value.body, name, deferred, repeated, usage),
            Expr::Parallel(value) => scan_block(&value.body, name, true, repeated, usage),
            Expr::Transfer(value) => {
                scan_expression(&value.expr, name, false, deferred, repeated, usage)
            }
            Expr::Tuple(value) => {
                for element in &value.elements {
                    scan_expression(element, name, false, deferred, repeated, usage);
                }
            }
            Expr::Spawn(value) => match &value.body {
                SpawnBody::Expr(expression) => {
                    scan_expression(expression, name, false, true, repeated, usage)
                }
                SpawnBody::Block(block) => scan_block(block, name, true, repeated, usage),
            },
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

    fn pattern_binds_name(pattern: &Pattern, name: &str) -> bool {
        match pattern {
            Pattern::Binding(binding) => binding.name == name,
            Pattern::Variant(value) => value
                .bindings
                .iter()
                .any(|binding| pattern_binds_name(binding, name)),
            Pattern::Tuple(value) => value
                .elements
                .iter()
                .any(|binding| pattern_binds_name(binding, name)),
            Pattern::Collection(value) => {
                value
                    .rest
                    .as_ref()
                    .is_some_and(|binding| binding.name == name)
                    || value
                        .elements
                        .iter()
                        .any(|binding| pattern_binds_name(binding, name))
            }
            Pattern::Object(value) => {
                value
                    .rest
                    .as_ref()
                    .is_some_and(|binding| binding.name == name)
                    || value
                        .fields
                        .iter()
                        .any(|field| field.binding.as_ref().unwrap_or(&field.name).name == name)
            }
            Pattern::Regex(value) => value
                .binding
                .as_ref()
                .is_some_and(|binding| binding.name == name),
            Pattern::Wildcard(_)
            | Pattern::Int(_)
            | Pattern::Float(_)
            | Pattern::Duration(_)
            | Pattern::Str(_)
            | Pattern::Char(_)
            | Pattern::Bool(_)
            | Pattern::Null(_)
            | Pattern::Constant(_) => false,
        }
    }

    let mut usage = TransformUsage::default();
    match body {
        ArmBody::Expr(expression) => {
            scan_expression(expression, name, false, false, false, &mut usage)
        }
        ArmBody::Block(block) => scan_block(block, name, false, false, &mut usage),
    }
    usage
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

fn erase_program_decorators(program: &mut Program) {
    program.decorator_declarations.clear();
    program.decorator_syntax_spans.clear();
    for class in &mut program.classes {
        erase_class_decorators(class);
    }
    for contract in &mut program.contracts {
        for property in &mut contract.properties {
            property.decorators.clear();
            if let Some(default) = &mut property.default {
                erase_expr(default);
            }
        }
        for method in &mut contract.methods {
            erase_method_decorators(method);
        }
    }
    for function in &mut program.functions {
        function.decorators.clear();
        erase_parameters(&mut function.params);
        erase_block(&mut function.body);
    }
    for module in &mut program.modules {
        erase_program_decorators(&mut module.body);
    }
    for statement in &mut program.body {
        erase_statement(statement);
    }
}

fn erase_class_decorators(class: &mut ClassDecl) {
    class.decorators.clear();
    for field in &mut class.fields {
        field.decorators.clear();
        if let Some(default) = &mut field.default {
            erase_expr(default);
        }
    }
    for constructor in &mut class.constructors {
        erase_parameters(&mut constructor.params);
        erase_block(&mut constructor.body);
    }
    for method in &mut class.methods {
        erase_method_decorators(method);
    }
    for nested in &mut class.nested {
        erase_class_decorators(nested);
    }
}

fn erase_method_decorators(method: &mut MethodDecl) {
    method.decorators.clear();
    erase_parameters(&mut method.params);
    if let Some(body) = &mut method.body {
        erase_block(body);
    }
}

fn erase_parameters(parameters: &mut [Param]) {
    for parameter in parameters {
        parameter.decorators.clear();
        if let Some(default) = &mut parameter.default {
            erase_expr(default);
        }
    }
}

fn erase_block(block: &mut Block) {
    for statement in &mut block.statements {
        erase_statement(statement);
    }
}

fn erase_statement(statement: &mut Stmt) {
    match statement {
        Stmt::Let(value) => {
            if let Some(expr) = &mut value.init {
                erase_expr(expr);
            }
        }
        Stmt::MultiLet(value) => {
            for expr in &mut value.inits {
                erase_expr(expr);
            }
        }
        Stmt::Assign(value) => {
            erase_assignment_target(&mut value.target);
            erase_expr(&mut value.value);
        }
        Stmt::MultiAssign(value) => {
            for target in &mut value.targets {
                erase_assignment_target(target);
            }
            for expr in &mut value.values {
                erase_expr(expr);
            }
        }
        Stmt::If(value) => erase_if(value),
        Stmt::Loop(value) => {
            if let Some(init) = &mut value.init {
                erase_statement(init);
            }
            if let Some(condition) = &mut value.condition {
                erase_expr(condition);
            }
            if let Some(step) = &mut value.step {
                erase_statement(step);
            }
            erase_block(&mut value.body);
        }
        Stmt::ForIn(value) => {
            erase_expr(&mut value.iterable);
            erase_block(&mut value.body);
        }
        Stmt::Return(value) => {
            if let Some(expr) = &mut value.value {
                erase_expr(expr);
            }
        }
        Stmt::Expr(value) => erase_expr(&mut value.expr),
        Stmt::Yield(value) => erase_expr(&mut value.value),
        Stmt::Block(value) => erase_block(value),
        Stmt::Concurrent(value) => erase_block(&mut value.body),
        Stmt::Parallel(value) => {
            for (_, expr) in &mut value.options {
                erase_expr(expr);
            }
            erase_block(&mut value.body);
        }
        Stmt::Throw(value) => {
            if let Some(expr) = &mut value.value {
                erase_expr(expr);
            }
        }
        Stmt::Try(value) => {
            erase_block(&mut value.body);
            for catch in &mut value.catches {
                erase_block(&mut catch.body);
            }
            if let Some(block) = &mut value.finally {
                erase_block(block);
            }
        }
        Stmt::Unsafe(value) => erase_block(&mut value.body),
        Stmt::Commit(value) => erase_block(&mut value.body),
        Stmt::LocalClass(value) => erase_class_decorators(value),
        Stmt::Break(_) | Stmt::Continue(_) => {}
    }
}

fn erase_if(value: &mut IfStmt) {
    erase_expr(&mut value.condition);
    erase_block(&mut value.then_branch);
    if let Some(branch) = &mut value.else_branch {
        match branch {
            ElseBranch::Block(block) => erase_block(block),
            ElseBranch::If(branch) => erase_if(branch),
        }
    }
}

fn erase_assignment_target(target: &mut AssignTarget) {
    match target {
        AssignTarget::Name(_) => {}
        AssignTarget::Field(field) => erase_expr(&mut field.object),
        AssignTarget::Slice(slice) => {
            erase_expr(&mut slice.receiver);
            for part in [&mut slice.start, &mut slice.end, &mut slice.step]
                .into_iter()
                .flatten()
            {
                erase_expr(part);
            }
        }
        AssignTarget::Index(index) => {
            erase_expr(&mut index.receiver);
            erase_expr(&mut index.index);
        }
    }
}

fn erase_expr(expr: &mut Expr) {
    match expr {
        Expr::Unary(value) => erase_expr(&mut value.operand),
        Expr::Binary(value) => {
            erase_expr(&mut value.left);
            erase_expr(&mut value.right);
        }
        Expr::Call(value) => {
            erase_expr(&mut value.callee);
            for arg in &mut value.args {
                erase_expr(&mut arg.value);
            }
        }
        Expr::Range(value) => {
            erase_expr(&mut value.start);
            erase_expr(&mut value.end);
            if let Some(step) = &mut value.step {
                erase_expr(step);
            }
        }
        Expr::Collection(value) => {
            for item in &mut value.elements {
                match item {
                    CollectionElement::Scalar(expr) => erase_expr(expr),
                    CollectionElement::Spread(spread) => erase_expr(&mut spread.expr),
                }
            }
        }
        Expr::Object(value) => {
            for item in &mut value.elements {
                match item {
                    ObjectLiteralElement::Field(field) => {
                        if let Some(key) = &mut field.dynamic_key {
                            erase_expr(key);
                        }
                        erase_expr(&mut field.value);
                    }
                    ObjectLiteralElement::Spread(spread) => erase_expr(&mut spread.expr),
                }
            }
        }
        Expr::If(value) => erase_if(value),
        Expr::Ternary(value) => {
            erase_expr(&mut value.condition);
            erase_expr(&mut value.when_true);
            erase_expr(&mut value.when_false);
        }
        Expr::Increment(value) => erase_assignment_target(&mut value.target),
        Expr::Field(value) => erase_expr(&mut value.object),
        Expr::Index(value) => {
            erase_expr(&mut value.receiver);
            erase_expr(&mut value.index);
        }
        Expr::Slice(value) => {
            erase_expr(&mut value.receiver);
            if let Some(part) = &mut value.start {
                erase_expr(part);
            }
            if let Some(part) = &mut value.end {
                erase_expr(part);
            }
            if let Some(part) = &mut value.step {
                erase_expr(part);
            }
        }
        Expr::Match(value) => {
            erase_expr(&mut value.scrutinee);
            for item in &mut value.acquisitions {
                erase_expr(&mut item.expr);
            }
            for arm in &mut value.arms {
                erase_arm_body(&mut arm.body);
            }
            if let Some(body) = &mut value.body {
                erase_arm_body(body);
            }
            if let Some(error) = &mut value.error {
                erase_arm_body(&mut error.body);
            }
        }
        Expr::Lambda(value) => {
            erase_parameters(&mut value.params);
            match value.body.as_mut() {
                LambdaBody::Expr(body) => erase_expr(body),
                LambdaBody::Block(block) => erase_block(block),
            }
        }
        Expr::Println(value) => {
            for arg in &mut value.args {
                erase_expr(arg);
            }
        }
        Expr::Cast(value) => erase_expr(&mut value.expr),
        Expr::Satisfies(value) => erase_expr(&mut value.expr),
        Expr::Interpolated(value) => {
            for part in &mut value.parts {
                if let InterpolatedPart::Expr(expr) = part {
                    erase_expr(expr);
                }
            }
        }
        Expr::Unsafe(value) => erase_block(&mut value.body),
        Expr::Commit(value) => erase_block(&mut value.body),
        Expr::Parallel(value) => {
            for (_, option) in &mut value.options {
                erase_expr(option);
            }
            erase_block(&mut value.body);
        }
        Expr::Transfer(value) => erase_expr(&mut value.expr),
        Expr::Tuple(value) => {
            for item in &mut value.elements {
                erase_expr(item);
            }
        }
        Expr::Spawn(value) => match &mut value.body {
            SpawnBody::Expr(expr) => erase_expr(expr),
            SpawnBody::Block(block) => erase_block(block),
        },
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

fn erase_arm_body(body: &mut ArmBody) {
    match body {
        ArmBody::Expr(expr) => erase_expr(expr),
        ArmBody::Block(block) => erase_block(block),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zirk_diagnostics::{SourceFile, SourceMap};
    use zirk_lexer::tokenize;
    use zirk_parser::parse;

    fn parsed(source: &str) -> (SourceMap, Program, DiagnosticSink) {
        let mut sources = SourceMap::new();
        let file = sources.add(SourceFile::new("decorator-expansion.zrk", source));
        let mut sink = DiagnosticSink::new();
        let tokens = tokenize(sources.file(file), &mut sink);
        let program = parse(sources.file(file), &tokens, &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        (sources, program, sink)
    }

    #[test]
    fn route_path_normalization_rejects_traversal_and_malformed_parameters() {
        assert_eq!(
            normalize_framework_route_path("/users/:user_id/"),
            Some("/users/:user_id".into())
        );
        assert_eq!(normalize_framework_route_path("/"), Some("/".into()));
        for invalid in [
            "users",
            "/users//items",
            "/users/../admin",
            "/users/./items",
            "/users/:/items",
            "/users/:1st",
            "/users/:id.json",
            "/users/{id}",
            "/users/{id/items",
            "/users?active=true",
            "/users\\admin",
        ] {
            assert_eq!(normalize_framework_route_path(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn rejected_later_wrapper_application_discards_the_entire_group() {
        let source = r#"
            repeatable fn dec Capture(value: String) {
                function(target) {
                    match target.transform {
                        Wrap(wrapper, applications) => {
                            match target.wrap {
                                Before() => {}
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
            }
            fn dynamic_value(): String { return "runtime"; }
            @Capture("valid first layer")
            @Capture(dynamic_value())
            fn target(): Void {}
        "#;
        let (mut sources, program, mut sink) = parsed(source);

        assert!(expand(&mut sources, &program, &mut sink).is_none());

        let rendered = sink.render(zirk_diagnostics::RenderStyle::Human);
        assert!(rendered.contains("E0497"), "{rendered}");
        assert!(
            rendered.contains("runtime wrappers receive detached constants only"),
            "{rendered}"
        );
        assert!(rendered.contains("@Capture(dynamic_value())"), "{rendered}");
    }

    #[test]
    fn wrapper_arguments_reject_closures_and_callable_handles() {
        let decorator = r#"
            repeatable fn dec Capture(value: Fn(Int32) => Int32) {
                function(target) {
                    match target.transform {
                        Wrap(wrapper, applications) => {
                            match target.wrap {
                                Before() => {}
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
            }
        "#;
        let cases = [
            (
                "closure",
                r#"@Capture((number: Int32): Int32 => number + 1) fn target(): Void {}"#,
            ),
            (
                "callable handle",
                "fn identity(number: Int32): Int32 { return number; }\n@Capture(identity) fn target(): Void {}",
            ),
        ];

        for (label, application) in cases {
            let source = format!("{decorator}\n{application}");
            let (mut sources, program, mut sink) = parsed(&source);
            assert!(
                expand(&mut sources, &program, &mut sink).is_none(),
                "{label} must not be captured by a runtime wrapper"
            );
            let rendered = sink.render(zirk_diagnostics::RenderStyle::Human);
            assert!(rendered.contains("E0497"), "{label}: {rendered}");
            assert!(
                rendered.contains("runtime wrappers receive detached constants only"),
                "{label}: {rendered}"
            );
        }
    }

    #[test]
    fn wrapper_aggregate_limits_reject_depth_elements_and_bytes_deterministically() {
        use zirk_sema::{CanonicalConst, ConstValue};

        fn object(child: CanonicalConst) -> CanonicalConst {
            CanonicalConst {
                type_identity: "Object<{next: Object}>".into(),
                value: ConstValue::Aggregate {
                    type_identity: "Object<{next: Object}>".into(),
                    fields: vec![("next".into(), child)],
                },
            }
        }
        let leaf = CanonicalConst {
            type_identity: "String".into(),
            value: ConstValue::String("x".into()),
        };
        let too_deep =
            (0..MAX_WRAPPER_AGGREGATE_DEPTH + 1).fold(leaf.clone(), |value, _| object(value));
        assert_eq!(
            validate_wrapper_aggregate(&too_deep),
            Err("aggregate wrapper arguments exceed the nesting limit of 16")
        );

        let children = (0..MAX_WRAPPER_AGGREGATE_ELEMENTS + 1)
            .map(|_| leaf.clone())
            .collect::<Vec<_>>();
        let too_many = CanonicalConst {
            type_identity: "Tuple<String>".into(),
            value: ConstValue::Tuple {
                tuple_identity: "Tuple<String>".into(),
                elements: children,
            },
        };
        assert_eq!(
            validate_wrapper_aggregate(&too_many),
            Err("aggregate wrapper arguments exceed the element limit of 4096")
        );

        let too_many_map_entries = CanonicalConst {
            type_identity: "Map<String, String>".into(),
            value: ConstValue::Map {
                key_type: "String".into(),
                value_type: "String".into(),
                entries: (0..=MAX_WRAPPER_AGGREGATE_ELEMENTS / 2)
                    .map(|index| {
                        (
                            CanonicalConst {
                                type_identity: "String".into(),
                                value: ConstValue::String(format!("{index:05}")),
                            },
                            leaf.clone(),
                        )
                    })
                    .collect(),
            },
        };
        assert_eq!(
            validate_wrapper_aggregate(&too_many_map_entries),
            Err("aggregate wrapper arguments exceed the element limit of 4096")
        );

        let too_large = CanonicalConst {
            type_identity: "String".into(),
            value: ConstValue::String("x".repeat(MAX_WRAPPER_AGGREGATE_BYTES as usize)),
        };
        assert_eq!(
            validate_wrapper_aggregate(&too_large),
            Err("aggregate wrapper arguments exceed the 262144-byte canonical encoding limit")
        );
    }

    #[test]
    fn oversized_wrapper_aggregate_reports_the_originating_application() {
        let entries = std::iter::repeat_n("1", MAX_WRAPPER_AGGREGATE_ELEMENTS + 1)
            .collect::<Vec<_>>()
            .join(", ");
        let source = format!(
            "repeatable fn dec Capture(values: List<Int32>) {{\
                function(target) {{ match target.transform {{\
                    Wrap(wrapper, applications) => {{ match target.wrap {{\
                        Before() => {{}} _ => {{}}\
                    }} }} _ => {{}}\
                }} }} }}\n\
             @Capture([{entries}]) fn target(): Void {{}}\n"
        );
        let (mut sources, program, mut sink) = parsed(&source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let rendered = sink.render(zirk_diagnostics::RenderStyle::Human);
        assert!(rendered.contains("E0497"), "{rendered}");
        assert!(
            rendered.contains("aggregate wrapper arguments exceed the element limit of 4096"),
            "{rendered}"
        );
        assert!(rendered.contains("@Capture(["), "{rendered}");
    }

    #[test]
    fn exhausted_wrapper_constant_fuel_reports_the_originating_application() {
        let entries = std::iter::repeat_n(
            "1",
            zirk_sema::type_budget::BudgetKind::ConstantFuel.limit() as usize,
        )
        .collect::<Vec<_>>()
        .join(",");
        let source = format!(
            "repeatable fn dec Capture(values: List<Int32>) {{\
                function(target) {{ match target.transform {{\
                    Wrap(wrapper, applications) => {{ match target.wrap {{\
                        Before() => {{}} _ => {{}}\
                    }} }} _ => {{}}\
                }} }} }}\n\
             @Capture([{entries}]) fn target(): Void {{}}\n"
        );
        let (mut sources, program, mut sink) = parsed(&source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let rendered = sink.render(zirk_diagnostics::RenderStyle::Human);
        assert!(rendered.contains("E0497"), "{rendered}");
        assert!(
            rendered.contains("pure compile-time aggregate evaluation exceeds its deterministic fuel or value-size limit"),
            "{rendered}"
        );
        assert!(rendered.contains("@Capture(["), "{rendered}");
    }

    #[test]
    fn excessive_wrapper_aggregate_depth_reports_the_originating_application() {
        let depth = MAX_WRAPPER_AGGREGATE_DEPTH + 1;
        let mut source = String::from("type Level0 = { value: String };\n");
        for level in 1..=depth {
            source.push_str(&format!(
                "type Level{level} = {{ next: Level{} }};\n",
                level - 1
            ));
        }
        let mut value = "{ value: \"leaf\" }".to_owned();
        for _ in 1..=depth {
            value = format!("{{ next: {value} }}");
        }
        source.push_str(&format!(
            "const fn deep_value(): Level{depth} {{ return {value}; }}\n"
        ));
        source.push_str("repeatable fn dec Capture(value: Level17) { function(target) { match target.transform { Wrap(wrapper, applications) => { match target.wrap { Before() => {} _ => {} } } _ => {} } } }\n");
        source.push_str("@Capture(deep_value()) fn target(): Void {}\n");

        let (mut sources, program, mut sink) = parsed(&source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let rendered = sink.render(zirk_diagnostics::RenderStyle::Human);
        assert!(rendered.contains("E0497"), "{rendered}");
        assert!(
            rendered.contains("aggregate wrapper arguments exceed the nesting limit of 16"),
            "{rendered}"
        );
        assert!(rendered.contains("@Capture(deep_value())"), "{rendered}");
    }

    #[test]
    fn oversized_wrapper_string_reports_the_originating_application() {
        let value = "x".repeat(MAX_WRAPPER_AGGREGATE_BYTES as usize);
        let source = format!(
            "repeatable fn dec Capture(value: String) {{\
                function(target) {{ match target.transform {{\
                    Wrap(wrapper, applications) => {{ match target.wrap {{\
                        Before() => {{}} _ => {{}}\
                    }} }} _ => {{}}\
                }} }} }}\n\
             @Capture(\"{value}\") fn target(): Void {{}}\n"
        );
        let (mut sources, program, mut sink) = parsed(&source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let rendered = sink.render(zirk_diagnostics::RenderStyle::Human);
        assert!(rendered.contains("E0497"), "{rendered}");
        assert!(
            rendered.contains(
                "aggregate wrapper arguments exceed the 262144-byte canonical encoding limit"
            ),
            "{rendered}"
        );
        assert!(rendered.contains("@Capture(\""), "{rendered}");
    }

    #[test]
    fn empty_target_decorators_resolve_then_erase_before_runtime_checking() {
        let (mut sources, program, mut sink) =
            parsed("@Noop fn main(): Void {}\nfn dec Noop() { function(target) {} }");
        let result = expand(&mut sources, &program, &mut sink).expect("expansion succeeds");
        assert!(result.checked.decorator_declarations.is_empty());
        assert!(result.checked.decorator_applications.is_empty());
        assert!(result.program.decorator_declarations.is_empty());
        assert!(result.program.decorator_syntax_spans.is_empty());
        assert!(result.checked.decorator_declarations.is_empty());
        assert!(result.checked.decorator_applications.is_empty());
        assert!(result.program.functions[0].decorators.is_empty());
        assert_eq!(result.resolved.decorator_applications.len(), 1);
    }

    #[test]
    fn decorators_at_the_same_place_of_two_files_are_prepared_together() {
        let declaration =
            "share fn dec Named(name: String) { class(target) { target.warning(name); } }\n";
        let (mut sources, mut program, mut sink) =
            parsed(&format!("{declaration}@Named(\"a\") class A {{}}"));
        let import = "import { Named } from \"./decorator-expansion\";";
        let other = sources.add(SourceFile::new(
            "other.zrk",
            format!(
                "{import:width$}@Named(\"b\") class B {{}}",
                width = declaration.len()
            ),
        ));
        let tokens = tokenize(sources.file(other), &mut sink);
        let second = parse(sources.file(other), &tokens, &mut sink);
        program.imports.extend(second.imports);
        program.classes.extend(second.classes);
        program
            .decorator_syntax_spans
            .extend(second.decorator_syntax_spans);
        let resolved = check_for_decorator_expansion(&mut sources, &program, &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let budget = default_compile_time_budget(CompileTimeLimits::default(), None)
            .unwrap_or_else(|_| panic!("the default limits are valid"));
        let mut prepared =
            together::prepare(&mut sources, &program, &resolved, &[], None, &None, &budget)
                .expect("not cancelled");
        for group in &resolved.decorator_application_groups {
            let application = group.applications.first();
            assert!(prepared.take(group, application, "Inspect").is_some());
        }
    }

    #[test]
    fn the_bodies_of_a_round_are_prepared_together() {
        let declarations = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
            fn dec Named(name: String) { class(target) {\n\
                match target.transform {\n\
                    Augment(builder) => { builder.add_member(MemberDescriptor(name, \"Int32\", \"public\", \"immutable\", true)); }\n\
                    _ => {}\n\
                }\n\
            } }\n";
        let prepare = |classes: &str| {
            let (mut sources, program, mut sink) = parsed(&format!("{declarations}{classes}"));
            let resolved = check_for_decorator_expansion(&mut sources, &program, &mut sink);
            assert!(!sink.has_errors());
            let budget = default_compile_time_budget(CompileTimeLimits::default(), None)
                .unwrap_or_else(|_| panic!("the default limits are valid"));
            let mut prepared =
                together::prepare(&mut sources, &program, &resolved, &[], None, &None, &budget)
                    .expect("not cancelled");
            resolved
                .decorator_application_groups
                .iter()
                .map(|group| {
                    let callable = prepared.take(group, group.applications.first(), "Augment");
                    callable.map(|callable| {
                        callable
                            .execute_application_with_intrinsics_cancellable(Arc::new(
                                AtomicBool::new(false),
                            ))
                            .intrinsics
                            .len()
                    })
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            prepare("@Named(\"a\") class A {}\n@Named(\"b\") class B {}\n@Named(\"c\") class C {}"),
            [Some(1), Some(1), Some(1)]
        );
        assert_eq!(prepare("@Named(\"a\") class A {}"), [Some(1)]);
    }

    #[test]
    fn a_kept_result_is_for_the_same_decorator_the_same_helpers_and_the_same_names() {
        let base = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
            fn inner(): String { return \"id\"; }\n\
            fn helper(): String { return inner(); }\n\
            fn dec Named(extra: String) { class(target) {\n\
                match target.transform {\n\
                    Augment(builder) => { builder.add_member(MemberDescriptor(helper() + extra, \"Int32\", \"public\", \"immutable\", true)); }\n\
                    _ => {}\n\
                }\n\
            } }\n\
            @Named(\"1\") class A {}\n@Named(\"2\") class B {}\nfn other(): Int32 { return 1; }\n";
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!("zirk-decorator-known-{unique}"));
        let expand = |source: &str| {
            let (mut sources, program, mut sink) = parsed(source);
            let result = expand_with_project_cache(
                &mut sources,
                &program,
                &[],
                &directory,
                "/test/known",
                &mut sink,
            )
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
            let members = (result.program.classes.iter())
                .filter(|class| ["A", "B"].contains(&class.name.name.as_str()))
                .flat_map(|class| class.fields.iter().map(|field| field.name.name.clone()))
                .collect::<Vec<_>>();
            (members.join(" "), result.cache_stats.executions)
        };
        assert_eq!(expand(base), ("id1 id2".to_owned(), 2));
        assert_eq!(expand(base), ("id1 id2".to_owned(), 0));
        let changed = |from: &str, to: &str| expand(&base.replace(from, to));
        assert_eq!(changed("return 1", "return 2"), ("id1 id2".to_owned(), 0));
        assert_eq!(changed("\"1\"", "\"7\""), ("id7 id2".to_owned(), 1));
        assert_eq!(changed("\"id\"", "\"no\""), ("no1 no2".to_owned(), 2));
        assert_eq!(
            changed("return inner()", "return \"own\""),
            ("own1 own2".to_owned(), 2)
        );
        assert_eq!(expand(base), ("id1 id2".to_owned(), 2));
        // Two with the same name do not take the place of each other.
        let twice = base.replace(
            "class B {}",
            "class B {}\nmod inside { @Named(\"3\") class A {} }",
        );
        let _ = expand(&twice);
        assert_eq!(expand(&twice).1, 0);
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn persistent_cache_reuses_only_successfully_expanded_decorator_events() {
        let source = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
            @Generated class Widget {}\n\
            fn dec Generated() { class(target) {\n\
                match target.transform {\n\
                    Augment(builder) => { builder.add_member(MemberDescriptor(\"id\", \"Int32\", \"public\", \"immutable\", true)); }\n\
                    _ => {}\n\
                }\n\
            } }";
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let cache_directory = std::env::temp_dir().join(format!("zirk-decorator-cache-{unique}"));

        let (mut cold_sources, cold_program, mut cold_sink) = parsed(source);
        let cold = expand_with_project_cache(
            &mut cold_sources,
            &cold_program,
            &[],
            &cache_directory,
            "/test/project",
            &mut cold_sink,
        )
        .unwrap_or_else(|| {
            panic!(
                "cold expansion failed: {}",
                cold_sink.render(zirk_diagnostics::RenderStyle::Human)
            )
        });
        assert!(cold.cache_stats.misses > 0);
        assert!(cold.cache_stats.executions > 0);

        let (mut warm_sources, warm_program, mut warm_sink) = parsed(source);
        let warm = expand_with_project_cache(
            &mut warm_sources,
            &warm_program,
            &[],
            &cache_directory,
            "/test/project",
            &mut warm_sink,
        )
        .expect("warm expansion succeeds");
        assert!(warm.cache_stats.hits > 0);
        assert_eq!(warm.cache_stats.executions, 0);
        assert_eq!(warm.program, cold.program);
        assert!(warm.checked.decorator_declarations.is_empty());

        let _ = std::fs::remove_dir_all(cache_directory);
    }

    #[test]
    fn persistent_cache_invalidates_one_changed_target_and_reuses_its_peer() {
        let source = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
            fn dec Generated() { class(target) {\n\
                match target.transform {\n\
                    Augment(builder) => { builder.add_member(MemberDescriptor(\"id\", \"Int32\", \"public\", \"immutable\", true)); }\n\
                    _ => {}\n\
                }\n\
            } }\n\
            @Generated class Alpha {}\n\
            @Generated class Bravo {}";
        let changed = source.replace("class Alpha {}", "class Alpho {}");
        // The same program, written in another way.
        let spaced = source.replace("class Alpha {}", "class Alpha{ }");
        assert_eq!(source.len(), changed.len());
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let cache_directory =
            std::env::temp_dir().join(format!("zirk-decorator-cache-same-length-{unique}"));

        let (mut cold_sources, cold_program, mut cold_sink) = parsed(source);
        expand_with_project_cache(
            &mut cold_sources,
            &cold_program,
            &[],
            &cache_directory,
            "/test/project",
            &mut cold_sink,
        )
        .expect("cold expansion succeeds");

        for (source, executions) in [(&spaced, 0), (&changed, 1)] {
            let (mut warm_sources, warm_program, mut warm_sink) = parsed(source);
            let warm = expand_with_project_cache(
                &mut warm_sources,
                &warm_program,
                &[],
                &cache_directory,
                "/test/project",
                &mut warm_sink,
            )
            .expect("expansion after one same-length target edit succeeds");
            assert!(warm.cache_stats.hits > 0);
            assert_eq!(warm.cache_stats.executions, executions);
        }

        let _ = std::fs::remove_dir_all(cache_directory);
    }

    #[test]
    fn persistent_cache_recomputes_changed_metadata_target_and_reuses_unchanged_peer() {
        let source = "class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }\n\
            fn dec Route() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata(\"route\", RouteDescriptor(\"GET\", \"/\" + target.name, target.name, \"Void\", \"application/json\")); } _ => {} } } }\n\
            @Route share fn Alpha(key: Int32): Void {}\n\
            @Route share fn Bravo(key: Int32): Void {}";
        let changed = source.replace("Alpha(key: Int32)", "Alpha(qty: Int32)");
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let cache_directory =
            std::env::temp_dir().join(format!("zirk-framework-metadata-cache-{unique}"));

        let (mut cold_sources, cold_program, mut cold_sink) = parsed(source);
        let cold = expand_with_project_cache(
            &mut cold_sources,
            &cold_program,
            &[],
            &cache_directory,
            "/test/metadata-project",
            &mut cold_sink,
        )
        .unwrap_or_else(|| panic!("{}", cold_sink.render(zirk_diagnostics::RenderStyle::Human)));
        assert_eq!(cold.framework_metadata.len(), 2);

        let (mut changed_sources, changed_program, mut changed_sink) = parsed(&changed);
        let recomputed = expand_with_project_cache(
            &mut changed_sources,
            &changed_program,
            &[],
            &cache_directory,
            "/test/metadata-project",
            &mut changed_sink,
        )
        .unwrap_or_else(|| {
            panic!(
                "{}",
                changed_sink.render(zirk_diagnostics::RenderStyle::Human)
            )
        });
        assert!(recomputed.cache_stats.hits > 0);
        assert!(recomputed.cache_stats.invalidated_entries > 0);
        assert_eq!(recomputed.framework_metadata.len(), 2);
        let cold_bravo = cold
            .framework_metadata
            .iter()
            .find(|entry| entry.target_name == "Bravo")
            .unwrap();
        let cold_alpha = cold
            .framework_metadata
            .iter()
            .find(|entry| entry.target_name == "Alpha")
            .unwrap();
        let new_alpha = recomputed
            .framework_metadata
            .iter()
            .find(|entry| entry.target_name == "Alpha")
            .unwrap();
        let new_bravo = recomputed
            .framework_metadata
            .iter()
            .find(|entry| entry.target_name == "Bravo")
            .unwrap();
        assert_eq!(
            cold_bravo.target_reference.stable_id(),
            new_bravo.target_reference.stable_id()
        );
        assert_ne!(
            cold_alpha.target_reference.stable_id(),
            new_alpha.target_reference.stable_id()
        );

        let _ = std::fs::remove_dir_all(cache_directory);
    }

    #[test]
    fn persistent_cache_tracks_the_member_decorators_that_a_class_reads() {
        let source = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
            fn dec Get(path: String) { method(target) {} }\n\
            fn dec Counted() { class(target) { match target.transform { Augment(builder) => {\n\
                for member in target.members { for applied in member.decorators { for argument in applied.arguments {\n\
                    builder.add_member(MemberDescriptor(argument.value, \"Int32\", \"public\", \"immutable\", true));\n\
                } } }\n\
            } _ => {} } } }\n\
            @Counted class Alpha { construct() {} @Get(\"one\") show(): Void {} }\n\
            @Counted class Bravo { construct() {} @Get(\"two\") show(): Void {} }";
        let changed = source.replace("\"one\"", "\"six\"");
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let cache_directory =
            std::env::temp_dir().join(format!("zirk-decorator-cache-members-{unique}"));
        let run = |source: &str| {
            let (mut sources, program, mut sink) = parsed(source);
            let result = expand_with_project_cache(
                &mut sources,
                &program,
                &[],
                &cache_directory,
                "/test/project",
                &mut sink,
            )
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
            let field = |class: &str| {
                let class = result
                    .program
                    .classes
                    .iter()
                    .find(|candidate| candidate.name.name == class)
                    .expect("the class remains");
                class.fields[0].name.name.clone()
            };
            (result.cache_stats, [field("Alpha"), field("Bravo")])
        };
        let (_, cold) = run(source);
        assert_eq!(cold, ["one", "two"]);
        let (unchanged, _) = run(source);
        assert_eq!(unchanged.executions, 0);
        let (stats, fields) = run(&changed);
        assert_eq!(fields, ["six", "two"]);
        assert!(stats.hits > 0 && stats.executions > 0, "{stats:?}");
        let _ = std::fs::remove_dir_all(cache_directory);
    }

    /// Expands `source` and returns the names of the fields of `class`.
    fn expanded_field_names(source: &str, class: &str) -> Vec<String> {
        let (mut sources, program, mut sink) = parsed(source);
        let result = expand(&mut sources, &program, &mut sink)
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
        let class = result
            .program
            .classes
            .iter()
            .find(|candidate| candidate.name.name == class)
            .expect("the class remains");
        class
            .fields
            .iter()
            .map(|field| field.name.name.clone())
            .collect()
    }

    const MEMBER_DESCRIPTOR: &str = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n";

    #[test]
    fn a_class_decorator_reads_the_parameters_of_its_constructor() {
        let source = format!(
            "{MEMBER_DESCRIPTOR}\
            class Store {{ construct() {{}} }}\n\
            class Log {{ construct() {{}} }}\n\
            fn dec Named(value: String) {{ parameter(target) {{}} }}\n\
            fn dec Injectable() {{ class(target) {{ match target.transform {{ Augment(builder) => {{\n\
                for member in target.members {{ if member.kind == \"constructor\" {{ for parameter in member.parameters {{\n\
                    mut name: String = parameter.name + \"_\" + parameter.type_name;\n\
                    for applied in parameter.decorators {{ for argument in applied.arguments {{ name = name + \"_\" + applied.name + \"_\" + argument.value; }} }}\n\
                    builder.add_member(MemberDescriptor(name, \"Int32\", \"public\", \"immutable\", true));\n\
                }} }} }}\n\
            }} _ => {{}} }} }} }}\n\
            @Injectable class Service {{ construct(private store: Store, @Named(\"audit\") log: Log) {{}} }}"
        );
        assert_eq!(
            expanded_field_names(&source, "Service"),
            ["store_Store", "log_Log_Named_audit"]
        );
    }

    #[test]
    fn a_class_decorator_reads_the_parameters_of_its_methods() {
        let source = format!(
            "{MEMBER_DESCRIPTOR}\
            fn dec Path(name: String = \"\") {{ parameter(target) {{}} }}\n\
            fn dec Controller() {{ class(target) {{ match target.transform {{ Augment(builder) => {{\n\
                for member in target.members {{ for parameter in member.parameters {{ for applied in parameter.decorators {{\n\
                    builder.add_member(MemberDescriptor(member.name + \"_\" + parameter.name + \"_\" + applied.name, \"Int32\", \"public\", \"immutable\", true));\n\
                }} }} }}\n\
            }} _ => {{}} }} }} }}\n\
            @Controller class Items {{ construct() {{}} show(@Path id: Int32, plain: Int32): Void {{}} }}\n\
            class Other {{ construct() {{}} hidden(@Path id: Int32): Void {{}} }}"
        );
        assert_eq!(expanded_field_names(&source, "Items"), ["show_id_Path"]);
        assert!(expanded_field_names(&source, "Other").is_empty());
    }

    #[test]
    fn a_method_decorator_reads_the_decorators_of_its_parameters() {
        let source = "fn dec Path(name: String) { parameter(target) {} }\n\
            fn dec Get() { method(target) { for parameter in target.parameters { for applied in parameter.decorators {\n\
                for argument in applied.arguments { target.error(parameter.name + \" \" + applied.name + \" \" + argument.value); }\n\
            } } } }\n\
            class Items { construct() {} @Get show(@Path(\"code\") id: Int32): Void {} }";
        let (mut sources, program, mut sink) = parsed(source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let rendered = sink.render(zirk_diagnostics::RenderStyle::Human);
        assert!(rendered.contains("id Path code"), "{rendered}");
    }

    #[test]
    fn a_class_decorator_reads_the_families_of_other_decorators() {
        let source = format!(
            "{MEMBER_DESCRIPTOR}\
            contract AppDecorator {{}}\n\
            contract RouteDecorator implements AppDecorator {{}}\n\
            contract InputDecorator implements AppDecorator {{}}\n\
            fn dec Query(name: String = \"\") implements RouteDecorator, InputDecorator {{ method(target) {{}} parameter(target) {{}} }}\n\
            fn dec Foreign() {{ method(target) {{}} }}\n\
            fn dec Controller() {{ class(target) {{ match target.transform {{ Augment(builder) => {{\n\
                for member in target.members {{ for applied in member.decorators {{\n\
                    mut name: String = applied.name;\n\
                    for family in applied.families {{ name = name + \"_\" + family.package_name + \"_\" + family.name; }}\n\
                    builder.add_member(MemberDescriptor(name, \"Int32\", \"public\", \"immutable\", true));\n\
                }} }}\n\
            }} _ => {{}} }} }} }}\n\
            @Controller class Items {{ construct() {{}} @Query find(): Void {{}} @Foreign other(): Void {{}} }}"
        );
        assert_eq!(
            expanded_field_names(&source, "Items"),
            [
                "Query_local_RouteDecorator_local_AppDecorator_local_InputDecorator",
                "Foreign"
            ]
        );
    }

    #[test]
    fn a_decorator_reads_the_case_of_an_enum_as_its_value_or_its_name() {
        let source = "enum Mode { Fast, Slow }\n\
            enum Code { Accepted -> 202, Gone -> 410 }\n\
            fn dec Status(code: Code, mode: Mode = Mode.Slow, others: List<Mode> = [Mode.Fast, Mode.Slow]) { method(target) {} }\n\
            fn dec Controller() { class(target) { for member in target.members { for applied in member.decorators { for argument in applied.arguments {\n\
                mut text: String = argument.value;\n\
                for one in argument.values { text = text + \"+\" + one; }\n\
                target.error(argument.name + \" \" + text);\n\
            } } } } }\n\
            @Controller class Items { construct() {} @Status(Code.Accepted) show(): Void {} }";
        let (mut sources, program, mut sink) = parsed(source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let rendered = sink.render(zirk_diagnostics::RenderStyle::Human);
        for expected in ["code 202", "mode Slow", "others +Fast+Slow"] {
            assert!(rendered.contains(expected), "{expected}: {rendered}");
        }
    }

    /// A duration has no text form, so describing it is an error.
    #[test]
    fn parameter_decorators_are_described_only_for_the_decorators_that_read_them() {
        let program = |body: &str| {
            format!(
                "fn dec Tuned(time: Duration) {{ parameter(target) {{}} }}\n\
                fn dec Reader() {{ class(target) {{ {body} }} }}\n\
                @Reader class Items {{ construct(@Tuned(5s) speed: Int32) {{}} }}"
            )
        };
        let expands = |body: &str| {
            let source = program(body);
            let (mut sources, program, mut sink) = parsed(&source);
            let expanded = expand(&mut sources, &program, &mut sink).is_some();
            (expanded, sink.render(zirk_diagnostics::RenderStyle::Human))
        };
        let (expanded, rendered) =
            expands("for member in target.members { for applied in member.decorators { } }");
        assert!(expanded, "{rendered}");
        let (expanded, rendered) = expands(
            "for member in target.members { for parameter in member.parameters { for applied in parameter.decorators { } } }",
        );
        assert!(!expanded);
        assert!(
            rendered.contains("cannot read the arguments of `@Tuned`"),
            "{rendered}"
        );
    }

    #[test]
    fn persistent_cache_key_tracks_arguments_helpers_decorator_and_project_globals() {
        let base = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
            fn field_suffix(): String { return \"\"; }\n\
            fn dec Generated(type_name: String) { class(target) { match target.transform {\n\
                Augment(builder) => { builder.add_member(MemberDescriptor(\"id\" + field_suffix(), type_name, \"public\", \"immutable\", false)); }\n\
                _ => {}\n\
            } } }\n\
            @Generated(\"Int32\") class Widget {}";
        let variants = [
            (
                "argument",
                base.replace("@Generated(\"Int32\")", "@Generated(\"String\")"),
            ),
            ("helper", base.replace("return \"\";", "return \"x\";")),
            (
                "decorator",
                base.replace(
                    "\"id\" + field_suffix()",
                    "\"generated_id\" + field_suffix()",
                ),
            ),
        ];

        for (input, changed_source) in variants {
            let unique = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock is after the Unix epoch")
                .as_nanos();
            let cache_directory =
                std::env::temp_dir().join(format!("zirk-decorator-cache-key-{input}-{unique}"));
            for source in [base.to_owned(), changed_source] {
                let (mut sources, program, mut sink) = parsed(&source);
                let expanded = expand_with_project_cache(
                    &mut sources,
                    &program,
                    &[],
                    &cache_directory,
                    "/test/project",
                    &mut sink,
                )
                .unwrap_or_else(|| {
                    panic!(
                        "{input} expansion failed: {}",
                        sink.render(zirk_diagnostics::RenderStyle::Human)
                    )
                });
                if source == base {
                    assert!(
                        expanded.cache_stats.executions > 0,
                        "{input} cold execution"
                    );
                } else {
                    assert!(
                        expanded.cache_stats.invalidated_entries > 0,
                        "{input} invalidation"
                    );
                    assert!(expanded.cache_stats.executions > 0, "{input} recomputation");
                }
            }
            let _ = std::fs::remove_dir_all(cache_directory);
        }

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let cache_directory =
            std::env::temp_dir().join(format!("zirk-decorator-cache-global-{unique}"));
        let global = |readonly| ProjectGlobalSpec {
            name: "feature_flag".into(),
            type_name: "Boolean".into(),
            type_source: None,
            readonly,
            has_explicit_default: false,
            default_function: None,
            span: None,
        };
        let mut previous = None;
        for readonly in [false, true] {
            let (mut sources, program, mut sink) = parsed(base);
            let expanded = expand_with_project_cache(
                &mut sources,
                &program,
                &[global(readonly)],
                &cache_directory,
                "/test/project",
                &mut sink,
            )
            .unwrap_or_else(|| {
                panic!(
                    "project-global expansion failed: {}",
                    sink.render(zirk_diagnostics::RenderStyle::Human)
                )
            });
            if previous.is_some() {
                assert!(expanded.cache_stats.invalidated_entries > 0);
                assert!(expanded.cache_stats.executions > 0);
            }
            previous = Some(expanded.cache_stats);
        }
        let _ = std::fs::remove_dir_all(cache_directory);
    }

    /// The arguments are gone when the expanded program is checked, so the first
    /// check has to refuse them.
    #[test]
    fn a_class_argument_must_declare_the_contract_that_the_decorator_asks_for() {
        for (argument, accepted) in [
            ("One(Yes)", true),
            ("One(No)", false),
            ("Many(Yes, No)", false),
            ("Many(No)", false),
            ("Listed([Yes, No])", false),
            ("Listed([Yes])", true),
        ] {
            let source = format!(
                "contract Guard {{}}\n\
                class Yes implements Guard {{ construct() {{}} }}\n\
                class No {{ construct() {{}} }}\n\
                fn dec One(guard: Class<Guard>) {{ function(target) {{}} }}\n\
                fn dec Many(...guards: Class<Guard>) {{ function(target) {{}} }}\n\
                fn dec Listed(guards: List<Class<Guard>> = []) {{ function(target) {{}} }}\n\
                @{argument} fn main(): Void {{}}"
            );
            let (mut sources, program, mut sink) = parsed(&source);
            let expanded = expand(&mut sources, &program, &mut sink);
            let rendered = sink.render(zirk_diagnostics::RenderStyle::Human);
            assert_eq!(expanded.is_some(), accepted, "{argument}: {rendered}");
            assert_eq!(
                rendered.contains("Class<No>"),
                !accepted,
                "{argument}: {rendered}"
            );
        }
    }

    #[test]
    fn persistent_cache_key_tracks_the_class_behind_a_name() {
        let base = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
            contract Guard {}\n\
            class First implements Guard {}\n\
            class Other implements Guard {}\n\
            type Chosen = First;\n\
            fn dec Generated(guard: Class<Guard> = Chosen) { class(target) { match target.transform {\n\
                Augment(builder) => { builder.add_member(MemberDescriptor(\"made_\" + guard.name, \"Int32\", \"public\", \"immutable\", false)); }\n\
                _ => {}\n\
            } } }\n\
            @Generated class Widget {}";
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let cache_directory =
            std::env::temp_dir().join(format!("zirk-decorator-cache-class-{unique}"));
        for class in ["First", "Other"] {
            let source = base.replace("Chosen = First", &format!("Chosen = {class}"));
            let (mut sources, program, mut sink) = parsed(&source);
            let expanded = expand_with_project_cache(
                &mut sources,
                &program,
                &[],
                &cache_directory,
                "/test/project",
                &mut sink,
            )
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
            assert!(expanded.cache_stats.executions > 0, "{class}");
            let widget = expanded
                .program
                .classes
                .iter()
                .find(|found| found.name.name == "Widget")
                .unwrap();
            assert_eq!(widget.fields[0].name.name, format!("made_{class}"));
        }
        let _ = std::fs::remove_dir_all(cache_directory);
    }

    #[test]
    fn persistent_cache_reuses_unchanged_aggregate_and_invalidates_only_its_target() {
        let base = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
            fn dec Generated(type_name: String) { class(target) { match target.transform {\n\
                Augment(builder) => { builder.add_member(MemberDescriptor(\"id\", type_name, \"public\", \"immutable\", false)); }\n\
                _ => {}\n\
            } } }\n\
            @Generated(\"Int32\") class First {}\n\
            @Generated(\"String\") class Stable {}";
        let changed = base.replace("@Generated(\"Int32\")", "@Generated(\"Float\")");
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let cache_directory =
            std::env::temp_dir().join(format!("zirk-decorator-cache-target-isolation-{unique}"));

        let (mut sources, program, mut sink) = parsed(base);
        let cold = expand_with_project_cache(
            &mut sources,
            &program,
            &[],
            &cache_directory,
            "/test/project",
            &mut sink,
        )
        .expect("cold expansion succeeds");
        assert!(cold.cache_stats.executions > 0);

        let (mut sources, program, mut sink) = parsed(&changed);
        let warm = expand_with_project_cache(
            &mut sources,
            &program,
            &[],
            &cache_directory,
            "/test/project",
            &mut sink,
        )
        .expect("changed aggregate expansion succeeds");
        assert!(warm.cache_stats.hits > 0, "unchanged target should be warm");
        assert!(
            warm.cache_stats.invalidated_entries > 0,
            "changed aggregate must invalidate its target entry"
        );
        assert!(warm.cache_stats.executions > 0, "changed target recomputes");
        let _ = std::fs::remove_dir_all(cache_directory);
    }

    #[test]
    fn corrupt_cache_recomputes_to_the_same_expansion_as_a_cold_build() {
        let source = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
            fn dec Mark() { class(target) { match target.transform { Augment(builder) => { builder.add_member(MemberDescriptor(\"id\", \"Int32\", \"public\", \"immutable\", false)); } _ => {} } } }\n\
            @Mark class Widget {}";
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let cache_directory =
            std::env::temp_dir().join(format!("zirk-decorator-cache-corrupt-{unique}"));
        let (mut cold_sources, cold_program, mut cold_sink) = parsed(source);
        let cold = expand_with_project_cache(
            &mut cold_sources,
            &cold_program,
            &[],
            &cache_directory,
            "/test/project",
            &mut cold_sink,
        )
        .expect("cold expansion");
        // All of them: a system lists them in the order that it wants.
        for entry in std::fs::read_dir(&cache_directory).unwrap() {
            std::fs::write(entry.unwrap().path(), b"not valid cache json").unwrap();
        }

        let (mut warm_sources, warm_program, mut warm_sink) = parsed(source);
        let recomputed = expand_with_project_cache(
            &mut warm_sources,
            &warm_program,
            &[],
            &cache_directory,
            "/test/project",
            &mut warm_sink,
        )
        .expect("corrupt cache is ignored and recomputed");
        assert_eq!(recomputed.program, cold.program);
        assert!(recomputed.cache_stats.invalidated_entries > 0);
        assert!(recomputed.cache_stats.executions > 0);
        let _ = std::fs::remove_dir_all(cache_directory);
    }

    #[test]
    fn generated_diagnostics_retain_the_complete_later_round_origin_chain() {
        let (mut sources, program, mut sink) = parsed(
            "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
             fn dec Add() { class(target) { match target.transform {\n\
                 Augment(builder) => { builder.add_member(MemberDescriptor(\"broken\", \"MissingType\", \"public\", \"immutable\", true)); }\n\
                 _ => {}\n\
             } } }\n\
             fn dec Schedule() { class(target) { match target.transform {\n\
                 Augment(builder) => { builder.apply_to_target(\"Add\"); }\n\
                 _ => {}\n\
             } } }\n\
             @Schedule class Widget {}",
        );
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let diagnostic = sink
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.message.contains("MissingType"))
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
        assert_eq!(diagnostic.location.as_ref().unwrap().line, 3);
        assert!(diagnostic.related.len() >= 2);
        assert!(diagnostic.related[0].message.contains("@Add"));
        assert!(diagnostic.related[1].message.contains("@Schedule"));
        assert_eq!(diagnostic.related[0].location.line, 7);
        assert_eq!(diagnostic.related[1].location.line, 10);
    }

    #[test]
    fn failed_and_cancelled_cached_expansions_never_publish_entries() {
        let invalid_source = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
            @Generated class Widget {}\n\
            fn dec Generated() { class(target) { match target.transform {\n\
                Augment(builder) => { builder.add_member(MemberDescriptor(\"broken\", \"MissingType\", \"public\", \"immutable\", true)); }\n\
                _ => {}\n\
            } } }";
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let failed_cache = std::env::temp_dir().join(format!("zirk-decorator-failed-{unique}"));
        let (mut sources, program, mut sink) = parsed(invalid_source);
        assert!(
            expand_with_project_cache(
                &mut sources,
                &program,
                &[],
                &failed_cache,
                "/test/project",
                &mut sink,
            )
            .is_none()
        );
        assert!(!failed_cache.exists());

        let cancelled_cache =
            std::env::temp_dir().join(format!("zirk-decorator-cancelled-{unique}"));
        let (mut sources, program, mut sink) = parsed(invalid_source);
        let cancellation = Arc::new(AtomicBool::new(true));
        assert!(
            expand_with_project_cache_cancellable(
                &mut sources,
                &program,
                &[],
                cancellation,
                &cancelled_cache,
                "/test/project",
                &mut sink,
            )
            .is_none()
        );
        assert!(!cancelled_cache.exists());
    }

    #[test]
    fn expansion_budget_caps_rounds_and_discards_an_oversized_application() {
        let limits = ExpansionLimits {
            rounds: 3,
            nodes_per_expansion: 1,
            bytes_per_expansion: 1024,
            nodes_per_compilation: 10,
            bytes_per_compilation: 2048,
        };
        let mut budget = ExpansionBudget::new(limits);
        for _ in 0..3 {
            budget.begin_round().unwrap();
        }
        assert_eq!(
            budget.begin_round(),
            Err(ExpansionLimitFailure::Rounds { limit: 3 })
        );
        assert_eq!(budget.rounds, 3);

        let event = CompileTimeIntrinsicEvent {
            operation: "builder.add_member".into(),
            arguments: vec![CompileTimeInput::String("generated".into())],
            span: Span::empty(2),
        };
        assert_eq!(
            budget.stage_generated_output(&[event], None),
            Err(ExpansionLimitFailure::GeneratedNodes { limit: 1 })
        );
        assert_eq!(budget.generated_nodes, 0);
        assert_eq!(budget.generated_bytes, 0);
    }

    #[test]
    fn expansion_budget_enforces_whole_compilation_output_limits() {
        let limits = ExpansionLimits {
            rounds: 3,
            nodes_per_expansion: 10,
            bytes_per_expansion: 1024,
            nodes_per_compilation: 1,
            bytes_per_compilation: 2048,
        };
        let mut budget = ExpansionBudget::new(limits);
        let event = CompileTimeIntrinsicEvent {
            operation: "builder.add_descriptor".into(),
            arguments: vec![CompileTimeInput::String("schema".into())],
            span: Span::empty(4),
        };
        assert_eq!(
            budget.stage_generated_output(&[event], None),
            Err(ExpansionLimitFailure::GeneratedNodes { limit: 1 })
        );
        assert_eq!(budget.generated_nodes, 0);
        assert_eq!(budget.generated_bytes, 0);

        let limits = ExpansionLimits {
            nodes_per_compilation: 10,
            bytes_per_compilation: 1,
            ..limits
        };
        let mut byte_budget = ExpansionBudget::new(limits);
        let event = CompileTimeIntrinsicEvent {
            operation: "builder.add_descriptor".into(),
            arguments: vec![CompileTimeInput::String("schema".into())],
            span: Span::empty(4),
        };
        assert_eq!(
            byte_budget.stage_generated_output(&[event], None),
            Err(ExpansionLimitFailure::GeneratedBytes { limit: 1 })
        );
        assert_eq!(byte_budget.generated_nodes, 0);
        assert_eq!(byte_budget.generated_bytes, 0);
    }

    #[test]
    fn generated_method_budget_includes_the_copied_helper_signature_and_body() {
        let (_sources, program, _sink) = parsed("fn helper<T>(value: T): T { return value; }");
        let mut budget = ExpansionBudget::new(ExpansionLimits {
            rounds: 3,
            nodes_per_expansion: 16,
            bytes_per_expansion: 4096,
            nodes_per_compilation: 64,
            bytes_per_compilation: 8192,
        });
        let event = CompileTimeIntrinsicEvent {
            operation: "builder.add_method".into(),
            arguments: vec![CompileTimeInput::TypedRecord {
                identity: zirk_interpreter::CompileTimeRecordIdentity::Object(1),
                type_name: "MethodDescriptor".into(),
                field_types: vec![
                    ("name".into(), "String".into()),
                    ("function_name".into(), "String".into()),
                ],
                fields: vec![
                    ("name".into(), CompileTimeInput::String("identity".into())),
                    (
                        "function_name".into(),
                        CompileTimeInput::String("helper".into()),
                    ),
                ],
            }],
            span: Span::empty(1),
        };
        assert_eq!(
            budget.stage_generated_output(&[event], Some(&program)),
            Err(ExpansionLimitFailure::GeneratedNodes { limit: 16 })
        );
        assert_eq!(budget.generated_nodes, 0);
        assert_eq!(budget.generated_bytes, 0);
    }

    #[test]
    fn expansion_output_limit_is_source_linked_and_returns_no_checked_program() {
        let (mut sources, program, mut sink) = parsed(
            "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
             @Emit class Widget {}\n\
             fn dec Emit() { class(target) {\n\
                 match target.transform {\n\
                     Augment(builder) => { builder.add_member(MemberDescriptor(\"generated\", \"String\", \"public\", \"immutable\", false)); }\n\
                     _ => {}\n\
                 }\n\
             } }",
        );
        let result = expand_inner_with_limits(
            &mut sources,
            &program,
            &[],
            None,
            ExpansionLimits {
                rounds: 3,
                nodes_per_expansion: 1,
                bytes_per_expansion: 1024,
                nodes_per_compilation: 10,
                bytes_per_compilation: 2048,
            },
            &mut sink,
        );
        assert!(
            result.is_none(),
            "over-budget output is never checked or returned"
        );
        let diagnostic = sink
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.code == Code::new("ZCT009"))
            .expect("the deterministic output limit becomes a compiler diagnostic");
        assert!(diagnostic.message.contains("@Emit"));
        assert!(diagnostic.message.contains("class `Widget`"));
        assert!(diagnostic.message.contains("generated nodes"));
        assert!(diagnostic.location.is_some());
        assert!(diagnostic.snippet.is_some());
    }

    #[test]
    fn compile_time_lowering_executes_pure_entry_and_records_helper_sources() {
        let (mut sources, program, mut sink) = parsed(
            "fn helper(): Int32 { return 4; }\n\
             fn entry(): Int32 { return helper() + 3; }\n\
             fn main(): Void {}",
        );
        let checked = check_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let prepared =
            lower_compile_time_callable(&program, &checked, "entry", CompileTimeLimits::default())
                .expect("pure entry and helper lower into verified compile-time IR");
        assert_eq!(prepared.entry(), "entry");
        assert_eq!(
            prepared
                .helper_dependencies()
                .iter()
                .map(|identity| identity.name.as_str())
                .collect::<Vec<_>>(),
            ["helper"]
        );
        assert!(
            prepared.helper_dependencies()[0].span.end
                > prepared.helper_dependencies()[0].span.start
        );
        assert!(matches!(
            prepared.execute(Vec::new()),
            ExecutionResult::Completed { value: Some(value) }
                if value.as_signed_integer().is_some_and(|(_, value)| value == 7)
        ));
    }

    #[test]
    fn decorator_body_is_rechecked_lowered_and_executed_with_its_pure_helpers() {
        let (mut sources, program, _sink) = parsed(
            "fn helper(): Int32 { return 7; }\n\
             fn dec Pure() { function(target) { return helper(); } }\n\
             @Pure fn target(): Void {}",
        );
        let prepared = lower_decorator_body_callable(
            &mut sources,
            &program,
            "Pure",
            DecoratorTargetKind::Function,
            CompileTimeLimits::default(),
        )
        .expect("pure decorator body is semantically rechecked and lowered");
        assert_eq!(prepared.helper_dependencies().len(), 1);
        assert_eq!(prepared.helper_dependencies()[0].name, "helper");
        assert!(matches!(
            prepared.execute(Vec::new()),
            ExecutionResult::Completed { value: Some(value) }
                if value.as_signed_integer().is_some_and(|(_, value)| value == 7)
        ));
    }

    #[test]
    fn decorator_body_lowering_rejects_unknown_target_capabilities() {
        let (mut sources, program, _sink) = parsed(
            "fn dec Unknown() { function(target) { target.name; } }\n\
             @Unknown fn target(): Void {}",
        );
        let failures = match lower_decorator_body_callable(
            &mut sources,
            &program,
            "Unknown",
            DecoratorTargetKind::Function,
            CompileTimeLimits::default(),
        ) {
            Ok(_) => panic!("target access stays closed until its typed capability is lowered"),
            Err(failures) => failures,
        };
        assert!(
            failures
                .iter()
                .any(|failure| failure.message.contains("name"))
        );
    }

    #[test]
    fn decorator_application_callable_evaluates_its_typed_source_arguments() {
        let (mut sources, program, mut sink) = parsed(
            "fn helper(value: Int32): Int32 { return value + 2; }\n\
             @Pure(5) fn target(): Void {}\n\
             fn dec Pure(amount: Int32) { function(target) {\n\
                 if target.name == \"target\" && target.kind == \"function\" &&\n\
                    target.type_name == \"Void\" &&\n\
                    target.signature == \"() -> Void\" {\n\
                     return helper(amount);\n\
                 }\n\
                 return helper(0);\n\
             } }",
        );
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let application = resolved
            .decorator_applications
            .first()
            .expect("one typed decorator application");
        let mut metadata = DecoratorTargetInputData::new(&sources, application);
        assert!(find_decorator_target_data(
            &program,
            application,
            &mut metadata
        ));
        assert_eq!(metadata.ty, "Void", "{metadata:?}");
        assert_eq!(metadata.signature, "() -> Void", "{metadata:?}");
        let prepared = lower_decorator_application_callable(
            &mut sources,
            &program,
            application,
            CompileTimeLimits::default(),
        )
        .expect("typed application is wrapped in a checked compile-time entry");
        let result = prepared.execute_application();
        assert!(
            matches!(
                &result,
                ExecutionResult::Completed { value: Some(value) }
                    if value.as_signed_integer().is_some_and(|(_, value)| value == 7)
            ),
            "{result:?}"
        );
    }

    #[test]
    fn inspection_phase_executes_pure_control_flow_and_explicit_context_metadata() {
        let (mut sources, program, mut sink) = parsed(
            "fn helper(value: Int32): Int32 { return value + 2; }\n\
             @Inspect fn work(): Void {}\n\
             fn dec Inspect() { function(item) {\n\
                 match item.transform {\n\
                     Inspect(context) => {\n\
                         if context.phase == \"Inspect\" && context.target.name == item.name {\n\
                             return helper(40);\n\
                         }\n\
                         return 0;\n\
                     }\n\
                     _ => { return 1; }\n\
                 }\n\
             } }",
        );
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let application = resolved
            .decorator_applications
            .first()
            .expect("one function application resolves");
        let prepared = lower_decorator_application_callable(
            &mut sources,
            &program,
            application,
            CompileTimeLimits::default(),
        )
        .expect("Inspect is phase-specialized before portable IR lowering");
        let execution = prepared.execute_application();
        assert!(
            matches!(
                &execution,
                ExecutionResult::Completed { value: Some(value) }
                    if value.as_signed_integer().is_some_and(|(_, value)| value == 42)
            ),
            "{execution:?}"
        );
        assert!(
            expand(&mut sources, &program, &mut sink).is_some(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    }

    #[test]
    fn compile_time_profile_executes_collections_loops_helpers_and_closures() {
        let (mut sources, program, mut sink) = parsed(
            "fn increment(value: Int32): Int32 { return value + 1; }\n\
             @Evaluate fn work(): Void {}\n\
             fn dec Evaluate() { function(target) {\n\
                 match target.transform {\n\
                     Inspect(_) => {\n\
                         inmut double: Fn(Int32) => Int32 = (value: Int32): Int32 => value * 2;\n\
                         inmut values: Array<Int32> = [1, 2, 3];\n\
                         mut count: Int32 = 0;\n\
                         while count < 3 { count += 1; }\n\
                         if increment(double(20)) + count + values.length == 47 { return 42; }\n\
                         return 0;\n\
                     }\n\
                     _ => {}\n\
                 }\n\
             } }",
        );
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let application = resolved
            .decorator_applications
            .first()
            .expect("the function application resolves");
        let prepared = lower_decorator_application_callable(
            &mut sources,
            &program,
            application,
            CompileTimeLimits::default(),
        )
        .unwrap_or_else(|failures| {
            panic!("pure loops, local collections, helper calls and closures lower: {failures:?}")
        });
        let execution = prepared.execute_application();
        assert!(
            matches!(
                &execution,
                ExecutionResult::Completed { value: Some(value) }
                    if value.as_signed_integer().is_some_and(|(_, value)| value == 42)
            ),
            "{execution:?}"
        );
    }

    #[test]
    fn repeatable_inspection_context_exposes_its_typed_application_group() {
        let (mut sources, program, mut sink) = parsed(
            "repeatable fn dec Inspect(label: String) { function(item) {\n\
                 match item.transform {\n\
                     Inspect(context, group) => {\n\
                         if context.phase == \"Inspect\" && context.target.name == item.name &&\n\
                             context.applications.length == 2 && group.length == 2 {\n\
                             return 42;\n\
                         }\n\
                         return 0;\n\
                     }\n\
                     _ => { return 1; }\n\
                 }\n\
             } }\n\
             @Inspect(\"first\") @Inspect(\"second\") fn work(): Void {}",
        );
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let group = resolved
            .decorator_application_groups
            .iter()
            .find(|group| group.decorator_name == "Inspect")
            .expect("repeatable applications are grouped");
        let prepared = lower_decorator_application_group_callable(
            &mut sources,
            &program,
            group,
            CompileTimeLimits::default(),
        )
        .expect("group phase payload lowers to a typed list");
        let execution = prepared.execute_application_group();
        assert!(
            matches!(
                &execution,
                ExecutionResult::Completed { value: Some(value) }
                    if value.as_signed_integer().is_some_and(|(_, value)| value == 42)
            ),
            "{execution:?}"
        );
    }

    #[test]
    fn target_type_snapshot_answers_declared_contract_implementation_queries() {
        let (mut sources, program, mut sink) = parsed(
            "contract Base {}\n\
             contract Length implements Base {}\n\
             @HasLength class User implements Length {}\n\
             fn dec HasLength() { class(target) {\n\
                 if target.type.implements(Length) && target.type.implements(Base) { return 1; }\n\
                 return 0;\n\
             } }",
        );
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let application = resolved
            .decorator_applications
            .first()
            .expect("class decorator application resolves");
        let prepared = lower_decorator_application_callable(
            &mut sources,
            &program,
            application,
            CompileTimeLimits::default(),
        )
        .expect("target type contract query lowers as a pure callable");
        let result = prepared.execute_application();
        assert!(
            matches!(
                &result,
                ExecutionResult::Completed { value: Some(value) }
                    if value.as_signed_integer().is_some_and(|(_, value)| value == 1)
            ),
            "{result:?}"
        );
    }

    #[test]
    fn generic_target_parameters_expose_their_declared_contract_constraints() {
        let (mut sources, program, mut sink) = parsed(
            "contract Root {}\n\
             contract Label implements Root {}\n\
             class Box<T from Label> { @Verify value: T; }\n\
             fn take<T from Label>(@Verify value: T): Void {}\n\
             fn dec Verify() {\n\
                 attribute(target) {\n\
                     if target.type.implements(Label) && target.type.implements(Root) { return 42; }\n\
                     return 0;\n\
                 }\n\
                 parameter(target) {\n\
                     if target.type.implements(Label) && target.type.implements(Root) { return 42; }\n\
                     return 0;\n\
                 }\n\
             }",
        );
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        assert_eq!(resolved.decorator_applications.len(), 2);
        for application in &resolved.decorator_applications {
            let prepared = lower_decorator_application_callable(
                &mut sources,
                &program,
                application,
                CompileTimeLimits::default(),
            )
            .expect("generic type constraints are available in the target snapshot");
            assert!(
                matches!(
                    prepared.execute_application(),
                    ExecutionResult::Completed { value: Some(value) }
                        if value.as_signed_integer().is_some_and(|(_, value)| value == 42)
                ),
                "target={application:?}"
            );
        }
    }

    #[test]
    fn class_target_snapshot_exposes_supported_typed_metadata_to_the_executor() {
        let (mut sources, program, mut sink) = parsed(
            "contract Base {}\n\
             contract Tagged implements Base {}\n\
             @Inspect class Crate<T from Tagged> implements Tagged {\n\
                 private mut secret: String;\n\
                 public inmut id: Int32;\n\
                 public open(value: Int32): String { return \"ok\"; }\n\
             }\n\
             fn dec Inspect() { class(target) {\n\
                 if target.name == \"Crate\" && target.kind == \"class\" &&\n\
                    target.type.name == \"Crate\" && target.visibility == \"private\" &&\n\
                    target.is_abstract == false && target.members.length == 2 &&\n\
                    target.members[0].name == \"id\" &&\n\
                    target.members[0].kind == \"attribute\" &&\n\
                    target.members[0].type_name == \"Int32\" &&\n\
                    target.members[0].mutability == \"immutable\" &&\n\
                    target.members[1].kind == \"method\" && target.members[1].has_body &&\n\
                    target.type_parameters.length == 1 &&\n\
                    target.type_parameters[0].name == \"T\" &&\n\
                    target.type_parameters[0].constraints.length == 1 &&\n\
                    target.type_parameters[0].constraints[0] == \"Tagged\" &&\n\
                    target.type_parameters[0].variance == \"invariant\" &&\n\
                    target.contracts.length == 2 &&\n\
                    target.source_file == \"decorator-expansion.zrk\" &&\n\
                    target.source_start != \"\" && target.source_end != \"\" {\n\
                     return 1;\n\
                 }\n\
                 return 0;\n\
             } }",
        );
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let application = resolved
            .decorator_applications
            .first()
            .expect("one class target resolves");
        let mut target_data = DecoratorTargetInputData::new(&sources, application);
        assert!(find_decorator_target_data(
            &program,
            application,
            &mut target_data
        ));
        target_data.contracts = contracts_for_target_data(&program, &target_data);
        assert_eq!(target_data.type_parameters.len(), 1);
        assert_eq!(target_data.type_parameters[0].name, "T");
        assert_eq!(target_data.type_parameters[0].constraints, ["Tagged"]);
        assert_eq!(target_data.contracts, ["Tagged", "Base"]);
        assert_eq!(target_data.members.len(), 2);
        let prepared = lower_decorator_application_callable(
            &mut sources,
            &program,
            application,
            CompileTimeLimits::default(),
        )
        .expect("typed target metadata is available to the compile-time callable");
        let result = prepared.execute_application();
        assert!(
            matches!(
                &result,
                ExecutionResult::Completed { value: Some(value) }
                    if value.as_signed_integer().is_some_and(|(_, value)| value == 1)
            ),
            "{result:?}"
        );
    }

    #[test]
    fn target_metadata_collections_are_deeply_immutable_to_decorator_code() {
        let (mut sources, program, mut sink) = parsed(
            "@Mutate class User { public id: Int32; }\n\
             fn dec Mutate() { class(target) { target.members.add(\"captured\"); } }",
        );
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let application = resolved
            .decorator_applications
            .first()
            .expect("one class application resolves");
        let failures = match lower_decorator_application_callable(
            &mut sources,
            &program,
            application,
            CompileTimeLimits::default(),
        ) {
            Err(failures) => failures,
            Ok(_) => panic!("target metadata collections are exposed as strict values"),
        };
        assert!(
            failures.iter().any(|failure| {
                failure.code == "E0457"
                    || failure.code == "E0496"
                    || failure.message.contains("inmut::strict")
            }),
            "{failures:?}"
        );
    }

    #[test]
    fn expansion_executes_repeatable_groups_with_each_typed_application() {
        let source = "repeatable fn dec Evaluate(divisor: Int32) {\n\
             function(target) { for application in applications {\n\
                 if target.kind == \"function\" {\n\
                     inmut quotient: Decimal = 12 / application.arguments.divisor;\n\
                 }\n\
             } }\n\
             }\n\
             @Evaluate(3) @Evaluate(0) fn fails(): Void {}";
        let (mut sources, program, mut sink) = parsed(source);
        let result = expand(&mut sources, &program, &mut sink);
        assert!(result.is_none(), "division by zero must fail expansion");
        assert!(
            sink.diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.code.as_str() == "ZCT006"),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        assert!(
            sink.diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.message.contains("@Evaluate")
                    && diagnostic.message.contains("fails"))
        );
    }

    #[test]
    fn expansion_converts_deterministic_decorator_throws_into_target_diagnostics() {
        let (mut sources, program, mut sink) = parsed(
            "fn dec Crash() { function(target) { throw InvalidArgumentError(\"rejected\"); } }\n\
             @Crash fn run(): Void {}",
        );
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let diagnostic = sink
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.code == Code::new("ZCT006"))
            .unwrap_or_else(|| {
                panic!(
                    "a deterministic throw becomes a compile-time diagnostic: {}",
                    sink.render(zirk_diagnostics::RenderStyle::Human)
                )
            });
        assert!(diagnostic.message.contains("@Crash"));
        assert!(diagnostic.message.contains("during Inspect"));
        assert!(diagnostic.message.contains("run"));
        assert!(diagnostic.location.is_some());
        assert!(
            diagnostic
                .cause
                .as_deref()
                .is_some_and(|cause| { cause.contains("deterministic compile-time execution") })
        );
    }

    #[test]
    fn compile_time_lowering_rejects_effectful_transitive_helpers() {
        let (mut sources, program, mut sink) = parsed(
            "extern \"C\" fn host(value: Int32): Int32;\n\
             fn helper(): Int32 { unsafe { commit { host(1); } } return 2; }\n\
             fn entry(): Int32 { return helper(); }\n\
             fn main(): Void {}",
        );
        let checked = check_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let failures = match lower_compile_time_callable(
            &program,
            &checked,
            "entry",
            CompileTimeLimits::default(),
        ) {
            Ok(_) => panic!("transitive output has no compile-time effect contract"),
            Err(failures) => failures,
        };
        assert!(failures.iter().any(|failure| failure.code == "ZCT005"));
    }

    #[test]
    fn compile_time_callable_materializes_application_strings_in_its_own_arena() {
        let (mut sources, program, mut sink) = parsed(
            "fn helper(value: String): String { return value + \"!\"; }\n\
             fn entry(value: String): Boolean { return helper(value) == \"zirk!\"; }\n\
             fn main(): Void {}",
        );
        let checked = check_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let prepared =
            lower_compile_time_callable(&program, &checked, "entry", CompileTimeLimits::default())
                .expect("string argument helper graph is compile-time safe");
        assert!(matches!(
            prepared.execute_inputs(vec![CompileTimeInput::String("zirk".into())]),
            ExecutionResult::Completed {
                value: Some(Value::Boolean(true))
            }
        ));
        assert!(matches!(
            prepared.execute_inputs(vec![CompileTimeInput::String("other".into())]),
            ExecutionResult::Completed {
                value: Some(Value::Boolean(false))
            }
        ));
    }

    #[test]
    fn compile_time_sequence_input_can_apply_a_deduplication_and_cardinality_policy() {
        let (mut sources, program, mut sink) = parsed(
            "fn entry(applications: List<String>): UInt64 {\n\
                 mut unique: List<String> = List();\n\
                 for application in applications {\n\
                     if !unique.contains(application) { unique.add(application); }\n\
                 }\n\
                 return unique.length;\n\
             }\n\
             fn main(): Void {}",
        );
        let checked = check_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let prepared =
            lower_compile_time_callable(&program, &checked, "entry", CompileTimeLimits::default())
                .expect("pure sequence policy lowers into compile-time IR");
        let repeated = CompileTimeInput::Sequence(vec![
            CompileTimeInput::String("auth".into()),
            CompileTimeInput::String("cache".into()),
            CompileTimeInput::String("auth".into()),
        ]);
        assert!(matches!(
            prepared.execute_inputs(vec![repeated]),
            ExecutionResult::Completed { value: Some(value) }
                if value.as_unsigned_integer().is_some_and(|(_, value)| value == 2)
        ));
    }

    #[test]
    fn compile_time_repeatable_records_expose_typed_application_arguments() {
        let (mut sources, program, mut sink) = parsed(
            "class ApplicationArguments { name: String; }\n\
             class Application { arguments: ApplicationArguments; }\n\
             fn entry(applications: List<Application>): UInt64 {\n\
                 mut unique: List<String> = List();\n\
                 for application in applications {\n\
                     if !unique.contains(application.arguments.name) {\n\
                         unique.add(application.arguments.name);\n\
                     }\n\
                 }\n\
                 return unique.length;\n\
             }\n\
             fn main(): Void {}",
        );
        let checked = check_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let prepared =
            lower_compile_time_callable(&program, &checked, "entry", CompileTimeLimits::default())
                .expect("typed application record traversal is compile-time safe");
        let application = |name: &str| {
            CompileTimeInput::Record(vec![CompileTimeInput::Record(vec![
                CompileTimeInput::String(name.into()),
            ])])
        };
        assert!(matches!(
            prepared.execute_inputs(vec![CompileTimeInput::Sequence(vec![
                application("auth"),
                application("cache"),
                application("auth"),
            ])]),
            ExecutionResult::Completed { value: Some(value) }
                if value.as_unsigned_integer().is_some_and(|(_, value)| value == 2)
        ));
    }

    #[test]
    fn repeatable_decorator_executes_once_with_typed_source_ordered_applications() {
        let (mut sources, program, mut sink) = parsed(
            "repeatable fn dec Sum(step: Int32) {\n\
                 function(target) {\n\
                     mut total: Int32 = 0;\n\
                     for application in applications { total += application.arguments.step; }\n\
                     return total;\n\
                 }\n\
             }\n\
             @Sum(1) @Sum(2) @Sum(3) fn run(): Void {}",
        );
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let group = resolved
            .decorator_application_groups
            .iter()
            .find(|group| group.decorator_name == "Sum")
            .expect("repeatable applications resolve to a group");
        assert_eq!(group.applications.len(), 3);
        let prepared = lower_decorator_application_group_callable(
            &mut sources,
            &program,
            group,
            CompileTimeLimits::default(),
        )
        .expect("repeatable applications lower to a typed payload");
        assert!(
            matches!(
                prepared.execute_application_group(),
                ExecutionResult::Completed { value: Some(value) }
                    if value.as_signed_integer().is_some_and(|(_, value)| value == 6)
            ),
            "group applications preserve each typed argument and order"
        );
        let result = expand(&mut sources, &program, &mut sink);
        assert!(
            result.is_some(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    }

    #[test]
    fn repeatable_applications_support_decorator_defined_deduplication_and_cardinality() {
        let (mut sources, program, mut sink) = parsed(
            r#"repeatable fn dec Unique(name: String) {
                 function(target) {
                     mut unique: List<String> = List();
                     for application in applications {
                         if !unique.contains(application.arguments.name) {
                             unique.add(application.arguments.name);
                         }
                     }
                     if applications.length != 3 { return applications.length; }
                     return unique.length;
                 }
             }
             @Unique("auth") @Unique("cache") @Unique("auth") fn run(): Void {}"#,
        );
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let group = resolved
            .decorator_application_groups
            .iter()
            .find(|group| group.decorator_name == "Unique")
            .expect("repeatable applications resolve to a group");
        let prepared = lower_decorator_application_group_callable(
            &mut sources,
            &program,
            group,
            CompileTimeLimits::default(),
        )
        .expect("the duplicate policy body is a pure typed callable");
        assert!(matches!(
            prepared.execute_application_group(),
            ExecutionResult::Completed { value: Some(value) }
                if value.as_unsigned_integer().is_some_and(|(_, value)| value == 2)
        ));
        assert!(
            expand(&mut sources, &program, &mut sink).is_some(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    }

    #[test]
    fn repeatable_application_payload_rejects_mutation() {
        let (mut sources, program, mut sink) = parsed(
            "repeatable fn dec Mutate(name: String) {\n\
                 function(target) {\n\
                     for application in applications {\n\
                         applications.add(application);\n\
                     }\n\
                 }\n\
             }\n\
             @Mutate(\"one\") @Mutate(\"two\") fn run(): Void {}",
        );
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let group = resolved
            .decorator_application_groups
            .iter()
            .find(|group| group.decorator_name == "Mutate")
            .expect("repeatable applications resolve to a group");
        let failures = match lower_decorator_application_group_callable(
            &mut sources,
            &program,
            group,
            CompileTimeLimits::default(),
        ) {
            Err(failures) => failures,
            Ok(_) => panic!("the strict applications binding cannot be mutated"),
        };
        assert!(
            failures.iter().any(|failure| {
                failure.code == "E0457"
                    || failure.code == "E0496"
                    || failure.message.contains("inmut::strict")
            }),
            "{failures:?}"
        );
    }

    #[test]
    fn repeatable_application_argument_records_reject_mutation() {
        let (mut sources, program, mut sink) = parsed(
            "repeatable fn dec Mutate(name: String) {\n\
                 function(target) {\n\
                     for application in applications {\n\
                         application.arguments.name = \"mutated\";\n\
                     }\n\
                 }\n\
             }\n\
             @Mutate(\"one\") @Mutate(\"two\") fn run(): Void {}",
        );
        let _resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(sink.has_errors(), "application arguments stay immutable");
        assert!(
            sink.diagnostics().iter().any(|diagnostic| {
                diagnostic.code == Code::new("E0496")
                    && diagnostic
                        .message
                        .contains("mutation through an aliased or shared field")
            }),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    }

    #[test]
    fn coordinator_resolves_and_erases_all_five_decorator_targets() {
        let (mut sources, program, mut sink) = parsed(
            "@Noop class User {\n\
                 @Noop id: Int32;\n\
                 @Noop read(@Noop index: Int32): Void {}\n\
                 construct(@Noop initial: Int32) {}\n\
             }\n\
             @Noop fn run(@Noop value: Int32): Void {}\n\
             fn dec Noop() { class(target) {} attribute(target) {} function(target) {} method(target) {} parameter(target) {} }",
        );
        let result = expand(&mut sources, &program, &mut sink).expect("all targets expand");
        assert_eq!(result.resolved.decorator_applications.len(), 7);
        for kind in [
            DecoratorTargetKind::Class,
            DecoratorTargetKind::Attribute,
            DecoratorTargetKind::Function,
            DecoratorTargetKind::Method,
            DecoratorTargetKind::Parameter,
        ] {
            assert!(
                result
                    .resolved
                    .decorator_applications
                    .iter()
                    .any(|application| application.target_kind == kind)
            );
        }
        assert!(result.program.decorator_declarations.is_empty());
        assert!(result.program.decorator_syntax_spans.is_empty());
        assert!(result.program.classes[0].decorators.is_empty());
        assert!(result.program.classes[0].fields[0].decorators.is_empty());
        assert!(result.program.classes[0].methods[0].decorators.is_empty());
        assert!(
            result.program.classes[0].methods[0].params[0]
                .decorators
                .is_empty()
        );
        assert!(
            result.program.classes[0].constructors[0].params[0]
                .decorators
                .is_empty()
        );
        assert!(result.program.functions[0].decorators.is_empty());
        assert!(result.program.functions[0].params[0].decorators.is_empty());

        let module = zirk_ir::lower(&result.program, &result.checked);
        zirk_ir::verify(&module).expect("lowering consumes the final erased program");
        assert!(
            module.functions.iter().all(|function| {
                !function.name.contains("Noop") && !function.name.contains("$zirk.decorator")
            }),
            "decorator declaration symbols must not reach runtime IR"
        );
        assert!(
            module.externs.iter().all(|external| {
                !external.name.contains("Noop") && !external.name.contains("$zirk.decorator")
            }),
            "decorator metadata must not become runtime externs"
        );
    }

    #[test]
    fn framework_metadata_emission_is_detached_and_target_local_for_all_targets() {
        let source = "class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }\n\
             fn dec Route() {\n\
                 class(target) { match target.transform { Augment(builder) => { builder.emit_metadata(\"route\", RouteDescriptor(\"GET\", \"/{target.kind}/{target.name}/{target.source_start}\", \"list_items\", \"List<Item>\", \"application/json\")); } _ => {} } }\n\
                 attribute(target) { match target.transform { Augment(builder) => { builder.emit_metadata(\"route\", RouteDescriptor(\"GET\", \"/{target.kind}/{target.name}/{target.source_start}\", \"list_items\", \"List<Item>\", \"application/json\")); } _ => {} } }\n\
                 function(target) { match target.transform { Augment(builder) => { builder.emit_metadata(\"route\", RouteDescriptor(\"GET\", \"/{target.kind}/{target.name}/{target.source_start}\", \"list_items\", \"List<Item>\", \"application/json\")); } _ => {} } }\n\
                 method(target) { match target.transform { Augment(builder) => { builder.emit_metadata(\"route\", RouteDescriptor(\"GET\", \"/{target.kind}/{target.name}/{target.source_start}\", \"list_items\", \"List<Item>\", \"application/json\")); } _ => {} } }\n\
                 parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata(\"route\", RouteDescriptor(\"GET\", \"/{target.kind}/{target.name}/{target.source_start}\", \"list_items\", \"List<Item>\", \"application/json\")); } _ => {} } }\n\
             }\n\
             @Route class Controller { @Route id: Int32; @Route item(@Route id: Int32): Void {} }\n\
             contract NamedValue {}\n\
             @Route share fn generic<T from NamedValue>(value: T): T throws InvalidArgumentError { return value; }";
        let (mut sources, program, mut sink) = parsed(source);
        let result = expand(&mut sources, &program, &mut sink)
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
        assert_eq!(result.framework_metadata.len(), 5);
        assert!(result.framework_metadata.windows(2).all(|pair| {
            (
                pair[0].target_reference.package(),
                pair[0].target_reference.module(),
                pair[0].target_reference.stable_id(),
                pair[0].schema.as_str(),
                pair[0].application_span.start,
            ) <= (
                pair[1].target_reference.package(),
                pair[1].target_reference.module(),
                pair[1].target_reference.stable_id(),
                pair[1].schema.as_str(),
                pair[1].application_span.start,
            )
        }));
        for kind in [
            DecoratorTargetKind::Class,
            DecoratorTargetKind::Attribute,
            DecoratorTargetKind::Function,
            DecoratorTargetKind::Method,
            DecoratorTargetKind::Parameter,
        ] {
            assert!(
                result
                    .framework_metadata
                    .iter()
                    .any(|record| record.target_kind == kind)
            );
        }
        assert!(result.framework_metadata.iter().all(|record| {
            record.schema == "route"
                && record.record_type == "RouteDescriptor"
                && record.application_span.file == record.target_span.file
                && !record.target_name.is_empty()
                && record.target_reference.package() == "<local>"
                && record.target_reference.declaration() == record.target_name
                && record.target_reference.stable_id().starts_with("sha256:")
                && matches!(
                    &record.target_metadata,
                    CompileTimeInput::Record(values)
                        if values.first() == Some(&CompileTimeInput::String(record.target_name.clone()))
                )
        }));
        let generic_reference = result
            .framework_metadata
            .iter()
            .find(|record| record.target_name == "generic")
            .expect("generic handler metadata is emitted");
        let CompileTimeInput::Record(target_metadata) = &generic_reference.target_metadata else {
            panic!("the target snapshot is a typed record");
        };
        assert!(matches!(
            target_metadata.get(3),
            Some(CompileTimeInput::String(signature))
                if signature.contains("<T from NamedValue>(value: T) -> T throws InvalidArgumentError")
        ));
        assert_eq!(generic_reference.target_reference.package(), "<local>");
        assert_eq!(generic_reference.target_reference.visibility(), "public");
        assert!(
            generic_reference
                .target_reference
                .source_anchor()
                .starts_with("<local>:decorator-expansion.zrk:function:")
        );
        assert!(
            generic_reference
                .target_reference
                .contract_fingerprint()
                .starts_with("sha256:")
        );
    }

    #[test]
    fn framework_metadata_emission_rejects_unknown_schemas_and_malformed_records() {
        for (schema, record_fields, record_args) in [
            (
                "routes",
                "public method: String, public path: String, public handler: String, public response_type: String, public media_types: String",
                "\"GET\", \"/items\", \"list_items\", \"List<Item>\", \"application/json\"",
            ),
            (
                "route",
                "public method: String, public path: String, public handler: String, public response_type: String",
                "\"GET\", \"/items\", \"list_items\", \"List<Item>\"",
            ),
        ] {
            let source = format!(
                "class RouteDescriptor {{ construct({record_fields}) {{}} }}\n\
                 @Route fn list(): Void {{}}\n\
                 fn dec Route() {{ function(target) {{ match target.transform {{ Augment(builder) => {{ builder.emit_metadata(\"{schema}\", RouteDescriptor({record_args})); }} _ => {{}} }} }} }}"
            );
            let (mut sources, program, mut sink) = parsed(&source);
            assert!(expand(&mut sources, &program, &mut sink).is_none());
            assert!(
                sink.diagnostics().iter().any(|diagnostic| {
                    diagnostic.code == Code::new("E0497") && diagnostic.message.contains("metadata")
                }),
                "{}",
                sink.render(zirk_diagnostics::RenderStyle::Human)
            );
        }

        let private_route = r#"class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
            fn dec Route() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", "/private", "secret", "Void", "application/json")); } _ => {} } } }
            @Route fn secret(): Void {}"#;
        let (mut sources, program, mut sink) = parsed(private_route);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        assert!(sink.diagnostics().iter().any(|diagnostic| {
            diagnostic.code == Code::new("E0497")
                && diagnostic
                    .message
                    .contains("inaccessible route target `secret`")
        }));
    }

    #[test]
    fn framework_metadata_emission_checks_declared_field_types_even_for_empty_sequences() {
        let source = r#"class RouteParameterDescriptor {
                construct(
                    public parameter: String,
                    public position: String,
                    public label: String,
                    public type_name: String,
                    public binding: String,
                    public key: String,
                    public validators: Array<Int32>,
                ) {}
            }
            fn empty_ints(): Array<Int32> { return []; }
            fn dec Query() {
                parameter(target) {
                    match target.transform {
                        Augment(builder) => {
                            builder.emit_metadata(
                                "route_parameter",
                                RouteParameterDescriptor(
                                    target.name, "0", target.name, target.type_name,
                                    "query", "page", empty_ints(),
                                ),
                            );
                        }
                        _ => {}
                    }
                }
            }
            fn list(@Query page: Int32): Void {}"#;
        let (mut sources, program, mut sink) = parsed(source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        assert!(
            sink.diagnostics().iter().any(|diagnostic| {
                diagnostic.code == Code::new("E0497")
                    && diagnostic
                        .message
                        .contains("incompatible declared field types")
            }),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    }

    #[test]
    fn duplicate_provider_metadata_reports_both_applications() {
        let source = r#"class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
            fn no_dependencies(): Array<String> { return []; }
            fn dec Provider() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor("Logger", "", target.name, "", "application", no_dependencies())); } _ => {} } } }
            @Provider share fn LoggerA(): Void {}
            @Provider share fn LoggerB(): Void {}"#;
        let (mut sources, program, mut sink) = parsed(source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let duplicate = sink
            .diagnostics()
            .iter()
            .find(|diagnostic| {
                diagnostic
                    .message
                    .contains("duplicate framework metadata key")
            })
            .expect("duplicate provider key is diagnosed");
        assert!(
            duplicate
                .related
                .iter()
                .any(|related| { related.message.contains("LoggerA") })
        );
    }

    #[test]
    fn route_parameter_metadata_is_limited_to_parameter_targets() {
        let source = r#"class RouteParameterDescriptor { construct(public parameter: String, public position: String, public label: String, public type_name: String, public binding: String, public key: String, public validators: Array<String>) {} }
            fn dec Query() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, "0", "page", target.type_name, "query", "page", ["required"])); } _ => {} } } parameter(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route_parameter", RouteParameterDescriptor(target.name, "0", "page", target.type_name, "query", "page", ["required"])); } _ => {} } } }
            fn list(@Query page: Int32): Void {}"#;
        let (mut sources, program, mut sink) = parsed(source);
        let result = expand(&mut sources, &program, &mut sink)
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
        assert_eq!(result.framework_metadata.len(), 1);
        assert_eq!(result.framework_metadata[0].schema, "route_parameter");
        assert_eq!(
            result.framework_metadata[0].target_kind,
            DecoratorTargetKind::Parameter
        );

        let invalid = source.replace("fn list(@Query page", "@Query fn list(page");
        let (mut sources, program, mut sink) = parsed(&invalid);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        assert!(
            sink.diagnostics()
                .iter()
                .any(|diagnostic| { diagnostic.message.contains("only for a parameter target") }),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    }

    #[test]
    fn declaration_reference_ids_ignore_checkout_absolute_paths() {
        let source = r#"class RouteDescriptor { construct(public method: String, public path: String, public handler: String, public response_type: String, public media_types: String) {} }
            fn dec Route() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("route", RouteDescriptor("GET", "/items", target.name, "Void", "application/json")); } _ => {} } } }
            @Route share fn list(): Void {}"#;
        let mut ids = Vec::new();
        for name in [
            "/tmp/checkout-one/src/main.zrk",
            "/Users/another-user/checkout-two/src/main.zrk",
        ] {
            let mut sources = SourceMap::new();
            let file = sources.add(SourceFile::new(name, source));
            let mut sink = DiagnosticSink::new();
            let tokens = tokenize(sources.file(file), &mut sink);
            let program = parse(sources.file(file), &tokens, &mut sink);
            let result = expand(&mut sources, &program, &mut sink)
                .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
            ids.push(
                result.framework_metadata[0]
                    .target_reference
                    .stable_id()
                    .to_owned(),
            );
        }
        assert_eq!(ids[0], ids[1]);
    }

    #[test]
    fn metadata_inspection_uses_the_matching_value_for_all_five_target_kinds() {
        let (mut sources, program, mut sink) = parsed(
            "@Describe class User {\n\
                 @Describe label: String;\n\
                 @Describe read(@Describe index: Int32): Void {}\n\
                 construct(@Describe initial: Int32) {}\n\
             }\n\
             @Describe fn run(@Describe value: Int32): Void {}\n\
             fn dec Describe() {\n\
                 class(meta) { meta.note(\"{meta.kind}:{meta.name}\"); }\n\
                 attribute(meta) { meta.note(\"{meta.kind}:{meta.name}\"); }\n\
                 function(meta) { meta.note(\"{meta.kind}:{meta.name}\"); }\n\
                 method(meta) { meta.note(\"{meta.kind}:{meta.name}\"); }\n\
                 parameter(meta) { meta.note(\"{meta.kind}:{meta.name}\"); }\n\
             }",
        );
        let result = expand(&mut sources, &program, &mut sink)
            .expect("metadata-only inspection succeeds for each target kind");
        let applications = &result.resolved.decorator_applications;
        for kind in [
            DecoratorTargetKind::Class,
            DecoratorTargetKind::Attribute,
            DecoratorTargetKind::Function,
            DecoratorTargetKind::Method,
            DecoratorTargetKind::Parameter,
        ] {
            assert!(
                applications
                    .iter()
                    .any(|application| application.target_kind == kind),
                "missing {kind:?} application"
            );
        }
        let messages = sink
            .diagnostics()
            .iter()
            .map(|diagnostic| diagnostic.message.as_str())
            .collect::<Vec<_>>();
        for expected in [
            "class:User",
            "attribute:label",
            "function:run",
            "method:read",
            "parameter:initial",
            "parameter:value",
        ] {
            assert!(
                messages.iter().any(|message| message.contains(expected)),
                "missing target metadata `{expected}` in {messages:?}"
            );
        }
    }

    #[test]
    fn target_parameter_metadata_preserves_default_arguments_for_factory_generation() {
        let (mut sources, program, mut sink) = parsed(
            "@Check fn with_default(value: String = \"fallback\"): Void {}\n\
             fn dec Check() { function(target) {\n\
                 if target.name == \"with_default\" && target.parameters.length == 1 &&\n\
                     target.parameters[0].name == \"value\" && target.parameters[0].has_default {\n\
                     return 1;\n\
                 }\n\
                 return 0;\n\
             } }",
        );
        let result = expand(&mut sources, &program, &mut sink)
            .expect("typed default parameter metadata is available to expansion");
        assert!(result.origins.is_empty());
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    }

    #[test]
    fn compile_time_target_accessors_cover_each_target_and_filter_private_members() {
        let (mut sources, program, mut sink) = parsed(
            "contract Base {}\n\
             contract Tagged implements Base {}\n\
             @Check class User<T from Tagged> implements Tagged {\n\
                 private mut secret: String;\n\
                 @Check public mut label: String;\n\
                 @Check read(@Check index: Int32): Void {}\n\
             }\n\
             class Holder { construct(@Check public mut initial: Int32) {} }\n\
             @Check fn run(@Check value: Int32): Void {}\n\
             fn dec Check() {\n\
                 class(target) { if target.name == \"User\" && target.visibility == \"private\" &&\n\
                     target.type_parameters.length == 1 &&\n\
                     target.contracts.length == 2 &&\n\
                     target.members.length == 2 && target.source_file == \"decorator-expansion.zrk\" &&\n\
                     target.source_start != \"\" && target.source_end != \"\" { return 1; } return 0; }\n\
                 attribute(target) { if target.name == \"initial\" && target.type_name == \"Int32\" { return 1; }\n\
                     if target.name == \"label\" && target.type_name == \"String\" &&\n\
                     target.visibility == \"public\" && target.mutability == \"mutable\" { return 1; } return 0; }\n\
                 function(target) { if target.name == \"run\" && target.signature == \"(value: Int32) -> Void\" &&\n\
                     target.parameters.length == 1 && target.has_body && !target.is_static &&\n\
                     target.parameters[0].name == \"value\" && target.parameters[0].type_name == \"Int32\" &&\n\
                     target.parameters[0].position == 0 && !target.parameters[0].is_optional &&\n\
                     !target.is_abstract { return 1; } return 0; }\n\
                 method(target) { if target.name == \"read\" && target.signature == \"(index: Int32) -> Void\" &&\n\
                     target.parameters.length == 1 && target.has_body && !target.is_static &&\n\
                     !target.is_abstract { return 1; } return 0; }\n\
                 parameter(target) { if target.name == \"value\" && target.type_name == \"Int32\" &&\n\
                     target.position == \"0\" && !target.is_optional && !target.is_variadic { return 1; }\n\
                     if target.name == \"index\" && target.position == \"0\" && target.has_body { return 1; }\n\
                     if target.name == \"initial\" && target.position == \"0\" &&\n\
                         target.visibility == \"public\" && target.mutability == \"mutable\" { return 1; } return 0; }\n\
             }",
        );
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        // The parameter that is also a field has both blocks.
        assert_eq!(resolved.decorator_applications.len(), 8);
        for application in &resolved.decorator_applications {
            let prepared = lower_decorator_application_callable(
                &mut sources,
                &program,
                application,
                CompileTimeLimits::default(),
            )
            .unwrap_or_else(|failures| panic!("{application:?}: {failures:?}"));
            let result = prepared.execute_application();
            assert!(
                matches!(&result,
                    ExecutionResult::Completed { value: Some(value) }
                        if value.as_signed_integer().is_some_and(|(_, value)| value == 1)),
                "metadata accessor failed for {:?}: {result:?}",
                application.target_kind
            );
        }
    }

    #[test]
    fn builder_operations_fail_closed_with_a_source_location() {
        let (mut sources, program, mut sink) = parsed(
            "@Validate fn main(): Void {}\nfn dec Validate() { function(target) { builder.add_member(\"generated\"); } }",
        );
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let diagnostic = sink
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.code == Code::new("E0497"))
            .expect("unsupported target operation diagnostic");
        assert!(diagnostic.location.is_some());
        assert!(diagnostic.message.contains("Validate"));
    }

    #[test]
    fn augment_builder_intrinsic_is_captured_inside_the_isolated_executor() {
        let source = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
             @Build class Widget {}\n\
             fn dec Build() { class(target) {\n\
                 match target.transform {\n\
                     Inspect(context) => { target.note(\"class inspection completed\"); }\n\
                     Augment(builder) => { builder.add_member(MemberDescriptor(\"generated\", \"String\", \"public\", \"immutable\", false)); }\n\
                     _ => {}\n\
                 }\n\
             } }";
        let (mut sources, program, mut sink) = parsed(source);
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let application = resolved
            .decorator_applications
            .iter()
            .find(|application| application.decorator_name == "Build")
            .unwrap();
        let prepared = lower_decorator_application_callable_for_phase_with_budget(
            &mut sources,
            &program,
            application,
            "Augment",
            CompileTimeLimits::default(),
            CompileTimeBudget::new(1_000_000, 32 * 1024 * 1024).unwrap(),
        )
        .unwrap_or_else(|failures| panic!("{failures:?}"));
        let execution = prepared
            .execute_application_with_intrinsics_cancellable(Arc::new(AtomicBool::new(false)));
        assert!(matches!(
            execution.result,
            ExecutionResult::Completed { .. }
        ));
        assert_eq!(execution.intrinsics.len(), 1);
        assert_eq!(execution.intrinsics[0].operation, "builder.add_member");
        assert!(matches!(
            execution.intrinsics[0].arguments.as_slice(),
            [CompileTimeInput::TypedRecord {
                identity: zirk_interpreter::CompileTimeRecordIdentity::Object(_),
                type_name,
                fields,
                ..
            }]
                if type_name == "MemberDescriptor"
                    && fields == &vec![
                        ("name".into(), CompileTimeInput::String("generated".into())),
                        ("type_name".into(), CompileTimeInput::String("String".into())),
                        ("visibility".into(), CompileTimeInput::String("public".into())),
                        ("mutability".into(), CompileTimeInput::String("immutable".into())),
                        ("is_static".into(), CompileTimeInput::Value(Value::Boolean(false))),
                    ]
        ));
    }

    #[test]
    fn builder_operation_fuel_is_bounded_per_expansion_and_compilation() {
        let source = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
             @Build class Widget {}\n\
             fn dec Build() { class(target) {\n\
                 match target.transform { Augment(builder) => {\n\
                     builder.add_member(MemberDescriptor(\"first\", \"String\", \"public\", \"immutable\", false)); builder.add_member(MemberDescriptor(\"second\", \"String\", \"public\", \"immutable\", false));\n\
                 } _ => {} }\n\
             } }";
        let (mut sources, program, mut sink) = parsed(source);
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let application = resolved
            .decorator_applications
            .iter()
            .find(|application| application.decorator_name == "Build")
            .unwrap();
        let per_expansion_budget =
            CompileTimeBudget::new_with_builder_operations(100_000, 4 * 1024 * 1024, 10).unwrap();
        let prepared = lower_decorator_application_callable_with_budget(
            &mut sources,
            &program,
            application,
            CompileTimeLimits {
                builder_operations: 1,
                ..CompileTimeLimits::default()
            },
            per_expansion_budget,
        )
        .unwrap_or_else(|failures| panic!("{failures:?}"));
        let execution = prepared
            .execute_application_with_intrinsics_cancellable(Arc::new(AtomicBool::new(false)));
        assert!(matches!(
            execution.result,
            ExecutionResult::LimitFailure(zirk_interpreter::LimitFailure::BuilderOperations)
        ));

        let single_source = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
             @Build class Widget {}\n\
             fn dec Build() { class(target) {\n\
                 match target.transform { Augment(builder) => { builder.add_member(MemberDescriptor(\"one\", \"String\", \"public\", \"immutable\", false)); } _ => {} }\n\
             } }";
        let (mut sources, program, mut sink) = parsed(single_source);
        let resolved =
            check_for_decorator_expansion_with_globals(&mut sources, &program, &[], &mut sink);
        assert!(
            !sink.has_errors(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let application = resolved
            .decorator_applications
            .iter()
            .find(|application| application.decorator_name == "Build")
            .unwrap();
        let aggregate_budget =
            CompileTimeBudget::new_with_builder_operations(100_000, 4 * 1024 * 1024, 1).unwrap();
        let prepared = lower_decorator_application_callable_with_budget(
            &mut sources,
            &program,
            application,
            CompileTimeLimits::default(),
            aggregate_budget.clone(),
        )
        .unwrap_or_else(|failures| panic!("{failures:?}"));
        let execute = || {
            prepared
                .execute_application_with_intrinsics_cancellable(Arc::new(AtomicBool::new(false)))
        };
        assert!(matches!(
            execute().result,
            ExecutionResult::Completed { .. }
        ));
        assert_eq!(aggregate_budget.remaining_builder_operations(), 0);
        assert!(matches!(
            execute().result,
            ExecutionResult::LimitFailure(zirk_interpreter::LimitFailure::BuilderOperations)
        ));
    }

    #[test]
    fn class_augment_materializes_a_validated_public_field() {
        let source = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
             @Build class Widget {}\n\
             fn dec Build() { class(target) {\n\
                 match target.transform {\n\
                     Inspect(context) => { target.note(\"class inspection completed\"); }\n\
                     Augment(builder) => { builder.add_member(MemberDescriptor(\"generated\", \"Int32\", \"public\", \"immutable\", false)); }\n\
                     _ => {}\n\
                 }\n\
             } }";
        let (mut sources, program, mut sink) = parsed(source);
        let result = expand(&mut sources, &program, &mut sink)
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
        assert!(!sink.has_errors());
        assert!(sink.diagnostics().iter().any(|diagnostic| {
            diagnostic.severity == Severity::Note
                && diagnostic.message.contains("class inspection completed")
        }));
        let widget = result
            .program
            .classes
            .iter()
            .find(|class| class.name.name == "Widget")
            .expect("the decorated class remains in the expanded program");
        let generated = widget
            .fields
            .iter()
            .find(|field| field.name.name == "generated")
            .expect("the typed builder delta becomes a class field");
        assert_eq!(generated.ty.name, "Int32");
        assert_eq!(generated.visibility, Visibility::Public);
        assert_eq!(generated.mutability, Mutability::Immutable);
        assert!(!generated.is_static);
        assert!(generated.decorators.is_empty());
    }

    #[test]
    fn class_augment_adds_a_contract_then_rechecks_conformance() {
        let source = "contract Named { name: String; }\n\
             class ContractDescriptor { construct(public name: String) {} }\n\
             @AddNamed class User { name: String; }\n\
             fn dec AddNamed() { class(target) {\n\
                 match target.transform {\n\
                     Augment(builder) => { builder.add_contract(ContractDescriptor(\"Named\")); }\n\
                     _ => {}\n\
                 }\n\
             } }";
        let (mut sources, program, mut sink) = parsed(source);
        let result = expand(&mut sources, &program, &mut sink)
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
        let user = result
            .program
            .classes
            .iter()
            .find(|class| class.name.name == "User")
            .expect("decorated class remains in the expanded program");
        assert_eq!(user.implements.len(), 1);
        assert_eq!(user.implements[0].name, "Named");
        let resolved_user = result
            .checked
            .classes
            .iter()
            .find(|class| class.name == "User")
            .expect("generated contract is represented in the checked program");
        assert!(
            resolved_user
                .contracts
                .iter()
                .any(|contract| { result.checked.contracts[*contract as usize].name == "Named" })
        );
    }

    #[test]
    fn class_augment_materializes_a_typed_static_runtime_descriptor() {
        let source = "class RouteDescriptor { method: String; path: String; construct(method: String, path: String) { this.method = method; this.path = path; } }\n\
             @AddRoute class Routes {}\n\
             fn dec AddRoute() { class(target) {\n\
                 match target.transform {\n\
                     Augment(builder) => { builder.add_descriptor(\"route\", RouteDescriptor(\"GET\", \"/users\")); }\n\
                     _ => {}\n\
                 }\n\
             } }\n\
             fn routePath(): String { return Routes.route.path; }";
        let (mut sources, program, mut sink) = parsed(source);
        let result = expand(&mut sources, &program, &mut sink)
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
        let routes = result
            .program
            .classes
            .iter()
            .find(|class| class.name.name == "Routes")
            .expect("decorated class remains in the expanded program");
        let descriptor = routes
            .fields
            .iter()
            .find(|field| field.name.name == "route")
            .expect("descriptor becomes a static class field");
        assert!(descriptor.is_static);
        assert_eq!(descriptor.ty.name, "RouteDescriptor");
        assert!(matches!(descriptor.default, Some(Expr::Call(_))));
        assert!(result.checked.classes.iter().any(|class| {
            class.name == "Routes" && class.field("route").is_some_and(|field| field.is_static)
        }));
    }

    #[test]
    fn registry_aggregation_rejects_mixed_entry_types_before_commit() {
        let source = "class TextEntry { construct(public value: String) {} }\n\
             class NumberEntry { construct(public value: Int32) {} }\n\
             fn dec Text() { class(target) { match target.transform {\n\
                 Augment(builder) => { builder.add_registry_entry(\"entries\", TextEntry(\"a\")); }\n\
                 _ => {} } } }\n\
             fn dec Number() { class(target) { match target.transform {\n\
                 Augment(builder) => { builder.add_registry_entry(\"entries\", NumberEntry(1)); }\n\
                 _ => {} } } }\n\
             @Text @Number class Catalog {}";
        let (mut sources, program, mut sink) = parsed(source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let diagnostic = sink
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.code == Code::new("E0497"))
            .expect("incompatible registry element types are rejected");
        assert!(diagnostic.message.contains("registry `entries`"));
        assert!(
            diagnostic
                .cause
                .as_deref()
                .unwrap_or_default()
                .contains("element type")
        );
    }

    #[test]
    fn registry_aggregation_keeps_source_order_in_the_generated_list() {
        let source = "class Item { construct(public name: String) {} }\n\
             fn dec AddFirst() { class(target) { match target.transform {\n\
                 Augment(builder) => { builder.add_registry_entry(\"items\", Item(\"first\")); }\n\
                 _ => {} } } }\n\
             fn dec AddSecond() { class(target) { match target.transform {\n\
                 Augment(builder) => { builder.add_registry_entry(\"items\", Item(\"second\")); }\n\
                 _ => {} } } }\n\
             @AddFirst @AddSecond class Catalog {}";
        let (mut sources, program, mut sink) = parsed(source);
        let result = expand(&mut sources, &program, &mut sink)
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
        let catalog = result
            .program
            .classes
            .iter()
            .find(|class| class.name.name == "Catalog")
            .expect("decorated catalog");
        let Some(Expr::Collection(list)) = catalog
            .fields
            .iter()
            .find(|field| field.name.name == "items")
            .and_then(|field| field.default.as_ref())
        else {
            panic!("registry is emitted as an ordinary list literal");
        };
        let values = list
            .elements
            .iter()
            .map(|element| match element {
                CollectionElement::Scalar(Expr::Call(call)) => match &call.args[0].value {
                    Expr::Str(value) => value.value.as_str(),
                    _ => panic!("registry entry carries a string field"),
                },
                _ => panic!("registry entry is a constructed typed record"),
            })
            .collect::<Vec<_>>();
        assert_eq!(values, ["first", "second"]);
    }

    #[test]
    fn function_wrappers_materialize_before_after_and_one_shot_result_transform() {
        let source = "fn observe(value: String): Void {}\n\
             @Trace fn greet(name: String): String { return \"hello \" + name; }\n\
             fn dec Trace() { function(item) {\n\
                 match item.transform {\n\
                     Wrap(wrapper) => { match item.wrap {\n\
                         Before() => { observe(item.name); }\n\
                         After(result, transform) => { transform(result + \"!\"); observe(result); }\n\
                         _ => {}\n\
                     } }\n\
                     _ => {}\n\
                 }\n\
             } }";
        let (mut sources, program, mut sink) = parsed(source);
        let expanded = expand(&mut sources, &program, &mut sink)
            .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
        assert!(!sink.has_errors());
        assert!(expanded.program.decorator_declarations.is_empty());
        let greet = expanded
            .program
            .functions
            .iter()
            .find(|function| function.name.name == "greet")
            .expect("decorated function remains in the erased program");
        assert!(matches!(
            greet.body.statements.first(),
            Some(Stmt::Block(_))
        ));
        fn contains_result_assignment(block: &Block) -> bool {
            block.statements.iter().any(|statement| match statement {
                Stmt::Assign(assign) => matches!(
                    &assign.target,
                    AssignTarget::Name(name)
                        if name.name.starts_with("__zirk_internal_decorator_result_")
                ),
                Stmt::Block(nested) => contains_result_assignment(nested),
                _ => false,
            })
        }
        assert!(greet.body.statements.iter().any(|statement| {
            matches!(statement, Stmt::Block(block) if contains_result_assignment(block))
        }));
        assert!(
            matches!(greet.body.statements.last(), Some(Stmt::Return(ReturnStmt {
            value: Some(Expr::Path(name)), ..
        })) if name.name.starts_with("__zirk_internal_decorator_result_"))
        );
        assert!(expanded.checked.functions.values().any(|signature| {
            signature.name == "greet" && signature.returns == zirk_sema::Type::STRING
        }));
    }

    #[test]
    fn inspection_error_discards_later_augmentation() {
        let source = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
             @Build class Widget {}\n\
             fn dec Build() { class(target) {\n\
                 match target.transform {\n\
                     Inspect(context) => { target.error(\"class inspection failed\"); }\n\
                     Augment(builder) => { builder.add_member(MemberDescriptor(\"generated\", \"String\", \"public\", \"immutable\", false)); }\n\
                     _ => {}\n\
                 }\n\
             } }";
        let (mut sources, program, mut sink) = parsed(source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        assert!(sink.diagnostics().iter().any(|diagnostic| {
            diagnostic.code == Code::new("E0498")
                && diagnostic.message.contains("class inspection failed")
        }));
        assert!(!sink.diagnostics().iter().any(|diagnostic| {
            diagnostic
                .message
                .contains("generated public member `generated`")
        }));
    }

    #[test]
    fn class_augment_rejects_inherited_member_collisions() {
        let source = "class Base { inherited: String; }\n\
             @Build class Widget extends Base {}\n\
             class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
             fn dec Build() { class(target) {\n\
                 match target.transform { Augment(builder) => { builder.add_member(MemberDescriptor(\"inherited\", \"String\", \"public\", \"immutable\", false)); } _ => {} }\n\
             } }";
        let (mut sources, program, mut sink) = parsed(source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        assert!(
            sink.diagnostics().iter().any(|diagnostic| {
                diagnostic.code == Code::new("E0497")
                    && diagnostic.message.contains("inherited")
                    && diagnostic
                        .cause
                        .as_deref()
                        .unwrap_or_default()
                        .contains("inherited member")
            }),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    }

    #[test]
    fn class_augment_reports_both_sites_of_duplicate_generated_members() {
        let source = "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
             @Build class Widget {}\n\
             fn dec Build() { class(target) {\n\
                 match target.transform { Augment(builder) => {\n\
                     builder.add_member(MemberDescriptor(\"generated\", \"String\", \"public\", \"immutable\", false));\n\
                     builder.add_member(MemberDescriptor(\"generated\", \"String\", \"public\", \"immutable\", false));\n\
                 } _ => {} }\n\
             } }";
        let (mut sources, program, mut sink) = parsed(source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let conflicts = sink
            .diagnostics()
            .iter()
            .filter(|diagnostic| {
                diagnostic.code == Code::new("E0497")
                    && diagnostic
                        .message
                        .contains("generated public member `generated`")
            })
            .collect::<Vec<_>>();
        assert_eq!(conflicts.len(), 2, "both generation sites get diagnostics");
        assert!(
            conflicts
                .iter()
                .all(|diagnostic| diagnostic.location.is_some())
        );
    }

    #[test]
    fn repeatable_class_builder_group_commits_all_or_nothing() {
        let source = r#"
            class MemberDescriptor {
                construct(
                    public name: String,
                    public type_name: String,
                    public visibility: String,
                    public mutability: String,
                    public is_static: Boolean,
                ) {}
            }
            repeatable fn dec Build(name: String) {
                class(target) {
                    match target.transform {
                        Augment(builder, applications) => {
                            for application in applications {
                                builder.add_member(MemberDescriptor(
                                    application.arguments.name,
                                    "String",
                                    "public",
                                    "immutable",
                                    false,
                                ));
                            }
                        }
                        _ => {}
                    }
                }
            }
            @Build("generated")
            @Build("generated")
            class Widget {}
        "#;
        let (mut sources, program, mut sink) = parsed(source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let conflicts = sink
            .diagnostics()
            .iter()
            .filter(|diagnostic| {
                diagnostic.code == Code::new("E0497")
                    && diagnostic
                        .message
                        .contains("generated public member `generated`")
            })
            .collect::<Vec<_>>();
        assert_eq!(
            conflicts.len(),
            1,
            "the shared group builder site is rejected once"
        );
        assert!(
            conflicts
                .iter()
                .all(|diagnostic| diagnostic.location.is_some())
        );
    }

    #[test]
    fn augment_builder_rejects_malformed_private_and_capturing_member_descriptors() {
        let cases = [
            (
                "malformed descriptor",
                "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
                 @Build class Widget {}\n\
                 fn dec Build() { class(target) { match target.transform { Augment(builder) => { builder.add_member(MemberDescriptor(\"generated\", \"String\", \"secret\", \"immutable\", false)); } _ => {} } } }",
                "invalid member visibility",
            ),
            (
                "private identity",
                "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
                 @Build class Widget {}\n\
                 fn dec Build() { class(target) { match target.transform { Augment(builder) => { builder.add_member(MemberDescriptor(\"hidden\", \"String\", \"private\", \"immutable\", false)); } _ => {} } } }",
                "cannot expose a source-spellable private generated member",
            ),
            (
                "user declaration capture",
                "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
                 @Build class Widget { generated: Int32; }\n\
                 fn dec Build() { class(target) { match target.transform { Augment(builder) => { builder.add_member(MemberDescriptor(\"generated\", \"String\", \"public\", \"immutable\", false)); } _ => {} } } }",
                "conflicts on class `Widget`",
            ),
        ];

        for (case_name, source, expected) in cases {
            let (mut sources, program, mut sink) = parsed(source);
            assert!(
                expand(&mut sources, &program, &mut sink).is_none(),
                "{case_name} was committed"
            );
            let diagnostics = sink.render(zirk_diagnostics::RenderStyle::Human);
            assert!(diagnostics.contains(expected), "{case_name}: {diagnostics}");
        }
    }

    #[test]
    fn untyped_builder_removal_and_signature_weakening_are_rejected_before_commit() {
        for (operation, expected) in [
            ("builder.remove_member(\"existing\")", "remove_member"),
            ("builder.weaken_signature(\"target\")", "weaken_signature"),
        ] {
            let source = format!(
                "@Build fn run(): Void {{}}\n\
                 fn dec Build() {{ function(target) {{ match target.transform {{\n\
                     Augment(builder) => {{ {operation}; }}\n\
                     _ => {{}}\n\
                 }} }} }}"
            );
            let (mut sources, program, mut sink) = parsed(&source);
            assert!(expand(&mut sources, &program, &mut sink).is_none());
            let diagnostics = sink.render(zirk_diagnostics::RenderStyle::Human);
            assert!(diagnostics.contains(expected), "{diagnostics}");
        }
    }

    #[test]
    fn wrapper_materialization_preserves_function_and_method_contract_metadata() {
        let source = "fn dec Preserve() {\n\
             function(target) { match target.transform { Wrap(wrapper) => { match target.wrap { Before() => {}, _ => {} } } _ => {} } }\n\
             method(target) { match target.transform { Wrap(wrapper) => { match target.wrap { Before() => {}, _ => {} } } _ => {} } }\n\
         }\n\
         @Preserve fn identity<T>(value: T, label: String = \"default\", ...items: T): T throws InvalidArgumentError { return value; }\n\
         class Widget { @Preserve public static final read(value: Int32 = 7): Int32 throws InvalidArgumentError { return value; } }";
        let (mut sources, program, mut sink) = parsed(source);
        let before_function = program
            .functions
            .iter()
            .find(|function| function.name.name == "identity")
            .expect("source function")
            .clone();
        let before_method = program.classes[0].methods[0].clone();
        let expanded = expand(&mut sources, &program, &mut sink).expect("expansion succeeds");
        let after_function = expanded
            .program
            .functions
            .iter()
            .find(|function| function.name.name == "identity")
            .expect("expanded function");
        let after_method = &expanded.program.classes[0].methods[0];

        assert_eq!(after_function.name, before_function.name);
        assert_eq!(after_function.params, before_function.params);
        assert_eq!(after_function.type_params, before_function.type_params);
        assert_eq!(after_function.return_type, before_function.return_type);
        assert_eq!(after_function.throws, before_function.throws);
        assert_eq!(after_function.shared, before_function.shared);
        assert_eq!(after_function.is_unsafe, before_function.is_unsafe);
        assert_eq!(after_function.is_const, before_function.is_const);
        assert_eq!(after_function.span, before_function.span);

        assert_eq!(after_method.name, before_method.name);
        assert_eq!(after_method.params, before_method.params);
        assert_eq!(after_method.type_params, before_method.type_params);
        assert_eq!(after_method.return_type, before_method.return_type);
        assert_eq!(after_method.throws, before_method.throws);
        assert_eq!(after_method.is_override, before_method.is_override);
        assert_eq!(after_method.is_final, before_method.is_final);
        assert_eq!(after_method.is_static, before_method.is_static);
        assert_eq!(after_method.visibility, before_method.visibility);
        assert_eq!(after_method.is_abstract, before_method.is_abstract);
        assert_eq!(after_method.span, before_method.span);
        assert!(after_function.decorators.is_empty());
        assert!(after_method.decorators.is_empty());
        assert_ne!(after_function.body, before_function.body);
        assert_ne!(after_method.body, before_method.body);
    }

    #[test]
    fn generic_declarations_are_expanded_once_before_multiple_specializations() {
        let source = r#"
class MemberDescriptor {
    construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {}
}
@AddGeneratedId class Box<T> {
    value: T;
    construct(value: T) { this.value = value; }
}
fn dec AddGeneratedId() { class(target) {
    match target.transform {
        Augment(builder) => { builder.add_member(MemberDescriptor("generatedId", "Int32", "public", "immutable", false)); }
        _ => {}
    }
} }
fn main(): Void {
    inmut integer_box: Box<Int32> = Box<Int32>(1);
    inmut text_box: Box<String> = Box<String>("text");
}
"#;
        let (mut sources, program, mut sink) = parsed(source);
        let expanded = expand(&mut sources, &program, &mut sink).expect("expansion succeeds");
        let class_id = expanded
            .checked
            .classes
            .iter()
            .position(|class| class.name == "Box")
            .map(|class| class as u32)
            .expect("generic class");
        let box_decl = expanded
            .program
            .classes
            .iter()
            .find(|class| class.name.name == "Box")
            .expect("expanded generic class");
        assert_eq!(
            box_decl
                .fields
                .iter()
                .filter(|field| field.name.name == "generatedId")
                .count(),
            1,
            "one source declaration receives one generated member"
        );
        let concrete_arguments = expanded
            .checked
            .generic_instances
            .iter()
            .filter(|instance| instance.class == class_id)
            .map(|instance| instance.args.clone())
            .collect::<Vec<_>>();
        assert!(
            concrete_arguments
                .iter()
                .any(|args| args == &[zirk_sema::Type::INT32])
        );
        assert!(
            concrete_arguments
                .iter()
                .any(|args| args == &[zirk_sema::Type::STRING])
        );
    }

    #[test]
    fn explicit_generated_applications_run_in_bounded_later_rounds() {
        let source = r#"
class MemberDescriptor {
    construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {}
}
fn dec AddId() { class(target) {
    match target.transform {
        Augment(builder) => { builder.add_member(MemberDescriptor("id", "Int32", "public", "immutable", false)); }
        _ => {}
    }
} }
fn dec ScheduleId() { class(target) {
    match target.transform {
        Augment(builder) => { builder.apply_to_target("AddId"); }
        _ => {}
    }
} }
@ScheduleId class User {}
fn main(): Void { inmut user: User = User(); inmut id: Int32 = user.id; }
"#;
        let (mut sources, program, mut sink) = parsed(source);
        let expanded = expand(&mut sources, &program, &mut sink).expect("later round succeeds");
        assert!(
            expanded
                .checked
                .expanded_program
                .as_ref()
                .is_none_or(|checked| *checked == expanded.program),
            "the final checked snapshot and returned program stay synchronized"
        );
        assert!(
            expanded
                .resolved
                .decorator_applications
                .iter()
                .any(|application| {
                    application.decorator_name == "ScheduleId" && application.target_name == "User"
                })
        );
        assert!(
            expanded
                .resolved
                .decorator_applications
                .iter()
                .any(|application| {
                    application.decorator_name == "AddId" && application.target_name == "User"
                })
        );
        let user = expanded
            .program
            .classes
            .iter()
            .find(|class| class.name.name == "User")
            .expect("runtime class");
        assert_eq!(
            user.fields
                .iter()
                .filter(|field| field.name.name == "id")
                .count(),
            1
        );
        assert!(expanded.program.decorator_declarations.is_empty());
        assert!(expanded.program.decorator_syntax_spans.is_empty());
    }

    #[test]
    fn recursive_generated_applications_fail_with_the_expansion_trace() {
        let source = "fn dec Recursive() { class(target) { match target.transform { Augment(builder) => { builder.apply_to_target(\"Recursive\"); } _ => {} } } }\n\
             @Recursive class Widget {}\n\
             fn main(): Void {}";
        let (mut sources, program, mut sink) = parsed(source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let diagnostic = sink
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.code == Code::new("ZCT010"))
            .expect("structural expansion cycle diagnostic");
        assert!(diagnostic.message.contains("Widget"));
        assert!(diagnostic.message.contains("expansion trace:"));
        assert!(diagnostic.message.matches("@Recursive").count() >= 2);
        assert!(diagnostic.location.is_some());
    }

    #[test]
    fn later_expansion_round_failure_discards_earlier_generated_members() {
        let source = r#"
            class MemberDescriptor {
                construct(
                    public name: String,
                    public type_name: String,
                    public visibility: String,
                    public mutability: String,
                    public is_static: Boolean,
                ) {}
            }
            fn dec First() {
                class(target) {
                    match target.transform {
                        Augment(builder) => {
                            builder.add_member(MemberDescriptor(
                                "early", "String", "public", "immutable", false,
                            ));
                            builder.apply_to_target("Second");
                        }
                        _ => {}
                    }
                }
            }
            fn dec Second() {
                class(target) {
                    match target.transform {
                        Augment(builder) => {
                            builder.add_member(MemberDescriptor(
                                "late", "MissingType", "public", "immutable", false,
                            ));
                        }
                        _ => {}
                    }
                }
            }
            @First
            class Widget {}
        "#;
        let (mut sources, program, mut sink) = parsed(source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        assert!(
            sink.diagnostics().iter().any(|diagnostic| {
                diagnostic.code == Code::new("E0402") && diagnostic.message.contains("MissingType")
            }),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    }

    #[test]
    fn generated_application_round_limit_points_to_the_pending_target_and_trace() {
        let source = "fn dec First() { class(target) { match target.transform { Augment(builder) => { builder.apply_to_target(\"Second\"); } _ => {} } } }\n\
             fn dec Second() { class(target) { match target.transform { Augment(builder) => { builder.apply_to_target(\"Third\"); } _ => {} } } }\n\
             fn dec Third() { class(target) { match target.transform { Augment(builder) => { builder.apply_to_target(\"Fourth\"); } _ => {} } } }\n\
             fn dec Fourth() { class(target) {} }\n\
             @First class Widget {}\n\
             fn main(): Void {}";
        let (mut sources, program, mut sink) = parsed(source);
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let diagnostic = sink
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.code == Code::new("ZCT009"))
            .expect("round budget diagnostic");
        assert!(diagnostic.message.contains("@Fourth"));
        assert!(diagnostic.message.contains("class `Widget`"));
        assert!(diagnostic.message.contains("expansion rounds limit of 3"));
        assert!(diagnostic.message.contains("expansion trace:"));
        assert!(diagnostic.location.is_some());
    }

    #[test]
    fn expansion_does_not_silently_discard_builder_or_wrapper_operations() {
        let cases = [
            (
                "@Build fn run(): Void {}\n\
                 fn dec Build() { function(target) {\n\
                     match target.transform {\n\
                         Augment(builder) => { builder.add_member(\"generated\"); }\n\
                         _ => {}\n\
                     }\n\
                 } }",
                "cannot execute",
            ),
            (
                "@Wrap fn run(): Void {}\n\
                 fn dec Wrap() { function(target) {\n\
                     match target.transform {\n\
                         Wrap(wrapper) => { match target.wrap { Before() => { wrapper.add(\"label\"); } } }\n\
                         _ => {}\n\
                     }\n\
                 } }",
                "unsupported `wrapper.add`",
            ),
            (
                "@Build fn run(): Void {}\n\
                 fn dec Build() { function(target) {\n\
                     for item in [1] { builder.add_member(\"generated\"); }\n\
                 } }",
                "outside an explicit `Augment(builder)` payload",
            ),
        ];
        for (source, expected) in cases {
            let (mut sources, program, mut sink) = parsed(source);
            assert!(
                expand(&mut sources, &program, &mut sink).is_none(),
                "expected {expected} to fail closed"
            );
            assert!(
                sink.diagnostics().iter().any(|diagnostic| {
                    diagnostic.code == Code::new("E0497")
                        && diagnostic.message.contains(expected)
                        && diagnostic.location.is_some()
                }),
                "{}",
                sink.render(zirk_diagnostics::RenderStyle::Human)
            );
        }
    }

    #[test]
    fn augment_intrinsics_are_rewritten_to_compiler_owned_calls() {
        let (_, program, _) = parsed(
            "@Build fn run(): Void {}\n\
             fn dec Build() { function(target) {\n\
                 match target.transform { Augment(builder) => { builder.add_member(\"generated\"); } _ => {} }\n\
             } }",
        );
        let declaration = program
            .decorator_declarations
            .iter()
            .find(|declaration| declaration.name.name == "Build")
            .unwrap();
        let target = declaration
            .targets
            .iter()
            .find(|target| target.kind == DecoratorTargetKind::Function)
            .unwrap();
        let mut body = target.body.clone();
        let bindings =
            specialize_decorator_transform_phase(&mut body, &target.binding.name, "Augment", false)
                .unwrap();
        assert_eq!(bindings.context.as_deref(), Some("builder"));
        let intrinsics = rewrite_compile_time_diagnostics(
            &mut body,
            &target.binding.name,
            bindings.context.as_deref(),
        )
        .unwrap();
        assert_eq!(intrinsics.len(), 1, "body={body:#?}");
    }

    #[test]
    fn target_diagnostics_execute_with_target_provenance_and_stable_severity() {
        let (mut sources, program, mut sink) = parsed(
            "@Validate fn main(): Void {}\n\
             fn dec Validate() { function(target) { target.warning(\"review\"); target.note(\"checked\"); } }",
        );
        let result = expand(&mut sources, &program, &mut sink)
            .expect("non-error target reports allow expansion to continue");
        assert_eq!(result.program.decorator_declarations.len(), 0);
        assert_eq!(sink.diagnostics().len(), 2);
        assert_eq!(sink.diagnostics()[0].severity, Severity::Warning);
        assert_eq!(sink.diagnostics()[1].severity, Severity::Note);
        assert!(sink.diagnostics()[0].message.contains("@Validate"));
        assert!(sink.diagnostics()[0].message.contains("function `main`"));
        assert!(sink.diagnostics()[0].location.is_some());
    }

    #[test]
    fn target_diagnostics_run_inside_verified_dynamic_control_flow() {
        let (mut sources, program, mut sink) = parsed(
            "fn should_report(name: String): Boolean { return name == \"process\"; }\n\
             @Describe fn process(): Void {}\n\
             fn dec Describe() { function(item) {\n\
                 if should_report(item.name) { item.warning(\"selected dynamically\"); }\n\
             } }",
        );
        assert!(
            expand(&mut sources, &program, &mut sink).is_some(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let warning = sink
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.severity == Severity::Warning)
            .expect("the verified pure condition selects the warning");
        assert!(warning.message.contains("selected dynamically"));
        assert!(warning.message.contains("function `process`"));
        assert!(warning.location.is_some());
    }

    #[test]
    fn target_diagnostic_messages_read_only_the_bound_targets_name_and_kind() {
        let (mut sources, program, mut sink) = parsed(
            "@Describe fn process(): Void {}\n\
             fn dec Describe() { function(item) { item.warning(\"target {item.name} is a {item.kind}\"); } }",
        );
        assert!(
            expand(&mut sources, &program, &mut sink).is_some(),
            "{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
        let warning = sink
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.severity == Severity::Warning)
            .expect("target.warning emits a warning");
        assert!(warning.message.contains("target process is a function"));
        assert!(warning.location.is_some());
    }

    #[test]
    fn inspection_diagnostics_select_phase_and_read_declared_contract_metadata() {
        let (mut sources, program, mut sink) = parsed(
            "contract Length {}\n\
             @InspectLength class WithLength implements Length {}\n\
             @InspectLength class WithoutLength {}\n\
             fn dec InspectLength() { class(target) {\n\
                 match target.transform {\n\
                     Inspect(context) => {\n\
                         if target.type.implements(Length) {\
                             target.warning(target.type.name + \" has Length\");\n\
                         } else {\n\
                             target.warning(target.type.name + \" lacks Length\");\n\
                         }\n\
                     }\n\
                     Augment(builder) => { target.warning(\"must not run during augmentation\"); }\n\
                     _ => {}\n\
                 }\n\
             } }",
        );
        let result = expand(&mut sources, &program, &mut sink).unwrap_or_else(|| {
            panic!(
                "warning-only metadata inspection allows expansion: {}",
                sink.render(zirk_diagnostics::RenderStyle::Human)
            )
        });
        assert_eq!(result.program.decorator_declarations.len(), 0);
        let warnings = sink
            .diagnostics()
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Warning)
            .map(|diagnostic| diagnostic.message.as_str())
            .collect::<Vec<_>>();
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert!(warnings.iter().any(|message| {
            message.contains("WithLength has Length") && message.contains("class `WithLength`")
        }));
        assert!(warnings.iter().any(|message| {
            message.contains("WithoutLength lacks Length")
                && message.contains("class `WithoutLength`")
        }));
        assert_eq!(
            warnings
                .iter()
                .filter(|message| message.contains("must not run during augmentation"))
                .count(),
            2,
            "the explicit Augment arm runs once for each decorated class"
        );
    }

    #[test]
    fn target_diagnostic_rejects_a_different_binding_or_non_metadata_expression() {
        for body in [
            "target.warning(\"wrong binding\");",
            "item.warning(item.secret);",
        ] {
            let source = format!(
                "@Describe fn process(): Void {{}}\nfn dec Describe() {{ function(item) {{ {body} }} }}"
            );
            let (mut sources, program, mut sink) = parsed(&source);
            assert!(
                expand(&mut sources, &program, &mut sink).is_none(),
                "{}",
                sink.render(zirk_diagnostics::RenderStyle::Human)
            );
            let diagnostic = sink
                .diagnostics()
                .iter()
                .find(|diagnostic| diagnostic.code == Code::new("E0497"))
                .unwrap_or_else(|| panic!("unsupported metadata access fails closed: {body}"));
            assert!(diagnostic.location.is_some());
        }
    }

    #[test]
    fn after_payload_shape_matches_void_and_value_returning_targets() {
        let cases = [
            ("Void", "After(result)", false),
            ("Int32", "After()", false),
            ("Void", "After()", true),
            ("Int32", "After(result)", true),
            ("Int32", "After(result, transform)", true),
            ("Int32", "After(result, _)", true),
        ];
        for (return_type, after_pattern, valid) in cases {
            let body = if return_type == "Void" {
                String::new()
            } else {
                "return 1;".into()
            };
            let source = format!(
                "@Track fn main(): {return_type} {{ {body} }}\n\
                 fn dec Track() {{ function(item) {{\n\
                     match item.transform {{\n\
                         Wrap(wrapper) => {{ match item.wrap {{ {after_pattern} => {{}} }} }}\n\
                     }}\n\
                 }} }}"
            );
            let (mut sources, program, mut sink) = parsed(&source);
            let _ = expand(&mut sources, &program, &mut sink);
            let reports_after_contract_error = sink
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.code == Code::new("E0499"));
            assert_eq!(
                reports_after_contract_error,
                !valid,
                "return={return_type}, pattern={after_pattern}: {}",
                sink.render(zirk_diagnostics::RenderStyle::Human)
            );
        }
    }

    #[test]
    fn after_payload_contract_uses_the_decorated_method_signature() {
        let (mut sources, program, mut sink) = parsed(
            "class Service { @Track calculate(): Int32 { return 1; } }\n\
             fn dec Track() { method(item) {\n\
                 match item.transform {\n\
                     Wrap(wrapper) => { match item.wrap { After() => {} } }\n\
                 }\n\
             } }\n\
             fn main(): Void {}",
        );
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        assert!(sink.diagnostics().iter().any(|diagnostic| {
            diagnostic.code == Code::new("E0499") && diagnostic.message.contains("calculate")
        }));
    }

    #[test]
    fn bodyless_method_signatures_cannot_be_wrapped() {
        let (mut sources, program, mut sink) = parsed(
            "contract Service { @Track calculate(): Int32; }\n\
             fn dec Track() { method(item) {\n\
                 match item.transform { Wrap(wrapper) => {\n\
                     match item.wrap { Before() => {} }\n\
                 } }\n\
             } }\n\
             fn main(): Void {}",
        );
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        assert!(sink.diagnostics().iter().any(|diagnostic| {
            diagnostic.code == Code::new("E0499")
                && diagnostic.message.contains("bodyless method")
                && diagnostic.message.contains("calculate")
        }));
    }

    #[test]
    fn after_transform_is_direct_non_escaping_and_one_shot() {
        let cases = [
            ("transform(result);", false),
            (
                "if true { transform(result); } else { transform(result); }",
                false,
            ),
            ("transform(result); transform(result);", true),
            ("while true { transform(result); }", true),
            ("inmut saved = transform;", true),
            ("inmut saved = (): Void => { transform(result); };", true),
        ];
        for (body, invalid) in cases {
            let source = format!(
                "@Track fn main(): Int32 {{ return 1; }}\n\
                 fn dec Track() {{ function(item) {{\n\
                     match item.transform {{ Wrap(wrapper) => {{\n\
                         match item.wrap {{ After(result, transform) => {{ {body} }} }}\n\
                     }} }}\n\
                 }} }}"
            );
            let (mut sources, program, mut sink) = parsed(&source);
            let _ = expand(&mut sources, &program, &mut sink);
            let has_transform_error = sink.diagnostics().iter().any(|diagnostic| {
                diagnostic.code == Code::new("E0499")
                    && diagnostic.message.contains("After")
                    && diagnostic.message.contains("transform")
            });
            assert_eq!(
                has_transform_error,
                invalid,
                "body={body}: {}",
                sink.render(zirk_diagnostics::RenderStyle::Human)
            );
        }
    }

    #[test]
    fn around_excludes_before_after_and_catch_but_is_valid_alone() {
        let cases = [
            ("Around(next) => {}, Before() => {}", true),
            ("Around(next) => {}, After(result) => {}", true),
            ("Around(next) => {}, Catch(error) => {}", true),
            ("Around(next) => {}", false),
        ];
        for (arms, invalid) in cases {
            let source = format!(
                "@Track fn main(): Int32 {{ return 1; }}\n\
                 fn dec Track() {{ function(item) {{\n\
                     match item.transform {{ Wrap(wrapper) => {{\n\
                         match item.wrap {{ {arms} }}\n\
                     }} }}\n\
                 }} }}"
            );
            let (mut sources, program, mut sink) = parsed(&source);
            let _ = expand(&mut sources, &program, &mut sink);
            let has_around_error = sink.diagnostics().iter().any(|diagnostic| {
                diagnostic.code == Code::new("E0499") && diagnostic.message.contains("Around")
            });
            assert_eq!(
                has_around_error,
                invalid,
                "arms={arms}: {}",
                sink.render(zirk_diagnostics::RenderStyle::Human)
            );
        }
    }

    #[test]
    fn target_error_stops_expansion_at_the_decorated_application_span() {
        let (mut sources, program, mut sink) = parsed(
            "@Validate fn main(): Void {}\n\
             fn dec Validate() { function(target) { target.error(\"invalid declaration\"); } }",
        );
        assert!(expand(&mut sources, &program, &mut sink).is_none());
        let diagnostic = sink
            .diagnostics()
            .iter()
            .find(|diagnostic| diagnostic.code == Code::new("E0498"))
            .expect("target.error becomes a compiler error");
        assert_eq!(diagnostic.severity, Severity::Error);
        assert!(diagnostic.message.contains("invalid declaration"));
        assert!(diagnostic.message.contains("function `main`"));
        assert!(diagnostic.location.is_some());
        assert!(
            diagnostic
                .snippet
                .as_ref()
                .is_some_and(|snippet| snippet.line_text.contains("@Validate"))
        );
    }

    #[test]
    fn cancelled_expansion_never_returns_a_partial_snapshot_or_diagnostics() {
        let (mut sources, program, mut sink) =
            parsed("@Noop fn main(): Void {}\nfn dec Noop() { function(target) {} }");
        let cancellation = Arc::new(AtomicBool::new(true));
        assert!(
            expand_with_globals_cancellable(&mut sources, &program, &[], cancellation, &mut sink,)
                .is_none()
        );
        assert!(sink.diagnostics().is_empty());
    }
}
