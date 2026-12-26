## ADDED Requirements

### Requirement: Remote package resolution is pinned and verified

The package manager SHALL resolve a declared registry dependency by logical package identity and version, retrieve an immutable `.zpkg` artifact, and verify its identity, schema, digest, and lockfile record before exposing its API or IR to compilation. Registry transport and detached signature envelopes SHALL remain outside the agreed source-free `.zpkg` v1 payload. A missing, mutable, mismatched, or unverifiable artifact SHALL fail closed without substituting another version or source.

#### Scenario: Locked registry artifact resolves
- **WHEN** a dependency has a valid lock entry for a registry identity, logical package, version, and artifact digest
- **THEN** the resolver loads only the matching verified `.zpkg` and imports it under its logical package name

#### Scenario: Registry returns a different artifact
- **WHEN** the registry response has a different identity, version, schema, digest, or lock value
- **THEN** resolution fails before package API or IR is deserialized or imported

#### Scenario: Registry is unavailable
- **WHEN** a required artifact cannot be retrieved and no verified cache entry satisfies the lock
- **THEN** installation or compilation reports the unavailable dependency and does not select a different version

#### Scenario: Published version is immutable
- **WHEN** a registry already contains a package identity and version
- **THEN** publishing different artifact bytes for that version is rejected and existing consumers continue to resolve the original digest

### Requirement: Registry artifacts use detached signatures and explicit trust

Remote `.zpkg` artifacts SHALL be authenticated with a detached Ed25519 signature envelope binding the artifact digest, logical package identity, version, and signing key identifier. Consumers SHALL verify the signature against explicitly configured trust before parsing package content. Trust configuration SHALL support controlled key rotation and revocation; keys not trusted for the selected registry or identity SHALL be rejected. Private signing material SHALL be obtained through an explicit credential interface and SHALL NOT be written to project artifacts, lockfiles, diagnostics, logs, caches, or decorator evaluation state.

#### Scenario: Trusted signature verifies
- **WHEN** an artifact envelope binds the exact downloaded digest and package identity/version to a key trusted for that registry
- **THEN** verification succeeds and package content becomes available to the normal artifact verifier

#### Scenario: Invalid signature or identity binding is rejected
- **WHEN** signature verification fails or the signed identity, version, or digest differs from the artifact
- **THEN** the resolver rejects the package before API or IR parsing and identifies the failed trust check

#### Scenario: Untrusted or revoked key is rejected
- **WHEN** an artifact is signed by an unknown, wrong-scope, or revoked key
- **THEN** resolution fails with a trust diagnostic and does not silently accept a cached copy

#### Scenario: Key rotation preserves explicit trust
- **WHEN** a registry transitions from an old signing key to a replacement key
- **THEN** consumers accept artifacts only according to the configured rotation chain or explicit trust update and lock changes remain reviewable

#### Scenario: Signing credentials remain confidential
- **WHEN** a package is signed using an external credential provider
- **THEN** private key bytes do not appear in command arguments, environment logs, diagnostics, build output, package artifacts, or persistent cache

### Requirement: Remote package publication is staged and failure-safe

The package publisher SHALL validate the package project, create and verify the deterministic `.zpkg`, obtain a detached signature, and publish the immutable version through a staged registry transaction. A version SHALL become resolvable only after the complete artifact and signature have been accepted. Interrupted, retried, or duplicate publication SHALL not expose partial content or replace an existing version.

#### Scenario: Valid package publication completes
- **WHEN** a valid package artifact and trusted detached signature are accepted by the registry
- **THEN** the exact immutable version and digest become resolvable

#### Scenario: Invalid package cannot be published
- **WHEN** package validation, artifact verification, signing, or registry acceptance fails
- **THEN** no partial or resolvable package version is created

#### Scenario: Publication retry is safe
- **WHEN** the client retries after an interrupted publication
- **THEN** the registry either completes the same digest idempotently or rejects a conflicting digest without exposing partial state
