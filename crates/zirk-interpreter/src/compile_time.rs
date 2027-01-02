//! Isolated, fail-closed execution profile used by compile-time programs.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use zirk_diagnostics::Span;
use zirk_ir::{InstKind, IrType, Module, Operand};

use crate::{
    BrowserSupport, CapabilityFailure, ExecutionResult, HeapEntry, Interpreter, InterpreterHost,
    InterpreterLimits, Value, instruction_support, is_browser_intrinsic, terminator_support,
    type_support,
};

/// A host-created value that can be safely materialized inside a fresh
/// compile-time interpreter arena. Heap-backed strings, sequences, and typed
/// records are represented structurally so handles cannot cross invocations.
#[derive(Debug, Clone, PartialEq)]
pub enum CompileTimeInput {
    Value(Value),
    String(String),
    Sequence(Vec<CompileTimeInput>),
    Record(Vec<CompileTimeInput>),
    /// A detached record with stable type and field identities. Builder
    /// intrinsics use this form so descriptor validation never relies on
    /// positional guesses or source strings.
    TypedRecord {
        identity: CompileTimeRecordIdentity,
        type_name: String,
        /// Statically declared field types, kept alongside runtime values so
        /// compiler intrinsics can validate closed descriptor schemas.
        field_types: Vec<(String, String)>,
        fields: Vec<(String, CompileTimeInput)>,
    },
    /// A case of an enum, by its position, with what it carries.
    Variant {
        index: u32,
        fields: Vec<CompileTimeInput>,
    },
}

impl CompileTimeInput {
    /// The same value without the numbers that a module gave to its classes,
    /// to tell whether two values of different modules are the same.
    pub fn without_module(&self) -> Self {
        let all = |values: &[Self]| values.iter().map(Self::without_module).collect();
        match self {
            Self::Sequence(values) => Self::Sequence(all(values)),
            Self::Record(values) => Self::Record(all(values)),
            Self::Variant { index, fields } => Self::Variant {
                index: *index,
                fields: all(fields),
            },
            Self::TypedRecord {
                identity,
                type_name,
                field_types,
                fields,
            } => Self::TypedRecord {
                identity: match identity {
                    CompileTimeRecordIdentity::Object(_) => CompileTimeRecordIdentity::Object(0),
                    CompileTimeRecordIdentity::Value(_) => CompileTimeRecordIdentity::Value(0),
                },
                type_name: type_name.clone(),
                field_types: field_types.clone(),
                fields: (fields.iter())
                    .map(|(name, value)| (name.clone(), value.without_module()))
                    .collect(),
            },
            Self::Value(_) | Self::String(_) => self.clone(),
        }
    }

    /// The same value for another module that has its classes, which knows
    /// them by other numbers. `None` when a class is not there.
    pub fn for_module(self, module: &Module) -> Option<Self> {
        let all = |values: Vec<Self>| {
            values
                .into_iter()
                .map(|value| value.for_module(module))
                .collect::<Option<Vec<_>>>()
        };
        Some(match self {
            Self::Sequence(values) => Self::Sequence(all(values)?),
            Self::Record(values) => Self::Record(all(values)?),
            Self::Variant { index, fields } => Self::Variant {
                index,
                fields: all(fields)?,
            },
            Self::TypedRecord {
                identity,
                type_name,
                field_types,
                fields,
            } => {
                let identity = match identity {
                    CompileTimeRecordIdentity::Object(_) => CompileTimeRecordIdentity::Object(
                        (module.objects.iter()).position(|layout| layout.name == type_name)? as u32,
                    ),
                    CompileTimeRecordIdentity::Value(_) => CompileTimeRecordIdentity::Value(
                        (module.values.iter()).position(|layout| layout.name == type_name)? as u32,
                    ),
                };
                Self::TypedRecord {
                    identity,
                    type_name,
                    field_types,
                    fields: fields
                        .into_iter()
                        .map(|(name, value)| Some((name, value.for_module(module)?)))
                        .collect::<Option<_>>()?,
                }
            }
            value @ (Self::Value(_) | Self::String(_)) => value,
        })
    }
}

/// Returns a stable source-style spelling for the IR types used in detached
/// compile-time record layouts. Unknown shapes keep an explicit IR spelling
/// and therefore cannot accidentally match one of the closed metadata types.
pub(crate) fn ir_type_name(module: &Module, ty: IrType) -> Option<String> {
    Some(match ty {
        IrType::Void => "Void".into(),
        IrType::Never => "Never".into(),
        IrType::Int(width) => width.as_str().into(),
        IrType::Float(width) => width.as_str().into(),
        IrType::Decimal => "Decimal".into(),
        IrType::Boolean => "Boolean".into(),
        IrType::String => "String".into(),
        IrType::Char => "Char".into(),
        IrType::Object(id) => module.objects.get(id as usize)?.name.clone(),
        IrType::Value(id) => module.values.get(id as usize)?.name.clone(),
        IrType::Contract(id) => module.contracts.get(id as usize)?.name.clone(),
        IrType::Enum(id) => module.enums.get(id as usize)?.name.clone(),
        IrType::Array(id) => format!(
            "Array<{}>",
            ir_type_name(module, *module.array_types.get(id as usize)?)?
        ),
        IrType::List(id) => format!(
            "List<{}>",
            ir_type_name(module, *module.list_types.get(id as usize)?)?
        ),
        IrType::Nullable(nullable) => {
            format!("{}?", ir_type_name(module, nullable.inner())?)
        }
        other => format!("{other:?}"),
    })
}

/// Build-local nominal identity of a detached record type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompileTimeRecordIdentity {
    Object(u32),
    Value(u32),
}

/// One explicit, compiler-owned intrinsic emitted while a verified
/// compile-time callable executes. Arguments are detached from the temporary
/// interpreter heap before they leave the executor.
#[derive(Debug, Clone, PartialEq)]
pub struct CompileTimeIntrinsicEvent {
    pub operation: String,
    pub arguments: Vec<CompileTimeInput>,
    pub span: Span,
}

/// The result of one isolated compile-time invocation and its buffered
/// compiler intrinsic events.
#[derive(Debug, Clone, PartialEq)]
pub struct CompileTimeExecution {
    pub result: ExecutionResult,
    /// Heap-independent copy of a supported scalar or string return value.
    /// Heap handles in `result` remain invocation-local and must not cross the
    /// executor boundary.
    pub detached_result: Option<CompileTimeInput>,
    pub intrinsics: Vec<CompileTimeIntrinsicEvent>,
}

impl CompileTimeExecution {
    /// What an execution did another time, without repeating it.
    pub fn kept(intrinsics: Vec<CompileTimeIntrinsicEvent>) -> Self {
        Self {
            result: ExecutionResult::Completed { value: None },
            detached_result: None,
            intrinsics,
        }
    }
}

pub(super) fn compile_time_intrinsic_operation(name: &str) -> Option<&str> {
    let operation = name.strip_prefix("$zirk.decorator.intrinsic.")?;
    let (operation, suffix) = operation.rsplit_once('.')?;
    if suffix.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    matches!(
        operation,
        "target.error"
            | "target.warning"
            | "target.note"
            | "target.attach"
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
            | "wrapper.add"
    )
    .then_some(operation)
}

/// Deterministic per-invocation limits for compile-time execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompileTimeLimits {
    pub fuel: u64,
    pub allocations_bytes: usize,
    pub call_depth: u32,
    pub builder_operations: usize,
}

impl Default for CompileTimeLimits {
    fn default() -> Self {
        Self {
            fuel: 100_000,
            allocations_bytes: 4 * 1024 * 1024,
            call_depth: 64,
            builder_operations: 10_000,
        }
    }
}

impl CompileTimeLimits {
    fn interpreter_limits(self) -> Result<InterpreterLimits, String> {
        if self.fuel == 0 || self.fuel > InterpreterLimits::MAX_INSTRUCTIONS {
            return Err(format!(
                "fuel must be in 1..={}",
                InterpreterLimits::MAX_INSTRUCTIONS
            ));
        }
        if self.allocations_bytes == 0 || self.allocations_bytes > InterpreterLimits::MAX_HEAP_BYTES
        {
            return Err(format!(
                "allocation budget must be in 1..={} bytes",
                InterpreterLimits::MAX_HEAP_BYTES
            ));
        }
        if self.call_depth == 0 || self.call_depth > InterpreterLimits::MAX_CALL_DEPTH {
            return Err(format!(
                "call depth must be in 1..={}",
                InterpreterLimits::MAX_CALL_DEPTH
            ));
        }
        if self.builder_operations == 0 || self.builder_operations > 1_000_000 {
            return Err("builder-operation budget must be in 1..=1000000".into());
        }
        Ok(InterpreterLimits {
            instructions: self.fuel,
            call_depth: self.call_depth,
            heap_bytes: self.allocations_bytes,
            ..InterpreterLimits::default()
        })
    }
}

/// Shared deterministic fuel and allocation allowance for a compilation.
/// Clones share counters, so independent decorator applications cannot each
/// reset the whole-compilation budget.
#[derive(Debug, Clone)]
pub struct CompileTimeBudget {
    fuel_remaining: Arc<AtomicU64>,
    allocations_remaining: Arc<AtomicUsize>,
    builder_operations_remaining: Arc<AtomicUsize>,
}

impl CompileTimeBudget {
    pub fn new(fuel: u64, allocations_bytes: usize) -> Result<Self, String> {
        Self::new_with_builder_operations(fuel, allocations_bytes, 1_000_000)
    }

    pub fn new_with_builder_operations(
        fuel: u64,
        allocations_bytes: usize,
        builder_operations: usize,
    ) -> Result<Self, String> {
        if fuel == 0 || allocations_bytes == 0 || builder_operations == 0 {
            return Err("compile-time aggregate budgets must be positive".into());
        }
        Ok(Self {
            fuel_remaining: Arc::new(AtomicU64::new(fuel)),
            allocations_remaining: Arc::new(AtomicUsize::new(allocations_bytes)),
            builder_operations_remaining: Arc::new(AtomicUsize::new(builder_operations)),
        })
    }

    pub fn remaining_fuel(&self) -> u64 {
        self.fuel_remaining.load(Ordering::Relaxed)
    }

    pub fn remaining_allocations_bytes(&self) -> usize {
        self.allocations_remaining.load(Ordering::Relaxed)
    }

    pub fn remaining_builder_operations(&self) -> usize {
        self.builder_operations_remaining.load(Ordering::Relaxed)
    }

