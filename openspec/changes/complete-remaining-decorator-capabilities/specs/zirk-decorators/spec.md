## ADDED Requirements

### Requirement: Decorator builders and validators expose a complete closed typed catalog

The compiler SHALL expose a versioned, finite decorator builder catalog for additive class members, compatible contracts, typed descriptors and registries, and validation constraints on supported attributes and parameters. Each operation SHALL define its target kind, typed inputs, generated declaration or check, and resource limits. Generated declarations SHALL be staged transactionally and pass the ordinary semantic, effect, permission, ownership, resource, concurrency, and safety checks. The catalog SHALL NOT accept source strings, arbitrary AST nodes, unchecked bodies, declaration removal, visibility weakening, or unchecked type changes. Unsupported catalog entries or target/type combinations SHALL fail with an application-linked diagnostic before any staged change is committed.

#### Scenario: Typed member generation passes ordinary checking
- **WHEN** a class decorator adds a member through a documented typed descriptor with a supported type and visibility
- **THEN** the member is generated as ordinary source-level API and receives the same semantic checks as a handwritten member

#### Scenario: Validator catalog accepts a supported scalar constraint
- **WHEN** an attribute or parameter decorator requests a documented constraint for a supported value type
- **THEN** the compiler generates a checked runtime validation and reports a typed validation failure when the value violates the constraint

#### Scenario: Validator target or type is outside the catalog
- **WHEN** a decorator requests a constraint for an unsupported target, variadic parameter, or value type
- **THEN** compilation emits a stable diagnostic at the application and commits no generated validation from that expansion group

#### Scenario: Later generated declaration collides
- **WHEN** one decorator operation in a group collides with a user or generated public name after earlier operations were staged
- **THEN** the entire group is discarded and the diagnostic identifies the conflicting declaration and its originating applications

### Requirement: Repeatable wrapper arguments may contain bounded detached immutable aggregates

Each repeatable decorator application SHALL be able to provide a bounded value composed from the documented immutable scalar and aggregate value set, including nested lists, maps, and typed records when their members are also supported. Such values SHALL be produced by deterministic pure compile-time evaluation, detached from target/runtime state, and materialized into distinct checked wrapper layers in source order. Aggregate depth, element count, and serialized byte size SHALL be bounded by deterministic expansion limits. Runtime variables, closures, callable handles, resources, capabilities, host effects, and values whose representation is not deterministic SHALL remain invalid. Materialization SHALL preserve hygiene and ordinary runtime effect checking.

#### Scenario: Aggregate configuration is bound per repeated layer
- **WHEN** two contiguous applications provide distinct supported immutable aggregate arguments
- **THEN** each generated wrapper layer observes only its own typed aggregate value and executes in the documented composition order

#### Scenario: Pure helper constructs a bounded value
- **WHEN** a decorator argument uses deterministic pure compile-time helpers to construct an aggregate within all limits
- **THEN** the compiler materializes the resulting value without retaining helper state or decorator metadata at runtime

#### Scenario: Aggregate exceeds a deterministic limit
- **WHEN** an argument exceeds the configured nesting, element, byte, or evaluator-fuel limit
- **THEN** compilation returns a stable application-linked limit diagnostic and commits no wrapper from the affected group

#### Scenario: Runtime capture or host capability is supplied
- **WHEN** an aggregate contains a runtime variable, callable handle, resource, capability, or result of a host effect
- **THEN** compilation rejects it before runtime wrapper generation and performs no host operation

### Requirement: Wrapper optimization claims use measured runtime evidence

Decorator release evidence SHALL distinguish static IR allocation sites from measured runtime allocations. It SHALL include steady-state measurements for undecorated and decorated calls, single and repeated wrappers, generic and variadic wrappers, executable size, and compile/link cost. Allocation measurements SHALL use runtime instrumentation or an equivalent validated counter rather than infer allocations from static IR. A supported high-volume variadic workload SHALL complete without process failure or unbounded resource growth. Documentation SHALL state the host, toolchain, workload, and measurement limits and SHALL NOT claim optimization beyond the evidence.

#### Scenario: Allocation performance is reported
- **WHEN** a release reports wrapper allocation behavior
- **THEN** it provides runtime allocation counts separately from static IR sites and includes the plain-call baseline and decorated cases

#### Scenario: High-volume variadic wrapper is exercised
- **WHEN** a supported variadic wrapper executes the documented sustained workload
- **THEN** it completes with the expected result and remains within the documented memory and execution bounds

#### Scenario: Benchmark evidence is incomplete
- **WHEN** runtime allocations or sustained variadic behavior have not been measured successfully
- **THEN** release documentation labels the corresponding optimization or support claim as unverified
