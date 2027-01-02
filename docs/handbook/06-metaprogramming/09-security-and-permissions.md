# Security and capability requirements

Decorator expansion is a build-time supply-chain boundary. The current bounded
executor has no filesystem, environment, network, process, clock, randomness,
FFI, unsafe, or concurrency operations. `.zkinit` has one finite `requires`
list and no `during: build` or `compile_permissions` grant. A capability
declaration is not consent to perform a host operation.

Generated output returns through normal semantic validation. Project builds
store validated compile-time events in `.zirk/cache/decorators` under
versioned fingerprints. Writes are delayed until final semantic validation;
failures and cancelled editor snapshots never publish entries. Corrupt,
oversized, stale-schema, and wrong-project entries trigger recomputation.
Entries are written to temporary files and renamed into place; platforms that
cannot replace an existing file with rename may briefly expose a cache miss,
never partial JSON. Ordinary semantic validation runs after each cache hit.

What `program` blocks wrote is kept there too. Every entry is authenticated with
a secret of the user, which is in `~/.local/share/zirk/expansions` and never in
the project. An entry that came with a project from somewhere else, or that
something changed, is not used.

Decorator code cannot read environment values, secret stores, files, or other
host state. The cache key contains only fingerprints of observed compiler
inputs; project authors must not supply secret material as source-authored
decorator arguments or generated values.

If a future compiler service adds a protected build-time effect, its operation
boundary and consent contract must be specified before exposing it.

---

**Previous:** [← Generated Diagnostics](08-generated-diagnostics.md) · **Next:** [Writing Code For The Program](10-writing-code.md)
