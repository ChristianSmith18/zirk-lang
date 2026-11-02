## ADDED Requirements

### Requirement: Verified package registries publish immutable decorator artifacts
The package toolchain SHALL publish and resolve `.zpkg` artifacts through explicitly configured registries. Publication SHALL validate package identity, version, artifact digest, schema compatibility, and a signature from a key trusted for that registry before making the version available. Published versions SHALL be immutable. Resolution SHALL verify the registry response, signature, package identity, and locked digest before importing any API or IR data.

#### Scenario: Trusted package is published
- **WHEN** a publisher submits a valid `.zpkg` with a trusted signature and an unused package version
- **THEN** the registry publishes the artifact under its logical identity and version and returns a stable digest

#### Scenario: Existing package version is republished with different bytes
- **WHEN** a publisher attempts to replace an already published version with a different artifact digest
- **THEN** publication is rejected and the existing artifact remains unchanged

#### Scenario: Registry artifact has an invalid signature or digest
- **WHEN** a consumer resolves a package whose signature, identity, or digest does not match the configured trust and lock data
- **THEN** resolution fails before API reconstruction, IR deserialization, or client code generation

### Requirement: Registry credentials and transport are isolated from decorators
Registry authentication, signing keys, and transport credentials SHALL be available only to package-management commands through explicit user or CI configuration. Compile-time decorator execution SHALL receive no registry credentials, signing keys, or ambient network capability. Diagnostics and logs SHALL redact credential material.

#### Scenario: Decorator attempts to access registry credentials
- **WHEN** a decorator tries to read a registry token, signing key, or registry response
- **THEN** compilation rejects the access before the value is read and emits no credential material

#### Scenario: Package publication fails before registry commit
- **WHEN** validation, signature creation, upload, or registry acknowledgement fails
- **THEN** no partial or mutable version becomes resolvable and the command reports a retry-safe failure state
