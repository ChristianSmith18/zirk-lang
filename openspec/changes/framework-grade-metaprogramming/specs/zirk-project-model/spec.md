## ADDED Requirements

### Requirement: Projects declare reproducible framework generators
An application or package MAY declare named build generators with a locked implementation identity and version, explicit typed configuration, declared project-relative inputs, a project-relative generated output root, and deterministic resource limits. Generator input paths SHALL remain inside authorized project or dependency roots. Generated source roots SHALL participate in module resolution only when declared by the project model.

Generator declarations SHALL serialize and parse idempotently. They SHALL reference a dependency package with an exact semantic version that matches the lockfile package version, source locator, and SHA-256 integrity; declare literal input paths and a non-overlapping output root; and provide all bounded resource fields. Path validation SHALL resolve symlinks and reject escapes before input bytes are read. When a package is built, its `.zpkg` SHALL preserve generator IDs, locked package identities, declared input paths, and output roots as build provenance. Generator-only dependencies SHALL be removed from the published runtime manifest unless the portable IR also imports them.

#### Scenario: Project declares a component template generator
- **WHEN** a project declares a generator with a template input and generated source root
- **THEN** project loading records the generator identity, input digest, configuration, and output ownership before compilation

#### Scenario: Generator path escapes the project root
- **WHEN** a generator input or output path resolves outside its authorized root
- **THEN** project loading rejects the path before reading input or publishing output

### Requirement: Generator runs are explicit and reproducible
The CLI SHALL provide an explicit generator operation and a check mode that reports stale generated outputs without modifying them. Generator runs SHALL use the locked project graph, stage outputs transactionally, preserve the previous complete output set on failure, and record input and tool digests for incremental invalidation. Ordinary `build`, `check`, and `run` SHALL NOT execute an undeclared or unlocked generator implicitly.

#### Scenario: Explicit generation succeeds
- **WHEN** a user runs the generator operation with a valid locked graph
- **THEN** the toolchain publishes the complete generated output set atomically beneath the declared output root

#### Scenario: Generator check finds stale output
- **WHEN** a declared input changes and generator check mode runs
- **THEN** it reports the exact stale outputs and regeneration command without writing files

#### Scenario: A generator fails after producing staged files
- **WHEN** a generator fails before its graph completes
- **THEN** no partial outputs replace the last complete generation
