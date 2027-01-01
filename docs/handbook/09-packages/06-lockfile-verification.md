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

The hash of a dependency compiled from its sources starts with `sha256-v2:` and
covers its `.zkinit`, its `project.root`, and every `.zrk` file in its source roots. A
package can import only files that the hash covers. An earlier `zirk.lock`, whose
hashes of sources start with `sha256:`, is refused until `zirk install` rewrites
it; permissions for a project with such dependencies are then asked for again.

A source dependency (Git, path, or workspace) is compiled from its sources,
including a generator it provides. Precompiled files in its tree are ignored.
Only a package the package manager materialized from a `.zpkg` is built from
precompiled files, and every build checks those files, for direct and
transitive dependencies alike, against the artifact the lock entry names.

A `.zpkg` records the version and content of every dependency, direct and
indirect, that it was compiled against: the hash of that dependency's sources.
Installing and building refuse a graph that resolves another version or content
of one of them, naming both. A package without this record whose manifest has a
dependency that is not linked from a precompiled module has to be rebuilt.

Offline builds may use already verified cached bytes. A registry cache hit
revalidates the artifact signature and current trust binding as well as the
lock integrity and package structure. `zirk update` is the only ordinary
operation that changes selected versions; `build`, `check`, and `test` do not.

---

**Previous:** [← Version Resolution](05-version-resolution.md) · **Next:** [ Publishing](07-publishing.md)
