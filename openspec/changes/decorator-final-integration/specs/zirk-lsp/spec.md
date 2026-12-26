## ADDED Requirements

### Requirement: LSP decorator diagnostics preserve package provenance

For decorator-generated declarations, including declarations imported from source-free package artifacts, the language server SHALL preserve the decorated target, originating application, generated declaration, expansion path, package identity when applicable, and actionable source spans in diagnostics. It SHALL not require producer source or rerun decorator expansion to report an imported declaration diagnostic.

#### Scenario: Generated declaration has a local error
- **WHEN** a generated declaration fails semantic analysis in the current project
- **THEN** the LSP diagnostic identifies the declaration and its originating decorator application with actionable source locations

#### Scenario: Imported generated declaration has an error
- **WHEN** a consumer diagnostic refers to a generated declaration imported from `.zpkg`
- **THEN** the LSP reports package identity and preserved decorator provenance without producer source checkout
