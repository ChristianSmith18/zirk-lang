## Why

Decorator implementation and release work is spread across several active OpenSpec changes with overlapping checklists and inconsistent claims about what remains. This change establishes one evidence-backed completion path so implementation, package trust, examples, validation, documentation, and the companion website can be closed without duplicating work or declaring unsupported coverage complete.

## What Changes

- Reconcile all active decorator changes, worktrees, task lists, and existing implementation evidence into one stable support matrix and an explicit ownership map; treat already-proven requirements as satisfied and preserve unrelated local changes.
- Close only the uncovered semantic and backend gaps for the agreed decorator targets, phases, repeatability, parameter contexts, diagnostics, provenance, native/interpreter/browser execution, and tooling; unsupported combinations must have stable diagnostics and explicit status.
- Complete artifact-only `.zpkg` API/provenance consumption and the signed registry lifecycle, including trust configuration, signing credentials, lock binding, immutable staged publication, verification before parsing, cache integrity, and deterministic failure/retry behavior.
- Add focused tests and runnable demos for every supported matrix row, including source-free signed producer/consumer workflows; ensure examples exercise functions, classes, methods, attributes, and method parameters plus other parameter contexts covered by the documented contract.
- Update normative specs, documentation, feature status, limitations, roadmap, and website content only from verified evidence; complete repository quality gates and record exact release revisions and remaining exclusions.
- Coordinate or supersede overlapping active changes after mapping each task to one owner, so no requirement is implemented or reported twice.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `zirk-decorators`: Define evidence-backed conformance across targets, phases, repeatable applications, parameter contexts, backend parity, diagnostics, provenance, and explicit exclusions.
- `zirk-packages`: Define verified source-free decorator API/provenance artifacts and the signed, immutable registry lifecycle with trust-bound locks and caches.
- `zirk-cli-commands`: Define the publish workflow, its validation and failure behavior, and secret-safe user-visible results.
- `zirk-browser-compiler`: Define decorator parity for supported browser rows and stable capability failures for excluded rows.
- `zirk-lsp`: Define retention of actionable decorator and imported-package provenance in editor diagnostics.

## Impact

Implementation areas include `crates/zirk-decorators`, `zirk-sema`, `zirk-ir`, native and interpreter backends, browser compiler, CLI/package/registry code, LSP and IDE diagnostics, package artifacts, fixtures, demos, and matrix validation. Public impact includes normative specs, decorator and package handbooks, CLI guidance, feature status, limitations, roadmap, and `../zirk-lang-site`; site synchronization requires a clean companion checkout, an exact committed compiler revision, reviewed status dates when applicable, site validation, and a separate site commit. This change does not authorize discarding or rewriting unrelated worktree changes.
