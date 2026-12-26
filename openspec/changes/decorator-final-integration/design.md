## Context

See `proposal.md` for the motivation and complete requested scope. Multiple active changes overlap. Existing work includes a decorator conformance matrix, repeatable typed wrappers, `.zpkg` v1 provenance, local/Git registry support, and demos, but these must be re-audited in the target checkout before being treated as completed. The agreed language contract is pure and bounded: decorators may inspect only typed metadata supplied for their decorated element and cannot access external or ambient effects.

## Goals / Non-Goals

**Goals:**
- Establish one canonical requirements-to-evidence matrix and one owner per remaining item.
- Verify and complete the agreed semantics, backend/tooling parity, package provenance, and signed registry behavior.
- Keep all public status claims tied to passing evidence and synchronize the companion website before release closure.

**Non-Goals:**
- Add permissions, consent prompts, environment/filesystem/network access, ambient inputs, or other effects to decorators.
- Add runtime reflection or automatic retention of decorator metadata.
- Change `.zpkg` v1 payload bytes to carry registry or signature state.
- Claim unsupported or unverified target/backend combinations as complete.

## Decisions

### Reconcile before implementation

Inventory every non-archived decorator change and relevant worktree. Cross-reference each open task against the canonical support matrix, code, focused evidence, demos, and release gates. Reuse verified evidence; do not repeat work merely because overlapping proposals contain unchecked copies. Preserve existing local changes and assign each uncovered item one owner.

### Make purity and bounds normative

The decorated target exposes an immutable, typed metadata view for that target only. Decorator expansion cannot inspect unrelated project, process, filesystem, environment, network, clock, random, or host state. Expansion remains deterministic and bounded. A decorated element may have at most three runtime wrappers after composition; a fourth is rejected with an application-linked diagnostic before code generation. Repeatable application arguments remain typed and each wrapper is associated with its application.

### Drive implementation and support claims from evidence

Use stable matrix rows for each applicable target, phase, repeatable form, parameter context, generation operation, execution engine, diagnostics surface, and package import path. Supported rows require focused positive and negative evidence as applicable. Excluded rows state their reason and stable diagnostic. Verify output, errors/effects, order, generated public API fingerprints, and diagnostic origins across the applicable native, interpreter, browser, CLI, IDE, and LSP surfaces.

### Keep package provenance inside the artifact contract and signatures outside it

`.zpkg` v1 carries the typed public API, IR, documentation, and decorator provenance required for source-free consumption. Validate provenance schema, references, and digest binding before exposing API or IR. Keep detached signatures, registry identity, key state, and trust metadata outside the artifact payload so they do not alter v1 bytes. Verify trust scope, signer state, signature, package identity/version, digest, lock entry, and cache binding before parsing package content.

### Publish immutable versions with explicit credentials

Build and validate the `.zpkg` before staged publication. Use an explicit secret-safe credential provider. A version becomes resolvable only after atomic registry acceptance; identical-digest retries are idempotent, conflicting bytes fail, and interrupted stages remain invisible. Do not change source import syntax to expose transport.

### Release from a reviewed compiler revision

Update compiler docs/status from passing matrix evidence. Commit reviewed compiler inputs before site synchronization. Confirm the companion checkout is clean, review any site-owned status date before using `--audit-date`, inspect the complete generated diff, run site tests/build, and commit website changes separately. If any row or gate remains unverified, keep the public state partial and enumerate the exact exclusions.

## Risks / Trade-offs

- [Overlapping plans can cause duplicated or conflicting implementation] → Crosswalk all open tasks and assign one canonical owner before coding; preserve prior proposal directories until reconciliation is explicit.
- [Purity or wrapper limits are enforced inconsistently across engines] → Add shared semantic validation and focused cross-engine tests for the fourth-wrapper failure and prohibited inputs.
- [Package provenance can expose invalid generated declarations] → Validate provenance and all artifact bindings before API/IR exposure; test malformed, dangling, and tampered cases.
- [A local registry test may overstate hosted interoperability] → Label transports precisely and keep unsupported or unverified transports out of completion claims.
- [Dirty checkouts make release commits unsafe] → Do not clean/reset; isolate reviewed owned changes and defer synchronization until the source checkout meets the documented clean-state gate.

## Migration Plan

1. Record the active proposal/worktree inventory and evidence crosswalk.
2. Implement and validate only confirmed gaps in the order imposed by the matrix and package trust boundaries.
3. Run focused tests and demos, then compiler-wide formatting, lint, strict OpenSpec, and workspace gates.
4. Update status and public docs from evidence; preserve a partial status for any unresolved row.
5. Commit reviewed compiler docs, synchronize and validate `../zirk-lang-site`, commit it separately, and record both revisions and remaining limitations.
