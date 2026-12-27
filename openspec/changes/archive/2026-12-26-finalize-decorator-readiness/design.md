## Context

See `proposal.md` for the remaining delivery gaps and `specs/` for the observable contracts. Active decorator changes already contain implementation and test work, so this change must establish ownership and evidence before adding code. The local `.zpkg` v1 payload is source-free and carries typed API, portable IR, documentation, source-map data, integrity metadata, and decorator provenance; registry signatures and transport remain outside that payload.

## Goals / Non-Goals

**Goals:**

- Reconcile overlapping OpenSpec changes and worktrees into one evidence-backed list of genuinely unfinished requirements.
- Make imported decorator provenance traceable through a verified package artifact into consumer diagnostics and IDE output.
- Add an explicit trust boundary around immutable registry artifacts, with deterministic lock behavior and atomic publication.
- Prove source-free package consumption and publish public completion status only after compiler and website gates pass.

**Non-Goals:**

- Adding decorator targets, runtime reflection, arbitrary AST or source generation, or external effects during decorator evaluation.
- Embedding source code, signing keys, registry-specific metadata, or signature envelopes in `.zpkg` v1.
- Automatically trusting downloaded keys, changing lock bindings during ordinary builds, or allowing a published identity/version to be overwritten.
- Claiming support for a backend, registry transport, or website state without direct validation evidence.

## Decisions

### Reconcile existing work before implementation

Inventory every active decorator change and worktree, inspect each task list and associated diff, and map requirements to exactly one owning change. Reuse work only when focused evidence passes in the intended checkout. Mark truly duplicate tasks as covered by this change's evidence map; do not reimplement behavior solely because a second checklist is unchecked. This avoids divergence among `complete-decorator-coverage`, edge, delivery, and release proposals.

### Use an evidence-linked support matrix as the completion gate

The matrix is the reviewed source for target, phase, parameter context, engine, tooling surface, package-import path, status, and focused evidence. A checker validates row IDs, engine labels, fixture/demo references, and evidence for rows marked supported. Unsupported rows require a stable diagnostic and an explicit reason. The generated status summary consumes this matrix; aggregate test counts and task checkbox totals do not imply completeness.

### Carry provenance as validated artifact metadata

Package generation writes a deterministic provenance sidecar keyed by stable generated declaration IDs and links each declaration to its source-map and decorator-origin chain. Package verification checks sidecar schema, referential integrity, digest binding, and source-map references before API/IR exposure. Importers preserve these origin records in the semantic package index so compiler, CLI, browser, and LSP diagnostics can render original package locations without reading package source or rerunning expansion.

### Verify trust before parsing package payloads

Registry configuration defines normalized registry identity and scoped public keys with activation, expiry, revocation, and overlap for rotation. Resolution checks the detached envelope and lock binding against these values before parsing `.zpkg`; successful trust verification is followed by the existing payload schema, integrity, and provenance checks. Trust or lock changes require an explicit install/update action. Cache entries are accepted only when artifact digest, registry identity, key ID, and lock entry all match.

### Keep signing credentials out of process arguments and artifacts

The initial credential provider reads a restricted, owner-controlled regular file chosen by CLI configuration. The path may be configured, but key bytes are never passed in arguments or environment values; parsing errors and signature failures use generic redacted messages. Secret material is held only for the signing operation, cleared when possible, and excluded from cache, diagnostics, logs, decorator evaluation, and `.zpkg` content. The provider boundary allows a later OS keychain or CI secret-manager adapter without changing package signatures.

### Publish through staging and immutable finalization

Define a versioned registry protocol with a local file implementation for deterministic tests and HTTPS for remote access. Publication validates and signs locally, uploads artifact and detached envelope to a unique staging identity, asks the registry to validate the staged record, then finalizes atomically. A repeated finalize for the same digest is idempotent; a different digest for an existing package version is rejected. Consumers never resolve staging records. Registry credentials, if later needed, remain separate from signing credentials.

### Preserve artifact identity across transport

Lock records pin logical package identity, version, normalized registry identity, artifact digest, and signing key ID. The `.zpkg` v1 bytes are produced independently of registry URL and signing key; only the detached envelope varies. Reproducibility tests build from different checkout roots and compare artifact bytes before signing.

### Treat public synchronization as release work

Review normative specs and implementation status against passing matrix evidence first. Commit only the reviewed compiler documentation/status needed by the sync, then run `./scripts/sync-website-content.sh` from the compiler checkout after confirming the companion checkout is clean. Review generated files and site-owned status copy, use an explicitly reviewed audit date when status changes, run site content tests/build, and commit the website separately. Preserve `partial` status if any required gate fails.

## Risks / Trade-offs

- **Overlapping active proposals can hide unowned requirements** → Reconcile proposal tasks, worktrees, and diffs first, and keep a requirement-to-evidence ownership map.
- **Provenance sidecars can contain dangling or forged origins** → Bind them to the artifact digest and reject malformed schemas or unresolved IDs before exposing API/IR.
- **Key rotation can invalidate existing locks unexpectedly** → Support a documented overlap window and require explicit lock updates for trust-binding changes.
- **A valid signature can cover a malformed or unsafe package** → Verify the signature first, then run the complete payload schema, integrity, API/IR, and provenance verifier.
- **Network interruption can leave ambiguous publication state** → Hide staging records from resolution and make finalization idempotent only for the same digest.
- **The compiler or companion website worktree may contain unrelated changes** → Keep commits scoped to reviewed paths, stop release synchronization when required cleanliness gates fail, and preserve unrelated work.
- **The support matrix can drift from test reality** → Validate all row references and require focused evidence before generated status can report complete.

## Migration Plan

1. Inventory active work, identify evidence already complete, and assign the uncovered requirements to this change without deleting or rewriting unrelated proposals.
2. Finish imported `.zpkg` provenance and diagnostic mapping, then verify local artifact behavior and corruption rejection.
3. Finalize registry/trust configuration, lock binding, credential handling, signature verification, and staged publication; cover failure modes with a deterministic local registry.
4. Prove reproducible artifact bytes and a signed source-free producer/consumer workflow; update the matrix, demos, specs, docs, and status only from passing results.
5. Run focused and full compiler gates, strict OpenSpec validation, and diff checks; retain partial status for any failed or unverified case.
6. Commit reviewed compiler documentation, synchronize and validate the companion website from that exact revision, commit the site separately, and record both revisions and validation evidence.

Rollback disables registry publication and registry dependency locators while retaining local `.zpkg` use. Existing lockfiles remain readable; remote records that cannot be verified fail closed rather than falling back to unsigned artifacts.
