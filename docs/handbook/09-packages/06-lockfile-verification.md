# Lockfile Verification

The lockfile pins versions and hashes. Installation verifies fetched content and rejects substitution, corruption, or mismatched metadata with the affected package identified.

The lockfile is not a secret store and cannot authorize permissions absent from `.zkinit`.

Each node records exact version, source/registry identity, content integrity,
dependency edges, and relevant native/IR metadata. A signed registry node also
pins the raw `.zpkg` digest and signing-key ID. The consumer verifies signature,
trust scope, package identity/version, and lock binding before decoding API,
IR, or decorator provenance. Canonical serialization keeps diffs deterministic.
A project move does not rewrite dependency identity, but it invalidates the
separate location-bound permission approval.

Offline builds may use already verified cached bytes. A registry cache hit
revalidates the artifact signature and current trust binding as well as the
lock integrity and package structure. `zirk update` is the only ordinary
operation that changes selected versions; `build`, `check`, and `test` do not.

---

**Previous:** [← Version Resolution](05-version-resolution.md) · **Next:** [ Publishing](07-publishing.md)
