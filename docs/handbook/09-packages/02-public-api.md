# Public API

The `.zpkg` v1 `public.api.json` entry records the package's typed public
declarations, module re-exports and per-module imports, generic parameters and
constraints, signatures, errors, capability requirements, fields, methods,
constructors, generated members, and documentation. Its deterministic API
fingerprint covers declarations and public module shape while decorator
provenance remains separate metadata. Erased applications are not runtime API.

A program creates the objects of a package itself, so the entry describes each
shared class completely, with its private members and the unshared types they
lead to. Those are marked as private: a program cannot name them, and their
values and bodies stay in the package. When a program is built, every class,
enum, contract, and function it takes from a package is compared with the code
of that package. A difference stops the build, and the package has to be built
again. A package made with an earlier format also has to be built again.

Source packages are loaded and expanded together by the compiler frontend, so
a client that compiles package source can resolve generated public members.
Local `.zpkg` creation, integrity verification, and locked artifact imports
also carry the typed API and decorator-origin graph. Signed immutable
publication and artifact imports are tested with local-directory, Git, and
loopback HTTPS fixtures; independently hosted HTTPS interoperability and
automated API-diff review remain separate lifecycle work. Source lock integrity still rejects a package whose
source changes without a lock refresh.

Permission and error behavior are part of the public promise even when not encoded by one function type.

Compatibility analysis distinguishes additive, source-breaking, behavior-
breaking, and authority-widening changes. Removing or narrowing a shared
declaration, changing generic variance/constraints, widening `throws`, changing
resource responsibility, or adding a required permission can require a major
version even if a native symbol happens to retain the same spelling.

Generated public declarations carry decorator provenance and are compared like
handwritten API. Private members, optimizer choices, and mangled symbols are not
public contracts. The `zirk prepare` audit command is not yet implemented.

---

**Previous:** [← Package Anatomy](01-package-anatomy.md) · **Next:** [ Portable IR](03-portable-ir.md)
