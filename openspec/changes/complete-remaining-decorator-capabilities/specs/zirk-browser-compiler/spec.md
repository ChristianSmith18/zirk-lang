## ADDED Requirements

### Requirement: Browser compilation imports caller-supplied verified package artifacts

Browser `check` and `run` SHALL accept an optional bounded set of caller-supplied `.zpkg` artifact bytes together with the logical identities, lock bindings, and trust material needed for verification. The browser compiler SHALL validate artifact size, digest, signature, package/API/IR/provenance schemas, identity, version, dependency graph, and lock bindings before importing declarations or executable IR. Package bytes SHALL be processed only from the request's memory; the browser compiler SHALL NOT fetch, persist, or extract package data and SHALL NOT acquire ambient filesystem or network authority. Source imports SHALL continue using logical package names. Omitting package inputs SHALL preserve existing `check` and `run` behavior.

#### Scenario: Check source using a verified package input
- **WHEN** a request supplies a complete locked package graph whose artifacts pass integrity, signature, schema, and identity verification
- **THEN** browser `check` resolves imports by logical package name and returns package provenance with the checked result

#### Scenario: Run a source-free package dependency
- **WHEN** a request supplies a valid `.zpkg` containing the exported typed API and portable IR required by the client
- **THEN** browser `run` type-checks, links, and executes the client without package source files or artifact extraction

#### Scenario: Package bytes are missing, oversized, or corrupt
- **WHEN** a supplied package graph is incomplete, exceeds a hard limit, has a bad digest/signature, or contains unsupported schema data
- **THEN** the request fails with a bounded package diagnostic before importing declarations or executing code

#### Scenario: Package resolution would require network access
- **WHEN** source declares a package but the request does not supply its verified artifact and lock inputs
- **THEN** browser compilation reports the missing package input and performs no network request

#### Scenario: Existing package-free request is submitted
- **WHEN** a caller uses the existing versioned browser request without package inputs
- **THEN** `check` and `run` preserve their prior behavior and response contract
