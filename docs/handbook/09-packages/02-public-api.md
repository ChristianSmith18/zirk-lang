# Public API

The planned `public.api` artifact records published types, signatures,
contracts, traits, decorator contracts, decorator-generated public
declarations/descriptors, and documentation. Compatibility analysis compares
these typed contracts rather than linker names or source layout; erased
applications are not runtime API. The current inspectable source-package
summary includes generated public class fields and methods in a deterministic
fingerprint, extracts adjacent `///` documentation, and records generated
declaration-to-application origin chains. It does not yet model the full typed
compatibility contract.

Source packages are loaded and expanded together by the compiler frontend, so
a client that compiles package source can resolve generated public members.
That does not replace complete typed API emission, compatibility analysis, or
provenance metadata in a published artifact; those remain pending until
reproducible `.zpkg` publication is delivered. Source lock integrity still
rejects a package whose source changes without a lock refresh.

Permission and error behavior are part of the public promise even when not encoded by one function type.

Compatibility analysis distinguishes additive, source-breaking, behavior-
breaking, and authority-widening changes. Removing or narrowing a shared
declaration, changing generic variance/constraints, widening `throws`, changing
resource responsibility, or adding a required permission can require a major
version even if a native symbol happens to retain the same spelling.

Generated public declarations carry decorator provenance and are compared like
handwritten API. Private layout, optimizer choices, and mangled symbols are not
public contracts. `zirk prepare` produces a reviewable API diff before package
publication.

---

**Previous:** [← Package Anatomy](01-package-anatomy.md) · **Next:** [ Portable IR](03-portable-ir.md)
