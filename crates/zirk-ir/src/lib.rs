//! # zirk-ir
//!
//! **Responsibility:** the typed, target-independent, versioned intermediate
//! representation defined by `ZIRK_COMPILER_SPEC.md` section 4.
//!
//! It is the boundary between frontend and backend: everything reaching codegen
//! passes through here. It is also what ships inside a `.zpkg` as
//! `portable.ir`, so its format is a contract, not an internal detail.
//!
//! **Boundary:** the IR knows nothing about LLVM. Translating it to LLVM IR is
//! the job of `zirk-codegen-llvm`, and that separation is what allows adding
//! another backend without changing public semantics.
//!
//! # Memory rule
//!
//! The IR **assumes no concrete memory model**. Every allocation is expressed
//! as an abstract operation resolved by the runtime. The memory strategy is
//! decided in Phase 4 (see `docs/decisions/ADR-003-memoria.md`) and the IR must
//! not anticipate it with tacit assumptions.
//!
//! # Form
//!
//! Typed three-address code over basic blocks, with locals as slots and no SSA
//! of our own. The decision and its alternative are in decision D2 of the
//! Phase 1 design.

pub mod atomic;
mod dominators;
mod excluded;
mod ir;
mod layout;
mod lower;
mod reach;
pub mod runtime_externs;
mod scan;
mod stack_strings;
mod unions;
mod verify;
mod versioning;

pub use atomic::{
    AtomicKind, AtomicOrder, ManagedAtomicOperation, declare_abi as declare_atomic_cell_abi,
    declare_managed_abi as declare_managed_atomic_abi,
};
pub use ir::{
    AbstractTable, BinaryOp, Block, BlockId, BranchKind, ClosureLayout, ContractLayout,
    ContractTable, EnumLayout, ExternFn, FloatWidth, Function, GateOp, InstKind, Instruction,
    IntWidth, IrType, JsonTapeOp, LockMode, Module, MutexId, NetworkEntry, Nullable, ObjectField,
    ObjectLayout, Operand, Origins, PackageCollections, ProgramTypes, ProjectGlobalLayout,
    ProjectGlobalWatchEvent, ROOT_SLOT, SetOperation, Slot, SlotId, StringId, SyncKind, Terminator,
    UnaryOp, ValueId, ValueLayout,
};
pub use layout::{RuntimeLayoutField, RuntimeLayoutKind, RuntimeTypeLayout};
pub use lower::{
    constructor_symbol, contract_method_symbol, first_values_symbol, gc_roots, is_lifted, lower,
    lower_for_host, lower_package, lower_with_packages, method_symbol, static_method_symbol,
};
pub use reach::leave_out_uncalled_methods;
pub use stack_strings::stack_strings;
pub use unions::{
    MAX_INLINE_UNION_PAYLOAD_BYTES, PORTABLE_IR_SCHEMA_MAJOR,
    UNION_LAYOUT_DESCRIPTOR_SCHEMA_VERSION, UNION_METADATA_SCHEMA_VERSION,
    UNION_PACKAGE_METADATA_SCHEMA_VERSION, UnionAbiExport, UnionAlternativeDescriptor,
    UnionLayoutDescriptor, UnionMetadataError, UnionPackageMetadata, UnionTypeLayout,
    validate_package_union_imports,
};
pub use verify::verify_functions;
pub use verify::{IrError, verify};
pub use versioning::{is_float_intrinsic, version_loops};
pub use zirk_ast::GENERATED_ENTRYPOINT as ENTRYPOINT;
pub use zirk_ast::MODULE_INITIALIZER_PREFIX;

/// Starts the name of each function raising a native failure. No source name
/// begins with `$`.
pub(crate) const NATIVE_RAISER: &str = "$raise$";

/// The function answering the line that reports an exception that escaped
/// `main`. No source name begins with `$`.
pub const UNCAUGHT_REPORT: &str = "$uncaught_report";

/// The raisers for a service callback that returns when nothing stops it,
/// before and after `ready()`.
pub const SERVICE_RETURNED_EARLY: &str = "$raise$service_returned_early";
pub const SERVICE_RETURNED: &str = "$raise$service_returned";

/// Whether `function` raises a native failure, also under the prefix a
/// precompiled package gives its functions.
pub fn is_native_raiser(function: &str) -> bool {
    function.starts_with(NATIVE_RAISER) || function.contains("$$raise$")
}

/// Whether `function` only fills a dispatch table slot that no call reaches.
pub fn is_unreachable_method(function: &str) -> bool {
    function.ends_with(lower::UNREACHABLE_ABSTRACT_METHOD)
}
