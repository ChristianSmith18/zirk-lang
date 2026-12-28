# Version Resolution

Resolution selects one compatible graph from declared constraints, package metadata, target requirements, and existing lock state. Failure reports the constraint chain rather than guessing or silently downgrading.

`zirk update` explicitly recalculates locked versions; ordinary locked builds do not.

Resolution is deterministic for the same registry snapshot, constraints,
target, feature/configuration inputs, and existing lock state. It rejects
dependency cycles that cannot be represented safely, incompatible native
targets, withdrawn/integrity-conflicting releases, and requester permission
requirements the application cannot grant.

For signed registry dependencies, the lock also binds normalized registry
identity, `.zpkg` artifact digest, and signing-key ID. Registry identity and
key scope are checked against current trust configuration before a cached or
downloaded artifact is decoded. A trust change requires explicit `zirk update`;
ordinary locked builds do not silently change the binding.

Conflict diagnostics show each path and constraint. The solver never resolves
failure by selecting an unrequested prerelease, weakening integrity, dropping a
dependency requirement, or silently granting authority.

Every request for a package in one graph must name the same thing. Two
importers that ask for different Git revisions conflict, and the error names
both of them and both revisions; a branch, a tag and a commit that name one
commit are the same request. Path and vendored requests must name the same
directory or file, registry requests must use the same registry and accept the
selected version, and an `integrity` value any importer declares must match.

---

**Previous:** [← Add, Remove, and Install](04-add-remove-install.md) · **Next:** [ Lockfile Verification](06-lockfile-verification.md)
