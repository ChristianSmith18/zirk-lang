## Context

See `proposal.md` for the motivation and full affected scope. The repository contains multiple active decorator changes, a dirty main worktree, and a separate decorator-coverage worktree with implementation changes still uncommitted. A second release worktree is also registered. At the time this proposal was prepared, the coverage worktree had six unchecked release tasks (documentation, the signed producer/consumer demo, final verification, website sync, and completion status); this is a snapshot, not proof that its code or tests are complete. Several other active changes duplicate portions of that scope.

The canonical `zirk-decorators` contract already defines the language semantics. The final pass must test the delivered compiler against that contract and make exclusions observable; it must not broaden the language merely to make a support matrix appear complete. Package trust and CLI publication behavior need explicit package/CLI requirements, while browser and LSP work should conform to their existing capability and diagnostic contracts unless the audit identifies a genuine contract gap.

## Goals / Non-Goals

**Goals:**

- Produce an auditable mapping from every active proposal and open task to one owner, one support-matrix row, and concrete evidence or a documented exclusion.
- Integrate the relevant implementation from the isolated worktrees only after reviewing each patch and its ownership; preserve unrelated changes in every checkout.
- Exercise the complete supported decorator surface across parser, checker, native and interpreter execution, browser capability reporting, IDE/LSP diagnostics, package artifacts, and demos.
- Verify the detached-signature and immutable-publication flow end to end, including pre-decode rejection, lock and cache binding, retry safety, rotation/revocation, and source-free consumption.
- Keep package payload compatibility and public completion claims tied to reproducible evidence, including website publication from the exact compiler revision.

**Non-Goals:**

- Add runtime decorators, reflection metadata, arbitrary source/AST rewriting, ambient compile-time effects, external permissions, or unbounded expansion.
- Require every backend to support a row that the contract excludes; exclusions must instead have stable diagnostics and visible status.
- Add hosted-registry interoperability, package yanking, or another transport unless the audit finds it already promised by an authoritative contract and the user approves any resulting scope change.
- Rewrite or archive overlapping proposals before their tasks have been crosswalked; delete, reset, or silently overwrite unrelated dirty work.
- Claim full readiness based solely on source changes, passing focused tests, a task checklist, or a successful local demo.

## Decisions

### 1. Reconcile before integrating

Inventory the main checkout and every registered worktree, branch, decorator proposal, open task, changed file, test, fixture, demo, and public status claim. Build a task crosswalk with five states: evidenced complete, required and missing, duplicate with a canonical owner, superseded by named evidence/change, or explicitly out of scope. Do not alter an existing proposal's checklist until its tasks have been mapped and the owning patch has been identified. Review branch ancestry and file diffs before cherry-picking or copying any work; use a new isolated integration branch/worktree if applying the worktree changes would collide with unrelated main-checkout edits.

### 2. Make the support matrix the single conformance index

Use stable row IDs for target, phase/operation, repeatability, parameter context, engine/tool surface, package path, and expected diagnostics. Record supported, explicitly excluded, or unverified for each applicable combination. Every supported row links to source owner, positive and negative test evidence as applicable, and a runnable demo where the public contract calls for one. Excluded rows link to their stable diagnostic or a precise not-applicable rationale. A validator must fail on missing/duplicate IDs, dangling links, stale engine labels, and unsupported completion claims. Keep compiler behavior and docs conservative while a row remains unverified.

### 3. Close semantic gaps using existing compiler validation

First classify every missing behavior against the existing typed builder and phase contracts. Implement only approved additive generation, validation, and wrapper forms through the regular name-resolution, type-checking, effect, ownership, and lowering path. Stage repeatable groups and later rounds transactionally so one invalid application cannot commit partial generated output. Preserve signatures, labels, defaults, variadics, generics, errors/effects, public visibility, stable provenance, deterministic limits, and compile-time erasure. Pair each new supported case with an unsupported/malformed case that proves fail-closed diagnostics.

### 4. Share one execution result across engines and tools

Route supported native, interpreter, browser, IDE, and LSP requests through the authoritative decorator expansion result rather than separate partial implementations. The browser reports unsupported package imports or expansion operations through its established capability diagnostic contract; it never silently skips them. CLI/LSP diagnostics retain application, target, generated declaration, package identity when applicable, full origin chain, and useful source ranges. Run parity tests only for rows the matrix marks supported.

### 5. Keep package bytes separate from registry trust

Freeze `.zpkg` v1 payload bytes (API, IR, docs, and provenance) independently from registry identity, signing envelope, and key lifecycle. The consumer verifies the raw artifact digest, signature envelope, active trust scope, package identity/version, and lock binding before decoding or exposing payload data. A verified cache binds the same artifact, registry, key, and lock data and is revalidated against current trust. Normal locked builds do not silently update trust; explicit update performs re-resolution. Support only transports proven by implementation and fixtures; record hosted HTTPS interoperability, yanking, or other absent operations as remaining exclusions rather than implying them.

### 6. Make publication immutable and recoverable

Validate and encode before staging. Keep private-key bytes out of process arguments, environment diagnostics, logs, artifacts, caches, and decorator execution. Publish an artifact and detached signature under a versioned immutable identity, and expose it only after an atomic finalization step. Same-digest retries are idempotent; a conflicting digest is rejected; interrupted staging is not resolvable. Fixture tests cover local directory and Git transport only where the code and tests demonstrate those paths.

### 7. Tie status and release to completed gates

Update normative deltas, user docs, migration/trust examples, demos, feature status, limitations, and roadmaps from the reviewed matrix. Keep status `partial` and enumerate exact rows and gate blockers whenever required evidence is absent. Run focused checks before workspace gates, then validate website sync from a reviewed clean compiler revision. Review and commit compiler docs and companion-site changes separately, recording commands, test counts, source/site revisions, and exclusions. If the sibling website is dirty or a required full gate fails, stop that release step with the precise blocker; do not weaken the acceptance criteria.

## Risks / Trade-offs

- **Several worktrees contain overlapping uncommitted implementation** → Build the crosswalk first, inspect exact diffs and ancestry, and integrate only named files from the intended owner; preserve all other local changes.
- **Matrix detail becomes difficult to maintain** → Keep each row testable, generate summaries from validated matrix data, and require tooling to reject missing evidence rather than allowing prose-only status.
- **Backend support differs by design** → State a precise exclusion and stable diagnostic instead of forcing parity where the compiler contract does not promise it.
- **Signature verification occurs after parsing or cache trust goes stale** → Centralize one fail-closed verification boundary and test malformed, tampered, wrong-scope, revoked, and mismatched artifacts before payload exposure.
- **Local registry tests overstate hosted registry readiness** → Name the exact tested transport and label external interoperability separately as unverified or out of scope.
- **Website sync incorporates unrelated worktree content** → Require reviewed clean states, exact source pin/digests, complete generated diff review, and separate compiler/site commits.
- **A full workspace gate exposes unrelated baseline debt** → Record the exact failing test or lint with its provenance; do not hide it or attribute it to decorator code without evidence.

## Migration Plan

No source migration is expected. Existing decorator semantics and `.zpkg` v1 bytes remain the compatibility baseline. Integrate only the reviewed implementation needed to satisfy this change; preserve an explicit list of unmerged changes and their source worktrees. After compiler docs/status are committed, synchronize `../zirk-lang-site` from that exact source revision and commit the site separately. If an implementation or release gate cannot be safely completed, leave affected status partial with exact blockers and retain the working changes for follow-up rather than claiming completion.
