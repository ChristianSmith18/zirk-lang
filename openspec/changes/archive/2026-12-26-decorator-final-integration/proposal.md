## Why

Decorator behavior and release evidence are spread across several overlapping OpenSpec changes, while the agreed contract is a pure, bounded compile-time system that only reads typed metadata for the element being decorated. A single integration plan is needed to reconcile existing work, close the verified gaps, and establish exactly which decorator forms are ready across compiler targets, tools, packages, examples, and the website.

## What Changes

- Reconcile all active decorator proposals, worktrees, task lists, code changes, tests, and demos into one ownership and evidence map before further implementation; preserve unrelated local work.
- Enforce the agreed decorator contract: typed metadata of the decorated element only, no external or ambient effects, deterministic bounded expansion, and a hard maximum of three runtime wrappers per decorated element with a compile-time error on overflow.
- Close only verified gaps across supported function, class, method, attribute, and parameter targets; repeatable decorators; generated declarations; validation; native/interpreter/browser parity; and CLI/IDE/LSP provenance.
- Complete `.zpkg` v1 API/IR/docs/provenance behavior and signed registry delivery without changing `.zpkg` payload bytes; verify package identity, signatures, trust, lock entries, and caches before exposing package API or IR.
- Add runnable positive and negative examples for every supported matrix row, including source-free signed producer/consumer examples, and record exact expected results.
- Update normative specifications, documentation, support status, limitations, roadmap, and `../zirk-lang-site` only from verified evidence; run and record compiler and website release gates.
- Assign every remaining requirement one canonical owner and reconcile or supersede overlapping task lists only after their scope is cross-referenced.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `zirk-decorators`: Require metadata-only pure evaluation, enforce the three-wrapper ceiling, and define evidence-backed behavior across targets, phases, parameter contexts, engines, diagnostics, and package provenance.
- `zirk-packages`: Require validated source-free decorator API/provenance artifacts and fail-closed signed registry resolution/publication while preserving `.zpkg` v1 payload bytes.
- `zirk-cli-commands`: Specify safe, staged, immutable package publication and actionable trust/lock failures.
- `zirk-browser-compiler`: Specify parity for supported decorator rows and stable diagnostics for unsupported rows.
- `zirk-lsp`: Preserve actionable decorator and imported-package provenance in editor diagnostics.

## Impact

Affected areas include decorator expansion and typed metadata, semantic analysis, IR, native/interpreter/browser execution, package artifacts and registries, CLI/package commands, IDE/LSP diagnostics, fixtures, demos, and support-matrix validation. Public content includes normative specs, decorator/package handbooks, CLI guidance, feature status, limitations, and roadmap. The companion `../zirk-lang-site` must be synchronized from the exact committed compiler revision, reviewed, validated, and committed separately. This change does not authorize deleting or rewriting unrelated dirty work.
