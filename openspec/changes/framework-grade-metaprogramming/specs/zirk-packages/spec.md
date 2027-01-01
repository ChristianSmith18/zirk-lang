## ADDED Requirements

### Requirement: Package artifacts preserve generated framework contracts
Package artifacts SHALL carry exported generated descriptors, typed declaration references, generated factories, source-map provenance, schema versions, and public API fingerprints required by consumers. Artifact verification SHALL validate schema versions, declaration identities, references, and integrity before exposing framework metadata or generated API. Private declarations and private decorator applications SHALL remain unavailable to consumers.

#### Scenario: A consumer imports a generated route registry
- **WHEN** a locked dependency contains a verified exported route registry and handler API
- **THEN** the consumer resolves the typed registry and callable contracts through the package root without producer source files

#### Scenario: A package artifact contains a dangling generated reference
- **WHEN** verification finds a descriptor reference absent from the package's declared public API or dependency graph
- **THEN** package import fails before generated code or metadata is exposed

#### Scenario: A package changes its descriptor schema
- **WHEN** a package publishes a framework artifact using an unsupported schema version
- **THEN** the consumer rejects it with the package identity, schema version, and required compatibility action
