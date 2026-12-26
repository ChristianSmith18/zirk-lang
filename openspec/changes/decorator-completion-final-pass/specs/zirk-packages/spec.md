## ADDED Requirements

### Requirement: Registry package artifacts are authenticated before import
When a dependency resolves from a configured registry, the package manager SHALL verify the detached artifact digest and signature against an active trusted key scoped to the normalized registry identity before decoding or exposing `.zpkg` API, IR, or decorator provenance. Verification SHALL bind the logical package identity and version to the artifact, and a lock entry SHALL pin the registry identity, artifact digest, and signing-key identity. A cached artifact SHALL satisfy the same bindings before it is reused.

#### Scenario: Valid signed artifact resolves
- **WHEN** a locked dependency references an intact artifact signed by an active key trusted for its registry
- **THEN** the package manager verifies the envelope and bindings before decoding the `.zpkg` payload and imports its public API and provenance

#### Scenario: Tampered or mismatched artifact is rejected before decoding
- **WHEN** an artifact's bytes, logical identity, version, registry identity, or signature do not match its trusted lock binding
- **THEN** resolution fails without exposing any API, IR, or provenance from that artifact

#### Scenario: Cached artifact is used offline
- **WHEN** the registry is unavailable but the locked artifact cache and current trust configuration validate all pinned bindings
- **THEN** the package manager may use the cache without accessing the producer source tree

#### Scenario: Trust changes require explicit update
- **WHEN** a normal locked build encounters a changed signing key or registry trust binding
- **THEN** the build fails with an actionable trust or lock diagnostic and does not silently rewrite the lockfile
