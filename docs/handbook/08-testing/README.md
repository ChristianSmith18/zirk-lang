# Testing

Zirk separates unit, end-to-end, and benchmark workloads. Tests use ordinary public contracts, receive no private access, require explicit capabilities, and never enter release binaries.

Test files are ordinary typed Zirk modules with runner-discovered decorators.
`*.spec.zrk` owns unit tests, `test/*.e2e.zrk` end-to-end tests and
`*.bench.zrk` benchmarks. They are compiled only for `zirk test` and
`zirk bench`; application/library artifacts do not retain
test declarations or decorator metadata.

The complete API—decorators, assertions, fixtures, filtering, reports, and
benchmark contracts—is owned by [`std.testing`](../04-standard-library/15-std-testing.md).
This unit explains how to apply those contracts safely in projects.

---

**Previous:** [← Release Notes](../07-toolchain/19-release-notes.md) · **Next:** [Unit Tests →](01-unit-tests.md)
