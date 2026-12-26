## Context

See `proposal.md` for motivation. The current decorator implementation is deliberately compile-time-only and limited to five typed targets. The semantic document identifies the remaining builder and validator gaps; feature status also records partial browser coverage and unavailable remote registry publication. Existing `.zpkg` artifacts are deterministic and locally verified, so registry transport must preserve their current bytes and integrity root.

## Goals / Non-Goals

**Goals:**

- Finish typed declaration builders and scalar validation within an explicit bounded operation catalog.
- Establish one maintained capability matrix that drives native, interpreter, browser, diagnostics, and package-import expectations.
- Publish and resolve signed immutable `.zpkg` versions without making network, credentials, or signing material available to decorators.

**Non-Goals:**

- Raw source injection, arbitrary AST mutation, or untyped code generation.
- New decorator target kinds, runtime decorator objects, or reflection over erased applications.
- Ambient compile-time effects or permission grants for decorator execution.
- Mutable package releases, unsigned registry publication, or registry access during compilation-time expansion.

## Decisions

### Keep generation typed and bounded

Extend the existing descriptor/builder model with typed method signatures and bodies and a declarative validation constraint set. Do not expose parser AST types or source strings. Each accepted descriptor is converted into ordinary compiler input with origin metadata before semantic analysis. Alternatives considered: unrestricted syntax trees (rejected because they weaken hygiene and safety boundaries) and keeping only fields/contracts (rejected because it leaves the documented class/function/method augmentation surface incomplete).

### Drive parity from a capability matrix

Add a checked-in matrix keyed by target, phase, wrapper form, parameter context, compiler path, and package-import behavior. Tests and status documentation use this same matrix so a feature cannot be called fully supported based on one backend alone. Explicitly unsupported combinations retain stable diagnostics. Alternatives considered: maintaining independent test lists (rejected because they drift) and requiring every host backend to support every form immediately (rejected in favor of explicit target capability rows with a completion gate).

### Sign a stable artifact envelope

Keep `.zpkg` payload bytes and their content digest deterministic. Store signing metadata in a detached, versioned signature envelope containing the artifact digest, package identity/version, signing-key identifier, and Ed25519 signature. A registry trust configuration binds logical registries to trusted public keys. Lock entries pin both artifact digest and signing-key identity. Alternatives considered: embedding signatures in the hashed archive (rejected because signatures would change artifact identity) and trusting registry TLS alone (rejected because it does not provide artifact-level provenance).

### Isolate publishing from compiler execution

Implement `zirk publish` as a package-management command that validates the local artifact, reads signing material from an explicit OS/CI credential source, signs and uploads atomically. `zirk install`/resolution verifies the detached signature and lock digest before parsing API or IR. The compiler's decorator evaluator remains offline and cannot read registry or signing credentials. Failed uploads use a staged, non-resolvable state until the registry atomically commits the immutable version.

### Preserve compatibility and explicit exclusions

No syntax change is required for existing decorators. Existing local `.zpkg` artifacts remain usable; registry-specific lock fields are additive and versioned. The canonical documentation will classify unsupported generation shapes and backend rows as deferred or excluded instead of implying universal support.

## Risks / Trade-offs

- [Risk] Typed method bodies and validation constraints enlarge the public compile-time API → Mitigation: version the API, keep descriptors closed and typed, enforce expansion budgets, and test malformed descriptors before AST mutation.
- [Risk] Browser execution cannot match every native operation → Mitigation: publish exact capability rows and reject unsupported cases with stable diagnostics until parity is delivered.
- [Risk] Registry trust or key rotation can lock out consumers → Mitigation: pin key identifiers in locks, support overlapping trusted keys during rotation, and require explicit lock update for identity changes.
- [Risk] Registry upload interruption could expose a partial version → Mitigation: stage uploads outside the resolvable namespace and commit atomically only after digest/signature verification.
- [Risk] External transport tests may be flaky → Mitigation: use a deterministic local registry fixture for required tests and separately report any real-service interoperability checks.

## Migration Plan

1. Add versioned schema/API declarations and the conformance matrix while preserving existing local package behavior.
2. Implement typed builder and validation extensions behind normal compiler checks; retain existing syntax and diagnostics.
3. Add detached signature envelopes, registry configuration, lock data, and local test-registry support.
4. Enable publish/resolve commands only after tamper, interruption, key-rotation, and lock reproducibility cases pass.
5. Update feature status, limitations, normative docs, demos, and the companion website from the reviewed evidence matrix.

Rollback disables registry commands and new builder operations by capability/version gate; previously valid local `.zpkg` resolution and existing decorator syntax remain available.
