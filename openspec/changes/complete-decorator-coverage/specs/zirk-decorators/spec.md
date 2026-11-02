## ADDED Requirements

### Requirement: Typed builders provide the complete bounded generation surface
Decorator generation SHALL use typed target-specific builders rather than raw AST or source-text injection. The builders SHALL cover the documented additive declaration forms for classes, functions, and concrete methods, including fields, methods, compatible contracts, descriptors, and registries. Generated signatures and bodies SHALL be represented by typed descriptors or typed expressions, SHALL retain provenance to the application, and SHALL pass the ordinary compiler pipeline. Unsupported declaration forms SHALL fail before changing the target.

#### Scenario: Decorator adds a typed method
- **WHEN** a class decorator adds a method through the typed builder using an explicit signature and typed body
- **THEN** the method participates in normal name resolution, type checking, effect inference, safety checking, documentation, and public API emission

#### Scenario: Decorator attempts raw source injection
- **WHEN** a decorator supplies source text or an untyped syntax node as generated code
- **THEN** expansion rejects the operation without modifying the target

### Requirement: Validation builders compose typed constraints
Attribute and parameter decorators SHALL be able to compose the documented built-in validation constraints for supported scalar types through typed validation builders. Validation SHALL generate ordinary checked runtime code, preserve the target's declared signature, and report a catchable validation error. A constraint that is invalid for the target type SHALL be rejected at the decorator application.

#### Scenario: Compatible constraints are composed
- **WHEN** an attribute or parameter decorator adds multiple compatible constraints through its typed validation builder
- **THEN** all constraints execute in deterministic declaration order and the first failure reports the target and violated constraint

#### Scenario: Constraint does not match target type
- **WHEN** a decorator applies a constraint to an unsupported target type
- **THEN** compilation reports a source-linked type-specific diagnostic before code generation

### Requirement: Decorator conformance is complete across supported compiler targets
Every supported decorator target, expansion phase, wrapper form, repeatable application form, and generated public API operation SHALL have an explicit conformance case for parser, checker, native execution, interpreter/browser execution where supported, diagnostics, and `.zpkg` API import. A target or operation SHALL be reported as implemented only when its required stages pass and produce equivalent observable behavior.

#### Scenario: Supported decorator uses a browser compiler
- **WHEN** a program uses a decorator form listed as browser-supported
- **THEN** browser compilation and execution match native/interpreter output, diagnostics, and generated public API shape

#### Scenario: Decorator form is intentionally unsupported on a target
- **WHEN** a program uses a decorator form excluded from a target's support matrix
- **THEN** the target returns a stable capability diagnostic and does not silently omit the decorator
