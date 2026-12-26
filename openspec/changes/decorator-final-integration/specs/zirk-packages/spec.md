## ADDED Requirements

### Requirement: Decorator package artifacts preserve verified public API and provenance

A `.zpkg` package SHALL expose its validated typed public API and decorator provenance to consumers without extracting producer source or re-running decorator expansion. Package API, source-map, and provenance metadata SHALL be bound to the artifact integrity data and validated before API or IR is exposed. Unknown, dangling, malformed, or tampered provenance SHALL fail closed. Detached signatures and registry metadata SHALL remain outside `.zpkg` v1 payload bytes.

#### Scenario: Consumer imports a generated public declaration
- **WHEN** a consumer resolves a valid artifact containing decorator-generated declarations after the producer checkout is removed
- **THEN** import and compilation use the packaged API and provenance without decorator source or expansion

#### Scenario: Provenance metadata is tampered
- **WHEN** package provenance fails schema, identity, or digest validation
- **THEN** resolution rejects the artifact before exposing package API or IR

### Requirement: Registry artifacts are verified before package parsing

Registry package resolution SHALL bind normalized registry identity, logical package identity, version, artifact digest, signing-key identity, trust scope, and lock entry. The signature and trust policy SHALL be verified before parsing `.zpkg` content. Revoked, expired, wrong-scope, mismatched, tampered, malformed, or untrusted artifacts SHALL fail closed. A cache hit SHALL revalidate these bindings against cached bytes and active trust configuration.

#### Scenario: Trusted locked artifact resolves
- **WHEN** the registry artifact, signature, trust scope, and lock entry agree
- **THEN** the artifact is verified before `.zpkg` parsing and the resolved logical package identity is recorded

#### Scenario: Cached artifact no longer matches trust
- **WHEN** cached bytes, signature envelope, registry identity, key state, or lock binding changes
- **THEN** the cache entry is rejected and is not used as a successful resolution

### Requirement: Registry publication is staged, immutable, and retry-safe

Publishing SHALL validate package metadata and the built `.zpkg`, sign its digest with an explicitly supplied secret-safe credential, and make a version resolvable only after complete registry acceptance. A published logical identity/version SHALL be immutable. Retrying the same digest SHALL be idempotent; publishing different bytes for that identity/version SHALL fail without exposing partial content.

#### Scenario: Publication is interrupted before finalization
- **WHEN** upload or registry finalization stops before acceptance
- **THEN** consumers cannot resolve the staged version

#### Scenario: Same version is retried
- **WHEN** a publisher retries an already finalized identity/version with the same digest
- **THEN** the operation succeeds idempotently and preserves the existing bytes

#### Scenario: Conflicting bytes target an existing version
- **WHEN** a publisher targets an immutable identity/version with a different digest
- **THEN** publication fails and the existing artifact remains unchanged

### Requirement: Registry credentials and lock trust changes are explicit

Private signing material SHALL NOT appear in argv, environment output, diagnostics, logs, caches, package payloads, or decorator evaluation. Lockfiles SHALL deterministically bind registry identity, package identity/version, artifact digest, and signing-key identity while preserving documented compatibility. Trust changes SHALL require an explicit install/update action and SHALL NOT be silently accepted by ordinary locked builds.

#### Scenario: Trust configuration rotates
- **WHEN** a locked dependency's signing identity or registry trust binding changes
- **THEN** an ordinary build rejects the mismatch and reports the explicit lock refresh action

#### Scenario: Secret sentinel is supplied to signing
- **WHEN** a test uses a unique private-material sentinel through the supported credential provider
- **THEN** no CLI output, diagnostic, log, artifact, or cache contains that sentinel
