## 1. Baseline and ownership

- [ ] 1.1 Inventory every non-archived decorator OpenSpec change, registered worktree, branch, dirty path, and relevant commit; verify the inventory records each source without cleaning or modifying unrelated work.
- [ ] 1.2 Crosswalk every open decorator task to one canonical requirement, matrix row, evidence item, and implementation owner; verify each task is classified as required, proven, duplicate, superseded, or excluded.
- [ ] 1.3 Audit current compiler behavior, tests, demos, package artifacts, public documentation, and generated status against the user decisions; verify no checklist mark or source presence is accepted as runtime evidence.
- [ ] 1.4 Publish the canonical support matrix with stable IDs for target, phase, repeatability, parameter context, operation, engine, diagnostic surface, and package import; verify validation rejects missing IDs, dangling fixtures, stale engines, unsupported complete claims, and exclusions without reasons.

## 2. Pure bounded decorator semantics

- [ ] 2.1 Enforce typed metadata access limited to the decorated element and explicit arguments; verify attempts to read filesystem, environment, network, clock, randomness, process, or unrelated project state fail before observing external input.
- [ ] 2.2 Enforce deterministic expansion and documented hard resource limits; verify identical compiler version, target metadata, and arguments produce identical validated declarations and wrapper order.
- [ ] 2.3 Enforce a maximum of three composed runtime wrappers per decorated element; verify the third wrapper compiles, the fourth emits a stable application-linked compile-time error before code generation, and grouped/repeatable cases follow the same rule.
- [ ] 2.4 Compare typed builder operations with the approved declaration surface; verify each operation has accepted target/arguments, generated shape, collision behavior, bounds, and diagnostic, while raw source, arbitrary AST, and unsupported visibility changes fail before staging.
- [ ] 2.5 Verify repeatable expansion and validation staging are transactional across groups and rounds; verify a malformed later application commits no earlier generated member, validation, or wrapper.
- [ ] 2.6 Complete only verified generated signature/member/validator gaps, including generic and variadic signatures, labels/defaults, errors/effects, contracts, fields, methods, descriptors, and scalar constraints; verify collisions and invalid forms fail through normal type and safety checks.
- [ ] 2.7 Verify parameter validation for functions, concrete methods, lambdas, and initialization parameters where supported; assert signature/default/label/error preservation, validation order, constructor atomicity, and valid/invalid calls with focused tests.

## 3. Engines, tooling, examples, and package artifacts

- [ ] 3.1 Add or reconcile positive and negative parser/checker fixtures for every applicable matrix row, including inspection-only abstract/contract/trait methods; verify fixture IDs map one-to-one to applicable rows.
- [ ] 3.2 Verify native and interpreter parity for each supported row, repeatable order, wrapper error path, generated API fingerprint, and failed transaction; verify outputs and diagnostics match the matrix.
- [ ] 3.3 Verify browser parity for supported rows and stable capability diagnostics for excluded rows; verify no decorator application is silently skipped or erased.
- [ ] 3.4 Verify CLI, IDE, LSP, and browser success metadata and diagnostics preserve target, application, generated declaration, expansion chain, package identity, and actionable origins; assert exact source spans in focused tests.
- [ ] 3.5 Complete `.zpkg` v1 public API/IR/docs/provenance validation and source-free import; verify package payload bytes remain unchanged by signatures/registry transport and malformed, dangling, unknown, or tampered provenance is rejected before API/IR exposure.
- [ ] 3.6 Complete trust configuration, normalized registry identity, key scope/lifecycle/rotation/revocation, detached signature envelope, lock/cache bindings, and secret-safe credential provider; verify golden serialization, pre-parse signature checks, trust-change diagnostics, and unique-secret redaction.
- [ ] 3.7 Complete registry resolution and staged immutable publication for supported transports; verify same-digest retry idempotency, conflicting digest rejection, interrupted-stage invisibility, unavailable-registry behavior, cache revalidation, and signature/digest/identity failure cases.
- [ ] 3.8 Add a runnable signed source-free producer/consumer demo with decorator-generated public declarations; verify the consumer imports and runs after producer source deletion and reports preserved provenance on a generated API error.
- [ ] 3.9 Add runnable positive and negative demos for every supported target/parameter context, including function, class, method, attribute, method parameter, lambda/initializer contexts where supported, repeatable wrappers, the three-wrapper limit, and prohibited effects; verify each command and exact output/error.

## 4. Documentation and release gates

- [ ] 4.1 Update normative specs, semantics, handbooks, package/CLI guidance, examples, support matrix, feature status, limitations, and roadmap only from reviewed evidence; verify every public support claim maps to a passing row and every exclusion is explicit.
- [ ] 4.2 Run focused parser, sema, decorator, native, interpreter, browser, CLI, IDE/LSP, `.zpkg`, registry, signature, reproducibility, and demo checks; verify recorded counts, commands, ignored cases, and exclusions match actual output.
- [ ] 4.3 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `./scripts/check-format.sh`, `cargo test --workspace -- --test-threads=1`, strict OpenSpec validation, matrix validation, artifact/signature corruption checks, and `git diff --check`; record each exit result and retain exact blockers for any failure.
- [ ] 4.4 Review the final matrix and evidence; report decorators as fully implemented only when all required rows and gates pass, otherwise keep status partial and list each unmet row, transport limit, and release blocker.
- [ ] 4.5 Review and commit only compiler files owned by this delivery while preserving unrelated dirty paths; verify the compiler checkout meets the website sync cleanliness gate and record the exact compiler revision.
- [ ] 4.6 Confirm `../zirk-lang-site` is clean, run `./scripts/sync-website-content.sh` from the exact compiler revision, and use `--audit-date YYYY-MM-DD` only after reviewing changed site-owned status evidence; verify source pin, document count, digests, checksums, and generated files.
- [ ] 4.7 Review the full website diff, run website content tests/build and `git diff --check` in both repositories, commit site changes separately, and record compiler/site revisions, commands, results, and remaining limitations; verify both checkouts are clean.
- [ ] 4.8 Reconcile the overlapping decorator OpenSpec changes against the canonical evidence map; verify every still-required item has one owner and no active checklist duplicates or contradicts the final status.
