## ADDED Requirements

### Requirement: Hosted HTTPS registries deliver verified immutable packages

The package manager SHALL publish and resolve `.zpkg` artifacts through configured HTTPS registries using authenticated, bounded, retry-safe requests. Registry responses SHALL bind logical package identity, version, artifact digest, and signing-key identity to the requested dependency. Before decoding package API, IR, or provenance, the client SHALL verify the lock entry, artifact digest, package signature, trust policy, identity, version, and supported schemas as one fail-closed operation. Credentials SHALL be obtained through an explicit OS or CI credential provider and SHALL NOT appear in command arguments, environment diagnostics, logs, caches, or package artifacts. Redirects SHALL remain HTTPS and within the configured registry trust policy. Publishing SHALL make a version resolvable only after the complete artifact has been uploaded and verified; retries SHALL be idempotent and duplicate immutable versions SHALL be rejected.

#### Scenario: Resolve a locked package from an HTTPS registry
- **WHEN** a declared dependency is locked to an identity, version, digest, and trusted signing key available from the configured HTTPS registry
- **THEN** the package manager downloads it within configured limits, verifies all bindings before decoding, and imports it under its logical package name

#### Scenario: Registry redirects outside its HTTPS trust policy
- **WHEN** a registry response redirects to a non-HTTPS endpoint or an untrusted registry origin
- **THEN** the request fails before credentials or package data are sent to that destination

#### Scenario: Interrupted signed publication is retried
- **WHEN** an upload is interrupted before registry commit and the same publication is retried
- **THEN** no partial version is resolvable and the retry either commits the same verified immutable artifact or returns a stable conflict

#### Scenario: Downloaded artifact fails a trust binding
- **WHEN** the identity, version, digest, signature, key, lock entry, or package schema does not match
- **THEN** resolution fails before package declarations or executable IR are consumed

#### Scenario: Registry v1 request and response envelopes are bounded and strict
- **WHEN** the client exchanges package index, release, publication, upload, or yank metadata with a hosted registry
- **THEN** it uses the fixed `/v1` routes and versioned JSON envelopes, rejects unknown fields or schemas, enforces the 1 MiB metadata and 256 MiB artifact limits, and maps protocol error codes to stable diagnostics

#### Scenario: HTTPS registry authentication and redirect policy
- **WHEN** a request requires registry credentials or receives a redirect
- **THEN** credentials come from the configured OS/CI provider, are sent only to the configured HTTPS origin, and are never forwarded across redirects; only same-origin HTTPS GET redirects under the configured base path may be followed

#### Scenario: Existing local and Git registry configuration is used
- **WHEN** a project uses the existing local-directory or bare-Git registry configuration
- **THEN** it resolves and publishes with the existing trust schema and lock contract without requiring HTTPS-specific fields

#### Scenario: Credential provider returns a secret
- **WHEN** registry authentication uses an OS or CI credential provider
- **THEN** the secret is transmitted only to the configured trusted HTTPS registry and is absent from argv, environment dumps, diagnostics, logs, caches, and artifact bytes

### Requirement: Registry yanking preserves locked reproducibility

A registry SHALL support yanking a published immutable package version without changing its artifact bytes or deleting its signature. A new resolution or update SHALL exclude yanked versions by default and SHALL report when a version constraint has no non-yanked candidate. A project whose existing lockfile pins a yanked version MAY continue reproducible builds from a verified cached or registry artifact, with an explicit warning that the version is yanked; updating the lock SHALL require selecting a non-yanked version or an explicit documented override. Yank and unyank operations SHALL require publisher authorization, be idempotent, and never alter package contents.

#### Scenario: New resolution encounters a yanked version
- **WHEN** a dependency constraint matches a yanked version and a non-yanked compatible version is available
- **THEN** resolution selects a non-yanked version and records that selection in the lockfile

#### Scenario: Existing lock pins a yanked version
- **WHEN** a reproducible build uses a valid lock entry for a now-yanked artifact
- **THEN** the manager verifies the same immutable artifact, completes the build, and emits the documented yanked-version warning

#### Scenario: All matching versions are yanked
- **WHEN** no non-yanked version satisfies a new resolution constraint
- **THEN** resolution fails with the available yanked versions and an actionable update or explicit-override instruction

#### Scenario: Unauthorized or repeated yank request
- **WHEN** an unauthorized publisher requests a yank, or an authorized publisher repeats the same yank state
- **THEN** the registry rejects the unauthorized request and handles the repeated authorized request idempotently without modifying the artifact