    fn reserve(
        &self,
        limits: CompileTimeLimits,
    ) -> Result<(u64, usize, usize), crate::LimitFailure> {
        let fuel = reserve_up_to_u64(&self.fuel_remaining, limits.fuel);
        if fuel == 0 {
            return Err(crate::LimitFailure::Instructions);
        }
        let allocations =
            reserve_up_to_usize(&self.allocations_remaining, limits.allocations_bytes);
        if allocations == 0 {
            self.fuel_remaining.fetch_add(fuel, Ordering::Relaxed);
            return Err(crate::LimitFailure::Heap);
        }
        let builder_operations = reserve_up_to_usize(
            &self.builder_operations_remaining,
            limits.builder_operations,
        );
        if builder_operations == 0 {
            self.fuel_remaining.fetch_add(fuel, Ordering::Relaxed);
            self.allocations_remaining
                .fetch_add(allocations, Ordering::Relaxed);
            return Err(crate::LimitFailure::BuilderOperations);
        }
        Ok((fuel, allocations, builder_operations))
    }

    fn refund(&self, fuel: u64, allocations_bytes: usize, builder_operations: usize) {
        self.fuel_remaining.fetch_add(fuel, Ordering::Relaxed);
        self.allocations_remaining
            .fetch_add(allocations_bytes, Ordering::Relaxed);
        self.builder_operations_remaining
            .fetch_add(builder_operations, Ordering::Relaxed);
    }
}

fn reserve_up_to_u64(remaining: &AtomicU64, requested: u64) -> u64 {
    let mut current = remaining.load(Ordering::Relaxed);
    loop {
        let reserved = current.min(requested);
        match remaining.compare_exchange_weak(
            current,
            current - reserved,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return reserved,
            Err(observed) => current = observed,
        }
    }
}

fn reserve_up_to_usize(remaining: &AtomicUsize, requested: usize) -> usize {
    let mut current = remaining.load(Ordering::Relaxed);
    loop {
        let reserved = current.min(requested);
        match remaining.compare_exchange_weak(
            current,
            current - reserved,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return reserved,
            Err(observed) => current = observed,
        }
    }
}

#[derive(Default)]
struct StaticCallableTargets {
    values: HashMap<zirk_ir::ValueId, String>,
    loads: HashMap<zirk_ir::ValueId, zirk_ir::SlotId>,
    slots: HashMap<zirk_ir::SlotId, Option<String>>,
}

impl StaticCallableTargets {
    fn resolve(&self, value: zirk_ir::ValueId) -> Option<&str> {
        self.values
            .get(&value)
            .or_else(|| {
                self.loads
                    .get(&value)
                    .and_then(|slot| self.slots.get(slot))
                    .and_then(Option::as_ref)
            })
            .map(String::as_str)
    }
}

fn value_type(function: &zirk_ir::Function, value: zirk_ir::ValueId) -> Option<zirk_ir::IrType> {
    function
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .find(|instruction| instruction.result == Some(value))
        .map(|instruction| instruction.ty)
}

fn unique_virtual_target(module: &Module, class: u32, method: u32) -> Option<String> {
    let candidates = module
        .objects
        .iter()
        .enumerate()
        .filter(|(index, layout)| *index as u32 == class || layout.ancestors.contains(&class))
        .map(|(_, layout)| match layout.abstract_table(class) {
            Some(table) => table.methods.get(method as usize).cloned(),
            None => layout.methods.get(method as usize).cloned(),
        })
        .collect::<Option<Vec<_>>>()?;
    let mut candidates = candidates.into_iter();
    let target = candidates.next()?;
    candidates
        .all(|candidate| candidate == target)
        .then_some(target)
}

fn unique_contract_target(
    module: &Module,
    class: u32,
    contract: u32,
    method: u32,
    specialization: Option<u32>,
) -> Option<String> {
    let candidates = module
        .objects
        .iter()
        .enumerate()
        .filter(|(index, layout)| *index as u32 == class || layout.ancestors.contains(&class))
        .map(|(_, layout)| {
            let table = layout
                .contracts
                .iter()
                .find(|table| table.contract == contract)?;
            if let Some(specialization) = specialization {
                table.specializations.get(specialization as usize).cloned()
            } else {
                table.methods.get(method as usize).cloned()
            }
        })
        .collect::<Option<Vec<_>>>()?;
    let mut candidates = candidates.into_iter();
    let target = candidates.next()?;
    candidates
        .all(|candidate| candidate == target)
        .then_some(target)
}

/// Resolves callable values only when every write to a local slot names the
/// same statically declared callable. Branches that select different targets,
/// values arriving through parameters, and other mutable/dynamic sources stay
/// rejected by compile-time preflight.
fn static_callable_targets_for_function(function: &zirk_ir::Function) -> StaticCallableTargets {
    let mut resolved = StaticCallableTargets::default();
    for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
        if let (Some(value), InstKind::MakeCallable { target, .. }) =
            (instruction.result, &instruction.kind)
        {
            resolved.values.insert(value, target.clone());
        }
        if let (Some(value), InstKind::Load(slot)) = (instruction.result, &instruction.kind) {
            resolved.loads.insert(value, *slot);
        }
    }
    for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
        let InstKind::Store(slot, Operand(value)) = &instruction.kind else {
            continue;
        };
        let target = resolved.values.get(value).cloned();
        resolved
            .slots
            .entry(*slot)
            .and_modify(|existing| {
                if existing.as_ref() != target.as_ref() {
                    *existing = None;
                }
            })
            .or_insert(target);
    }
    resolved
}

/// Rejects any reachable operation without a deterministic compile-time
/// contract. Every new IR instruction remains excluded until the interpreter
/// explicitly classifies it as direct or runtime-core deterministic behavior.
pub fn preflight_compile_time(module: &Module, entry: &str) -> Result<(), Vec<CapabilityFailure>> {
    let (reachable, failures) = reach(module, &Callees::of(module), entry)?;
    verified(module, &reachable, failures)
}

/// Takes out the bodies of the functions that `entry` cannot run. They keep
/// their signatures, which other functions and the tables of methods name.
///
/// A module with something that compile-time code does not have stays whole, so
/// that what runs it says so.
pub fn keep_only_reachable_bodies(module: &mut Module, entry: &str) {
    let reachable = match reach(module, &Callees::of(module), entry) {
        Ok((reachable, failures)) if failures.is_empty() => reachable,
        _ => return,
    };
    for function in &mut module.functions {
        if reachable.contains(&function.name) {
            continue;
        }
        let mut entry = zirk_ir::Block::new(function.entry);
        entry.terminator = Some(zirk_ir::Terminator::Unreachable);
        function.blocks = vec![entry];
        let parameters = function.params.iter().map(|slot| slot.0 as usize + 1);
        function.slots.truncate(parameters.max().unwrap_or(0));
        function.gc_roots.clear();
    }
}

/// What the calls of a module can reach, which is the same for every entry.
struct Callees<'module> {
    functions: HashMap<&'module str, usize>,
    externs: HashSet<&'module str>,
    callables: Vec<StaticCallableTargets>,
    closures: HashMap<u32, HashSet<&'module str>>,
}

impl<'module> Callees<'module> {
    fn of(module: &'module Module) -> Self {
        let mut closures = HashMap::<u32, HashSet<&str>>::new();
        for function in &module.functions {
            for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
                if let InstKind::MakeClosure { id, target, .. } = &instruction.kind {
                    closures.entry(*id).or_default().insert(target.as_str());
                }
            }
        }
        Self {
            functions: module
                .functions
                .iter()
                .enumerate()
                .map(|(index, function)| (function.name.as_str(), index))
                .collect(),
            externs: module
                .externs
                .iter()
                .map(|external| external.name.as_str())
                .collect(),
            callables: module
                .functions
                .iter()
                .map(static_callable_targets_for_function)
                .collect(),
            closures,
        }
    }
}

/// Verifies the functions that an entry reaches, and adds what it finds to the
/// other failures.
fn verified(
    module: &Module,
    reachable: &HashSet<String>,
    mut failures: Vec<CapabilityFailure>,
) -> Result<(), Vec<CapabilityFailure>> {
    if let Err(errors) = zirk_ir::verify_functions(module, reachable) {
        failures.extend(errors.into_iter().map(|error| CapabilityFailure {
            code: "ZCT001".into(),
            message: format!("compile-time IR verification failed: {error}"),
            span: None,
        }));
    }
    failures.sort_by_key(|failure| {
        (
            failure.span.map(|span| span.file.0).unwrap_or(u32::MAX),
            failure.span.map(|span| span.start).unwrap_or(u32::MAX),
            failure.code.clone(),
        )
    });
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures)
    }
}

