## Purpose

Defines the typed metadata contract that lets framework libraries describe decorated declarations and lets the compiler aggregate those descriptions without runtime reflection or cross-target decorator access.

## ADDED Requirements

### Requirement: Decorators emit typed metadata for their own target
Each supported decorator target SHALL be able to emit immutable, schema-checked framework descriptors using only the typed metadata of the decorated declaration and the decorator's explicit arguments. Emission SHALL NOT expose source text, arbitrary compiler syntax, unrelated declarations, or ambient project state.

#### Scenario: A method emits a route descriptor
- **WHEN** a method decorator emits a descriptor for its own method
- **THEN** the descriptor contains a compiler-checked reference to that method and its declared signature
- **AND** the decorator cannot inspect sibling methods or fields

#### Scenario: A parameter emits a binding descriptor
- **WHEN** a parameter decorator describes a route or dependency binding
- **THEN** the emitted binding identifies only that parameter's position, label, type, and explicit decorator arguments
- **AND** the descriptor cannot change the method signature

### Requirement: Declaration references remain typed and visibility-safe
Generated metadata SHALL refer to functions, methods, classes, and types through compiler-validated declaration references rather than string-based reflective lookup. A reference SHALL preserve the declaration's package identity, generic contract, effects, and visibility. An inaccessible target SHALL be rejected during compilation.

#### Scenario: A private handler is exported as a route
- **WHEN** a route descriptor attempts to expose a handler that is not visible to the generated router
- **THEN** compilation rejects the descriptor with the target and application provenance

#### Scenario: A generic handler is referenced
- **WHEN** a generated descriptor references a generic handler
- **THEN** its generic parameters and constraints remain available to typed specialization without a runtime decorator scan

### Requirement: Framework metadata is aggregated deterministically
The compiler SHALL aggregate emitted descriptors only from the reachable, declared module and package graph. Aggregation order SHALL be deterministic across clean builds and platforms, and SHALL retain module identity and source provenance. Duplicate registry keys or incompatible descriptor schemas SHALL produce diagnostics naming all conflicting emitters.

#### Scenario: A project aggregates routes from imported modules
- **WHEN** multiple reachable modules emit route descriptors
- **THEN** the compiler creates a stable registry containing each descriptor in documented order
- **AND** no decorator receives the aggregate or another module's declarations

#### Scenario: Two emitters claim one unique key
- **WHEN** two framework descriptors use the same key in a registry that requires uniqueness
- **THEN** compilation fails and identifies both source declarations and decorator applications

### Requirement: Generated framework declarations re-enter normal checking
Framework-generated declarations, factories, and registries SHALL pass through ordinary name resolution, visibility, type, effect, ownership, permission, and safety checks before code generation. Generated symbols SHALL retain stable source mappings and participate in public API and compatibility analysis when exported.

#### Scenario: A generated factory has an invalid call
- **WHEN** a generated factory calls a constructor with an incompatible argument
- **THEN** compilation reports the normal type error with generated declaration, originating descriptor, and source target provenance

#### Scenario: A generated public schema changes
- **WHEN** a package changes an exported generated descriptor or factory contract
- **THEN** the public API fingerprint changes and compatibility analysis reports the changed surface
