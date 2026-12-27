## Context

See `proposal.md` for motivation. The current feature status describes decorators as partial, with native function/concrete-method wrapping and only selected interpreter/browser parity evidenced. The decorator contract documents lambda and initialization parameters, while prior implementation work exposed that lambda validation must also preserve checked error behavior. `.zpkg` v1 is a local, source-free artifact with typed API, portable IR, docs, source-map identities, integrity, and decorator provenance; this change adds remote trust and transport around that artifact without changing its payload.

## Goals / Non-Goals

**Goals:**

- Make each documented decorator capability traceable from the support matrix to fixtures, demos, backend behavior, and diagnostics.
- Ensure generated parameter validation is inserted at the right call or initialization boundary and participates in normal error/effect checking.
- Add verifiable, immutable remote artifact resolution and publication with detached signatures and explicit trust.
- Base completion status and public website content on reviewed evidence rather than source presence or planned tasks.

**Non-Goals:**

- Expanding the five supported decorator targets or allowing raw syntax/AST generation, runtime reflection, or ambient decorator effects.
- Adding source files or signature envelopes to `.zpkg` v1.
- Automatically trusting registry keys, silently updating locks, or permitting mutation of a published identity/version.
- Claiming untested targets, engines, or hosts as supported.

## Decisions

### Matrix is the source of the completion gate

Define stable row identifiers for target × phase × context × engine and link every row to positive evidence or an explicit unsupported diagnostic. Require a matrix review before status changes. This avoids inferring coverage from aggregate package tests, which can pass while a specific context such as lambda parameter errors remains broken. Do not duplicate test output in the matrix; keep exact commands and evidence in the implementation/release record.

### Insert parameter validation at semantic binding boundaries

Use the parameter's checked declaration context to place validation before the function/method/lambda body or before initializer field assignment. Preserve the target's public callable signature and feed inserted operations through the same checker, error inference, effect, and safety passes as user code. Where a context cannot represent a required validation error, reject it with a stable diagnostic rather than suppressing or misclassifying the effect.

### Keep registry trust outside `.zpkg`

Keep `.zpkg` v1 byte identity and content unchanged. Store the detached Ed25519 envelope beside the artifact and bind it to the artifact's verified root digest, package identity, version, registry identity, and key ID. Resolve and verify the transport envelope and trust policy before handing bytes to the existing `.zpkg` verifier; only then expose checked API/IR. This keeps local artifacts portable and lets a future transport use the same verifier.

### Trust and immutability are explicit

Use registry-scoped trust configuration with named keys and an explicit rotation/revocation model. Never infer trust from a package download or cache hit. Lock entries pin logical identity, version, source registry, artifact digest, and signing-key identity; trust changes require an explicit review/update operation. Registry publication uses a staged upload followed by a commit/finalize operation, and a published identity/version cannot be overwritten. This is safer and more auditable than a single mutable upload endpoint.

### Use a local registry implementation as the conformance fixture

Run end-to-end tests against a deterministic local registry that implements the same protocol as remote registries. Cover publishing, resolving, cache reuse, signature failures, key rotation, interrupted upload, retries, immutability, and credential redaction. Keep protocol transport replaceable behind the package resolver/publisher boundary; do not introduce a test-only trust shortcut.

### Public synchronization is the final evidence gate

Update compiler specifications and status first, review every support-matrix claim, then commit the authoritative compiler docs before running the documented website synchronization workflow. Review the full site diff and site-owned status catalog; use an explicitly reviewed audit date if status evidence changes. Keep compiler and website commits separate so the published source pin can be verified.

## Risks / Trade-offs

- **Lambda and initializer validation may expose gaps in callable error propagation or constructor ordering** → Add minimal semantic and execution fixtures for each context before broad matrix expansion; do not claim support until invalid-input behavior and error types match.
- **Registry trust configuration can strand consumers during key rotation** → Define overlap/expiry rules, explicit trust-update diagnostics, and fixtures for old/new keys before production use.
- **A remote artifact can be validly signed but unsafe or malformed** → Verify signature first, then run the complete existing `.zpkg` integrity/schema/API/IR verifier before import.
- **Network failures can leave partial uploads or ambiguous retry results** → Stage and finalize atomically; make finalize idempotent for the same digest and reject a different digest for the same immutable version.
- **The matrix can become stale as features change** → Validate referenced fixture IDs and engine labels with a repository check in the release gate.

## Migration Plan

1. Add the matrix and classify every row from current evidence without changing public completeness claims.
2. Close parameter-context and backend gaps in dependency order, updating matrix evidence as tests and demos pass.
3. Implement detached signature/trust records, registry client operations, lock updates, and staged publication around the existing `.zpkg` verifier.
4. Exercise source-free signed consumers and publisher failures using the deterministic local registry; then validate the supported remote endpoint workflow.
5. Update canonical docs/status, run compiler gates, commit compiler documentation, synchronize and validate `../zirk-lang-site`, and record both revisions.

Rollback disables registry dependency locators and publishing commands while preserving local `.zpkg` use. Existing locks remain readable; remote lock entries fail with an actionable unsupported-source diagnostic rather than falling back to an unverified artifact.
