## Context

See `proposal.md` for motivation and `specs/` for the observable contract. The preceding `complete-decorator-coverage` work establishes the five-target pipeline, typed `.zpkg` artifacts, signed local/Git registry delivery, and scalar repeatable-wrapper materialization. Its support matrix still marks builder and validator coverage partial, aggregate repeatable arguments unsupported, browser package imports unavailable, and hosted HTTPS registry lifecycle behavior unverified. Implementation MUST begin only after that change's compiler and website release gates are closed, so this change builds on a stable artifact and API baseline.

The decorator execution model remains pure, deterministic, bounded compile-time evaluation. Runtime wrappers execute as ordinary checked Zirk code. Compile-time decorators gain no filesystem, network, process, clock, random, secret, or other host capabilities.

## Goals / Non-Goals

**Goals:**

- Publish a complete, finite, versioned catalog for approved additive builders and validators across the existing decorator targets.
- Materialize deterministic immutable aggregate configuration into repeated wrappers without retaining compile-time state or capturing runtime values.
- Resolve browser package imports from explicitly supplied verified `.zpkg` bytes while preserving a no-network, no-filesystem default.
- Make hosted HTTPS publish, resolve, trust verification, retry, and yanking behavior deterministic and testable.
- Keep support status evidence-based across native, interpreter, browser, CLI, package, documentation, and website outputs.
- Measure wrapper runtime cost, allocations, and sustained variadic behavior well enough to justify optimization claims and identify regressions.

**Non-Goals:**

- Adding decorator targets or runtime decorator reflection.
- Arbitrary source-string or AST injection, arbitrary generated method bodies, or unchecked signature mutation.
- Compile-time host effects or runtime-variable/closure capture in decorator arguments.
- Browser-originated registry requests, browser package caching, package extraction, or implicit artifact discovery.
- A production-registry rollout, credential provisioning for a real service, or accepting a registry based only on a local fixture.

## Decisions

### 1. Define one closed catalog before expanding implementation

Use a versioned operation table shared by the semantic checker, normative semantics, support matrix, and tests. It MUST list for each builder and validator its target kinds, accepted typed inputs, generated form, deterministic limits, and failure diagnostic. The catalog covers additive class members, methods copied from checked typed helpers, compatible contracts, detached immutable descriptors, ordered typed registries, and scalar validation constraints. Validation SHALL cover non-empty and length-bounded strings plus minimum/maximum constraints for the built-in numeric scalar types with defined ordering. Parameter validation applies to supported ordinary parameters on functions, concrete methods, initializers, and lambdas; variadic and bodyless targets remain explicit errors. No operation accepts source text or arbitrary AST/body values.

Alternatives considered: open-ended builders would appear more flexible but would enlarge the language contract and bypass predictable compatibility review; target-specific ad hoc behavior would make documentation and conformance difficult to maintain. A closed catalog gives complete coverage of its declared surface while keeping unsupported shapes fail-closed.

### 2. Treat aggregate wrapper arguments as detached constants

Reuse deterministic compile-time evaluation and cache fingerprints to construct immutable literal aggregates. Define recursive bounds for nesting, element count, and serialized bytes; include those values and the aggregate schema version in evaluator fuel and expansion budgets. Materialize each application into its own hygienic wrapper layer. Freeze map ordering and record field ordering before hashing or lowering. Do not retain helper closures, compiler handles, resource references, or runtime state.

Alternatives considered: runtime captures would require closure lifetime, ownership, and hidden per-call state semantics; arbitrary aggregates without bounds would undermine deterministic work limits. Both remain excluded.

### 3. Keep hosted registry transport in the native package manager

Extend the existing signed registry client with HTTPS origins, explicit per-registry trust and credentials, strict redirect policy, bounded requests/responses, and immutable staged publication. Verify package digest, detached signature, package identity, version, lock entry, and schemas before decoding, using the same verifier as local and Git registries. Implement yanking as registry metadata: it never mutates artifact bytes; new resolution excludes yanked versions; an existing verified lock remains reproducible with a warning.

