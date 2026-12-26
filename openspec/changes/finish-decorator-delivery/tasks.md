## 1. Reconcile implementation evidence

- [ ] 1.1 Inventory every active decorator change, worktree, task checklist, and relevant diff; produce a scope map identifying completed, overlapping, and genuinely uncovered requirements before editing implementation.
- [ ] 1.2 Build the stable target/phase/parameter/backend/tooling/package support matrix and link each row to focused evidence; verify missing IDs, stale engine names, and unsupported full-completion claims are rejected.
- [ ] 1.3 Add or complete positive and negative fixtures for uncovered supported rows, including function, class, method, attribute, function/method/lambda/initializer parameter contexts; verify exact results and application-linked diagnostics.
- [ ] 1.4 Complete native, interpreter, and browser parity for supported rows, repeatable ordering, wrapper failures, generated API fingerprints, and provenance imports; verify unsupported rows return stable capability diagnostics.
- [ ] 1.5 Verify CLI, LSP, and browser success metadata and diagnostic origin chains identify target, application, generated declaration, and every actionable source span.

## 2. Complete remote `.zpkg` trust and delivery

- [ ] 2.1 Specify normalized registry identity, trust scopes, key IDs and lifecycle, detached Ed25519 envelope, identity/version/digest binding, and golden serialization; verify signatures remain outside `.zpkg` v1 bytes.
- [ ] 2.2 Extend lock and cache metadata with registry identity, logical package identity/version, digest, and signing-key identity; verify deterministic serialization and explicit trust/lock update diagnostics.
- [ ] 2.3 Integrate OS/CI credential-provider signing without exposing private material in argv, logs, diagnostics, artifacts, caches, or decorator evaluation; verify redaction with a unique secret sentinel.
- [ ] 2.4 Implement staged atomic publication and immutable version handling; verify invalid packages are never resolvable, same-digest retries are idempotent, and conflicting versions are rejected.
- [ ] 2.5 Implement trusted registry resolution and cache verification before `.zpkg` parsing; verify bad signatures, revoked/wrong-scope keys, identity/version mismatch, tampered digest, and malformed artifacts fail closed.
- [ ] 2.6 Add deterministic local-registry tests for publish/install, lock pinning, rotation/revocation, cache integrity, unavailable registry, interrupted upload, retries, and credential redaction; verify each failure has focused coverage.
- [ ] 2.7 Add a signed source-free producer/consumer demo with decorator-generated public declarations; verify the consumer runs after source checkout removal without re-executing decorators.

## 3. Documentation and release closure

- [ ] 3.1 Update normative decorator/package specs, semantics, handbooks, CLI docs, support matrix, feature status, limitations, roadmap, demos, and release evidence from reviewed passing results; verify every completeness statement maps to evidence.
- [ ] 3.2 Run focused parser/sema/decorator/native/interpreter/browser/package/registry tests, demos, reproducibility and corruption checks; verify recorded counts and exclusions match command output.
- [ ] 3.3 Run formatting, Clippy with warnings denied, strict OpenSpec validation, full workspace tests, matrix validation, artifact reproducibility, and `git diff --check`; record exact failures as remaining blockers.
- [ ] 3.4 Mark decorators complete only if every required matrix row, trust/publication case, demo, and release gate passes; otherwise retain partial status and list the precise unresolved evidence.
- [ ] 3.5 Commit only reviewed compiler documentation/status changes after preserving unrelated worktree changes; verify the compiler checkout is clean and record the exact source revision.
- [ ] 3.6 Confirm `../zirk-lang-site` is clean, run `./scripts/sync-website-content.sh` from the compiler repository, and use `--audit-date YYYY-MM-DD` only after reviewing a changed status catalog; verify source pin, document counts, digests, and generated files.
- [ ] 3.7 Review the full website diff, run website content tests/build and `git diff --check` in both repositories, then commit the site separately; verify both worktrees are clean and record revisions, commands, results, and remaining limitations.
