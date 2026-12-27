## ADDED Requirements

### Requirement: LSP diagnostics retain decorator and package provenance
LSP diagnostics for decorator expansion and imported generated declarations SHALL preserve stable diagnostic identity, target, application, generated declaration, package file identity when applicable, and all actionable related source locations available from the compiler. Virtual package locations SHALL remain valid related-information locations for source-free consumers.

#### Scenario: Local generated declaration has an error
- **WHEN** a decorator-generated declaration produces a compiler diagnostic in an open document
- **THEN** LSP publishes the same diagnostic identity as CLI and includes related locations for its decorator application and origin chain

#### Scenario: Imported source-free declaration has an error
- **WHEN** a package API declaration produces a consumer diagnostic without producer source files
- **THEN** LSP retains the package URI and available decorator-origin locations without replacing them with the consumer's generated shim location
