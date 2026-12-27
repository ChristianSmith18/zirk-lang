## Why

Decorator work is spread across several active changes and two compiler worktrees, while the checked-in status and release evidence do not yet establish one reproducible, end-to-end completion state. This change reconciles those efforts, closes only gaps still demonstrated by the conformance audit, and provides a single evidence-backed path through package trust, demos, quality gates, and website publication.

## What Changes

- Establish a requirement-to-evidence crosswalk for every active decorator proposal, implementation worktree, support-matrix row, test, fixture, demo, and release gate; assign each remaining item one canonical owner and identify duplicates or superseded work.
- Complete any verified semantic, target, phase, repeatability, generated-member, validation, engine-parity, diagnostic, provenance, or package-import gaps while preserving the agreed pure, typed, bounded compile-time model and explicit exclusions.
- Complete source-free `.zpkg` provenance and signed immutable registry delivery, including trust and lock binding, pre-parse verification, cache validation, safe publication, retry behavior, and a runnable producer/consumer example; retain the v1 payload contract unless evidence requires a versioned change.
- Add or repair the conformance matrix and its validator so supported rows require linked evidence and unsupported rows state a stable diagnostic or explicit non-applicability reason.
- Align normative specifications, semantics, handbooks, CLI guidance, demos, feature status, limitations, and roadmaps with verified behavior; keep status partial whenever any required row or release gate remains unverified.
- Run focused and full compiler, artifact, demo, OpenSpec, formatting, lint, and website gates; publish compiler and companion-site changes from reviewed clean states with separate revision evidence.
- Preserve all unrelated modifications and active changes. Resolve overlap through the crosswalk; do not silently delete or rewrite existing proposals.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `zirk-decorators`: evidence-backed support across targets, phases, repeatability, validation contexts, engines, tooling, provenance, and explicit exclusions.
- `zirk-packages`: source-free decorator API/provenance import and signed, immutable registry artifacts with trust-bound locks and caches.
- `zirk-cli-commands`: safe `zirk publish` and registry install/update behavior with deterministic validation and failure semantics.
- `zirk-browser-compiler`: explicit decorator support and stable diagnostics for excluded package or expansion cases.
- `zirk-lsp`: actionable decorator and imported-package provenance in diagnostics and navigation.

## Impact

Compiler implementation and tests in `crates/zirk-decorators`, `zirk-sema`, `zirk-ir`, `zirk-interpreter`, `zirk-browser`, `zirk-cli`, `zirk-ide`, and `zirk-lsp`; `.zpkg` and registry contracts; decorator/package fixtures and demos; `docs/DECORATOR_SUPPORT_MATRIX.md` and its validator; normative specs, handbooks, status, limitations, and roadmap. Public documentation, examples, semantics, implementation status, limitations, and roadmap content change. The companion `../zirk-lang-site` must be synchronized and validated from the exact reviewed compiler revision.
