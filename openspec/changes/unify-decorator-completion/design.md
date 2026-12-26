## Context

See `proposal.md` for motivation. Several active changes describe overlapping decorator conformance, package trust, and release work. The working tree already contains extensive local modifications, so implementation must begin with ownership/evidence reconciliation and preserve every unrelated change. The package contract must keep `.zpkg` v1 payload bytes independent of detached signing and registry transport.

## Goals / Non-Goals

**Goals:**
- Establish one source of truth linking each normative decorator row to implementation, fixtures, demos, and engine/tooling evidence.
- Complete only gaps confirmed by that inventory, then bind package provenance and registry trust checks into a fail-closed consumer and publisher flow.
- Make public completion claims traceable through compiler docs, site content, and recorded release evidence.

**Non-Goals:**
- Expanding Zirk beyond the agreed pure, bounded compile-time decorator model or adding implicit permissions, ambient effects, runtime reflection, or automatic metadata retention.
- Changing `.zpkg` v1 payload schema/bytes to embed signatures or registry state.
- Rewriting unrelated dirty files, forcing all documented constructs into every backend, or claiming complete support for an explicitly excluded matrix row.

## Decisions

### One matrix and one ownership crosswalk
Inventory every non-archived decorator change, relevant worktree, task checklist, local diff, existing spec, support claim, fixture, and demo. Create a stable matrix keyed by target, phase, repeatable form, parameter context, operation, engine, tooling surface, and package path. Each row is `supported`, `excluded`, or `unverified`, with source/test/demo references. Crosswalk each existing task to a canonical matrix row or release gate and assign it one owner. Reuse passing evidence; do not repeat work merely because another checklist remains unchecked. Keep prior change directories untouched until their requirements have been mapped and their remaining ownership is unambiguous.

### Finish the declared semantic surface before declaring parity
Use the matrix to identify genuinely missing cases among function, class, method, attribute, parameter targets, initializer/lambda parameter contexts, generated declarations, repeatable runtime wrappers with typed arguments, ordering, validation, limits, and provenance. Preserve the established restrictions: compile-time-only behavior, no external effects, typed metadata of the decorated element, explicit supported generation, bounded expansion, and stable errors for excluded contexts. Implement each verified gap through the compiler's existing typed pipeline, then use paired positive/negative fixtures to verify parser, semantic analysis, native/interpreter execution, browser support, generated API, and diagnostics as applicable.

### Keep `.zpkg` and signatures as separate compatibility layers
Treat `.zpkg` v1 API, IR, documentation, and provenance as the immutable package payload. Put detached signature envelopes, registry identity, key lifecycle, and lock/cache bindings outside those bytes. Consumers validate envelope syntax, trust scope and key state, signature, package identity/version, digest, lock entry, and cache binding before parsing/exposing `.zpkg` API or IR. A source-free consumer must use the packaged public API and provenance without producer source or decorator re-execution.

### Make publication immutable and failure-safe
Build and verify the package artifact before staging publication. Obtain signing material only through an explicit supported credential provider; never put private bytes in arguments or logs. Publish to a staging location, verify registry acceptance, and atomically expose the immutable identity/version. Same-digest retries are idempotent; conflicting digests fail; interrupted staging stays invisible. Reuse existing package source locators and registry configuration rather than creating an alternate import syntax. Add deterministic local registry fixtures for protocol-independent failure, trust, cache, rotation, retry, and redaction cases.

### Gate claims on evidence, then release to the website
Update normative specs, docs, examples, feature status, limitations, roadmap, and site only after the matrix and focused evidence are reviewed. Maintain `partial` status for any required unverified row or failed gate. Run focused checks before the full workspace and website gates. Commit reviewed compiler documentation/status inputs before site sync, use a reviewed audit date only when site-owned status evidence changes, inspect the full generated site diff, validate the site repository, and record separate compiler/site revisions.

## Risks / Trade-offs

- [Existing proposals disagree or duplicate scope] → Build the crosswalk before implementation and require a single owner per requirement; preserve source changes while resolving proposal status.
- [Matrix grows large and becomes stale] → Keep rows stable and require validators to reject missing evidence, stale engine labels, and unsupported completeness claims.
- [Trust checks are ordered incorrectly] → Centralize the consumer gate and test malformed/tampered artifacts to prove rejection occurs before `.zpkg` API/IR exposure.
- [Credential leakage through subprocess failures] → Suppress or sanitize transport output, test with a unique sentinel, and keep private bytes out of command arguments and environment variables.
- [Docs claim more than validated support] → Generate or review every status claim against matrix evidence and keep excluded or unverified cases explicitly partial.
- [Dirty worktree prevents safe release sync] → Preserve unrelated modifications and perform compiler/site commit and synchronization only from clean, reviewed repository states.

## Migration Plan

1. Inventory active decorator changes and worktrees; produce the ownership crosswalk and baseline evidence report.
2. Complete the highest-layer missing semantic, tooling, package, and registry cases in dependency order, preserving `.zpkg` v1 bytes.
3. Run focused evidence, then full compiler gates; update normative and user-facing docs only from passing results.
4. Commit only reviewed compiler documentation/status changes, sync the companion site from the exact compiler revision, validate and commit the site separately, then publish the completion matrix and any remaining exclusions.
5. If a gate fails, retain `partial` status and exact blockers; revert only changes introduced by this work that cannot be safely retained, never unrelated worktree changes.