Use an in-process deterministic HTTPS fixture with test-owned certificates, fake credentials, and fault injection for interruption, redirects, tampering, and retries. Tests MUST not contact a production registry. Alternatives considered: treating a registry as an arbitrary URL would make trust and credential forwarding ambiguous; deleting yanked packages would break locked reproducibility.

### 4. Pass browser package graphs explicitly as request inputs

Add an optional bounded package-input section to the versioned browser request. The caller supplies artifact bytes, the logical package identity, lock bindings, and the trust material needed to verify the complete dependency graph. Validate all entries and graph relationships before type checking begins; then reuse the authoritative package API/IR importer. Keep inputs in memory for the request lifetime and return their verified provenance. An omitted section preserves package-free v1 behavior. Browser requests never resolve URLs or write persistent caches.

Alternatives considered: fetching from a registry inside the browser would add network and credential policy to a developer-tooling package; extracting artifacts would add filesystem-like persistence. Explicit in-memory inputs make the trust boundary visible and auditable.

### 5. Make the matrix the release-status authority

For each operation and target, link parser/checker, native/interpreter, browser where applicable, package import, negative diagnostics, and demo evidence. Add a row only when the requirement applies; use `N/A` when it does not. Generated status stays `partial` whenever an applicable row lacks evidence or any intentionally excluded operation is still represented as required. Public docs and website status must be reviewed against this matrix after implementation.

### 6. Separate optimization proof from proxy metrics

Keep static IR allocation-site counts as compiler evidence, but add runtime allocator instrumentation or an equivalent validated allocation counter for measured execution. Use repeated steady-state samples, a plain-call baseline, wrapper variants, and high-volume variadic workloads. Investigate and fix the previously observed high-volume variadic `SIGBUS` before marking that behavior supported. Report executable size and compile/link cost separately from runtime cost; never infer measured allocation counts from static IR sites.

## Risks / Trade-offs

- [Risk] A broader catalog creates accidental surface expansion → Mitigation: version the closed operation table, test every input/target cell, and fail before staging on unknown operations.
- [Risk] Aggregate materialization increases compile-time and generated-code size → Mitigation: deterministic depth, element, byte, fuel, and expansion limits with group rollback.
- [Risk] HTTPS credentials could leak through redirects or diagnostics → Mitigation: origin-scoped providers, HTTPS-only trusted redirects, redaction sentinels, and no credentials in arguments or persistent artifacts.
- [Risk] Yank semantics can surprise locked consumers → Mitigation: preserve exact lock behavior with a visible warning and exclude yanked versions only from new resolution/update by default.
- [Risk] Browser artifact inputs can exhaust memory or present malicious metadata → Mitigation: cap total request bytes and artifact counts, verify digests/signatures/schema before decoding, reject cycles and inconsistent identities, and avoid persistent caches.
- [Risk] Allocation instrumentation changes benchmark behavior or produces noisy results → Mitigation: isolate measured allocator counters from timed samples, publish toolchain/host and repeated samples, and retain uninstrumented release timings alongside allocation counts.
- [Risk] A successful fixture test may be mistaken for public interoperability → Mitigation: report fixture protocol coverage separately from real hosted-service compatibility and retain `partial` until an independently authorized interoperability run has evidence.

## Migration Plan

1. Close `complete-decorator-coverage` and capture its compiler and website revisions as the baseline.
2. Add catalog and schema versioning with fail-closed behavior; existing scalar repeatable arguments and package-free browser requests retain their current behavior.
3. Add builders, aggregate materialization, HTTPS registry transport/yanking, and browser in-memory package inputs behind compatible additive APIs and explicit limits.
4. Run focused tests, all runnable decorator demos, full workspace and strict OpenSpec validation; compare generated public API fingerprints and artifact bytes across native/interpreter/browser where applicable, and capture allocation-instrumented plus sustained variadic performance evidence.
5. Update authoritative Zirk docs and status, review and synchronize the companion website, and keep status `partial` for any unsupported or unverified delivery row.

Rollback consists of disabling the new builder/aggregate/API entry points and HTTPS/browser package input operations while continuing to accept existing scalar wrapper arguments, local/Git `.zpkg` flows, and package-free browser requests. Lockfile fields and package artifact schemas remain versioned and readers continue to reject unknown schema versions safely.
