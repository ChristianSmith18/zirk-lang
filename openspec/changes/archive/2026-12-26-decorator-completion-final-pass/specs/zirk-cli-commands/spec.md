## ADDED Requirements

### Requirement: Package publication is validated, immutable, and secret-safe
The CLI SHALL provide an explicit package publication command that validates the project and package artifact before publication, signs the exact artifact bytes with an explicitly selected signing credential, and exposes a package identity/version only after the registry has finalized the complete artifact and signature. Publication SHALL be immutable: retrying the same artifact digest MAY succeed idempotently, while publishing different bytes for an existing identity/version SHALL fail. The CLI SHALL NOT print private signing material in arguments, output, diagnostics, or transport errors.

#### Scenario: Valid package is published
- **WHEN** a package validates and its selected signing credential is trusted for the configured registry
- **THEN** the CLI publishes the signed artifact and reports its logical identity, version, digest, registry, and key identifier

#### Scenario: Invalid package is not published
- **WHEN** project validation, package encoding, signature verification, or registry acceptance fails
- **THEN** the identity/version is not made resolvable and the CLI reports an actionable failure without revealing private key material

#### Scenario: Same artifact publication is retried
- **WHEN** the same identity, version, and artifact digest are published again
- **THEN** the registry treats the retry as idempotent and retains the original immutable bytes

#### Scenario: Conflicting artifact targets an existing version
- **WHEN** a different digest is published for an already finalized identity and version
- **THEN** publication fails and the existing artifact and signature remain unchanged

#### Scenario: Interrupted publication leaves no visible version
- **WHEN** publication stops before atomic registry finalization
- **THEN** consumers cannot resolve the staged artifact as a published package version
