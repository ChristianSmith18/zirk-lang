## ADDED Requirements

### Requirement: Decorator completion is evidence-backed
The project SHALL maintain one stable decorator support matrix covering each target, phase, repeatable application, parameter context, backend, diagnostic/tooling surface, and package import path. Every applicable row SHALL identify its support status and focused evidence; excluded rows SHALL state the reason and expected diagnostic. A row SHALL NOT be marked complete based only on documentation or implementation presence.

#### Scenario: Supported matrix row is complete
- **WHEN** a decorator combination is declared supported
- **THEN** its matrix row links to positive and relevant negative evidence for each required engine and tooling surface

#### Scenario: Matrix evidence is missing
- **WHEN** a row is marked supported without an ID, fixture/evidence link, or valid engine label
- **THEN** matrix validation fails and identifies that row

### Requirement: Supported decorator behavior is consistent across engines
Every matrix row marked supported SHALL behave consistently in native and interpreter execution, and in browser execution when that row is browser-supported. Comparisons SHALL cover observable output, error/effect behavior, application ordering, and generated public API fingerprints. An unsupported browser row SHALL produce a stable capability diagnostic before expansion is silently skipped or erased.

#### Scenario: Repeatable decorator ordering is executed
- **WHEN** multiple applications of a repeatable decorator contribute generated declarations or wrappers
- **THEN** native, interpreter, and supported browser runs observe the documented deterministic order and the same resulting API

#### Scenario: Browser row is explicitly excluded
- **WHEN** source applies a decorator form excluded from browser support
- **THEN** browser checking returns the documented capability diagnostic and does not report successful execution with the application omitted

### Requirement: Decorator diagnostics preserve complete provenance
CLI, LSP, IDE, and browser diagnostics for generated or imported declarations SHALL retain the target, application, generated declaration, expansion path, and all actionable source spans available in the package artifact. Each surface SHALL preserve a stable diagnostic identity and location semantics.

#### Scenario: Generated declaration fails semantic analysis
- **WHEN** a generated declaration fails name or type checking
- **THEN** each applicable tooling surface identifies the generated declaration and links the diagnostic to its originating decorator application and source span

#### Scenario: Imported declaration fails in a consumer
- **WHEN** a source-free package API declaration triggers a consumer diagnostic
- **THEN** the diagnostic retains the package file identity and decorator-origin chain without requiring producer source checkout or expansion rerun

### Requirement: Decorator conformance examples cover the declared surface
Every supported target and parameter context in the matrix SHALL have a runnable positive example and applicable negative example. Examples SHALL include function, class, method, attribute, and method-parameter applications, and any other supported function, lambda, or initialization-parameter context. Each example SHALL state its invocation and expected result.

#### Scenario: Documented example is executed
- **WHEN** a conformance demo is run using its documented command
- **THEN** it produces the recorded output or diagnostic and exercises the matrix row it claims to cover
