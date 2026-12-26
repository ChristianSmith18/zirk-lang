## MODIFIED Requirements

### Requirement: Decorator effects use unified capabilities

Decorator arguments and expansion SHALL be pure compile-time computations over the explicitly supplied typed metadata of the element being decorated and explicit decorator arguments. A decorator SHALL NOT read or modify filesystem, environment, network, clock, randomness, process state, unrelated project state, or any other external or ambient input. Decorator expansion SHALL NOT request, receive, or exercise permissions or capabilities. Outputs SHALL be deterministic for the same typed target metadata, arguments, and compiler version, and SHALL remain within documented expansion resource limits. Runtime wrapper composition SHALL permit no more than three wrappers on one decorated element; attempting to compose a fourth SHALL fail with an application-linked diagnostic before code generation.

#### Scenario: Decorator inspects only its target metadata
- **WHEN** a decorator matches its typed target and reads fields supplied for that decorated element
- **THEN** expansion uses only those fields and explicit arguments and produces deterministic output

#### Scenario: Decorator attempts an external effect
- **WHEN** decorator code attempts filesystem, environment, network, clock, random, process, or unrelated project access
- **THEN** compilation rejects the operation before the external input is observed and points to the decorator operation and application

#### Scenario: Decorator reads an unapproved environment variable
- **WHEN** a decorator attempts to read an environment variable
- **THEN** expansion stops before the read and the diagnostic identifies the decorator, prohibited input, and application

#### Scenario: Fourth runtime wrapper is composed
- **WHEN** four runtime wrappers would apply to the same decorated element after deterministic composition
- **THEN** compilation fails before code generation with a stable diagnostic identifying the overflowing application

#### Scenario: Rebuild has the same inputs
- **WHEN** the same compiler version expands a decorator with identical typed target metadata and explicit arguments
- **THEN** it produces the same validated declarations and wrapper order without observing external state
