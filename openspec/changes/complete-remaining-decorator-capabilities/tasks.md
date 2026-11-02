## 1. Contract and conformance baseline

- [ ] 1.1 Confirm `complete-decorator-coverage` compiler and website release gates are closed; record both revisions and verify the support matrix, generated feature status, `.zpkg` schema, registry configuration, and browser API versions used as this change's baseline.
- [ ] 1.2 Publish a versioned builder/validator catalog listing every operation, target, accepted type/value shape, generated form, limits, and diagnostic; verify every catalog row maps to at least one positive and one applicable negative fixture.
- [ ] 1.3 Add a cross-target conformance table for builder, validator, aggregate-wrapper, HTTPS registry, yanking, and browser package-import behavior; verify every applicable cell links to a test, demo, or explicit unsupported diagnostic.
- [ ] 1.4 Define stable diagnostics and compatibility behavior for unknown catalog/API/schema versions; verify old scalar wrapper calls, local/Git package flows, and package-free browser requests retain their current contract.

## 2. Complete typed builders and validators

- [ ] 2.1 Extend class member descriptors to express the approved typed name, type, visibility, mutability, storage, and supported initialization forms; verify invalid combinations and duplicate names fail before AST/program mutation.
- [ ] 2.2 Complete additive method generation using checked helper declarations and the full approved callable contract; verify generics, constraints, labels, defaults, variadics, errors, visibility, docs, collisions, and provenance or reject each unsupported shape explicitly.
- [ ] 2.3 Complete compatible contract and immutable descriptor/registry builders with deterministic ordering and schema validation; verify mixed value types, invalid names, incompatible conformance, and collisions roll back the full decorator group.
- [ ] 2.4 Implement the closed string validation catalog for non-empty, minimum-length, and maximum-length constraints on applicable stored attributes; verify constructor and assignment paths enforce the same generated checked rule.
- [ ] 2.5 Implement minimum/maximum validation for each built-in numeric scalar type with defined ordering on ordinary function, concrete-method, initializer, and lambda parameters; verify bounds, overflow/edge values, and unsupported variadic/bodyless/type combinations.
- [ ] 2.6 Verify all generated builders and validators re-enter ordinary semantic, effect, permission, ownership, resource, concurrency, and safety analysis; verify invalid generated code reports both the semantic error and its decorator-origin chain.
- [ ] 2.7 Add complete native/interpreter/browser fixtures and demos for every supported builder/validator operation; verify identical generated public API fingerprints, values, validation failures, and stable unsupported-target diagnostics.

## 3. Bounded aggregate arguments for repeatable wrappers

- [ ] 3.1 Define the recursive immutable argument schema and versioned canonical encoding for supported scalars, lists, maps, and typed records; verify deterministic bytes and hashes across checkout roots and map insertion orders.
- [ ] 3.2 Implement pure compile-time evaluation of bounded aggregate arguments and account for nesting, element count, encoded bytes, and evaluator fuel; verify each limit fails deterministically at the originating application.
- [ ] 3.3 Materialize each aggregate application into its own hygienic wrapper layer with stable field/index access and source-order composition; verify nested scope shadowing, named/default arguments, maps, lists, records, and distinct values per layer.
- [ ] 3.4 Reject runtime variables, closures, callable handles, resources, capabilities, hidden effects, and nondeterministic values before staging; verify a rejected later application commits no earlier layer from the same group.
- [ ] 3.5 Extend cache fingerprints and invalidation to include aggregate schema, canonical bytes, helper dependencies, and all deterministic limits; verify warm builds reuse validated results and changed aggregates invalidate only affected targets.
- [ ] 3.6 Add runnable repeated-wrapper demos plus native/interpreter/browser parity cases for valid nested aggregates and every unsupported category; verify exact order, result, diagnostic, and no compile-time metadata at runtime.
- [ ] 3.7 Add validated runtime allocation instrumentation and separate timing/allocation runs for plain, single, repeated, generic, and variadic wrappers; verify the report distinguishes runtime counts from static IR sites and records host, toolchain, workload, executable size, and compile/link cost.
- [ ] 3.8 Reproduce the previously observed high-volume variadic `SIGBUS`, isolate its cause, and fix it or define a documented hard limit with a deterministic diagnostic; verify sustained native/interpreter workloads complete within that limit and produce identical results.

