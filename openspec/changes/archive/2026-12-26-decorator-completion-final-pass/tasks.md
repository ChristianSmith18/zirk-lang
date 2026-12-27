## 1. Reconcile Active Work and Establish Baseline

- [ ] 1.1 Inventory every non-archived decorator OpenSpec change, including `implement-native-decorators`, `complete-decorator-coverage`, `complete-native-decorator-edges`, `close-decorator-release-gaps`, `close-remaining-decorator-gaps`, `finalize-decorator-readiness`, `finish-decorator-delivery`, `unify-decorator-completion`, and this change; verify every task list and artifact status is captured.
- [ ] 1.2 Inventory registered Git worktrees, branches, dirty paths, and relevant commits; verify each source checkout is recorded without resetting, cleaning, or editing it.
- [ ] 1.3 Map each open task to one canonical requirement, matrix row, implementation owner, evidence source, and status (proven, missing, duplicate, superseded, or excluded); verify no unchecked task remains unmapped and no task has multiple owners.
- [ ] 1.4 Audit source, tests, fixtures, demos, generated status, `.zpkg` implementation, and public docs for claimed-complete behavior; verify source presence and checklist marks alone are not accepted as proof.
- [ ] 1.5 Review diff ancestry and ownership for changes that need integration from another worktree; verify the integration plan lists exact files/commits and explicitly preserves unrelated local changes.

## 2. Complete the Semantic Conformance Matrix

- [ ] 2.1 Create or reconcile stable matrix rows for all five targets, every declared phase and operation, repeatable applications, function/method/lambda/initialization parameter contexts, supported generation forms, browser/native/interpreter surfaces, diagnostics, and package imports; verify every row has a unique ID and explicit applicability/status.
- [ ] 2.2 Audit typed builder operations against the canonical decorator contract; verify each supported operation documents accepted target, argument types, generated form, deterministic limits, collision behavior, and diagnostic identity, while raw source and arbitrary AST forms remain rejected.
- [ ] 2.3 Close verified additive member-generation gaps (including public method signature/body forms, contracts, fields, and explicit runtime descriptors where applicable); verify normal type/effect/safety checks run and duplicate or unsupported declarations fail before staging.
- [ ] 2.4 Close verified scalar attribute-validation gaps with a closed, versioned constraint catalog; verify incompatible targets/arguments fail at the application and valid constraints execute in deterministic order.
- [ ] 2.5 Make repeatable expansion and validation staging transactional across a group and expansion rounds; verify a malformed later application leaves no earlier generated member, validation, or wrapper committed.
- [ ] 2.6 Close verified generated signature and wrapper gaps for generics, variadics, labels/defaults, errors/effects, ordering, collisions, provenance, and budgets; specifically verify generic/variadic `Around` behavior and typed-argument runtime wrappers against the existing contract.
- [ ] 2.7 Add or reconcile positive and negative parser/checker fixtures for each applicable matrix row, including abstract/contract/trait method inspection-only behavior and stable errors for excluded targets; verify fixture IDs map one-to-one to rows.
- [ ] 2.8 Verify parameter validators on every supported function, concrete method, lambda, and initialization parameter context; assert signature/default/label/error preservation, validation order, and constructor atomicity with valid and invalid calls.
- [ ] 2.9 Verify native and interpreter parity for every row marked supported, including output, error/effect behavior, generated API fingerprints, repeatable order, and failed transaction behavior; verify no unsupported row is silently skipped.
- [ ] 2.10 Verify browser behavior for each applicable row, with parity for supported cases and stable capability diagnostics for exclusions; assert an unsupported decorator is never silently erased or expanded differently.
- [ ] 2.11 Verify CLI, IDE, and LSP generated-source diagnostics retain application, target, generated declaration, expansion path, and actionable source spans; include imported package origins where applicable.
- [ ] 2.12 Add matrix validation for duplicate/missing IDs, dangling or stale fixture/demo links, invalid engine labels, supported rows without passing evidence, and excluded rows without reasons/diagnostics; verify representative malformed matrix samples fail with the row ID.

## 3. Complete Source-Free Artifacts and Trusted Publication

