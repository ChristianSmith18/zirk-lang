## ADDED Requirements

### Requirement: Decorator completion is evidence-backed

The project SHALL maintain a version-controlled support matrix for every documented decorator target, phase, parameter context, execution backend, diagnostic surface, and package API import path. Each applicable row SHALL identify its status and stable fixture or demo evidence; rows without passing evidence SHALL remain unverified and SHALL NOT support a full-completion claim.

#### Scenario: A supported row has complete evidence
- **WHEN** a matrix row is marked supported
- **THEN** it links to passing focused evidence for its target, engine, output or diagnostic, and generated API where applicable

#### Scenario: A backend cannot support a row
- **WHEN** a decorator application is excluded on an execution backend
- **THEN** the backend reports a stable capability diagnostic and the matrix records the exclusion instead of silently skipping expansion

### Requirement: Decorator diagnostics preserve application provenance across tools

CLI, LSP, browser, native, interpreter, and package-import diagnostics concerning decorator expansion SHALL retain the target, application, generated declaration when present, and complete origin chain with actionable source spans. Equivalent failures SHALL preserve a stable diagnostic identity across supported tool surfaces.

#### Scenario: Generated declaration fails after artifact import
- **WHEN** a consumer reports an error mapped to a decorator-generated declaration from a `.zpkg`
- **THEN** the diagnostic identifies the generated declaration and resolves its origin chain to the original decorator application without requiring source extraction

#### Scenario: Unsupported application is reported consistently
- **WHEN** the same unsupported decorator context is analyzed in CLI, LSP, and browser tooling
- **THEN** each surface reports the same diagnostic identity and points to the application and target

### Requirement: Completion status follows the support matrix

The implementation status SHALL be generated or validated against the reviewed support matrix. Decorators SHALL be labeled fully complete only when all required supported rows and release gates pass; otherwise the status SHALL remain partial and enumerate the unresolved rows or gates.

#### Scenario: Required evidence is missing
- **WHEN** one required matrix row lacks passing evidence or a release gate is unresolved
- **THEN** status validation rejects a full-completion claim and reports the missing evidence
