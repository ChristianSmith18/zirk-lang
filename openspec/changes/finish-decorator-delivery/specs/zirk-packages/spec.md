## ADDED Requirements

### Requirement: Remote package artifacts are authenticated before import

Registry-backed `.zpkg` resolution SHALL verify a detached signature, trusted registry scope, package identity, version, signing-key state, and artifact digest before parsing or importing package API or IR. The signature envelope SHALL remain outside the `.zpkg` v1 payload, and locked resolution SHALL reject any mismatch without substituting another artifact.

#### Scenario: Valid locked artifact is resolved
- **WHEN** a registry artifact has a valid trusted signature and matches the lockfile identity, version, and digest
- **THEN** the resolver verifies the envelope and artifact before importing the typed API and portable IR

#### Scenario: Artifact identity or signature is invalid
- **WHEN** an artifact is tampered with, signed by an untrusted or revoked key, or bound to another package identity/version
- **THEN** resolution fails before API or IR parsing and reports a stable package trust diagnostic

### Requirement: Remote publication is immutable and failure-safe

The package publisher SHALL expose a version only after the complete `.zpkg` artifact and detached signature have been accepted by the registry. A logical package identity and version SHALL be immutable; retries with the same digest SHALL be idempotent, and conflicting content SHALL be rejected. Private signing material SHALL NOT appear in command arguments, logs, diagnostics, artifacts, caches, or decorator evaluation.

#### Scenario: Publication is interrupted before finalization
- **WHEN** upload or registry finalization fails before acceptance
- **THEN** the version remains unavailable to consumers and retrying the same digest is safe

#### Scenario: A version is published with conflicting bytes
- **WHEN** a second publication uses the same package identity and version with a different artifact digest
- **THEN** the registry rejects it and leaves the originally accepted immutable artifact intact

### Requirement: Registry resolution and cache preserve lock identity

Registry configuration, trust scope, selected version, artifact digest, and signing-key identity SHALL be represented in deterministic lock and cache metadata. Cached artifacts SHALL be revalidated against the lock and current trust policy before import; key rotation or revocation SHALL require explicit trust or lock updates when applicable.

#### Scenario: Cached artifact no longer satisfies trust policy
- **WHEN** a locked artifact is cached but its key has been revoked or its digest no longer matches
- **THEN** the resolver rejects the cached artifact before import and requests an explicit lock or trust update

#### Scenario: Registry key is rotated
- **WHEN** a registry changes its active signing key under the declared rotation policy
- **THEN** consumers accept only keys valid under configured trust and report any required explicit lock or trust update
