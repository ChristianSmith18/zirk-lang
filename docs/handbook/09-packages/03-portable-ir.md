# Portable IR

Portable typed IR preserves generic specialization, safety checks, devirtualization, escape analysis, vectorization, and debug metadata without selecting a machine target.

The final build compiles package IR with application, stdlib, and runtime for one aligned target and ABI. IR version compatibility is checked before code generation.

Portable does not mean trustworthy. The consumer verifies package integrity,
parses the versioned format defensively, validates typed IR invariants, and
re-runs target/safety checks before optimization. Unknown features or versions
produce a package diagnostic rather than falling back to an older meaning.

Generic specialization and target layout happen in the consuming build. A
package may also declare native artifacts, but those are separate target-
specific inputs and never masquerade as portable IR.

## Union type compatibility

Portable union metadata has a versioned schema and a canonical ABI fingerprint
for each exported union layout. The fingerprint represents the normalized
logical alternatives; it excludes source order, alias spelling, compiler-local
intern IDs, target triple, and physical field offsets. A decoder rejects an
unsupported package or IR schema, and an importer rejects a missing or
mismatched union fingerprint with a rebuild instruction.

The union metadata encoder, decoder, and compatibility validator are tested in
the IR crate. A local package build writes its exported union metadata to
`build/union-package-metadata.zku`. A consuming project validates that sidecar
against the imported union layouts before object emission; stale metadata
requires rebuilding the package. If the sidecar is absent, the source-only
dependency path validates the layouts from the verified compilation graph.
The local `.zpkg` v1 artifact serializes the verified package IR in a bounded,
versioned envelope. The envelope records public API symbols, their portable IR
symbols, and ABI fingerprints; the reader checks each record against the
verified function before linking. Concrete package implementations are compiled
from that IR object alongside the client object, after the source checkout has
been removed.

When a package imports another local `.zpkg`, its IR envelope also records the
dependency's logical name, exact version, typed API fingerprint, and exported
ABI records. Package creation rewrites imported calls to the dependency's
stable package symbols. The consuming application declares the local artifact
dependencies in its own manifest; compilation checks the recorded API and ABI
identities before emitting any object, then links each portable package once.
This supports source-free package-to-package calls without embedding dependency
source. Signed local-directory and Git registry artifacts are verified before
the `.zpkg` payload is decoded; the detached envelope does not alter v1 payload
bytes. Hosted HTTPS registry interoperability remains unverified.

Generic declarations that have no concrete specialization in the package are
carried as structured AST templates inside the IR envelope, with spans tied to
the source-map identities. The artifact contains no original `.zrk` text or
source files. On import, the compiler validates the template shape, checks the
declaration in the client's type context, and emits only the requested
specialization. This keeps unused generic implementations available without
rerunning package decorators. The AST-backed template representation is a v1
format detail; it is not a promise that every generic specialization already
exists as a concrete function in the portable module.

---

**Previous:** [← Public API](02-public-api.md) · **Next:** [ Add, Remove, and Install](04-add-remove-install.md)
