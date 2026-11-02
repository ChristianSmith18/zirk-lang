# Packages

Zirk's project model separates a package's stable logical name from its
registry, Git, local, or vendored source. `zirk.lock` records exact source and
integrity metadata. Applications and packages declare capability needs in the
same `requires` block; signed user consent remains outside the package and
lockfile and applies to exact resources at runtime.

Local/vendored graph traversal, logical imports, lock metadata validation,
local `.zpkg` v1 create/verify/import, and package-to-package linking with API
and ABI identity checks are implemented. Signed immutable package publication
and resolution are tested with local-directory and Git registries, including
trust-bound locks, pre-decode signature verification, and verified caches.
Hosted HTTPS registry interoperability, yanking, browser package imports, and
broader target-specific native package linking remain unverified or
unsupported; check the [feature status catalog](../../init/ZIRK_FEATURE_STATUS.md)
before relying on those cases.

---

**Previous:** [← Benchmarks](../08-testing/07-benchmarks.md) · **Next:** [Package Anatomy](01-package-anatomy.md)
