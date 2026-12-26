## Context

See `proposal.md` for the remaining delivery gaps. Existing active changes already cover substantial decorator semantics, wrapper edge cases, provenance, and local `.zpkg` behavior; their task evidence and the current implementation must be reconciled before treating any row as complete. The package specification already defines logical registry transport and deterministic locked resolution, while detached trust, publication, and release proof remain to be made concrete.

## Goals / Non-Goals

**Goals:**

- Use one evidence-linked matrix as the source for implementation status and release claims.
- Preserve the agreed pure, bounded compile-time decorator model and source-free `.zpkg` v1.
- Add registry transport and trust as package-tool behavior, never as decorator execution capability.
- Produce an auditable release across the compiler and companion website repositories.

**Non-Goals:**

- Adding decorator targets, runtime reflection, arbitrary AST/source generation, or ambient compile-time I/O.
- Changing `.zpkg` v1 payload bytes to carry signatures or registry-specific metadata.
- Claiming full completion based only on documentation, task checkboxes, or source presence.

## Decisions

1. **Reconcile before implementing.** Inventory all active decorator changes and their working-tree evidence, then map uncovered requirements to this proposal. Existing implementation work is reused only after its tests and matrix evidence are verified. Before apply begins, overlapping active changes must be explicitly identified as prerequisites, superseded scopes, or independent release work so the same requirement is not implemented twice.

2. **Make the support matrix release authority.** Each row receives a stable ID, supported/excluded/unverified status, target and phase, engine, diagnostic identity where relevant, and links to fixtures or demos. A generated status report must reject missing or stale evidence; unverified behavior remains partial.

3. **Keep package trust detached from artifact payload.** The registry stores immutable `.zpkg` bytes and a separate signed envelope binding logical identity, version, registry scope, digest, and key ID. Consumers validate trust scope, key validity, signature, digest, and lock identity before parsing the artifact, then run the existing schema, integrity, and provenance checks.

4. **Use staged immutable publication.** `zirk publish` validates and creates the artifact locally, signs its digest using an OS/CI credential provider, uploads to a staging identity, and exposes the version only after registry acceptance. Retries with the same digest are idempotent; conflicting identity/version content is rejected.

5. **Test the trust boundary with a deterministic local registry.** Fixtures cover publication, resolution, lock updates, tampering, key lifecycle, cache integrity, interruption, retries, and redaction without requiring a live registry or secrets.

6. **Treat the website as part of release acceptance.** Compiler documentation/status is reviewed and committed first. Then the website sync pins that revision, its generated content and status catalog are reviewed, and site tests/build pass before the release evidence is closed.

## Risks / Trade-offs

- [Overlapping active proposals can duplicate work] → Reconcile their task states and mark scope ownership before implementation; do not blindly reapply completed tasks.
- [Registry trust policy can reject legitimate packages after key changes] → Define activation, expiry, revocation, rotation, and lock-update behavior with golden fixtures and explicit diagnostics.
- [Cross-backend output parity may not be meaningful for excluded targets] → Mark exclusions explicitly and require stable capability diagnostics instead of fabricating parity claims.
- [Website sync requires committed compiler docs and a clean sibling repository] → Make repository cleanliness and separate revisions explicit release gates; preserve unrelated changes.

## Migration Plan

1. Reconcile active proposal/task states and establish the evidence matrix.
2. Finish uncovered compiler/backend diagnostics and parity gaps, then local package trust and registry behavior.
3. Run focused and full gates; update status only from reviewed evidence.
4. Commit compiler documentation/status, synchronize the companion website, validate and commit it separately.
5. If any required gate remains unresolved, retain `partial` status and publish the blocker list; no artifact or data migration is required for local `.zpkg` v1 consumers.
