## 1. Reconcile active work and close package provenance

- [ ] 1.1 Inventory every non-archived decorator proposal and relevant worktree; map each requirement to one owner and current evidence, and record duplicate, complete, and uncovered work before implementation.
- [ ] 1.2 Confirm the decorator support matrix covers all five targets, phases, repeatability, function/method/lambda/initializer parameter contexts, native/interpreter/browser behavior, CLI/LSP diagnostics, and package imports; verify every row has a stable ID, status, and evidence or explicit exclusion.
- [ ] 1.3 Finish deterministic `.zpkg` source-map and provenance sidecars for generated declarations; verify schema version, digest binding, stable IDs, complete origin chains, and source-free payload constraints.
- [ ] 1.4 Import generated declarations from `.zpkg` without source extraction or decorator re-execution; verify malformed, tampered, dangling, or unknown provenance is rejected before API/IR exposure.
- [ ] 1.5 Add consumer diagnostics and tooling tests proving imported generated declaration errors retain package file identity, target, decorator application, expansion path, and actionable source span in CLI, browser, and LSP.
- [ ] 1.6 Add matrix validation that rejects missing IDs, stale backend labels, dangling fixture/demo references, and supported rows without focused evidence; verify each rejection names the invalid row.

## 2. Complete registry trust and lock binding

- [ ] 2.1 Define versioned registry configuration and detached signature-envelope schemas, normalized registry identity, package scopes, key IDs, activation/expiry/revocation, rotation overlap, and canonical artifact binding; verify golden serialization and identity/digest fixtures.
- [ ] 2.2 Extend lockfile records with logical package identity/version, normalized registry identity, artifact digest, and signing-key ID; verify deterministic output, backward compatibility, and explicit install/update diagnostics for changed or missing trust bindings.
- [ ] 2.3 Implement an explicit signing credential provider with owner-only file input and secret-safe handling; verify private bytes never appear in argv, environment logs, diagnostics, cache, package payload, decorator evaluation, or errors using a unique secret sentinel.
- [ ] 2.4 Verify registry trust scope, key lifecycle, signature, digest, identity/version, and lock binding before `.zpkg` parsing; verify revoked, expired, wrong-scope, tampered, malformed, and mismatched artifacts fail closed before API/IR exposure.
- [ ] 2.5 Verify trusted cache reuse binds artifact bytes, registry identity, key ID, and lock entry; verify modified artifacts/envelopes and trust configuration changes cannot be accepted as cache hits.

## 3. Publish, resolve, and consume immutable artifacts

- [ ] 3.1 Define a versioned registry protocol with local-file and HTTPS transports, immutable package versions, staging, validation, and atomic finalization; verify consumers cannot resolve staged artifacts.
- [ ] 3.2 Implement `zirk publish` validation and artifact creation/signing; verify invalid projects, manifests, public APIs, artifacts, credentials, and registry trust fail before a version is exposed.
- [ ] 3.3 Implement registry resolution and verified cache population for logical package names and versions; verify identical source import syntax works for local and registry dependencies and ordinary locked builds never rewrite trust bindings.
- [ ] 3.4 Enforce immutable publication and retry safety; verify same-digest finalization is idempotent, conflicting digests are rejected, and interrupted uploads remain invisible until committed.
- [ ] 3.5 Add a deterministic local-registry fixture covering publish/install, lock pinning, digest and signature tampering, wrong identity/version, key rotation/revocation, unavailable registry, cache corruption, interrupted upload, retries, and secret redaction; verify each case has focused coverage.
- [ ] 3.6 Add a signed source-free producer/consumer demo with decorator-generated public declarations; verify the consumer builds and runs after removing the package source checkout and never reruns decorators.
- [ ] 3.7 Verify `.zpkg` v1 payload schema and bytes are independent of signing identity and registry URL; compare builds from distinct checkout roots and confirm only detached envelopes vary.

## 4. Documentation and release readiness

- [ ] 4.1 Update decorator, package, and CLI normative specs; semantics and handbook; package/publish guidance; support matrix; status, limitations, and roadmap; verify each behavior claim maps to passing evidence or a stable explicit exclusion.
- [ ] 4.2 Add trust configuration, lock migration, local registry, publish failure, and artifact-only consumer examples; run each documented command and verify expected output and diagnostics.
- [ ] 4.3 Run focused parser, semantic, decorator, native, interpreter, browser, CLI, LSP, `.zpkg`, registry, signature, and reproducibility tests plus all decorator demos; record exact command results and unsupported cases.
- [ ] 4.4 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `./scripts/check-format.sh`, `cargo test --workspace -- --test-threads=1`, strict OpenSpec validation, matrix validation, artifact/signature corruption checks, and `git diff --check`; retain exact blockers if any gate fails.
- [ ] 4.5 Review the complete evidence matrix and generated status; report decorators complete only if every required row, registry case, demo, and gate passes, otherwise keep status partial and enumerate each unresolved row.
- [ ] 4.6 Commit only reviewed compiler documentation/status inputs needed for public sync; verify the compiler source revision is exact and the `../zirk-lang-site` checkout is clean before synchronization.
- [ ] 4.7 Run `./scripts/sync-website-content.sh`, using `--audit-date YYYY-MM-DD` only after reviewing a changed site status catalog; inspect generated content, source pin, document counts, digests, checksums, and the full site-owned diff.
- [ ] 4.8 Run website content tests/build and `git diff --check` in both repositories, commit website changes separately, and record compiler/site revisions, commands, results, and remaining limitations; verify both checkouts meet the release cleanliness gate.
