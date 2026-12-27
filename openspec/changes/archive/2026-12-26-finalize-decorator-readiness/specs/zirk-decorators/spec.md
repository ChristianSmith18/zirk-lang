## ADDED Requirements

### Requirement: Imported generated API diagnostics preserve decorator provenance
When a consumer imports generated public declarations from a verified `.zpkg`, the compiler and language tooling SHALL retain the declaration's source map and decorator provenance chain. Diagnostics on that declaration SHALL identify the generated declaration, originating decorator application and target, and an actionable location in the original package source metadata without requiring package source extraction or decorator re-execution. Malformed or unresolved provenance SHALL be rejected before the generated API is exposed.

#### Scenario: Consumer type error points to package decorator origin
- **WHEN** a consumer produces a diagnostic involving a generated declaration imported from a verified `.zpkg`
- **THEN** the diagnostic identifies the imported declaration and its decorator application, target, and original source location
- **AND** the consumer does not extract package source or execute the decorator

#### Scenario: Imported provenance is malformed
- **WHEN** a `.zpkg` provenance entry is missing, malformed, or references an unknown origin
- **THEN** package import fails before the affected generated API is exposed

### Requirement: Decorator completion status is evidence-gated
Public decorator status SHALL be derived from a reviewed support matrix covering targets, phases, parameter contexts, supported backends, diagnostics, generated API imports, and provenance. Each supported or excluded row SHALL link to focused evidence or a stable diagnostic, and any unverified required row SHALL keep the overall status partial.

#### Scenario: Required matrix row has no evidence
- **WHEN** a required matrix row lacks a current test, demo, or explicit exclusion diagnostic
- **THEN** the generated implementation status remains partial and identifies the row as unverified

#### Scenario: All required rows have reviewed evidence
- **WHEN** every required row has reviewed passing evidence and all release gates pass
- **THEN** the status may report decorators complete with links to that evidence
