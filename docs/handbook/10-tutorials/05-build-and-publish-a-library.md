# Build and Publish a Library

Create `slug`, a library with one published pure function and no authority.

```text
project {
    name: "slug";
    version: "1.0.0";
    type: library;
    entry: "src/slug.zrk";
}
```

```zirk
// src/slug.zrk
share fn slugify(source: String): String {
    return re'[^a-z0-9]+'.replace(source.trim().to_lowercase(), "-");
}
```

Only `share`d API enters `public.api`; helpers remain private. If a later
version needs filesystem/network/process behavior, declare the narrow operation
under `requires`. The consuming application remains the only authority that can
grant it.

```bash
zirk format --check
zirk lint
zirk test
zirk package create --output slug.zpkg
zirk package verify slug.zpkg
zirk publish --registry default --key-id release-2026 --signing-key /secure/path/release.pk8
```

Configure the registry endpoint and trusted public key as described in
[Publishing](../09-packages/07-publishing.md) before running the last command.
`zirk prepare` is not an implemented command. Inspect the generated package:
manifest, `public.api`, portable IR, README, LICENSE, and documentation. It
must contain no secret, ambient path, undeclared generated file, or target
object presented as portable implementation. Current tested publication
transports include local-directory and Git registries, with HTTPS publication
and yank/unyank client behavior covered by loopback TLS fixtures. Independently
hosted HTTPS interoperability remains unverified.

Publish a new immutable semantic version; never replace bytes for an existing
version. Test source behavior plus a consumer fixture that imports only the
published API. See [Packages](../09-packages/README.md),
[Libraries](../03-projects/04-libraries.md), and
[Public API](../09-packages/02-public-api.md).

## Completion contract

- **Prerequisites:** modules, `share`, library `requires`, testing, and packages.
- **Expected success:** a verified immutable `.zpkg` with one documented public
  function and reproducible metadata.
- **Failure recovery:** package creation, verification, signing, trust, or
  registry rejection prevents the version from becoming visible. Conflicting
  bytes cannot replace an immutable version; interrupted staging is not
  resolvable.
- **Next:** wrap a target-specific [C library](06-call-a-c-library.md).

---

**Previous:** [← Build an HTTP Service](04-build-an-http-service.md) · **Next:** [ Call a C Library](06-call-a-c-library.md)
