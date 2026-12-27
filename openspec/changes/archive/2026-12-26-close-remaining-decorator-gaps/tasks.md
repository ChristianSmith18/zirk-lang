## 1. Conformance inventory and parameter contexts

- [ ] 1.1 Create a stable decorator support matrix for targets, phases, repeatability, parameter contexts, diagnostics, and package imports across parser/checker, native, interpreter, and browser; verify every row has an ID, status, and fixture reference or an explicit not-applicable reason.
- [ ] 1.2 Audit all matrix rows against current source behavior and tests, including the pending `complete-decorator-coverage` and `complete-native-decorator-edges` changes; verify the matrix distinguishes implemented, unsupported, and unverified behavior without changing status claims prematurely.
- [ ] 1.3 Add focused positive/negative parser and semantic fixtures for each applicable target and phase, including inspection-only abstract/contract/trait methods; verify the fixture index maps one-to-one to applicable rows.
- [ ] 1.4 Implement parameter validation on lambda parameters with ordinary callable error/effect inference; verify valid calls reach the lambda body and invalid calls produce the declared error in interpreter and native runs.
- [ ] 1.5 Implement parameter validation on initialization parameters before generated field assignment; verify invalid inputs leave no partially initialized object and valid inputs preserve constructor behavior.
- [ ] 1.6 Verify function and concrete-method parameter validators preserve signature, labels/defaults, errors/effects, and execution order; verify exact validation behavior with positive and negative runtime cases.
- [ ] 1.7 Add a stable application-linked diagnostic for each genuinely unsupported context or operation; verify CLI, LSP, and browser surface the same diagnostic identity and no backend silently erases the application.
- [ ] 1.8 Add runnable demos for every supported target and parameter context, including generated fields/methods/contracts/descriptors, attribute validation, and parameter validation on functions, methods, lambdas, and initializers; verify exact expected output and documented invocation commands.

## 2. Backend and package conformance

- [ ] 2.1 Complete native and interpreter parity for each supported matrix row, repeatable ordering case, generated declaration, validation failure, and provenance path; verify output, errors, and public API fingerprints match.
- [ ] 2.2 Complete browser execution parity for rows marked supported and stable capability diagnostics for excluded rows; verify the browser never silently skips decorator expansion.
- [ ] 2.3 Verify CLI and LSP success metadata and failure diagnostics preserve target, application, generated declaration, and full origin chain; verify focused tests assert every related source span.
- [ ] 2.4 Verify local `.zpkg` creation/import retains generated API and provenance without source extraction or decorator re-execution; verify tampered or malformed provenance is rejected before package API/IR import.
- [ ] 2.5 Add matrix validation that rejects missing fixture IDs, stale engine labels, and rows marked complete without linked evidence; verify the checker reports each invalid row explicitly.

## 3. Registry trust and artifact model

- [ ] 3.1 Define registry configuration, normalized registry identity, trust scopes, key IDs, key activation/expiry/revocation, rotation rules, and detached Ed25519 envelope schema; verify golden serialization and identity/digest binding fixtures.
- [ ] 3.2 Extend lockfile schema with registry identity, logical package identity/version, `.zpkg` digest, and signing-key identity; verify deterministic serialization, compatibility handling, and explicit trust/lock update diagnostics.
- [ ] 3.3 Integrate signing through an explicit OS/CI credential provider without private key material in argv, environment logs, diagnostics, artifacts, caches, or decorator evaluation; verify redaction with a unique secret sentinel.
- [ ] 3.4 Verify artifact signatures and trust scope before `.zpkg` parsing, then run the existing complete integrity/schema/provenance verifier; verify invalid, revoked, wrong-scope, tampered, and mismatched-identity artifacts fail closed.

## 4. Registry publication and resolution

- [ ] 4.1 Implement registry client resolution by logical package name and version with immutable artifact retrieval and verified cache behavior; verify imports use the same logical names as local package imports.
- [ ] 4.2 Implement staged, atomic `zirk publish` that validates package metadata, builds/verifies `.zpkg`, signs its digest, and finalizes only after registry acceptance; verify invalid packages never become resolvable.
- [ ] 4.3 Enforce immutable identity/version publication and idempotent same-digest retries; verify conflicting versions, interrupted stages, and repeated finalization cannot replace or expose partial artifacts.
- [ ] 4.4 Add a deterministic local registry fixture covering publish/install, lock pinning, signature and digest tampering, wrong identity/version, key rotation/revocation, unavailable registry, cache integrity, interrupted upload, retry safety, and credential redaction; verify each case has a focused test.
- [ ] 4.5 Add a signed source-free producer/consumer demo with decorator-generated public declarations; verify a client imports and runs from the registry artifact after removing the package source checkout without re-running decorators.
- [ ] 4.6 Verify `.zpkg` v1 bytes and payload schema remain unchanged by detached signatures and registry transport; verify builds from distinct checkout roots retain identical artifact bytes and only the external envelope varies with signing identity.

## 5. Documentation, status, and release gate

- [ ] 5.1 Update normative specs, decorator semantics/handbook, package/CLI docs, support matrix, feature status, limitations, and roadmap from reviewed passing evidence; verify every completeness claim has a passing matrix row and every exclusion is explicit.
- [ ] 5.2 Run focused parser/sema/decorator/native/interpreter/browser/package/registry tests and demos; verify recorded counts, ignored cases, and unsupported rows match command output.
- [ ] 5.3 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `./scripts/check-format.sh`, focused tests, `cargo test --workspace -- --test-threads=1`, strict OpenSpec validation, artifact reproducibility, signature/corruption tests, and `git diff --check`; verify all required gates pass or retain exact blockers in status.
- [ ] 5.4 Review the complete matrix and implementation evidence; mark decorators complete only if every required row and remote trust/publication case passes, otherwise keep `partial` and list each remaining row in the status docs.
- [ ] 5.5 Commit authoritative compiler documentation/status, confirm `../zirk-lang-site` is clean, run `./scripts/sync-website-content.sh` with an explicitly reviewed `--audit-date YYYY-MM-DD` when status changes, and review the full website diff; verify the source pin and generated checksums match the compiler revision.
- [ ] 5.6 Run website content tests/build and `git diff --check` in both repositories, commit the website changes separately, and record compiler/site revisions, commands, results, and remaining limitations; verify both worktrees are clean.