- [ ] 3.1 Freeze and document `.zpkg` v1 API, IR, documentation, and decorator provenance payload semantics; verify detached registry metadata does not alter payload bytes and builds from distinct checkout roots are reproducible.
- [ ] 3.2 Verify a consumer imports generated public API and decorator provenance from `.zpkg` after producer source deletion without extracting source or re-running expansion; verify malformed/dangling/tampered provenance fails before API or IR exposure.
- [ ] 3.3 Finalize versioned trust configuration, normalized registry identity, key scope/state/rotation/revocation, and detached signature envelope; verify golden serialization, digest/identity binding, and expired/revoked/wrong-scope-key failures.
- [ ] 3.4 Bind registry identity, logical package identity/version, raw artifact digest, and signer key identity in lockfiles and verified caches; verify deterministic serialization, legacy behavior, cache revalidation, and explicit trust refresh on `zirk update` only.
- [ ] 3.5 Verify consumers authenticate envelope, trust scope, raw bytes, identity/version, and lock binding before decoding `.zpkg`; assert tampered, malformed, mismatched, revoked, and stale-cache artifacts fail closed without exposing payload data.
- [ ] 3.6 Verify `zirk publish` validates and signs package bytes using explicit credential input, stages content, and atomically finalizes immutable versions; assert same-digest retry is idempotent, conflicting bytes are rejected, and interrupted stages are invisible.
- [ ] 3.7 Verify local-directory and Git registry resolution use the existing dependency/import syntax, honor locked versions, and reuse only trust-validated cache entries; record any transport not actually covered as unverified rather than supported.
- [ ] 3.8 Add focused registry fixture tests for publish/install, trust scope, signature/digest corruption, wrong identity/version, key rotation/revocation, unavailable registry, offline cache, cache corruption, interrupted staging, idempotent retry, conflicting publication, and secret redaction; verify each condition has an isolated assertion.
- [ ] 3.9 Add a runnable signed producer/consumer demo using decorator-generated public API; verify the consumer builds and runs from the artifact after producer source deletion and reports imported decorator provenance on a generated-API diagnostic.

## 4. Examples, Documentation, and Status

- [ ] 4.1 Add or reconcile runnable examples for every supported target and parameter context, including function, class, method, attribute, method parameter, and other supported parameter forms; verify exact output/error and every README command using the current checkout binary.
- [ ] 4.2 Add migration and trust-configuration guidance plus local registry setup, signing, publishing, locked install/update, offline cache, and failure examples; verify commands run from clean temporary consumer and producer checkouts.
- [ ] 4.3 Update normative decorator/package/CLI requirements only where the audit proves a contract gap; update semantics, handbooks, CLI guide, support matrix, feature status, limitations, and roadmap from passing evidence; verify no claim exceeds its linked row.
- [ ] 4.4 Generate and review implementation status from the support matrix; verify `complete` is emitted only when every required row and gate passes, otherwise status remains `partial` with exact unverified rows and blockers.
- [ ] 4.5 Review all public examples and docs for unsupported behavior, stale `zirk prepare`/publication instructions, transport scope, signing-key handling, and package source-free claims; verify the corrections preserve documented exclusions.

## 5. Validation and Release Evidence

- [ ] 5.1 Run focused lexer/parser/formatter/sema/decorator/IR/interpreter/native/browser/CLI/IDE/LSP/package/registry/signature/provenance tests and all decorator demos; record exact commands, pass/fail/ignored counts, and unsupported rows.
- [ ] 5.2 Run `.zpkg` reproducibility, signature verification, corruption-before-decode, locked-cache, offline-consumer, and publication retry/interruption checks; verify artifacts and registry fixtures are cleanly reproducible.
- [ ] 5.3 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `./scripts/check-format.sh`, `cargo test --workspace -- --test-threads=1`, strict OpenSpec validation, matrix validation, and `git diff --check`; record every exit status and exact blocker without masking pre-existing failures.
- [ ] 5.4 Review the complete matrix and gate evidence; mark decorators complete only if all required rows and release gates pass, otherwise retain `partial` and name each unmet row, transport limitation, and failure.
- [ ] 5.5 Commit only reviewed compiler source/docs/status changes owned by this delivery after preserving unrelated work; verify the compiler checkout is clean and record its exact revision.
- [ ] 5.6 Confirm `../zirk-lang-site` is clean and synchronize content from the exact compiler revision; when status evidence changes, review the site-owned status catalog and pass a human-reviewed `--audit-date YYYY-MM-DD`; verify source pin, document counts, digests, and generated files.
- [ ] 5.7 Review the complete website diff, run website content tests/build and `git diff --check` in both repositories, and commit the website separately; verify both checkouts are clean and record compiler/site revisions, commands, results, and remaining limitations.