## 4. Hosted HTTPS registry delivery and yanking

- [ ] 4.1 Specify the versioned HTTPS registry request/response contract, trust-root configuration, credential-provider boundary, redirect rules, request limits, and stable errors; verify golden request/response fixtures and backward-compatible local/Git registry configuration.
- [ ] 4.2 Implement bounded HTTPS resolution with origin-scoped credentials, strict HTTPS redirects, timeout/cancellation handling, and secret redaction; verify fake credential sentinels never appear in argv, logs, diagnostics, cache, or artifact bytes.
- [ ] 4.3 Implement staged immutable publication with signature/digest validation and idempotent retries; verify interrupted uploads never become resolvable, duplicate versions cannot replace bytes, and a retry commits only the same artifact.
- [ ] 4.4 Verify HTTPS downloads against lock identity, version, digest, trusted key, signature, and schema before decoding; verify tampering, wrong identity, stale lock, unknown schema, untrusted key, and oversized responses fail closed.
- [ ] 4.5 Implement authorized idempotent yank/unyank metadata without changing artifact bytes; verify new resolution excludes yanked versions, existing verified locks remain reproducible with a warning, and no-compatible-version errors list actionable choices.
- [ ] 4.6 Build a deterministic local HTTPS registry fixture with test-owned certificates and fault injection; verify publish, install, update, redirects, retry, interruption, yanking, key rotation, offline cache, and secret redaction without contacting external services.
- [ ] 4.7 Add an explicitly authorized interoperability check against at least one hosted HTTPS registry implementation if available; record protocol/version, trust setup, signed artifact identity, and exact results, otherwise retain hosted interoperability as `partial` with the fixture boundary stated.

## 5. Browser imports from verified `.zpkg` inputs

- [ ] 5.1 Extend the browser request contract with an optional bounded in-memory package graph containing artifact bytes, logical identities, lock bindings, and trust inputs; verify generated TypeScript declarations and package-free v1 request/response compatibility.
- [ ] 5.2 Reuse package verification and import logic in WASM without filesystem, network, extraction, or persistent cache access; verify native and browser results agree for API, IR, provenance, identity, and generated decorator declarations.
- [ ] 5.3 Enforce request-wide byte/count limits and reject cycles, missing transitive artifacts, identity/version mismatch, bad signature/digest, invalid provenance links, and unknown schemas before frontend import; verify each case has a stable bounded diagnostic and no partial result.
- [ ] 5.4 Add browser `check` and `run` fixtures for source-free `.zpkg` clients including generated members, generic specialization, transitive package calls, and imported-origin diagnostics; verify exact output and provenance with zero network or storage calls.
- [ ] 5.5 Update browser capability manifest and API docs to describe caller-supplied verified package inputs and explicit exclusions; verify package-free consumers and worker initialization remain unchanged.

## 6. Documentation, demos, and release gate

- [ ] 6.1 Update normative decorator semantics, package/registry and browser compiler specs, handbooks, tutorials, CLI reference, support matrix, current limitations, feature status, and roadmap from implementation evidence; verify no document claims an unsupported catalog row or unverified hosted interoperability.
- [ ] 6.2 Add end-to-end demos for a typed generated API, each validator family, nested repeated-wrapper configuration, signed HTTPS producer/consumer flow, yank/update behavior, and browser artifact imports; verify all demos state their required fixture or trust inputs and run as documented.
- [ ] 6.3 Run focused parser/sema/decorator/native/interpreter/browser/package/registry tests and the full workspace suite; record counts, ignored tests, fixture-vs-hosted evidence, and remaining support limits in release evidence.
- [ ] 6.4 Run formatting, Clippy with warnings denied, reproducible artifact checks, signature/corruption and registry-fault suites, browser size/dependency audit, strict OpenSpec validation, and `git diff --check`; verify every gate exits successfully.
- [ ] 6.5 Keep generated decorator status `partial` until every required matrix cell has linked passing evidence and hosted HTTPS interoperability has been independently verified; verify the generated status explains every remaining limitation.
- [ ] 6.6 Commit the compiler/docs changes, review the website-owned status catalog, run `./scripts/sync-website-content.sh --audit-date YYYY-MM-DD` with a reviewed date, inspect and validate the companion website tests/build, and commit the website separately; verify and report both clean revisions.
