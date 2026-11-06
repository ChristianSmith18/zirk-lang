## ADDED Requirements

### Requirement: Package artifacts preserve generated framework contracts
Package artifacts SHALL carry exported generated descriptors, typed declaration references, generated factories, source-map provenance, schema versions, generator implementation identities, and public API fingerprints required by consumers. Artifact verification SHALL validate schema versions, declaration identities, references, and integrity before exposing framework metadata or generated API. Private declarations and private decorator applications SHALL remain unavailable to consumers. Generator packages used only during package construction SHALL be recorded as build provenance and SHALL NOT be inherited as runtime dependencies; a generator package remains a runtime dependency only when the portable IR imports it.

#### Scenario: A consumer imports a generated route registry
- **WHEN** a locked dependency contains a verified exported route registry and handler API
- **THEN** the consumer resolves the typed registry and callable contracts through the package root without producer source files

#### Scenario: A package artifact contains a dangling generated reference
- **WHEN** verification finds a descriptor reference absent from the package's declared public API or dependency graph
- **THEN** package import fails before generated code or metadata is exposed

#### Scenario: A package changes generator or descriptor schema
- **WHEN** a package publishes a framework artifact using an unsupported schema version
- **THEN** the consumer rejects it with the package identity, schema version, and required compatibility action

#### Scenario: A package exports a generated component view
- **WHEN** a consumer imports a generated component view from a verified package after producer sources are unavailable
- **THEN** the package exposes the stable generated module and callable API, and retains the component reference and template-to-generated source map

#### Scenario: A component mapping points to a stale declaration
- **WHEN** package verification finds a component template map whose declaration reference is absent or invalid
- **THEN** package import fails before the generated view is exposed
