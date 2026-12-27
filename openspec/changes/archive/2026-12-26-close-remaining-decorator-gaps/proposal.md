## Why

The current status still marks decorators and package delivery as partial: decorator validation is not demonstrated across every documented parameter context and execution target, while `.zpkg` artifacts cannot be acquired from or published to a verified remote registry. This change closes those remaining delivery gaps and makes the feature-completion claim depend on a reviewed conformance matrix, reproducible evidence, and synchronized public documentation.

## What Changes

- Complete semantic, native, interpreter, and browser execution coverage for every documented decorator target and phase, including parameter decorators on functions, methods, lambdas, and initialization parameters; unsupported contexts must receive stable diagnostics rather than silently skipping expansion.
- Maintain a checked-in target/phase/backend support matrix whose rows map to positive and negative fixtures, runnable demos, diagnostics, and explicit exclusions.
- Complete registry configuration, immutable remote package resolution and publication for existing source-free `.zpkg` artifacts, Ed25519 signing and verification, trust-key rotation, lockfile pinning, cache integrity checks, and failure-safe upload behavior. Keep signatures and transport metadata outside the `.zpkg` v1 payload, whose agreed content remains typed API, portable IR, documentation, source-map metadata, integrity data, and decorator provenance.
- Verify generated decorator API and provenance remain intact when consumed from signed artifacts, without source extraction or decorator re-execution.
- Update normative specifications, semantics, support/status/limitations/roadmap documents, complete runnable demos and end-to-end cases, and synchronize the reviewed public content to `../zirk-lang-site`.
- Mark decorators complete only when every required matrix row, package trust case, documented demo, and release gate has passing evidence; otherwise retain `partial` and list the exact outstanding rows.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `zirk-decorators`: require explicit cross-target and cross-backend conformance, parameter validation in every documented parameter context, stable diagnostics for unsupported contexts, and evidence-backed completion status.
- `zirk-packages`: require trusted remote registry resolution and publication for `.zpkg`, detached artifact signatures, immutable versions, and lockfile/trust identity validation.

## Impact

- Compiler and tooling areas: decorator expansion and semantic analysis, native/interpreter/browser execution, package resolution and CLI publishing, lockfiles, artifact verification, diagnostics, and test/demo harnesses.
- Public content: decorator semantics and handbook, package handbook and CLI docs, support matrix, feature status, limitations, and roadmap.
- Companion repository `../zirk-lang-site`: synchronized generated handbook/status content, reviewed status catalog, pinned compiler revision, and content validation.
- `.zpkg` v1 payload remains source-free and unchanged in scope; remote signatures and registry transport are separate envelopes and resolver concerns.
