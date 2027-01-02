//! # zirk-sema
//!
//! **Responsibility:** module and name resolution, type checking and flow
//! analysis over the `zirk-ast` tree.
//!
//! It covers stages 3 and 4 of the pipeline in `ZIRK_COMPILER_SPEC.md` section
//! 2: this is where the rules of `ZIRK_LANGUAGE_SPEC.md` about mutability
//! (`mut` / `inmut` / `inmut::strict`), nullability and inference are applied.
//!
//! **Boundary:** it produces a typed, verified tree; it neither generates code
//! nor decides how data is represented in memory. How a value materializes is
//! the business of `zirk-ir` and the runtime.
//!
//! # Error recovery
//!
//! The checker does not stop at the first error. Whatever it cannot determine
//! becomes [`Type::Unknown`], which is compatible with everything, so one real
//! error does not produce a dozen derived ones.

pub mod bundled;
mod checker;
mod confusables;
pub mod const_eval;
pub mod constant_value;
mod decorator_purity;
pub mod decorators;
mod flow;
mod ide;
pub mod isolation;
mod reflect;
mod scope;
pub mod stdlib;
mod synth;
pub mod task_sources;
pub mod testing;
pub mod type_budget;
mod types;

pub use checker::{
    CLOSE_ITERATOR, Capture, CheckedProgram, ConcurrentPlan, DURATION_COMPONENTS, DocumentField,
    DocumentFields, EffectSummary, GENERATED_APPLICATION_FILE, GenericCallInfo, HttpRoute,
    LambdaInfo, NativeExceptions, NativeLibraryFunction, OwnershipMarkers, OwnershipProperties,
    ProjectGlobalCallInfo, ProjectGlobalInfo, ProjectGlobalOperation, ProjectGlobalSpec,
    ProjectGlobalSubscriptionCallInfo, ProjectGlobalSubscriptionOperation, RouteObstacle,
    ServiceSpawnInfo, SettledPlan, TypeMapEntry, TypeMapKind, admits_arity, check,
    check_declarations, check_for_decorator_expansion, check_for_decorator_expansion_with_globals,
    check_for_decorator_expansion_with_globals_cancellable, check_to_lower,
    check_to_run_at_compile_time, check_with_globals, check_with_globals_cancellable,
    class_identity, document_fields, flatten_intersection, is_data_class, present_call,
    substitute_alias_type_ref,
};
pub use constant_value::{CanonicalConst, ConstValue};
pub use decorators::{
    CheckedDecoratorDeclaration, CheckedDecoratorDependency, CheckedDecoratorParameter,
    DecoratorApplicationGroup, DecoratorApplicationRecord, DecoratorArgument,
    DecoratorAugmentationPayload, DecoratorBuildOperation, DecoratorBuilder,
    DecoratorCallableSignature, DecoratorContext, DecoratorFamily, DecoratorInspectionPayload,
    DecoratorMemberSnapshot, DecoratorOnlyType, DecoratorOnlyValue, DecoratorParameterSnapshot,
    DecoratorPhase, DecoratorPhasePayload, DecoratorPhasePayloadError, DecoratorTargetMetadata,
    DecoratorTargetMetadataError, DecoratorTargetSnapshot, DecoratorTypeParameter,
    DecoratorWrapper, DecoratorWrappingPayload, MemberDecorator, MemberDecoratorArgument,
    ResolvedDecoratorApplication, TypedDecoratorArgument,
};
pub use ide::{
    ReferenceRole, SemanticIndex, SemanticReference, SemanticSymbol, SemanticSymbolKind,
    SemanticVisibility, SymbolId,
};
pub use reflect::{Reflect, ReflectQuery};
pub use scope::{Binding, ParamInfo, Scopes, Signature};
pub use types::{
    AssociatedFieldInfo, Base, ClassType, ContractMethod, ContractType, EnumType, EnumVariantInfo,
    FieldInfo, FloatWidth, FnType, GenericContractInstance, GenericEnumInstance, GenericInstance,
    IntWidth, MethodInfo, PendingType, StructuralProperty, StructuralType, SyncCell, SyncKind,
    TupleType, Type, TypeNames, TypeParamInfo, VariantMapping, describe, is_ffi_safe, pending_type,
};

/// Diagnostic codes of the checker.
pub mod codes {
    use zirk_diagnostics::Code;

