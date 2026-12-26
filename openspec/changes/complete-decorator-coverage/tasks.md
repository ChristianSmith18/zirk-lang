## 1. Typed decorator generation and validation

- [x] 1.1 Inventory every current `builder` operation and compare it with the five-target contract; publish a typed operation table and verify every operation has documented argument types, target kinds, generated forms, limits, and diagnostics.
- [x] 1.2 Add typed member descriptors for the approved additive declaration shapes, including public methods with explicit signatures and typed bodies; reject raw source strings, arbitrary AST nodes, unsupported visibility changes, and duplicate names before staging.
- [x] 1.3 Extend scalar validation builders with a closed, versioned constraint catalog and deterministic constraint composition; verify invalid target types and arguments fail at the decorator application and valid constraints execute in order.
- [x] 1.4 Make builder and validator group staging transactional across repeatable applications and expansion rounds; verify a malformed later application commits no earlier generated declaration or validation.
- [x] 1.5 Add tests for generic and variadic generated signatures, labels/defaults, errors/effects, visibility, collisions, provenance, unsupported forms, and expansion budgets.
- [x] 1.6 Add complete runnable demos for generated fields/methods/contracts/descriptors, attribute validation, and parameter validation on functions, methods, lambdas, and initializers.

## 2. Cross-target and cross-phase conformance

- [x] 2.1 Define a checked-in support matrix for each target, phase, wrapper, repeatable form, parameter context, diagnostics, and package API import; verify every cell has an explicit required stage and test reference.
- [x] 2.2 Add parser/checker positive and negative cases for every applicable matrix row, including abstract method inspection-only behavior and unsupported target diagnostics; verify rows map one-to-one to fixture IDs.
- [x] 2.3 Complete native and interpreter behavior parity for every supported target, generation operation, validator, wrapper, error path, and repeatable ordering case; verify output, errors, and generated public API fingerprints match.
- [x] 2.4 Complete browser compiler execution parity for rows declared browser-supported; give every excluded row a stable capability diagnostic and verify it does not silently erase or skip a decorator.
- [x] 2.5 Verify CLI, LSP, and browser diagnostics preserve target, application, generated declaration, and origin-chain spans in focused tests for success metadata and failures.
- [x] 2.6 Verify `.zpkg` typed API and provenance import preserve generated declarations and diagnostic origins without decorator source or rerunning expansion.
- [x] 2.7 Generate the implementation status summary from the reviewed matrix and remove any unsupported blanket claim of full backend parity.

## 3. Registry and signing model

- [x] 3.1 Define versioned registry/trust configuration, detached Ed25519 signature envelope, package identity/version binding, key identifiers, rotation rules, and CLI errors; verify the schema has golden serialization fixtures.
- [x] 3.2 Extend lock schema with registry identity, artifact digest, and signing-key identity; verify deterministic lock serialization and explicit update requirements when trust changes.
- [x] 3.3 Implement artifact signing from explicit OS/CI credential input without exposing private key bytes in argv, environment logs, diagnostics, cache, or decorator evaluation; verify redaction and isolation with secret-sentinel tests.
- [x] 3.4 Implement `zirk publish` validation and staged atomic upload; verify only fully validated immutable versions become resolvable after registry commit.
- [x] 3.5 Implement registry resolution and cache verification before `.zpkg` API/IR parsing; verify package identity, schema, signature, digest, and lock entry as one fail-closed transaction.
- [x] 3.6 Add a deterministic local registry fixture and tests for publish/install, duplicate-version rejection, tampering, invalid signatures, wrong identity, key rotation, interrupted upload, retry safety, and credential redaction.
- [x] 3.7 Verify package consumers still work from artifact-only dependencies after source checkout deletion and that registry transport does not change import syntax or artifact bytes.

## 4. Documentation, demos, and release gate

- [x] 4.1 Update normative semantics, decorator/package handbooks, CLI docs, feature status, limitations, and roadmap to match the conformance matrix and exclusions; verify no document claims unsupported coverage.
- [x] 4.2 Add migration and trust-configuration examples, a local registry fixture, and a signed package producer/consumer demo; verify both projects run from clean checkouts.
- [x] 4.3 Run focused parser/sema/decorator/native/interpreter/browser/package tests and the full workspace suite; record passing counts, ignored cases, and target limitations in the release evidence.
- [x] 4.4 Run formatting, Clippy with warnings denied, strict OpenSpec validation, artifact reproducibility, signature/corruption tests, and `git diff --check`; verify each gate exits successfully.
- [x] 4.5 Commit compiler documentation, run `./scripts/sync-website-content.sh --audit-date 2026-11-02`, inspect the companion site diff, run site content and Angular tests plus the production build, and commit the site separately; verify both repositories are clean and report both revisions.
- [x] 4.6 Keep status `partial` because hosted HTTPS registry interoperability, package yanking, browser package imports, aggregate/dynamic repeatable wrapper arguments, and the broader builder/validator contract are not fully implemented or independently verified; these limits are enumerated in the support matrix and generated status.