/// The functions that `entry` reaches, and the operations among them that
/// compile-time code does not have.
#[allow(clippy::type_complexity)] // Both parts are needed together, once.
fn reach(
    module: &Module,
    callees: &Callees<'_>,
    entry: &str,
) -> Result<(HashSet<String>, Vec<CapabilityFailure>), Vec<CapabilityFailure>> {
    let Callees {
        functions,
        externs,
        callables: static_callable_targets,
        closures: closure_targets,
    } = callees;
    let Some(&entry_index) = functions.get(entry) else {
        return Err(vec![CapabilityFailure {
            code: "ZCT002".into(),
            message: format!("compile-time entry function `{entry}` does not exist"),
            span: None,
        }]);
    };
    let mut reachable = HashSet::new();
    let mut pending = vec![entry_index];
    let mut failures = Vec::new();
    while let Some(index) = pending.pop() {
        if !reachable.insert(index) {
            continue;
        }
        let function = &module.functions[index];
        let static_callable_targets = &static_callable_targets[index];
        for ty in function
            .slots
            .iter()
            .map(|slot| slot.ty)
            .chain([function.return_type])
        {
            if matches!(
                type_support(ty),
                BrowserSupport::Excluded | BrowserSupport::BoundedHost
            ) {
                failures.push(failure(
                    "ZCT003",
                    format!("type {ty:?} is unavailable to compile-time code"),
                    Some(function.span),
                ));
            }
        }
        for block in &function.blocks {
            if let Some(terminator) = &block.terminator
                && matches!(
                    terminator_support(terminator),
                    BrowserSupport::Excluded | BrowserSupport::BoundedHost
                )
            {
                failures.push(failure(
                    "ZCT004",
                    format!("terminator {terminator:?} has no compile-time contract"),
                    Some(function.span),
                ));
            }
            for instruction in &block.instructions {
                match &instruction.kind {
                    // Normal lowering inserts these compiler control points
                    // into every callable. In this profile they consult only
                    // the explicit cancellation token and local shield depth.
                    InstKind::IsCancelled
                    | InstKind::StackExhausted
                    | InstKind::CancelShieldEnter
                    | InstKind::CancelShieldExit => {}
                    kind => match instruction_support(kind) {
                        BrowserSupport::Direct
                        | BrowserSupport::RuntimeCore
                        | BrowserSupport::StructuredFailure => {}
                        BrowserSupport::BoundedHost | BrowserSupport::Excluded => {
                            failures.push(failure(
                                "ZCT005",
                                format!(
                                    "operation {} is unavailable during compile-time execution",
                                    instruction_name(kind)
                                ),
                                Some(instruction.span),
                            ));
                        }
                    },
                }
                match &instruction.kind {
                    InstKind::Call { callee, .. } => {
                        if compile_time_intrinsic_operation(callee).is_some() {
                            // These names are compiler-minted from source
                            // diagnostics and are the only host-shaped calls
                            // admitted by this profile. Execution buffers
                            // them locally; it never invokes an embedding host.
                            continue;
                        } else if let Some(&target) = functions.get(callee.as_str()) {
                            pending.push(target);
                        } else if !(externs.contains(callee.as_str())
                            && is_browser_intrinsic(callee))
                        {
                            failures.push(failure(
                                "ZCT006",
                                format!(
                                    "call to unverified host or external operation `{callee}` in compile-time function `{}`",
                                    function.name
                                ),
                                Some(instruction.span),
                            ));
                        }
                    }
                    InstKind::CallClosure { id, .. } => {
                        let target = closure_targets
                            .get(id)
                            .filter(|targets| targets.len() == 1)
                            .and_then(|targets| targets.iter().next());
                        if let Some(target) = target
                            && let Some(&target_index) = functions.get(*target)
                        {
                            pending.push(target_index);
                        } else {
                            failures.push(failure(
                                "ZCT007",
                                "closure dispatch does not have one statically verified target"
                                    .into(),
                                Some(instruction.span),
                            ));
                        }
                    }
                    InstKind::CallCallable { callable, .. } => {
                        let target = static_callable_targets.resolve(callable.0);
                        if let Some(target) = target
                            && let Some(&target_index) = functions.get(target)
                        {
                            pending.push(target_index);
                        } else {
                            failures.push(failure(
                                "ZCT007",
                                "callable value does not have one statically verified target"
                                    .into(),
                                Some(instruction.span),
                            ));
                        }
                    }
                    InstKind::CallVirtual { object, index, .. } => {
                        let target = value_type(function, object.0).and_then(|ty| match ty {
                            zirk_ir::IrType::Object(class) => {
                                unique_virtual_target(module, class, *index)
                            }
                            _ => None,
                        });
                        if let Some(target) = target
                            && let Some(&target_index) = functions.get(target.as_str())
                        {
                            pending.push(target_index);
                        } else {
                            failures.push(failure(
                                "ZCT007",
                                format!(
                                    "virtual dispatch for method {index} does not resolve to one statically verified target"
                                ),
                                Some(instruction.span),
                            ));
                        }
                    }
                    InstKind::CallContract {
                        object,
                        contract,
                        index,
                        specialization,
                        ..
                    } => {
                        let target = value_type(function, object.0).and_then(|ty| match ty {
                            zirk_ir::IrType::Object(class) => unique_contract_target(
                                module,
                                class,
                                *contract,
                                *index,
                                *specialization,
                            ),
                            // A contract-typed value can be backed by any
                            // conforming implementation, including structural
                            // objects whose runtime operation is a property.
                            // There is no finite target set to prove here.
                            _ => None,
                        });
                        if let Some(target) = target
                            && let Some(&target_index) = functions.get(target.as_str())
                        {
                            pending.push(target_index);
                        } else {
                            failures.push(failure(
                                "ZCT007",
                                format!(
                                    "contract dispatch for contract {contract}, method {index} does not resolve to one statically verified target"
                                ),
                                Some(instruction.span),
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let reachable_functions = reachable
        .iter()
        .map(|index| module.functions[*index].name.clone())
        .collect();
    Ok((reachable_functions, failures))
}

/// Executes one verified function in a fresh interpreter arena for every
/// invocation. The executor has no host capability and deterministic resource
/// limits are enforced by the existing interpreter fuel and heap meters.
pub struct CompileTimeExecutor {
    module: Arc<Module>,
    entry: String,
    limits: CompileTimeLimits,
    budget: CompileTimeBudget,
}

impl CompileTimeExecutor {
    pub fn new(
        module: Module,
        entry: impl Into<String>,
        limits: CompileTimeLimits,
    ) -> Result<Self, Vec<CapabilityFailure>> {
        let budget = CompileTimeBudget::new(limits.fuel, limits.allocations_bytes)
            .map_err(|message| vec![failure("ZCT008", message, None)])?;
        Self::new_with_budget(module, entry, limits, budget)
    }

    /// Constructs an executor that consumes a shared whole-compilation
    /// budget as well as its per-invocation limits.
    pub fn new_with_budget(
        module: impl Into<Arc<Module>>,
        entry: impl Into<String>,
        limits: CompileTimeLimits,
        budget: CompileTimeBudget,
    ) -> Result<Self, Vec<CapabilityFailure>> {
        let module = module.into();
        let entry = entry.into();
        limits
            .interpreter_limits()
            .map_err(|message| vec![failure("ZCT008", message, None)])?;
        preflight_compile_time(&module, &entry)?;
        Ok(Self {
            module,
            entry,
            limits,
            budget,
        })
    }

    /// Constructs one executor for each entry of the same module, in their
    /// order. What they share is verified once.
    pub fn for_entries(
        module: &Arc<Module>,
        entries: &[String],
        limits: CompileTimeLimits,
        budget: &CompileTimeBudget,
    ) -> Vec<Result<Self, Vec<CapabilityFailure>>> {
        let callees = Callees::of(module);
        let reached: Vec<_> = entries
            .iter()
            .map(|entry| {
                limits
                    .interpreter_limits()
                    .map_err(|message| vec![failure("ZCT008", message, None)])?;
                reach(module, &callees, entry)
            })
            .collect();
        let all = reached
            .iter()
            .flatten()
            .flat_map(|(functions, _)| functions.iter().cloned())
            .collect();
        let all_verified = zirk_ir::verify_functions(module, &all).is_ok();
        entries
            .iter()
            .zip(reached)
            .map(|(entry, reached)| {
                let (functions, failures) = reached?;
                // With an error in some function, each entry answers for its own.
                if !all_verified || !failures.is_empty() {
                    verified(module, &functions, failures)?;
                }
                Ok(Self {
                    module: module.clone(),
                    entry: entry.clone(),
                    limits,
                    budget: budget.clone(),
                })
            })
            .collect()
    }

    pub fn execute(&self, arguments: Vec<Value>) -> ExecutionResult {
        self.execute_cancellable(arguments, Arc::new(AtomicBool::new(false)))
    }

    /// Executes with typed host values materialized in the invocation's own
    /// arena. Strings, sequences, and records are allocated afresh for every
    /// invocation.
    pub fn execute_inputs(&self, arguments: Vec<CompileTimeInput>) -> ExecutionResult {
        self.execute_inputs_cancellable(arguments, Arc::new(AtomicBool::new(false)))
    }

    pub fn execute_inputs_cancellable(
        &self,
        arguments: Vec<CompileTimeInput>,
        cancellation: Arc<AtomicBool>,
    ) -> ExecutionResult {
        self.execute_inputs_with_intrinsics_cancellable(arguments, cancellation)
            .result
    }

    pub fn execute_inputs_with_intrinsics(
        &self,
        arguments: Vec<CompileTimeInput>,
    ) -> CompileTimeExecution {
        self.execute_inputs_with_intrinsics_cancellable(arguments, Arc::new(AtomicBool::new(false)))
    }

    pub fn execute_inputs_with_intrinsics_cancellable(
        &self,
        arguments: Vec<CompileTimeInput>,
        cancellation: Arc<AtomicBool>,
    ) -> CompileTimeExecution {
        if cancellation.load(Ordering::Relaxed) {
            return CompileTimeExecution {
                result: ExecutionResult::LimitFailure(crate::LimitFailure::Cancelled),
                detached_result: None,
                intrinsics: Vec::new(),
            };
        }
        let mut interpreter_limits = match self.limits.interpreter_limits() {
            Ok(limits) => limits,
            Err(message) => {
                return CompileTimeExecution {
                    result: ExecutionResult::InternalFailure(crate::InternalFailure {
                        message,
                        span: None,
                    }),
                    detached_result: None,
                    intrinsics: Vec::new(),
                };
            }
        };
        let (reserved_fuel, reserved_allocations, reserved_builder_operations) =
            match self.budget.reserve(self.limits) {
                Ok(reserved) => reserved,
                Err(failure) => {
                    return CompileTimeExecution {
                        result: ExecutionResult::LimitFailure(failure),
                        detached_result: None,
                        intrinsics: Vec::new(),
                    };
                }
            };
        interpreter_limits.instructions = reserved_fuel;
        interpreter_limits.heap_bytes = reserved_allocations;
        // Every way to construct an executor verifies what its entry reaches,
        // and nothing can change the module after that.
        let mut interpreter =
            match Interpreter::new_already_verified(&self.module, interpreter_limits) {
                Ok(interpreter) => interpreter,
                Err(failure) => {
                    self.budget.refund(
                        reserved_fuel,
                        reserved_allocations,
                        reserved_builder_operations,
                    );
                    return CompileTimeExecution {
                        result: ExecutionResult::InternalFailure(failure),
                        detached_result: None,
                        intrinsics: Vec::new(),
                    };
                }
            };
        interpreter.compile_time_profile = true;
        interpreter.compile_time_builder_operation_limit = reserved_builder_operations;
        let result = (|| {
            let Some(function) = self
                .module
                .functions
                .iter()
                .find(|function| function.name == self.entry)
            else {
                return ExecutionResult::InternalFailure(crate::InternalFailure {
                    message: format!("compile-time entry `{}` disappeared", self.entry),
                    span: None,
                });
            };
            if arguments.len() != function.params.len() {
                return ExecutionResult::InternalFailure(crate::InternalFailure {
                    message: format!(
                        "compile-time entry `{}` expects {} argument(s), received {}",
                        self.entry,
                        function.params.len(),
                        arguments.len()
                    ),
                    span: Some(function.span),
                });
            }
            let mut values = Vec::with_capacity(arguments.len());
            for (index, (parameter, input)) in function.params.iter().zip(arguments).enumerate() {
                let Some(slot) = function.slot(*parameter) else {
                    return ExecutionResult::InternalFailure(crate::InternalFailure {
                        message: format!(
                            "compile-time entry parameter {index} has no verified slot"
                        ),
                        span: Some(function.span),
                    });
                };
                match materialize_input(
                    &input,
                    slot.ty,
                    &self.module,
                    &mut interpreter,
                    interpreter_limits,
                    slot.span,
                ) {
                    Ok(value) => values.push(value),
                    Err(ExecutionResult::LimitFailure(failure)) => {
                        return ExecutionResult::LimitFailure(failure);
                    }
                    Err(ExecutionResult::InternalFailure(failure)) => {
                        return ExecutionResult::InternalFailure(failure);
                    }
                    Err(_) => {
                        return ExecutionResult::InternalFailure(crate::InternalFailure {
                            message: format!(
                                "compile-time entry argument {index} does not match isolated type {:?}",
                                slot.ty
                            ),
                            span: Some(slot.span),
                        });
                    }
                }
            }
            interpreter.run_function_with_host(
                &self.entry,
                values,
                &mut DeniedHost { cancellation },
            )
        })();
        let detached_result =
            detach_compile_time_result(&interpreter, &result, self.limits.allocations_bytes);
        let used_fuel = interpreter.executed_steps;
        let used_allocations = interpreter.heap.used_bytes();
        let used_builder_operations = interpreter.compile_time_builder_operations;
        let intrinsics = std::mem::take(&mut interpreter.compile_time_intrinsics);
        self.budget.refund(
            reserved_fuel.saturating_sub(used_fuel),
            reserved_allocations.saturating_sub(used_allocations),
            reserved_builder_operations.saturating_sub(used_builder_operations),
        );
        CompileTimeExecution {
            result,
            detached_result,
            intrinsics,
        }
    }

    /// Executes with cooperative cancellation at the interpreter's
    /// deterministic instruction boundaries.
    pub fn execute_cancellable(
        &self,
        arguments: Vec<Value>,
        cancellation: Arc<AtomicBool>,
    ) -> ExecutionResult {
        self.execute_inputs_cancellable(
            arguments.into_iter().map(CompileTimeInput::Value).collect(),
            cancellation,
        )
    }
}

fn detach_compile_time_result(
    interpreter: &Interpreter<'_>,
    result: &ExecutionResult,
    limit: usize,
) -> Option<CompileTimeInput> {
    let ExecutionResult::Completed { value: Some(value) } = result else {
        return None;
    };
    match value {
        Value::Heap(id) => match interpreter.heap.get(*id)? {
            HeapEntry::String(value) | HeapEntry::Char(value) => {
                Some(CompileTimeInput::String(value.clone()))
            }
            HeapEntry::Object { fields, .. } => {
                detach_all(interpreter, fields, limit).map(CompileTimeInput::Record)
            }
            HeapEntry::List(values) => {
                detach_all(interpreter, values, limit).map(CompileTimeInput::Sequence)
            }
            _ => None,
        },
        Value::Nullable(Some(value)) => detach_compile_time_scalar(value),
        value => detach_compile_time_scalar(value),
    }
}

/// What a copy of a value can still take. Values that share an object are
/// small, and their copies, which do not, can be as large as one wants.
pub(crate) struct ValueCopy {
    left: usize,
    /// Whether the case of an enum is part of its value.
    pub(crate) with_cases: bool,
}

impl ValueCopy {
    pub(crate) fn new(limit: usize, with_cases: bool) -> Self {
        Self {
            left: limit,
            with_cases,
        }
    }

    /// Counts one more value. `None` when it does not fit.
    pub(crate) fn take(&mut self, value: &Value, heap: &crate::Heap) -> Option<()> {
        let text = match value {
            Value::Heap(id) => match heap.get(*id) {
                Some(HeapEntry::String(text) | HeapEntry::Char(text)) => text.len(),
                _ => 0,
            },
            _ => 0,
        };
        let size = std::mem::size_of::<CompileTimeInput>() + text;
        self.left = self.left.checked_sub(size)?;
        Some(())
    }
}

/// Detaches what an object or a list holds. An object can hold itself, which
/// has no detached form.
fn detach_all(
    interpreter: &Interpreter<'_>,
    values: &[Value],
    limit: usize,
) -> Option<Vec<CompileTimeInput>> {
    fn detach(
        interpreter: &Interpreter<'_>,
        value: &Value,
        depth: usize,
        copy: &mut ValueCopy,
    ) -> Option<CompileTimeInput> {
        let depth = depth.checked_sub(1)?;
        copy.take(value, &interpreter.heap)?;
        let mut all = |values: &[Value]| {
            values
                .iter()
                .map(|value| detach(interpreter, value, depth, copy))
                .collect::<Option<Vec<_>>>()
        };
        match value {
            Value::Heap(id) => match interpreter.heap.get(*id)? {
                HeapEntry::String(value) | HeapEntry::Char(value) => {
                    Some(CompileTimeInput::String(value.clone()))
                }
                HeapEntry::Object { fields, .. } => all(fields).map(CompileTimeInput::Record),
                HeapEntry::List(values) => all(values).map(CompileTimeInput::Sequence),
                _ => None,
            },
            Value::Nullable(Some(value)) => detach(interpreter, value, depth, copy),
            value => detach_compile_time_scalar(value),
        }
    }
    let mut copy = ValueCopy::new(limit, false);
    values
        .iter()
        .map(|value| detach(interpreter, value, DETACHED_DEPTH, &mut copy))
        .collect()
}

/// How deep the objects of a result can be one inside another.
const DETACHED_DEPTH: usize = 200;

fn detach_compile_time_scalar(value: &Value) -> Option<CompileTimeInput> {
    match value {
        Value::Void | Value::Never | Value::Undefined => None,
        Value::Int(_) | Value::Float { .. } | Value::Decimal(_) | Value::Boolean(_) => {
            Some(CompileTimeInput::Value(value.clone()))
        }
        Value::Nullable(None) => Some(CompileTimeInput::Value(value.clone())),
        Value::Nullable(Some(inner)) => detach_compile_time_scalar(inner),
        Value::Heap(_) => None,
    }
}

fn materialize_input(
    input: &CompileTimeInput,
    expected: zirk_ir::IrType,
    module: &Module,
    interpreter: &mut Interpreter<'_>,
    limits: InterpreterLimits,
    span: Span,
) -> Result<Value, ExecutionResult> {
    match input {
        CompileTimeInput::Value(value) if compile_time_value_matches(value, expected) => {
            Ok(value.clone())
        }
        input if matches!(expected, zirk_ir::IrType::Nullable(_)) => {
            let zirk_ir::IrType::Nullable(inner) = expected else {
                unreachable!("the guard checked it");
            };
            materialize_input(input, inner.inner(), module, interpreter, limits, span)
                .map(|value| Value::Nullable(Some(Box::new(value))))
        }
        CompileTimeInput::Variant { index, fields } => {
            let zirk_ir::IrType::Enum(layout_id) = expected else {
                return Err(ExecutionResult::InternalFailure(crate::InternalFailure {
                    message: format!("compile-time enum does not match isolated type {expected:?}"),
                    span: Some(span),
                }));
            };
            let Some((layout, owned)) = module.enums.get(layout_id as usize).and_then(|layout| {
                let owned = layout.variants.get(*index as usize)?;
                (owned.len() == fields.len()).then_some((layout, owned))
            }) else {
                return Err(ExecutionResult::InternalFailure(crate::InternalFailure {
                    message: "compile-time enum has no such case".into(),
                    span: Some(span),
                }));
            };
            let mut values = Vec::with_capacity(fields.len());
            for (field, &place) in fields.iter().zip(owned) {
                let ty = layout.fields[place as usize].ty;
                values.push(materialize_input(
                    field,
                    ty,
                    module,
                    interpreter,
                    limits,
                    span,
                )?);
            }
            let bytes = std::mem::size_of::<HeapEntry>() + std::mem::size_of_val(&values[..]);
            ensure_input_allocation_fits(interpreter, bytes, limits)?;
            let entry = HeapEntry::Enum {
                layout: layout_id,
                variant: *index,
                fields: values,
            };
            let id = interpreter
                .heap
                .allocate(entry, bytes, limits)
                .map_err(ExecutionResult::LimitFailure)?;
            Ok(Value::Heap(id))
        }
        CompileTimeInput::String(value) if expected == zirk_ir::IrType::String => {
            let bytes = value
                .len()
                .checked_add(std::mem::size_of::<String>())
                .ok_or(ExecutionResult::LimitFailure(crate::LimitFailure::Heap))?;
            ensure_input_allocation_fits(interpreter, bytes, limits)?;
            let id = interpreter
                .heap
                .allocate(HeapEntry::String(value.clone()), bytes, limits)
                .map_err(ExecutionResult::LimitFailure)?;
            Ok(Value::Heap(id))
        }
        CompileTimeInput::Sequence(elements) => {
            let (element_ty, is_array) = match expected {
                zirk_ir::IrType::Array(index) => {
                    (module.array_types.get(index as usize).copied(), true)
                }
                zirk_ir::IrType::List(index) => {
                    (module.list_types.get(index as usize).copied(), false)
                }
                _ => (None, false),
            };
            let Some(element_ty) = element_ty else {
                return Err(ExecutionResult::InternalFailure(crate::InternalFailure {
                    message: format!(
                        "compile-time sequence does not match isolated type {expected:?}"
                    ),
                    span: Some(span),
                }));
            };
            let bytes = elements
                .len()
                .checked_mul(std::mem::size_of::<Value>())
                .and_then(|bytes| bytes.checked_add(std::mem::size_of::<Vec<Value>>()))
                .ok_or(ExecutionResult::LimitFailure(crate::LimitFailure::Heap))?;
            ensure_input_allocation_fits(interpreter, bytes, limits)?;
            let mut values = Vec::new();
            values
                .try_reserve_exact(elements.len())
                .map_err(|_| ExecutionResult::LimitFailure(crate::LimitFailure::Heap))?;
            for element in elements {
                values.push(materialize_input(
                    element,
                    element_ty,
                    module,
                    interpreter,
                    limits,
                    span,
                )?);
            }
            let entry = if is_array {
                HeapEntry::Array(values)
            } else {
                HeapEntry::List(values)
            };
            let id = interpreter
                .heap
                .allocate(entry, bytes, limits)
                .map_err(ExecutionResult::LimitFailure)?;
            Ok(Value::Heap(id))
        }
        CompileTimeInput::Record(fields) => {
            let (field_types, object_layout) = match expected {
                zirk_ir::IrType::Object(layout) => (
                    module.objects.get(layout as usize).map(|layout| {
                        layout
                            .fields
                            .iter()
                            .map(|field| field.ty)
                            .collect::<Vec<_>>()
                    }),
                    Some(layout),
                ),
                zirk_ir::IrType::Value(layout) => (
                    module.values.get(layout as usize).map(|layout| {
                        layout
                            .fields
                            .iter()
                            .map(|field| field.ty)
                            .collect::<Vec<_>>()
                    }),
                    None,
                ),
                _ => (None, None),
            };
            let Some(field_types) = field_types.filter(|types| types.len() == fields.len()) else {
                return Err(ExecutionResult::InternalFailure(crate::InternalFailure {
                    message: format!(
                        "compile-time record does not match isolated type {expected:?}"
                    ),
                    span: Some(span),
                }));
            };
            let bytes = fields
                .len()
                .checked_mul(std::mem::size_of::<Value>())
                .and_then(|bytes| bytes.checked_add(std::mem::size_of::<Vec<Value>>()))
                .ok_or(ExecutionResult::LimitFailure(crate::LimitFailure::Heap))?;
            ensure_input_allocation_fits(interpreter, bytes, limits)?;
            let mut values = Vec::new();
            values
                .try_reserve_exact(fields.len())
                .map_err(|_| ExecutionResult::LimitFailure(crate::LimitFailure::Heap))?;
            for (field, field_ty) in fields.iter().zip(field_types) {
                values.push(materialize_input(
                    field,
                    field_ty,
                    module,
                    interpreter,
                    limits,
                    span,
                )?);
            }
            let entry = if let Some(layout) = object_layout {
                HeapEntry::Object {
                    layout,
                    fields: values,
                    properties: Vec::new(),
                    sealed: true,
                }
            } else if let zirk_ir::IrType::Value(layout) = expected {
                HeapEntry::Tuple {
                    layout,
                    fields: values,
                }
            } else {
                return Err(ExecutionResult::InternalFailure(crate::InternalFailure {
                    message: format!(
                        "compile-time record does not match isolated type {expected:?}"
                    ),
                    span: Some(span),
                }));
            };
            let id = interpreter
                .heap
                .allocate(entry, bytes, limits)
                .map_err(ExecutionResult::LimitFailure)?;
            Ok(Value::Heap(id))
        }
        CompileTimeInput::TypedRecord {
            identity,
            type_name,
            field_types,
            fields,
        } => {
            let (expected_identity, expected_name, layout_fields, object_layout) = match expected {
                zirk_ir::IrType::Object(layout_id) => {
                    module.objects.get(layout_id as usize).map(|layout| {
                        (
                            CompileTimeRecordIdentity::Object(layout_id),
                            layout.name.as_str(),
                            layout.fields.as_slice(),
                            Some(layout_id),
                        )
                    })
                }
                zirk_ir::IrType::Value(layout_id) => {
                    module.values.get(layout_id as usize).map(|layout| {
                        (
                            CompileTimeRecordIdentity::Value(layout_id),
                            layout.name.as_str(),
                            layout.fields.as_slice(),
                            None,
                        )
                    })
                }
                _ => None,
            }
            .ok_or_else(|| {
                ExecutionResult::InternalFailure(crate::InternalFailure {
                    message: format!("typed compile-time record does not match {expected:?}"),
                    span: Some(span),
                })
            })?;
            if expected_identity != *identity
                || expected_name != type_name
                || layout_fields.len() != fields.len()
                || layout_fields.len() != field_types.len()
            {
                return Err(ExecutionResult::InternalFailure(crate::InternalFailure {
                    message: format!(
                        "typed compile-time record `{type_name}` does not match {expected:?}"
                    ),
                    span: Some(span),
                }));
            }
            let actual_field_types = layout_fields
                .iter()
                .map(|field| ir_type_name(module, field.ty).map(|name| (field.name.clone(), name)))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| {
                    ExecutionResult::InternalFailure(crate::InternalFailure {
                        message: "typed compile-time record has an invalid field type".into(),
                        span: Some(span),
                    })
                })?;
            if actual_field_types != *field_types {
                return Err(ExecutionResult::InternalFailure(crate::InternalFailure {
                    message: "typed compile-time record field types do not match its layout".into(),
                    span: Some(span),
                }));
            }
            let mut values = Vec::new();
            values
                .try_reserve_exact(layout_fields.len())
                .map_err(|_| ExecutionResult::LimitFailure(crate::LimitFailure::Heap))?;
            for expected_field in layout_fields {
                let mut matching = fields
                    .iter()
                    .filter(|(name, _)| name == &expected_field.name);
                let Some((_, value)) = matching.next() else {
                    return Err(ExecutionResult::InternalFailure(crate::InternalFailure {
                        message: format!(
                            "typed compile-time record `{type_name}` is missing field `{}`",
                            expected_field.name
                        ),
                        span: Some(span),
                    }));
                };
                if matching.next().is_some() {
                    return Err(ExecutionResult::InternalFailure(crate::InternalFailure {
                        message: format!(
                            "typed compile-time record `{type_name}` repeats field `{}`",
                            expected_field.name
                        ),
                        span: Some(span),
                    }));
                }
                values.push(materialize_input(
                    value,
                    expected_field.ty,
                    module,
                    interpreter,
                    limits,
                    span,
                )?);
            }
            if fields
                .iter()
                .any(|(name, _)| !layout_fields.iter().any(|field| field.name == *name))
            {
                return Err(ExecutionResult::InternalFailure(crate::InternalFailure {
                    message: format!("typed compile-time record `{type_name}` has unknown fields"),
                    span: Some(span),
                }));
            }
            let bytes = values
                .len()
                .checked_mul(std::mem::size_of::<Value>())
                .and_then(|bytes| bytes.checked_add(std::mem::size_of::<Vec<Value>>()))
                .ok_or(ExecutionResult::LimitFailure(crate::LimitFailure::Heap))?;
            ensure_input_allocation_fits(interpreter, bytes, limits)?;
            let entry = if let Some(layout) = object_layout {
                HeapEntry::Object {
                    layout,
                    fields: values,
                    properties: Vec::new(),
                    sealed: true,
                }
            } else if let zirk_ir::IrType::Value(layout) = expected {
                HeapEntry::Tuple {
                    layout,
                    fields: values,
                }
            } else {
                unreachable!("validated typed record layout is object or value")
            };
            let id = interpreter
                .heap
                .allocate(entry, bytes, limits)
                .map_err(ExecutionResult::LimitFailure)?;
            Ok(Value::Heap(id))
        }
        _ => Err(ExecutionResult::InternalFailure(crate::InternalFailure {
            message: format!("compile-time input does not match isolated type {expected:?}"),
            span: Some(span),
        })),
    }
}

fn ensure_input_allocation_fits(
    interpreter: &Interpreter<'_>,
    bytes: usize,
    limits: InterpreterLimits,
) -> Result<(), ExecutionResult> {
    if interpreter
        .heap
        .used_bytes()
        .checked_add(bytes)
        .is_none_or(|next| next > limits.heap_bytes)
    {
        return Err(ExecutionResult::LimitFailure(crate::LimitFailure::Heap));
    }
    Ok(())
}

fn compile_time_value_matches(value: &Value, ty: zirk_ir::IrType) -> bool {
    match (value, ty) {
        (Value::Void, zirk_ir::IrType::Void) | (Value::Never, zirk_ir::IrType::Never) => true,
        (Value::Int(value), zirk_ir::IrType::Int(width)) => value.width == width,
        (Value::Float { width, .. }, zirk_ir::IrType::Float(expected)) => *width == expected,
        (Value::Decimal(_), zirk_ir::IrType::Decimal)
        | (Value::Boolean(_), zirk_ir::IrType::Boolean) => true,
        (Value::Nullable(None), zirk_ir::IrType::Nullable(_)) => true,
        (Value::Nullable(Some(value)), zirk_ir::IrType::Nullable(inner)) => {
            compile_time_value_matches(value, inner.inner())
        }
        // Heap handles are owned by one interpreter arena. Accepting one here
        // could reinterpret an id from an earlier invocation as a new object.
        (Value::Heap(_), _) | (Value::Undefined, _) | (_, _) => false,
    }
}

struct DeniedHost {
    cancellation: Arc<AtomicBool>,
}

impl InterpreterHost for DeniedHost {
    fn emit(&mut self, _event: crate::OutputEvent) -> Result<(), crate::HostOutputError> {
        Err(crate::HostOutputError::Rejected)
    }

    fn is_cancelled(&self) -> bool {
        self.cancellation.load(Ordering::Relaxed)
    }
}

fn failure(code: &str, message: String, span: Option<Span>) -> CapabilityFailure {
    CapabilityFailure {
        code: code.into(),
        message,
        span,
    }
}

fn instruction_name(instruction: &InstKind) -> String {
    format!("{instruction:?}")
        .split(['(', ' ', '{'])
        .next()
        .unwrap_or("unknown")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zirk_ir::{
        BinaryOp, Block, BlockId, ClosureLayout, ContractLayout, ContractTable, Function,
        Instruction, IntWidth, IrType, ObjectField, ObjectLayout, Operand, Slot, SlotId,
        Terminator, ValueId,
    };

    fn scalar_module(name: &str) -> Module {
        let span = Span::empty(0);
        Module {
            functions: vec![Function {
                name: name.into(),
                params: Vec::new(),
                return_type: IrType::Int(IntWidth::I32),
                slots: Vec::<Slot>::new(),
                entry: BlockId(0),
                span,
                gc_roots: Vec::new(),
                blocks: vec![Block {
                    id: BlockId(0),
                    instructions: vec![
                        Instruction {
                            result: Some(ValueId(0)),
                            kind: InstKind::ConstInt(40),
                            ty: IrType::Int(IntWidth::I32),
                            span,
                        },
                        Instruction {
                            result: Some(ValueId(1)),
                            kind: InstKind::ConstInt(2),
                            ty: IrType::Int(IntWidth::I32),
                            span,
                        },
                        Instruction {
                            result: Some(ValueId(2)),
                            kind: InstKind::Binary {
                                op: BinaryOp::Add,
                                left: Operand(ValueId(0)),
                                right: Operand(ValueId(1)),
                            },
                            ty: IrType::Int(IntWidth::I32),
                            span,
                        },
                    ],
                    terminator: Some(Terminator::Return(Some(Operand(ValueId(2))))),
                }],
            }],
            ..Module::default()
        }
    }

    fn statically_unique_dispatch_module(contract_call: bool, overriding_child: bool) -> Module {
        let span = Span::empty(0);
        let receiver_type = IrType::Object(0);
        let int_type = IrType::Int(IntWidth::I32);
        let target = "pure_method";
        let child_target = if overriding_child {
            "child_method"
        } else {
            target
        };
        let call = if contract_call {
            InstKind::CallContract {
                object: Operand(ValueId(0)),
                contract: 0,
                index: 0,
                specialization: None,
                args: Vec::new(),
            }
        } else {
            InstKind::CallVirtual {
                object: Operand(ValueId(0)),
                index: 0,
                args: Vec::new(),
            }
        };
        let mut functions = vec![Function {
            name: "probe".into(),
            params: vec![SlotId(0)],
            return_type: int_type,
            slots: vec![Slot {
                name: "self".into(),
                ty: receiver_type,
                span,
            }],
            entry: BlockId(0),
            span,
            gc_roots: vec![SlotId(0)],
            blocks: vec![Block {
                id: BlockId(0),
                instructions: vec![
                    Instruction {
                        result: Some(ValueId(0)),
                        kind: InstKind::Load(SlotId(0)),
                        ty: receiver_type,
                        span,
                    },
                    Instruction {
                        result: Some(ValueId(1)),
                        kind: call,
                        ty: int_type,
                        span,
                    },
                ],
                terminator: Some(Terminator::Return(Some(Operand(ValueId(1))))),
            }],
        }];
        for (name, value) in [(target, 42), ("child_method", 43)] {
            if name == target || overriding_child {
                functions.push(Function {
                    name: name.into(),
                    params: vec![SlotId(0)],
                    return_type: int_type,
                    slots: vec![Slot {
                        name: "self".into(),
                        ty: receiver_type,
                        span,
                    }],
                    entry: BlockId(0),
                    span,
                    gc_roots: vec![SlotId(0)],
                    blocks: vec![Block {
                        id: BlockId(0),
                        instructions: vec![Instruction {
                            result: Some(ValueId(0)),
                            kind: InstKind::ConstInt(value),
                            ty: int_type,
                            span,
                        }],
                        terminator: Some(Terminator::Return(Some(Operand(ValueId(0))))),
                    }],
                });
            }
        }
        let contract_table = || ContractTable {
            contract: 0,
            methods: vec![target.into()],
            specializations: Vec::new(),
        };
        let base = ObjectLayout {
            name: "Base".into(),
            fields: Vec::new(),
            contracts: contract_call.then(contract_table).into_iter().collect(),
            methods: vec![target.into()],
            ancestors: vec![0],
            abstracts: Vec::new(),
        };
        let child = ObjectLayout {
            name: "Child".into(),
            fields: Vec::new(),
            contracts: contract_call
                .then(|| {
                    let mut table = contract_table();
                    if overriding_child {
                        table.methods[0] = child_target.into();
                    }
                    table
                })
                .into_iter()
                .collect(),
            methods: vec![child_target.into()],
            ancestors: vec![0, 1],
            abstracts: Vec::new(),
        };
        Module {
            functions: std::mem::take(&mut functions),
            objects: vec![base, child],
            contracts: contract_call
                .then(|| ContractLayout {
                    name: "Readable".into(),
                    methods: vec!["value".into()],
                })
                .into_iter()
                .collect(),
            ..Module::default()
        }
    }

    fn typed_record_intrinsic_module() -> Module {
        let span = Span::empty(0);
        let object_type = IrType::Object(0);
        let intrinsic = "$zirk.decorator.intrinsic.builder.add_member.1";
        let probe = Function {
            name: "probe".into(),
            params: vec![SlotId(0)],
            return_type: IrType::Void,
            slots: vec![Slot {
                name: "descriptor".into(),
                ty: object_type,
                span,
            }],
            entry: BlockId(0),
            span,
            gc_roots: vec![SlotId(0)],
            blocks: vec![Block {
                id: BlockId(0),
                instructions: vec![
                    Instruction {
                        result: Some(ValueId(0)),
                        kind: InstKind::Load(SlotId(0)),
                        ty: object_type,
                        span,
                    },
                    Instruction {
                        result: None,
                        kind: InstKind::Call {
                            callee: intrinsic.into(),
                            args: vec![Operand(ValueId(0))],
                        },
                        ty: IrType::Void,
                        span,
                    },
                ],
                terminator: Some(Terminator::Return(None)),
            }],
        };
        let intrinsic_stub = Function {
            name: intrinsic.into(),
            params: vec![SlotId(0)],
            return_type: IrType::Void,
            slots: vec![Slot {
                name: "descriptor".into(),
                ty: object_type,
                span,
            }],
            entry: BlockId(0),
            span,
            gc_roots: vec![SlotId(0)],
            blocks: vec![Block {
                id: BlockId(0),
                instructions: Vec::new(),
                terminator: Some(Terminator::Return(None)),
            }],
        };
        Module {
            functions: vec![probe, intrinsic_stub],
            objects: vec![ObjectLayout {
                name: "MemberDescriptor".into(),
                fields: vec![
                    ObjectField {
                        name: "name".into(),
                        ty: IrType::String,
                        unlisted: false,
                        json_name: None,
                    },
                    ObjectField {
                        name: "public".into(),
                        ty: IrType::Boolean,
                        unlisted: false,
                        json_name: None,
                    },
                ],
                contracts: Vec::new(),
                methods: Vec::new(),
                ancestors: vec![0],
                abstracts: Vec::new(),
            }],
            ..Module::default()
        }
    }

    fn statically_known_closure_module() -> Module {
        let span = Span::empty(0);
        let int = IrType::Int(IntWidth::I32);
        Module {
            functions: vec![
                Function {
                    name: "probe".into(),
                    params: Vec::new(),
                    return_type: int,
                    slots: Vec::new(),
                    entry: BlockId(0),
                    span,
                    gc_roots: Vec::new(),
                    blocks: vec![Block {
                        id: BlockId(0),
                        instructions: vec![
                            Instruction {
                                result: Some(ValueId(0)),
                                kind: InstKind::MakeClosure {
                                    id: 0,
                                    captures: Vec::new(),
                                    target: "pure_helper".into(),
                                },
                                ty: IrType::Closure(0),
                                span,
                            },
                            Instruction {
                                result: Some(ValueId(1)),
                                kind: InstKind::CallClosure {
                                    id: 0,
                                    callee: Operand(ValueId(0)),
                                    args: Vec::new(),
                                },
                                ty: int,
                                span,
                            },
                        ],
                        terminator: Some(Terminator::Return(Some(Operand(ValueId(1))))),
                    }],
                },
                Function {
                    name: "pure_helper".into(),
                    params: Vec::new(),
                    return_type: int,
                    slots: Vec::new(),
                    entry: BlockId(0),
                    span,
                    gc_roots: Vec::new(),
                    blocks: vec![Block {
                        id: BlockId(0),
                        instructions: vec![Instruction {
                            result: Some(ValueId(0)),
                            kind: InstKind::ConstInt(42),
                            ty: int,
                            span,
                        }],
                        terminator: Some(Terminator::Return(Some(Operand(ValueId(0))))),
                    }],
                },
            ],
            closures: vec![ClosureLayout {
                captures: Vec::new(),
                params: Vec::new(),
                returns: int,
                variadic: None,
            }],
            ..Module::default()
        }
    }

    fn local_list_mutation_module() -> Module {
        let span = Span::empty(0);
        Module {
            functions: vec![Function {
                name: "probe".into(),
                params: Vec::new(),
                return_type: IrType::Int(IntWidth::U64),
                slots: Vec::new(),
                entry: BlockId(0),
                span,
                gc_roots: Vec::new(),
                blocks: vec![Block {
                    id: BlockId(0),
                    instructions: vec![
                        Instruction {
                            result: Some(ValueId(0)),
                            kind: InstKind::ListNew { element_id: 0 },
                            ty: IrType::List(0),
                            span,
                        },
                        Instruction {
                            result: Some(ValueId(1)),
                            kind: InstKind::ConstInt(42),
                            ty: IrType::Int(IntWidth::I32),
                            span,
                        },
                        Instruction {
                            result: None,
                            kind: InstKind::ListAdd {
                                receiver: Operand(ValueId(0)),
                                value: Operand(ValueId(1)),
                            },
                            ty: IrType::Void,
                            span,
                        },
                        Instruction {
                            result: Some(ValueId(2)),
                            kind: InstKind::ListLength(Operand(ValueId(0))),
                            ty: IrType::Int(IntWidth::U64),
                            span,
                        },
                    ],
                    terminator: Some(Terminator::Return(Some(Operand(ValueId(2))))),
                }],
            }],
            list_types: vec![IrType::Int(IntWidth::I32)],
            ..Module::default()
        }
    }

    fn local_list_mutation_module_for_targets(targets: &[&str]) -> Module {
        let mut module = local_list_mutation_module();
        let template = module.functions[0].clone();
        module.functions = targets
            .iter()
            .map(|name| {
                let mut function = template.clone();
                function.name = (*name).into();
                function
            })
            .collect();
        module
    }

    fn typed_argument_module() -> Module {
        let span = Span::empty(0);
        Module {
            functions: vec![Function {
                name: "identity".into(),
                params: vec![SlotId(0)],
                return_type: IrType::Int(IntWidth::I32),
                slots: vec![Slot {
                    name: "value".into(),
                    ty: IrType::Int(IntWidth::I32),
                    span,
                }],
                entry: BlockId(0),
                span,
                gc_roots: Vec::new(),
                blocks: vec![Block {
                    id: BlockId(0),
                    instructions: vec![Instruction {
                        result: Some(ValueId(0)),
                        kind: InstKind::Load(SlotId(0)),
                        ty: IrType::Int(IntWidth::I32),
                        span,
                    }],
                    terminator: Some(Terminator::Return(Some(Operand(ValueId(0))))),
                }],
            }],
            ..Module::default()
        }
    }

    fn typed_string_argument_module() -> Module {
        let span = Span::empty(0);
        Module {
            functions: vec![Function {
                name: "identity".into(),
                params: vec![SlotId(0)],
                return_type: IrType::String,
                slots: vec![Slot {
                    name: "value".into(),
                    ty: IrType::String,
                    span,
                }],
                entry: BlockId(0),
                span,
                gc_roots: vec![SlotId(0)],
                blocks: vec![Block {
                    id: BlockId(0),
                    instructions: vec![Instruction {
                        result: Some(ValueId(0)),
                        kind: InstKind::Load(SlotId(0)),
                        ty: IrType::String,
                        span,
                    }],
                    terminator: Some(Terminator::Return(Some(Operand(ValueId(0))))),
                }],
            }],
            ..Module::default()
        }
    }

    #[test]
    fn compile_time_operation_matrix_admits_only_classified_deterministic_categories() {
        use crate::BrowserSupport;

        assert_eq!(
            instruction_support(&InstKind::ConstInt(1)),
            BrowserSupport::Direct
        );
        assert_eq!(
            instruction_support(&InstKind::ListNew { element_id: 0 }),
            BrowserSupport::RuntimeCore
        );
        assert_eq!(
            instruction_support(&InstKind::Throw(Operand(ValueId(0)))),
            BrowserSupport::StructuredFailure
        );
        assert_eq!(
            instruction_support(&InstKind::Println(Operand(ValueId(0)))),
            BrowserSupport::BoundedHost
        );
        assert_eq!(
            instruction_support(&InstKind::FilesystemCall {
                binding: "std.fs.read_text".into(),
                args: vec![Operand(ValueId(0))],
            }),
            BrowserSupport::Excluded
        );
        assert_eq!(
            instruction_support(&InstKind::ScopeEnter),
            BrowserSupport::Excluded,
            "concurrent scopes have no compile-time execution contract"
        );
        assert_eq!(
            instruction_support(&InstKind::PointerRead(Operand(ValueId(0)))),
            BrowserSupport::Excluded,
            "unsafe pointer operations have no compile-time execution contract"
        );
        let cancellation_module = Module {
            functions: vec![Function {
                name: "probe".into(),
                params: Vec::new(),
                return_type: IrType::Void,
                slots: Vec::new(),
                blocks: vec![Block {
                    id: BlockId(0),
                    instructions: vec![Instruction {
                        result: Some(ValueId(0)),
                        kind: InstKind::IsCancelled,
                        ty: IrType::Boolean,
                        span: Span::empty(0),
                    }],
                    terminator: Some(Terminator::Return(None)),
                }],
                entry: BlockId(0),
                span: Span::empty(0),
                gc_roots: Vec::new(),
            }],
            ..Module::default()
        };
        assert!(preflight_compile_time(&cancellation_module, "probe").is_ok());
        assert_eq!(
            instruction_support(&InstKind::TimerSleep {
                nanos: Operand(ValueId(0)),
            }),
            BrowserSupport::Excluded
        );
        assert_eq!(type_support(IrType::Pointer(0)), BrowserSupport::Excluded);
        assert_eq!(
            terminator_support(&Terminator::Return(None)),
            BrowserSupport::Direct
        );
    }

    #[test]
    fn compile_time_profile_executes_a_verified_pure_scalar_in_fresh_runs() {
        let executor = CompileTimeExecutor::new(
            scalar_module("probe"),
            "probe",
            CompileTimeLimits::default(),
        )
        .unwrap();
        for _ in 0..2 {
            match executor.execute(Vec::new()) {
                ExecutionResult::Completed { value: Some(value) } => {
                    assert_eq!(value.as_signed_integer(), Some((IntWidth::I32, 42)));
                }
                result => panic!("unexpected compile-time result: {result:?}"),
            }
        }
    }

    #[test]
    fn compile_time_profile_detaches_returned_strings_from_the_temporary_heap() {
        let executor = CompileTimeExecutor::new(
            typed_string_argument_module(),
            "identity",
            CompileTimeLimits::default(),
        )
        .unwrap();
        let result = executor.execute_inputs_with_intrinsics(vec![CompileTimeInput::String(
            "generated source".into(),
        )]);

        assert!(matches!(
            result.result,
            ExecutionResult::Completed {
                value: Some(Value::Heap(_))
            }
        ));
        assert_eq!(
            result.detached_result,
            Some(CompileTimeInput::String("generated source".into()))
        );
    }

    #[test]
    fn compile_time_profile_executes_unique_pure_virtual_and_contract_dispatch() {
        for contract_call in [false, true] {
            let module = statically_unique_dispatch_module(contract_call, false);
            assert!(preflight_compile_time(&module, "probe").is_ok());
            let executor = CompileTimeExecutor::new(module, "probe", CompileTimeLimits::default())
                .expect("all possible implementations resolve to the same pure function");
            let input = CompileTimeInput::Record(Vec::new());
            assert!(matches!(
                executor.execute_inputs(vec![input]),
                ExecutionResult::Completed { value: Some(value) }
                    if value.as_signed_integer() == Some((IntWidth::I32, 42))
            ));
        }
    }

    #[test]
    fn compile_time_preflight_rejects_dispatch_with_different_implementations() {
        for contract_call in [false, true] {
            let module = statically_unique_dispatch_module(contract_call, true);
            let failures = preflight_compile_time(&module, "probe")
                .expect_err("a runtime-dependent method target is not deterministic");
            assert!(failures.iter().any(|failure| {
                failure.code == "ZCT007" && failure.span == Some(Span::empty(0))
            }));
        }
    }

    #[test]
    fn compile_time_intrinsics_preserve_typed_record_identity_and_field_names() {
        let executor = CompileTimeExecutor::new(
            typed_record_intrinsic_module(),
            "probe",
            CompileTimeLimits::default(),
        )
        .expect("the generated intrinsic is part of the compile-time profile");
        let execution =
            executor.execute_inputs_with_intrinsics(vec![CompileTimeInput::TypedRecord {
                identity: CompileTimeRecordIdentity::Object(0),
                type_name: "MemberDescriptor".into(),
                field_types: vec![
                    ("name".into(), "String".into()),
                    ("public".into(), "Boolean".into()),
                ],
                fields: vec![
                    (
                        "public".into(),
                        CompileTimeInput::Value(Value::Boolean(true)),
                    ),
                    ("name".into(), CompileTimeInput::String("generated".into())),
                ],
            }]);
        assert!(matches!(
            execution.result,
            ExecutionResult::Completed { value: None }
        ));
        assert_eq!(
            execution.intrinsics,
            vec![CompileTimeIntrinsicEvent {
                operation: "builder.add_member".into(),
                arguments: vec![CompileTimeInput::TypedRecord {
                    identity: CompileTimeRecordIdentity::Object(0),
                    type_name: "MemberDescriptor".into(),
                    field_types: vec![
                        ("name".into(), "String".into()),
                        ("public".into(), "Boolean".into()),
                    ],
                    fields: vec![
                        ("name".into(), CompileTimeInput::String("generated".into())),
                        (
                            "public".into(),
                            CompileTimeInput::Value(Value::Boolean(true))
                        ),
                    ],
                }],
                span: Span::empty(0),
            }]
        );
    }

    #[test]
    fn compile_time_typed_records_reject_wrong_type_duplicate_and_unknown_fields() {
        let executor = CompileTimeExecutor::new(
            typed_record_intrinsic_module(),
            "probe",
            CompileTimeLimits::default(),
        )
        .expect("the generated intrinsic is part of the compile-time profile");
        let invalid_inputs = [
            CompileTimeInput::TypedRecord {
                identity: CompileTimeRecordIdentity::Object(1),
                type_name: "MemberDescriptor".into(),
                field_types: vec![
                    ("name".into(), "String".into()),
                    ("public".into(), "Boolean".into()),
                ],
                fields: vec![
                    ("name".into(), CompileTimeInput::String("generated".into())),
                    (
                        "public".into(),
                        CompileTimeInput::Value(Value::Boolean(true)),
                    ),
                ],
            },
            CompileTimeInput::TypedRecord {
                identity: CompileTimeRecordIdentity::Object(0),
                type_name: "OtherDescriptor".into(),
                field_types: vec![
                    ("name".into(), "String".into()),
                    ("public".into(), "Boolean".into()),
                ],
                fields: vec![
                    ("name".into(), CompileTimeInput::String("generated".into())),
                    (
                        "public".into(),
                        CompileTimeInput::Value(Value::Boolean(true)),
                    ),
                ],
            },
            CompileTimeInput::TypedRecord {
                identity: CompileTimeRecordIdentity::Object(0),
                type_name: "MemberDescriptor".into(),
                field_types: vec![
                    ("name".into(), "String".into()),
                    ("public".into(), "Boolean".into()),
                ],
                fields: vec![
                    ("name".into(), CompileTimeInput::String("generated".into())),
                    ("name".into(), CompileTimeInput::String("duplicate".into())),
                ],
            },
            CompileTimeInput::TypedRecord {
                identity: CompileTimeRecordIdentity::Object(0),
                type_name: "MemberDescriptor".into(),
                field_types: vec![
                    ("name".into(), "String".into()),
                    ("public".into(), "Boolean".into()),
                ],
                fields: vec![
                    ("name".into(), CompileTimeInput::String("generated".into())),
                    (
                        "public".into(),
                        CompileTimeInput::Value(Value::Boolean(true)),
                    ),
                    (
                        "unknown".into(),
                        CompileTimeInput::Value(Value::Boolean(false)),
                    ),
                ],
            },
            CompileTimeInput::TypedRecord {
                identity: CompileTimeRecordIdentity::Object(0),
                type_name: "MemberDescriptor".into(),
                field_types: vec![
                    ("name".into(), "String".into()),
                    ("public".into(), "Boolean".into()),
                ],
                fields: vec![
                    ("name".into(), CompileTimeInput::Value(Value::Boolean(true))),
                    (
                        "public".into(),
                        CompileTimeInput::Value(Value::Boolean(true)),
                    ),
                ],
            },
        ];
        for input in invalid_inputs {
            let execution = executor.execute_inputs_with_intrinsics(vec![input]);
            assert!(
                matches!(execution.result, ExecutionResult::InternalFailure(_)),
                "invalid typed descriptor unexpectedly reached the intrinsic: {execution:?}"
            );
            assert!(execution.intrinsics.is_empty());
        }
    }

    #[test]
    fn compile_time_executors_share_a_deterministic_aggregate_fuel_budget() {
        let budget = CompileTimeBudget::new(8, 4096).unwrap();
        let first_executor = CompileTimeExecutor::new_with_budget(
            scalar_module("probe"),
            "probe",
            CompileTimeLimits::default(),
            budget.clone(),
        )
        .unwrap();
        let second_executor = CompileTimeExecutor::new_with_budget(
            scalar_module("probe"),
            "probe",
            CompileTimeLimits::default(),
            budget.clone(),
        )
        .unwrap();
        for executor in [&first_executor, &second_executor] {
            assert!(matches!(
                executor.execute(Vec::new()),
                ExecutionResult::Completed { value: Some(value) }
                    if value.as_signed_integer() == Some((IntWidth::I32, 42))
            ));
        }
        assert_eq!(budget.remaining_fuel(), 0);
        assert!(matches!(
            second_executor.execute(Vec::new()),
            ExecutionResult::LimitFailure(crate::LimitFailure::Instructions)
        ));
    }

    #[test]
    fn compile_time_executors_share_a_deterministic_aggregate_allocation_budget() {
        let budget = CompileTimeBudget::new(100, 100).unwrap();
        let first_executor = CompileTimeExecutor::new_with_budget(
            typed_string_argument_module(),
            "identity",
            CompileTimeLimits::default(),
            budget.clone(),
        )
        .unwrap();
        let second_executor = CompileTimeExecutor::new_with_budget(
            typed_string_argument_module(),
            "identity",
            CompileTimeLimits::default(),
            budget.clone(),
        )
        .unwrap();
        for executor in [&first_executor, &second_executor] {
            assert!(matches!(
                executor.execute_inputs(vec![CompileTimeInput::String("0123456789".into())]),
                ExecutionResult::Completed {
                    value: Some(Value::Heap(_))
                }
            ));
        }
        assert_eq!(budget.remaining_allocations_bytes(), 32);
        assert!(matches!(
            second_executor.execute_inputs(vec![CompileTimeInput::String("0123456789".into())]),
            ExecutionResult::LimitFailure(crate::LimitFailure::Heap)
        ));
        assert_eq!(budget.remaining_allocations_bytes(), 32);
    }

    #[test]
    fn compile_time_invocations_isolate_local_collection_mutation() {
        let executor = CompileTimeExecutor::new(
            local_list_mutation_module(),
            "probe",
            CompileTimeLimits::default(),
        )
        .expect("a local list may be mutated within one invocation");
        for _ in 0..2 {
            assert!(matches!(
                executor.execute(Vec::new()),
                ExecutionResult::Completed { value: Some(value) }
                    if value.as_unsigned_integer() == Some((IntWidth::U64, 1))
            ));
        }
    }

    #[test]
    fn compile_time_local_mutation_is_isolated_between_target_entries() {
        let module = local_list_mutation_module_for_targets(&["class_target", "method_target"]);
        let class_target =
            CompileTimeExecutor::new(module.clone(), "class_target", CompileTimeLimits::default())
                .expect("class target executor is isolated");
        let method_target =
            CompileTimeExecutor::new(module, "method_target", CompileTimeLimits::default())
                .expect("method target executor is isolated");

        for executor in [&class_target, &method_target, &class_target] {
            assert!(matches!(
                executor.execute(Vec::new()),
                ExecutionResult::Completed { value: Some(value) }
                    if value.as_unsigned_integer() == Some((IntWidth::U64, 1))
            ));
        }
    }

    #[test]
    fn compile_time_entry_validates_typed_arguments_and_rejects_foreign_heap_handles() {
        let executor = CompileTimeExecutor::new(
            typed_argument_module(),
            "identity",
            CompileTimeLimits::default(),
        )
        .expect("typed scalar entry is valid");
        let argument = Value::integer(42, IntWidth::I32).unwrap();
        assert!(matches!(
            executor.execute(vec![argument]),
            ExecutionResult::Completed { value: Some(value) }
                if value.as_signed_integer() == Some((IntWidth::I32, 42))
        ));

        let wrong_width = Value::integer(42, IntWidth::I64).unwrap();
        assert!(matches!(
            executor.execute(vec![wrong_width]),
            ExecutionResult::InternalFailure(crate::InternalFailure { message, .. })
                if message.contains("does not match isolated type")
        ));

        let wrong_arity = executor.execute(Vec::new());
        assert!(matches!(
            wrong_arity,
            ExecutionResult::InternalFailure(crate::InternalFailure { message, .. })
                if message.contains("expects 1 argument")
        ));

        let foreign_heap = Value::Heap(crate::HeapId(0));
        assert!(matches!(
            executor.execute(vec![foreign_heap]),
            ExecutionResult::InternalFailure(crate::InternalFailure { message, .. })
                if message.contains("does not match isolated type")
        ));
    }

    #[test]
    fn compile_time_profile_executes_a_statically_verified_pure_closure() {
        let executor = CompileTimeExecutor::new(
            statically_known_closure_module(),
            "probe",
            CompileTimeLimits::default(),
        )
        .expect("the closure target is unique and pure");
        assert!(matches!(
            executor.execute(Vec::new()),
            ExecutionResult::Completed { value: Some(value) }
                if value.as_signed_integer() == Some((IntWidth::I32, 42))
        ));
    }

    #[test]
    fn compile_time_fuel_exhaustion_is_deterministic() {
        let executor = CompileTimeExecutor::new(
            scalar_module("probe"),
            "probe",
            CompileTimeLimits {
                fuel: 1,
                ..CompileTimeLimits::default()
            },
        )
        .unwrap();
        for _ in 0..2 {
            assert!(matches!(
                executor.execute(Vec::new()),
                ExecutionResult::LimitFailure(crate::LimitFailure::Instructions)
            ));
        }
    }

    #[test]
    fn compile_time_execution_observes_cancellation_before_any_instruction() {
        let executor = CompileTimeExecutor::new(
            scalar_module("probe"),
            "probe",
            CompileTimeLimits::default(),
        )
        .unwrap();
        let cancellation = Arc::new(AtomicBool::new(true));
        assert!(matches!(
            executor.execute_cancellable(Vec::new(), cancellation),
            ExecutionResult::LimitFailure(crate::LimitFailure::Cancelled)
        ));
    }

    #[test]
    fn compile_time_profile_rejects_ffi_before_execution() {
        let mut module = scalar_module("probe");
        module.externs.push(zirk_ir::ExternFn {
            name: "host_read".into(),
            params: Vec::new(),
            return_type: IrType::Int(IntWidth::I32),
        });
        let function = &mut module.functions[0];
        function.blocks[0].instructions = vec![Instruction {
            result: Some(ValueId(2)),
            kind: InstKind::Call {
                callee: "host_read".into(),
                args: Vec::new(),
            },
            ty: IrType::Int(IntWidth::I32),
            span: Span::empty(12),
        }];
        function.blocks[0].terminator = Some(Terminator::Return(Some(Operand(ValueId(2)))));
        let failures = preflight_compile_time(&module, "probe").unwrap_err();
        assert!(failures.iter().any(|failure| failure.code == "ZCT006"));
        assert!(
            failures
                .iter()
                .any(|failure| failure.span == Some(Span::empty(12)))
        );
    }

    #[test]
    fn compile_time_profile_rejects_host_effect_categories_before_execution() {
        for external in [
            "zirk_fs_call",
            "zirk_rt_date_today",
            "zirk_rt_timer_after_checked",
            "zirk_network_dns_resolve",
            "zirk_environment_get",
            "zirk_process_spawn",
            "zirk_random_bytes",
            "zirk_rt_io_stdout_println",
            "custom_host_operation",
        ] {
            let mut module = scalar_module("probe");
            module.externs.push(zirk_ir::ExternFn {
                name: external.into(),
                params: Vec::new(),
                return_type: IrType::Int(IntWidth::I32),
            });
            let function = &mut module.functions[0];
            function.blocks[0].instructions = vec![Instruction {
                result: Some(ValueId(2)),
                kind: InstKind::Call {
                    callee: external.into(),
                    args: Vec::new(),
                },
                ty: IrType::Int(IntWidth::I32),
                span: Span::empty(24),
            }];
            function.blocks[0].terminator = Some(Terminator::Return(Some(Operand(ValueId(2)))));

            let failures = preflight_compile_time(&module, "probe")
                .expect_err("host effects are excluded from decorator IR");
            assert!(failures.iter().any(|failure| {
                failure.code == "ZCT006" && failure.span == Some(Span::empty(24))
            }));
            assert!(
                CompileTimeExecutor::new(module, "probe", CompileTimeLimits::default()).is_err()
            );
        }
    }

    #[test]
    fn compile_time_profile_rejects_unsafe_and_concurrent_ir_before_execution() {
        let span = Span::empty(31);
        let mut unsafe_module = scalar_module("probe");
        unsafe_module.pointer_types = vec![IrType::Int(IntWidth::I32)];
        let unsafe_probe = &mut unsafe_module.functions[0];
        unsafe_probe.return_type = IrType::Void;
        unsafe_probe.slots = vec![Slot {
            name: "value".into(),
            ty: IrType::Int(IntWidth::I32),
            span,
        }];
        unsafe_probe.blocks[0].instructions = vec![Instruction {
            result: Some(ValueId(0)),
            kind: InstKind::PointerFromSlot(SlotId(0)),
            ty: IrType::Pointer(0),
            span,
        }];
        unsafe_probe.blocks[0].terminator = Some(Terminator::Return(None));
        let failures = preflight_compile_time(&unsafe_module, "probe")
            .expect_err("unsafe pointer operations cannot run during expansion");
        assert!(
            failures
                .iter()
                .any(|failure| { failure.code == "ZCT005" && failure.span == Some(span) })
        );
        assert!(
            CompileTimeExecutor::new(unsafe_module, "probe", CompileTimeLimits::default()).is_err()
        );

        let mut concurrent_module = scalar_module("probe");
        let concurrent_probe = &mut concurrent_module.functions[0];
        concurrent_probe.return_type = IrType::Void;
        concurrent_probe.blocks[0].instructions = vec![
            Instruction {
                result: Some(ValueId(0)),
                kind: InstKind::ScopeEnter,
                ty: IrType::Int(IntWidth::I64),
                span,
            },
            Instruction {
                result: None,
                kind: InstKind::ScopeExit {
                    scope: Operand(ValueId(0)),
                },
                ty: IrType::Void,
                span,
            },
        ];
        concurrent_probe.blocks[0].terminator = Some(Terminator::Return(None));
        let failures = preflight_compile_time(&concurrent_module, "probe")
            .expect_err("structured concurrency cannot run during expansion");
        assert!(
            failures
                .iter()
                .any(|failure| { failure.code == "ZCT005" && failure.span == Some(span) })
        );
        assert!(
            CompileTimeExecutor::new(concurrent_module, "probe", CompileTimeLimits::default())
                .is_err()
        );
    }
}