    /// A name that resolves to no declaration.
    pub const UNDECLARED_NAME: Code = Code::new("E0401");
    /// A type that does not exist, or belongs to a later phase.
    pub const UNKNOWN_TYPE: Code = Code::new("E0402");
    /// Types that do not match and admit no implicit conversion.
    pub const TYPE_MISMATCH: Code = Code::new("E0403");
    /// Reassignment of a variable declared `inmut`.
    pub const ASSIGN_TO_IMMUTABLE: Code = Code::new("E0404");
    /// A variable read before it holds a value.
    pub const USE_BEFORE_INITIALIZATION: Code = Code::new("E0405");
    /// A call whose argument count does not match the signature.
    pub const WRONG_ARGUMENT_COUNT: Code = Code::new("E0406");
    /// A non-`Void` function with a path that does not return.
    pub const MISSING_RETURN: Code = Code::new("E0407");
    /// An integer literal outside the range of its type.
    pub const INTEGER_OUT_OF_RANGE: Code = Code::new("E0408");
    /// The program declares no `main`.
    pub const MISSING_ENTRYPOINT: Code = Code::new("E0409");
    /// `main` declared with the wrong signature.
    pub const INVALID_ENTRYPOINT: Code = Code::new("E0410");
    /// Two functions sharing a name: there is no overloading.
    pub const DUPLICATE_FUNCTION: Code = Code::new("E0411");
    /// A variable declared with type `Void`.
    pub const VOID_VARIABLE: Code = Code::new("E0412");
    /// `break` or `continue` outside any loop.
    pub const JUMP_OUTSIDE_LOOP: Code = Code::new("E0413");
    /// `for ... in` over a type this phase cannot iterate.
    pub const NOT_ITERABLE: Code = Code::new("E0414");
    /// A `match` that does not cover every case.
    pub const NON_EXHAUSTIVE_MATCH: Code = Code::new("E0415");
    /// A named argument that no parameter answers to.
    pub const UNKNOWN_ARGUMENT_NAME: Code = Code::new("E0416");
    /// Reassigning a variable captured by a closure.
    pub const CAPTURED_MUTATION: Code = Code::new("E0417");
    /// An operator applied where it has no effect.
    pub const REDUNDANT_OPERATOR: Code = Code::new("E0418");
    /// Calling something that is not a function.
    pub const NOT_CALLABLE: Code = Code::new("E0419");
    /// A name used as an enum variant that is not one.
    pub const UNKNOWN_VARIANT: Code = Code::new("E0420");
    /// A declaration whose name collides with another.
    pub const DUPLICATE_DECLARATION: Code = Code::new("E0421");
    /// A promoted constructor parameter collides with a field.
    pub const DUPLICATE_PROMOTED_FIELD: Code = Code::new("E0477");
    /// Promotion is ambiguous when a class declares several constructors.
    pub const PROMOTION_MULTIPLE_CONSTRUCTORS: Code = Code::new("E0478");
    /// Member promotion belongs only to class constructors.
    pub const PROMOTION_OUTSIDE_CLASS_CONSTRUCT: Code = Code::new("E0479");
    /// A variadic parameter cannot become one field.
    pub const PROMOTED_VARIADIC: Code = Code::new("E0480");
    /// An implicit subclass constructor calls its zero-argument base constructor.
    pub const IMPLICIT_SUPER: Code = Code::new("W0466");
    /// The entry file declares `main` and nothing calls it.
    pub const UNCALLED_MAIN: Code = Code::new("W0467");
    /// A synthesized constructor cannot satisfy its base constructor.
    pub const UNSATISFIABLE_IMPLICIT_CONSTRUCTION: Code = Code::new("E0481");
    /// An `if` used as a value without an `else`.
    pub const IF_WITHOUT_ELSE: Code = Code::new("E0422");
    /// A construct this phase checks but does not compile yet.
    pub const NOT_LOWERED: Code = Code::new("E0423");
    /// A field left without a value by a constructor.
    pub const UNINITIALIZED_FIELD: Code = Code::new("E0425");
    /// A member that the type does not have.
    pub const UNKNOWN_MEMBER: Code = Code::new("E0426");
    /// A member the type has but that this code may not see.
    pub const INACCESSIBLE_MEMBER: Code = Code::new("E0427");
    /// A class that does not supply what a contract requires.
    pub const MISSING_IMPLEMENTATION: Code = Code::new("E0429");
    /// A method that replaces an inherited one without saying so, or that says
    /// so without replacing anything.
    pub const MISSING_OVERRIDE: Code = Code::new("E0428");
    /// An implementation that can throw what the declaration it fills does
    /// not.
    pub const UNDECLARED_IMPLEMENTATION_THROW: Code = Code::new("E0497");
    /// A construct of the language that this phase does not implement.
    ///
    /// Distinct from [`NOT_LOWERED`]: that one is checked and merely not
    /// compiled, while this one is not implemented at all and names the phase
    /// that brings it.
    pub const PENDING_FEATURE: Code = Code::new("E0424");
    /// An `inmut::strict` reference used where it would gain or come from a
    /// mutable alias of the same reachable graph (D11).
    pub const STRICT_ALIAS_VIOLATION: Code = Code::new("E0430");
    /// A lambda parameter that shares a name with a variable it would
    /// otherwise capture (D10): there is no ordinary shadowing, only
    /// `this.name` disambiguating a field from a colliding parameter.
    pub const ORDINARY_SHADOWING: Code = Code::new("E0431");
    /// A `Char` literal whose content is not exactly one Unicode grapheme
    /// (roadmap Phase 3b) — `ZIRK_LANGUAGE_SPEC.md` section 3.
    pub const INVALID_CHAR_LITERAL: Code = Code::new("E0432");
    /// An exception a `throw`, a rethrow, or a call to a `throws` function
    /// or method can produce, neither caught by a local `try` nor declared
    /// in the enclosing function's own `throws` (roadmap Phase 4b) —
    /// `docs/ERROR_RESOURCE_PERMISSION_SEMANTICS.md` section 3's "an
    /// explicit exception must be caught or declared".
    pub const UNCAUGHT_THROW: Code = Code::new("E0434");
    /// A `throw`/`return`/`break`/`continue` written directly inside a
    /// `finally` block (roadmap Phase 4b) — it "cannot directly ... replace
    /// an active outcome" (section 3). A blunt, sound over-approximation of
    /// that rule for this pass: forbidden regardless of whether an outcome
    /// is actually active, not just when replacing one.
    pub const FINALLY_REPLACES_OUTCOME: Code = Code::new("E0435");
    /// A `catch` clause a name does not resolve to a class that implements
    /// `Throwable`, or one an earlier `catch` in the same `try` already
    /// covers, making it unreachable (roadmap Phase 4b).
    pub const UNREACHABLE_CATCH: Code = Code::new("E0436");
    /// A bare `throw;` outside a `catch` (roadmap Phase 4b) — legal only as
    /// a rethrow of the value the enclosing `catch` bound.
    pub const RETHROW_OUTSIDE_CATCH: Code = Code::new("E0437");
    /// A `match ... with binding` (roadmap Phase 4c,
    /// `docs/ERROR_RESOURCE_PERMISSION_SEMANTICS.md` section 4) whose
    /// scrutinee is not a `Result<R,Err>`, or whose `binding` names no
    /// arm's own pattern binding, or whose bound value does not implement
    /// `Resource<E>`.
    pub const INVALID_RESOURCE_MATCH: Code = Code::new("E0438");
    /// A `Fn(...) => R`-typed position (a function's declared return type, or
    /// a local's own storage) would need to hold two *differently-captured*
    /// closure literals at once (roadmap Phase 4d, design D14) — general
    /// callable-type polymorphism across distinct capture sets needs the
    /// captures heap-boxed behind a uniform representation, which this pass
    /// does not build (design D13, deferred). Distinct from
    /// [`TYPE_MISMATCH`] so the message can explain *why*, not just that the
    /// types differ.
    pub const AMBIGUOUS_CAPTURING_CALLABLE: Code = Code::new("E0439");
    /// A bounded compile-time type computation exhausted its deterministic budget.
    pub const TYPE_COMPUTATION_LIMIT: Code = Code::new("E0482");
    /// A constant type expression is invalid for its declared value semantics.
    pub const INVALID_CONSTANT_TYPE: Code = Code::new("E0483");
    /// A recursive lambda's own binding (`ZIRK_LANGUAGE_SPEC.md` section 6,
    /// roadmap Phase 4d) referenced inside its own body anywhere other than
    /// as the direct callee of a call — assigned to a variable, passed as
    /// an argument, compared with `is`, or reached from inside a nested
    /// lambda. Lowering has no closure *value* for the binding to give at
    /// any of those points (`zirk-ir`'s own `lower_lambda` doc comment): the
    /// value the recursive name refers to does not exist yet at the moment
    /// this literal is still being built, which is exactly why a direct
    /// self-*call* is rewritten into an ordinary recursive call instead of
    /// reading a captured value. Caught here so a program that would panic
    /// during lowering is rejected with a diagnostic instead.
    pub const RECURSIVE_BINDING_NOT_A_VALUE: Code = Code::new("E0440");
    /// A comma-grouped declaration (roadmap Phase 4d) whose initializer-list
    /// arity does not match its binding-name-list arity — distinct from the
    /// generic [`TYPE_MISMATCH`] per the grammar spec's "targeted
    /// count-mismatch diagnostic".
    pub const MULTI_LET_ARITY_MISMATCH: Code = Code::new("E0441");
    /// A simultaneous assignment (roadmap Phase 4d) whose source-list arity
    /// does not match its destination-list arity — distinct from
    /// [`TYPE_MISMATCH`], same reason as [`MULTI_LET_ARITY_MISMATCH`].
    pub const MULTI_ASSIGN_ARITY_MISMATCH: Code = Code::new("E0442");
    /// Two destinations of a simultaneous assignment resolve to the same
    /// place (design D4's cross-destination duplicate check).
    pub const DUPLICATE_ASSIGN_TARGET: Code = Code::new("E0443");
    /// A type named in a `Pointer<T>` position, or an `extern "C" fn`
    /// parameter/return, that has no stable C-ABI layout (roadmap Phase 4e,
    /// design D2, `ADR-015`).
    pub const NOT_FFI_SAFE: Code = Code::new("E0444");
    /// A `Pointer<T>` operation requiring `unsafe` used outside one (roadmap
    /// Phase 4e, design D3).
    pub const POINTER_OP_OUTSIDE_UNSAFE: Code = Code::new("E0445");
    /// A `Dependent<T>` value returned from a function, stored into a field,
    /// captured by a closure, or passed where it would escape its base's
    /// lifetime (roadmap Phase 4e, `phase-4e-memory`, design D1).
    pub const DEPENDENT_ESCAPES: Code = Code::new("E0459");
    /// The referent of a `Pin<T>` was moved or rebound while the pin is alive
    /// (roadmap Phase 4e, `phase-4e-memory`, design D1).
    pub const PINNED_OBJECT_MOVED: Code = Code::new("E0460");
    /// `commit {}` used outside an enclosing `unsafe {}` (roadmap Phase 4e,
    /// design D3).
    pub const COMMIT_OUTSIDE_UNSAFE: Code = Code::new("E0446");
    /// A call to an `extern "C" fn` missing its required `unsafe` and/or
    /// `commit` boundary (roadmap Phase 4e, design D3, `ADR-015`).
    pub const EXTERN_CALL_OUTSIDE_UNSAFE_COMMIT: Code = Code::new("E0447");
    /// A `Pointer<T>` value returned, stored into a field, or captured by a
    /// closure (roadmap Phase 4e, design D4 — the blanket escape rule).
    pub const POINTER_ESCAPES: Code = Code::new("E0448");
    /// A `Weak<T>` named with a value-type referent (roadmap Phase 4e,
    /// `fase-4e-weak`): `T` has no identity for a weak reference to observe
    /// independently of its content.
    pub const WEAK_DISALLOWED_REFERENT: Code = Code::new("E0449");
    /// `.clone()` called (or `T from Clone` required) on a type that is
    /// neither `Clone`-derivable nor manually implements `clone()`: its
    /// field graph reaches a `Resource`, `Pointer<T>`, a contract-typed
    /// member, or another non-`Clone` member (roadmap Phase 4e,
    /// `fase-4e-clone`, design D1/D4). Named after the specific offending
    /// field/transitive path, not a generic "not Clone" message.
    pub const NOT_CLONE: Code = Code::new("E0450");
    /// `expr[index]` (roadmap Phase 4e, `fase-4e-native-slice`, design D5)
    /// on a receiver type the checker's indexing dispatch table has no
    /// entry for — a parse-time-valid expression the checker rejects,
    /// naming the receiver type (spec scenario "Indexing an unsupported
    /// receiver type is a checker error, not a parse error").
    pub const INDEXING_NOT_SUPPORTED: Code = Code::new("E0451");
    /// `view[i] = x` where `view`'s indexing entry does not permit a write
    /// (roadmap Phase 4e, `fase-4e-native-slice`, design D5) — today, a
    /// `NativeSlice<T>` (read-only) on the left of `=`.
    pub const INDEX_NOT_WRITABLE: Code = Code::new("E0452");
    /// `expr[index]` with a negative, constant `index` for `String` indexing,
    /// or an out-of-bounds index the checker can see is out of range
    /// (roadmap Phase 4e, `String[index]`).
    pub const INDEX_OUT_OF_BOUNDS: Code = Code::new("E0453");
    /// A resource used after it was transferred.
    pub const USE_OF_TRANSFERRED_RESOURCE: Code = Code::new("E0454");
    /// A value passed to `transfer(...)` that does not implement `TransferableResource`.
    pub const NOT_TRANSFERABLE: Code = Code::new("E0455");
    /// Writing to a field declared `inmut::strict` through any projection.
    pub const STRICT_FIELD_WRITE: Code = Code::new("E0456");
    /// Calling a `mut` method on an `inmut::strict` receiver.
    pub const MUTATING_METHOD_ON_STRICT: Code = Code::new("E0457");
    /// A `Pointer.from(place).as_slice(n)`/`as_slice_mut(n)` length that
    /// exceeds the statically known extent of `place`.
    pub const NATIVE_SLICE_EXTENT_EXCEEDED: Code = Code::new("E0458");
    /// A type parameter declared `in` or `out` appears in a position that
    /// contradicts the declared variance.
    pub const INVALID_VARIANCE: Code = Code::new("E0461");
    /// A `#override` marker where no inherited implementation is replaced —
    /// unnecessary, not wrong.
    pub const UNNECESSARY_OVERRIDE: Code = Code::new("W0462");
    /// A `final class` is extended, or a `final` method is overridden.
    pub const FINAL_VIOLATION: Code = Code::new("E0463");
    /// A `final` modifier that adds nothing, such as a `final` method inside
    /// a `final class`.
    pub const REDUNDANT_FINAL: Code = Code::new("W0464");
    /// An invalid range bound, step, or fixed-array extent.
    pub const INVALID_RANGE: Code = Code::new("E0466");
    /// A Job handle was consumed by `wait()` more than once.
    pub const SECOND_WAIT: Code = Code::new("E0467");
    /// `spawn` was used outside a `concurrent` block or the implicit `main` scope.
    pub const SPAWN_OUTSIDE_SCOPE: Code = Code::new("E0468");
    /// A concurrent branch reads a sibling binding before that binding is available.
    pub const CONCURRENT_EARLY_READ: Code = Code::new("E0469");
    /// Named concurrent bindings form a dependency cycle.
    pub const CONCURRENT_BINDING_CYCLE: Code = Code::new("E0470");
    /// A `Job<T>` handle left its `concurrent` scope neither waited nor cancelled.
    pub const UNUSED_JOB: Code = Code::new("E0471");
    /// A `parallel` region's `cores` operand is not `Int` or an inclusive `Int` range,
    /// or its `chunk` operand is not `Int`.
    pub const PARALLEL_OPTION_TYPE: Code = Code::new("E0472");
    /// A `parallel` region performs I/O, suspension, `spawn`, or `concurrent {}`.
    pub const PARALLEL_REGION_IO: Code = Code::new("E0473");
    /// A parallel `reduce` combiner the checker cannot establish as associative.
    pub const PARALLEL_NONASSOCIATIVE_REDUCE: Code = Code::new("E0474");
    /// Return-type inference found `return` expressions whose types do not join.
    pub const INCOMPATIBLE_INFERRED_RETURNS: Code = Code::new("E0475");
    /// A return type cannot be inferred because the inference is recursive —
    /// directly or through a cycle — and no member declares it.
    pub const CIRCULAR_RETURN_INFERENCE: Code = Code::new("E0476");
    /// A resource move inside a loop whose body may run more than once.
    pub const TRANSFER_IN_LOOP: Code = Code::new("E0610");
    /// A captured resource moved by a reusable closure.
    pub const TRANSFER_IN_REUSABLE_CLOSURE: Code = Code::new("E0611");
    /// A concurrent boundary has no proven Transfer/Share capability.
    pub const UNSAFE_CONCURRENT_BOUNDARY: Code = Code::new("E0612");
    /// `Concurrent.protect` contains a blocking or suspending effect.
    pub const SUSPENDING_PROTECTED_REGION: Code = Code::new("E0613");
    /// `Thread.run` is unavailable, and its literal lambda has effects the
    /// future managed-thread boundary cannot currently account for.
    pub const THREAD_RUN_UNSUPPORTED_EFFECT: Code = Code::new("E0484");
    /// A match arm is unreachable because an earlier pattern covered its cases.
    pub const UNREACHABLE_PATTERN: Code = Code::new("E0485");
    /// A testing decorator is used outside its file kind or target, or with
    /// arguments it does not accept.
    pub const TEST_DECORATOR: Code = Code::new("E0540");
    /// A file outside the tests imports a test file, which would put test code
    /// into a build.
    pub const TEST_IMPORT: Code = Code::new("E0541");
    /// A `std.testing` assertion cannot be checked for the types given.
    pub const ASSERTION: Code = Code::new("E0542");
    /// A `fn gen` whose declaration or `return` a generator does not allow.
    pub const INVALID_GENERATOR: Code = Code::new("E0543");
    /// `yield` outside a `fn gen`, or where the body cannot be paused.
    pub const INVALID_YIELD: Code = Code::new("E0544");
    /// Decorator syntax reached semantic checking without compile-time expansion.
    pub const DECORATOR_NOT_EXPANDED: Code = Code::new("E0486");
    /// A decorator application names no declaration visible in this file.
    pub const UNKNOWN_DECORATOR: Code = Code::new("E0487");
    /// A private or unimported decorator is referenced from another file.
    pub const INACCESSIBLE_DECORATOR: Code = Code::new("E0488");
    /// A decorator application supplies too few or too many arguments.
    pub const DECORATOR_ARGUMENT_COUNT: Code = Code::new("E0489");
    /// A named decorator argument has no matching parameter.
    pub const DECORATOR_ARGUMENT_NAME: Code = Code::new("E0490");
    /// A decorator argument does not match its declared parameter type.
    pub const DECORATOR_ARGUMENT_TYPE: Code = Code::new("E0491");
    /// A decorator declaration does not support the decorated target kind.
    pub const DECORATOR_WRONG_TARGET: Code = Code::new("E0492");
    /// A decorator parameter receives more than one argument.
    pub const DUPLICATE_DECORATOR_ARGUMENT: Code = Code::new("E0493");
    /// A decorator dependency is missing, self-referential, cyclic, or ordered incorrectly.
    pub const DECORATOR_DEPENDENCY: Code = Code::new("E0494");
    /// A decorator implements something other than a contract without members.
    pub const DECORATOR_FAMILY: Code = Code::new("E0516");
    /// A repeatable group is separated or a non-repeatable decorator is duplicated.
    pub const DECORATOR_REPEATABILITY: Code = Code::new("E0495");
    /// A decorator body reaches an effectful or unclassified operation.
    pub const DECORATOR_EFFECT: Code = Code::new("E0496");
    /// Two names visible in the same scope that differ only by confusable
    /// characters.
    pub const CONFUSABLE_NAMES: Code = Code::new("W0497");
    /// A resource leaves the `match ... with` that closes it.
    pub const RESOURCE_ESCAPE: Code = Code::new("E0464");
    /// A resource that nothing closes.
    pub const RESOURCE_NEVER_CLOSED: Code = Code::new("W0499");
    /// A shorter array taken as `T[n]`, the rest filled with defaults.
    pub const ARRAY_FILLED_WITH_DEFAULTS: Code = Code::new("W0498");
    /// A package declares or calls native code without requiring `native.call`.
    pub const NATIVE_CALL_UNDECLARED: Code = Code::new("E0514");
    /// An `extern` declaration takes a name the Zirk runtime owns.
    pub const RESERVED_NATIVE_SYMBOL: Code = Code::new("E0515");
}
