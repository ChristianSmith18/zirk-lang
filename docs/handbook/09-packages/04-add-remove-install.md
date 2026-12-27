# Add, Remove, and Install

`zirk add` and `remove` modify manifest requirements; `zirk install` resolves and verifies them. Commands update the lockfile deterministically and explain conflicts, unavailable targets, permissions, and native requirements.

Review manifest and lockfile changes together.

```bash
zirk add example@^2.1                          # from the default registry
zirk add example@^2.1 --registry company       # from a configured registry
zirk add example --path ../example             # or --vendored vendor/example
zirk add example --git https://host/repo --rev v2
zirk add example@^2.1 --dev                    # a development dependency
zirk remove example                            # --dev for a development one
zirk install
```

`add` and `remove` edit `.zkinit` and `zirk.lock` together. The new dependency
graph is resolved first, with the same sources, registry trust, signatures,
digests and pins `install` uses. If anything fails, or the command is
interrupted, neither file changes. The rest of the manifest, comments and
layout included, stays as it was. A path is relative to the project directory.
A package already listed is not replaced: remove it first.

After the change the command names the capabilities the dependencies require
that they did not require before, and which packages ask. It grants nothing:
access is still asked for where it is used.

If the machine stops while the two files are being replaced, `.zkinit` keeps
its old content and `zirk install` rebuilds the lockfile.

`remove` drops from the lockfile the dependencies that are no longer reachable
and does not change other constraints. `install` follows the existing
manifest and lock state and verifies content; it does not perform an implicit
update.

CI is noninteractive and fails on missing lock entries, integrity mismatch, or
authority requiring approval.

---

**Previous:** [← Portable IR](03-portable-ir.md) · **Next:** [ Version Resolution](05-version-resolution.md)
