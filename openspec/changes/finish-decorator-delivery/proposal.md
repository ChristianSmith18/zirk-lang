## Why

The decorator work now has substantial implementation and edge-case coverage, but the active change set still leaves cross-target evidence, trusted remote `.zpkg` delivery, and public release synchronization open. This proposal consolidates those remaining delivery gates so decorators are called complete only when the compiler, package workflow, tests, and published documentation agree.

## What Changes

- Reconcile the active decorator changes and current implementation evidence into one support matrix covering all five targets, phases, parameter contexts, backends, diagnostics, generated API, and artifact imports; retain explicit `partial` status for unverified cells.
- Close any missing native, interpreter, browser, CLI, and LSP parity cases, including application-linked diagnostics and complete provenance spans; provide runnable examples for every supported target and parameter context.
- Finish remote `.zpkg` trust and delivery: registry identity/configuration, detached Ed25519 signatures, key lifecycle, lockfile pins, secret-safe credentials, immutable staged publication, verified resolution/cache, and deterministic failure tests.
- Prove source-free consumers can import and run decorator-generated API from signed artifacts without extracting sources or re-running decorators; keep signature/transport envelopes outside the agreed `.zpkg` v1 payload.
- Update normative specs, compiler docs, status, limitations, roadmap, demos, and release evidence from passing results, then synchronize and validate the companion website from a committed compiler revision.
- Mark decorators complete only when every required matrix and registry gate passes; otherwise publish the exact remaining gaps.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `zirk-decorators`: require evidence-backed cross-target/backend conformance, stable diagnostics and provenance, complete documented parameter contexts, and a matrix-driven completion status.
- `zirk-packages`: require trusted remote `.zpkg` publication and resolution, detached signature verification, immutable versions, lockfile identity, and verified cache behavior.

## Impact

- Compiler and tooling: decorator expansion, semantic analysis, native/interpreter/browser execution, CLI/LSP diagnostics, package metadata, lockfiles, registry client/publisher, artifact verification, and caches.
- Public content: normative decorator/package specs, support matrix, handbook, CLI docs, demos, feature status, limitations, roadmap, and release evidence.
- Companion repository `../zirk-lang-site`: synchronized handbook/status content, reviewed status catalog, source revision pin, and generated checksums.
- `.zpkg` v1 remains source-free and keeps its agreed typed API, portable IR, documentation, source-map metadata, integrity data, and provenance payload; signatures and registry transport remain external.
