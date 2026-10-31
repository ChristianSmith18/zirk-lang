## ADDED Requirements

### Requirement: Decorator bodies execute complete pure Zirk programs
Decorator bodies SHALL execute at compile time as typed Zirk programs and SHALL support every currently implemented Zirk construct whose behavior is statically proven deterministic and free of externally observable effects. This SHALL include pure helper calls, control flow, closures, and ordinary value and collection computation. A decorator SHALL receive only its declared arguments and immutable typed target/context payloads, and SHALL perform inspection, diagnostics, and generation only through the explicit decorator API and typed builders. Local temporary mutation MAY be used when it cannot escape the invocation or mutate the target, compiler state, or shared state. Direct and transitive calls to effectful, unsafe, concurrent, FFI, opaque native, or host-accessing operations SHALL be rejected before execution; an unclassified operation SHALL fail closed. Generated output SHALL still pass all ordinary compiler validation.

#### Scenario: Pure helper computes generated declarations
- **WHEN** a decorator calls a statically verified pure Zirk helper and adds the helper's typed result through a builder
- **THEN** the expansion succeeds deterministically and the generated declaration passes ordinary name resolution and type checking

#### Scenario: Effectful operation is hidden behind a helper
- **WHEN** a decorator calls a helper whose transitive call graph reaches filesystem, network, process, environment, clock, randomness, unsafe, concurrency, FFI, or an opaque host operation
- **THEN** compilation rejects the decorator before executing that operation and identifies the decorator and call path

#### Scenario: Unknown operation fails closed
- **WHEN** a decorator calls an operation whose purity and deterministic behavior cannot be established
- **THEN** expansion fails with a source-linked diagnostic rather than executing the operation

## MODIFIED Requirements

### Requirement: Expansion recursion is explicit and bounded
Generated declarations SHALL NOT inherit or acquire decorator applications implicitly. Explicitly generated applications SHALL enter a later bounded expansion round, and the compiler SHALL detect repeated structural expansion and dependency cycles before exhausting hard resource limits. The compiler SHALL enforce deterministic per-expansion and whole-compilation limits for expansion rounds, evaluator work, and generated output size. Exceeding any limit SHALL fail the compilation with a source-linked diagnostic naming the decorator, target, and exceeded limit; the compiler SHALL NOT commit partial output from the failed expansion or continue to code generation. Initial numeric limits SHALL be documented and calibrated with representative benchmarks.

#### Scenario: Decorator regenerates itself indefinitely
- **WHEN** an expansion repeatedly generates the same decorated structure
- **THEN** compilation stops with an expansion-cycle diagnostic linked to every participating application before exhausting resource limits

#### Scenario: One expansion exceeds its evaluator-work budget
- **WHEN** a decorator exceeds its per-expansion deterministic evaluator-work limit
- **THEN** compilation emits a diagnostic at the originating application that identifies the decorator, target, and configured bound
- **AND** it commits none of that expansion's generated declarations or wrappers

#### Scenario: Aggregate generated output exceeds the build budget
- **WHEN** individually valid expansions together exceed the whole-compilation generated-output limit
- **THEN** compilation emits a deterministic limit diagnostic and does not produce IR or a binary from partial expansion output

### Requirement: Decorator expansion is deterministic and incremental
The compiler SHALL persist validated expansion results per application or contiguous repeatable group. A cache key SHALL cover the decorator implementation and version, transitive pure helper implementations, typed arguments, typed target and exposed metadata, relevant configuration, compiler and decorator-API versions, and dependency fingerprints. Identical keys SHALL reuse only fully validated expansion results without re-executing the decorator. A changed input SHALL invalidate only the affected expansion and its semantic dependents. Cache data SHALL be scoped to the owning project and SHALL NOT contain ambient or secret host values.

#### Scenario: No decorator input changes
- **WHEN** a project rebuilds with matching decorator, helper, argument, target, configuration, compiler/API, and dependency fingerprints
- **THEN** the compiler reuses the persisted validated expansion without executing it again

#### Scenario: One target argument changes
- **WHEN** an argument or typed target changes for one decorator application
- **THEN** only that expansion and its affected semantic dependents are invalidated
- **AND** unrelated cached expansions remain reusable

#### Scenario: A transitive pure helper changes
- **WHEN** a pure helper called by a decorator changes while the decorator source remains unchanged
- **THEN** cache fingerprints invalidate the affected decorator expansions

#### Scenario: Cache data belongs to another project
- **WHEN** a cache entry has a different owning project identity or incompatible compiler/API version
- **THEN** the compiler does not reuse that entry

### Requirement: Decorator effects use unified capabilities
Decorator arguments and expansion SHALL be pure and SHALL NOT access filesystem, network, process, environment, clock, randomness, unsafe, concurrency, FFI, or other external host effects directly or transitively. Decorator execution SHALL NOT request or require compile-time permissions, consent, or a build-specific capability phase. This restriction SHALL NOT remove capability requirements from generated runtime code: generated declarations SHALL undergo ordinary effect inference and project-permission checks. No `compile_permissions` or `during` permission syntax SHALL be added.

#### Scenario: Decorator attempts a direct host effect
- **WHEN** a decorator attempts to read an environment variable or perform another protected host operation
- **THEN** compilation rejects the operation before it occurs and requests no compile-time consent

#### Scenario: Decorator reads an unapproved environment variable
- **WHEN** a decorator attempts an environment read without any compile-time permission model
- **THEN** expansion stops before the read and reports the decorator and attempted operation without requesting consent

#### Scenario: Generated runtime code needs a capability
- **WHEN** a decorator generates a runtime function that performs an ordinary protected operation
- **THEN** the generated function receives the same inferred runtime capability requirement and diagnostics as handwritten code

#### Scenario: Manifest declares a compile-time permission
- **WHEN** a project attempts to grant a permission specifically to decorator execution
- **THEN** project validation rejects the unsupported compile-time permission model
