## ADDED Requirements

### Requirement: Registry artifacts are verified before package parsing
A registry dependency SHALL resolve to an immutable logical package identity and version. Before parsing `.zpkg` API or IR content, the resolver SHALL verify the configured registry identity and trust scope, signing-key lifecycle state, detached signature, artifact digest, package identity/version, and matching lock entry. It SHALL then run the complete `.zpkg` schema, integrity, and provenance validation. A mismatch or unavailable trust decision SHALL fail closed without falling back to an unsigned artifact or unverified cache entry.

#### Scenario: Trusted locked artifact resolves
- **WHEN** a registry artifact's identity, version, digest, signature, key scope, trust state, and lock entry all match
- **THEN** the resolver validates the `.zpkg` payload and exposes its verified public API and IR

#### Scenario: Signature or identity does not match
- **WHEN** a signature is invalid, a key is revoked or out of scope, or artifact identity/version/digest differs from the lock
- **THEN** resolution fails before `.zpkg` API or IR parsing and reports the specific trust or integrity diagnostic

#### Scenario: Trust binding changes
- **WHEN** registry identity or signing-key binding changes for a locked package
- **THEN** ordinary locked resolution rejects the change and requires an explicit install/update action

#### Scenario: Cached artifact is tampered with
- **WHEN** a cached signed artifact or detached envelope no longer matches its verified digest and lock binding
- **THEN** the cache entry is rejected and no package API is exposed

### Requirement: Registry publication is staged and immutable
Publishing a package SHALL validate its manifest and public API, create and verify a source-free `.zpkg`, sign the artifact digest using an explicit OS or CI credential provider, and make the version resolvable only after an atomic registry finalization. A logical package identity/version SHALL be immutable; retrying publication of the identical digest SHALL be idempotent, while a different digest for an existing version SHALL be rejected. Private signing material SHALL NOT appear in arguments, environment logs, diagnostics, artifact payloads, caches, or decorator evaluation.

#### Scenario: Valid package publication is finalized
- **WHEN** a valid package artifact and detached signature pass registry validation
- **THEN** finalization makes the immutable identity/version resolvable

#### Scenario: Interrupted publication
- **WHEN** an upload is interrupted before finalization
- **THEN** consumers cannot resolve the staged artifact and retrying the same digest can safely complete publication

#### Scenario: Conflicting immutable version
- **WHEN** a publisher submits a different digest for an already published identity/version
- **THEN** the registry rejects the publication without replacing the existing artifact

#### Scenario: Signing credential is invalid
- **WHEN** the configured credential cannot sign the artifact
- **THEN** publication fails without exposing credential bytes in output, logs, cache, or package payload

### Requirement: Source-free package consumption preserves generated declarations
A verified `.zpkg` SHALL provide its generated typed API, portable IR, documentation, source maps, and decorator provenance without embedding package source code. Consumers SHALL import and execute generated public declarations using normal logical package imports and SHALL NOT rerun package decorators.

#### Scenario: Consumer imports generated public member
- **WHEN** a consumer resolves a verified package whose public API contains a decorator-generated declaration
- **THEN** the declaration is importable and executable from the artifact alone without package source checkout or decorator execution

#### Scenario: Transport signature remains detached
- **WHEN** the same `.zpkg` payload is published with different signing identities or registry transport
- **THEN** the artifact payload bytes and v1 schema remain unchanged while the detached signature envelope may differ
