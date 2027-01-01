# Publishing

`zirk publish` validates the current package project, creates and verifies its
`.zpkg` v1 payload, signs the exact artifact bytes, and publishes an immutable
version to the configured registry. Local-directory and Git transports are
implemented. HTTPS v1 publish/install and yank/unyank are covered by deterministic
loopback TLS fixtures; interoperability with an independently hosted registry
remains unverified. `zirk prepare` is not currently an
available CLI command.

Configure an endpoint in `~/.config/zirk/registries.conf`:

```text
default = "/absolute/path/to/package-registry"
```

Add a matching trust policy to `~/.config/zirk/registry-trust.json`:

```json
{
  "schema_version": 1,
  "registries": {
    "default": {
      "identity": "file:///absolute/path/to/package-registry",
      "endpoint": "/absolute/path/to/package-registry",
      "trusted_keys": [
        {
          "key_id": "release-2026",
          "public_key": "BASE64_ED25519_PUBLIC_KEY",
          "package_prefixes": ["acme."],
          "valid_from_unix": 0,
          "expires_at_unix": null,
          "revoked_at_unix": null
        }
      ]
    }
  }
}
```

The registry identity must equal the normalized endpoint. Keep private signing
keys outside the project in an owner-only Ed25519 PKCS#8 file, then publish
with:

```sh
zirk publish --registry default --key-id release-2026 --signing-key /secure/path/release.pk8
zirk yank --registry default acme.widget@1.2.3
zirk unyank --registry default acme.widget@1.2.3
```

Each entry of `package_prefixes` ends at a name segment: `acme.` covers
`acme.widget`, and `acme` also covers the package `acme` itself, but neither
covers `acmecorp.widget` or `acme-tools`.

The private key path is explicit; private bytes are never accepted as an
argument or written into the package, lockfile, cache, or CLI output. Registry
records bind package identity/version and the raw artifact digest to the
detached signature. Same-digest retries are idempotent, conflicting bytes for
an immutable version are rejected, and staged uploads are not resolvable before
finalization. Consumers require a matching trust policy; `zirk update` is
required to refresh a lock after a registry/key binding changes.

## Move a dependency from a local artifact to a registry

Keep the import unchanged and change only the dependency source. For example,
replace:

```text
dependencies {
    acme.widget: { from: "path:../widget.zpkg"; version: "^1.0"; }
}
```

with:

```text
dependencies {
    acme.widget: { from: "registry:default"; version: "^1.0"; }
}
```

Configure `default` and its trusted key first, then run `zirk update` and
review `zirk.lock`. The logical import path and package API do not change.
Normal `install`, `check`, and `build` keep the pinned version, registry
identity, digest, and signing-key ID.

## Dependencies named by a path

An artifact carries only the package's own files. `zirk package create` and
`zirk publish` warn about each dependency the package names by a path:

- a `.zpkg` path works for a consumer whose own manifest declares that
  package with the same `from`;
- a directory path cannot be resolved from the artifact, so `zirk install`
  refuses the artifact. Name a `.zpkg` instead, or publish the dependency and
  declare it from a registry or Git.

---

**Previous:** [← Lockfile Verification](06-lockfile-verification.md) · **Next:** [ Native Dependencies](08-native-dependencies.md)


Yank state changes registry metadata and does not alter the signed artifact.
New resolution excludes a yanked version; an existing verified lock can still
materialize its exact artifact with a warning. These client semantics are
covered by the local TLS registry fixture and do not establish hosted-service
interoperability.
