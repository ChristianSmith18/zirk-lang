## Why

Decorator implementation and local package support have substantial coverage, but the feature cannot yet be called complete while imported `.zpkg` provenance, registry trust and publication, and release evidence remain unverified. This change closes those specific gaps and makes any completion claim depend on passing conformance evidence across the compiler, package workflow, and public documentation.

## What Changes

- Reconcile existing decorator proposals and implementation evidence, then maintain a support matrix mapping each supported target, phase, parameter context, backend, diagnostic, generated API, and package-import path to focused tests or runnable demos.
- Complete `.zpkg` consumer provenance so diagnostics from generated declarations retain their originating decorator, target, application, and actionable source spans without source extraction or decorator re-execution.
- Complete detached signature and registry trust behavior, including normalized registry identity, key scopes and lifecycle, explicit lock updates, secret-safe signing credentials, immutable staged publication, verified resolution/cache, and failure-safe retries.
- Provide `zirk publish` and deterministic local-registry coverage for publication, source-free installation, tampering, identity mismatch, trust rotation/revocation, interrupted uploads, and redaction.
- Add a signed producer/consumer demo proving decorator-generated public API remains usable from artifact-only dependencies while `.zpkg` v1 payload bytes remain independent of transport signatures.
- Update normative specs, semantics, handbooks, CLI guidance, status, limitations, roadmap, and release evidence from verified results; retain `partial` status for any unsupported or unverified matrix row.
- Synchronize reviewed compiler content to `../zirk-lang-site` from a committed compiler revision, validate the complete site diff and build, and record both repository revisions and gate results.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `zirk-decorators`: require imported `.zpkg` generated-API diagnostics to preserve decorator provenance and require completion claims to follow evidence-linked conformance coverage.
- `zirk-packages`: specify trusted detached-signature verification, immutable registry publication/resolution, lock and cache binding, and source-free artifact consumption.
- `zirk-cli-commands`: specify the `zirk publish` command, validation and credential behavior, and failure reporting.

## Impact

- Compiler and tooling: decorator provenance, package artifact verification, lockfiles, registry resolver/publisher, CLI, diagnostics, and cache handling.
- Tests and examples: support-matrix validation, focused backend and provenance tests, local-registry fixtures, and signed source-free producer/consumer demos.
- Public content: normative decorator/package/CLI specs, semantics and handbooks, status, limitations, roadmap, and release evidence.
- Companion repository `../zirk-lang-site`: generated public content, reviewed status catalog, source pin, checksums, site validation, and separate site revision.
- `.zpkg` v1 remains source-free; signatures and registry transport metadata remain detached from its payload.
