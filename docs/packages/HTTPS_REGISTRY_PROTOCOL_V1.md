# HTTPS registry protocol v1

This document defines the native package manager's HTTPS transport contract.
It is additive to the existing local-directory and bare-Git registry sources.
The canonical registry identity is the normalized configured HTTPS base URL;
credentials, query strings, and fragments are forbidden in that URL. The
existing `registry-trust.json` schema remains v1 and continues to bind the
identity, endpoint, trusted Ed25519 keys, package prefixes, and key lifetime.

## Routes

All paths are relative to the configured base URL. Package names are encoded
as one UTF-8 path segment using percent encoding; version strings are encoded
the same way. The client never follows a URL supplied by registry metadata.

| Method and path | Purpose | Success body |
| --- | --- | --- |
| `GET /v1/packages/{package}/versions` | List immutable release metadata | `RegistryIndexV1` JSON |
| `GET /v1/packages/{package}/{version}` | Read release metadata | `RegistryReleaseV1` JSON |
| `GET /v1/packages/{package}/{version}/artifact` | Download exact artifact bytes | `.zpkg` bytes |
| `POST /v1/packages/{package}/{version}/publication` | Begin or resume immutable publication | `RegistryUploadV1` JSON |
| `PUT /v1/uploads/{upload_id}/artifact` | Upload the complete artifact body | Empty `204` |
| `POST /v1/uploads/{upload_id}/commit` | Verify and atomically expose the release | `RegistryReleaseV1` JSON |
| `PUT /v1/packages/{package}/{version}/yank` | Set yank state | Release metadata JSON |

Metadata requests and responses use `application/json`, UTF-8, and
`schema_version: 1`. Unknown fields and schema versions fail closed. The
artifact route is fixed under the configured registry base and returns the
exact bytes whose digest appears in the signed envelope. A server response
cannot provide an arbitrary download URL.

Successful index/release and commit/yank responses use HTTP 200, a newly
created upload reservation uses 201, an exact already-committed publication
uses 200 with `already_committed: true`, and an accepted artifact upload uses
204. Request-size, auth, version-conflict, missing-version, and transient
server errors use HTTP 413, 401, 409, 404, and 503 respectively; all include
the stable v1 error envelope. The index is bounded to 1 MiB, sorted by semantic
version, and contains unique release versions.

### Release metadata

```json
{
  "schema_version": 1,
  "signature": {
    "schema_version": 1,
    "registry_identity": "https://packages.example.test/zirk",
    "package": "acme.models",
    "version": "1.2.3",
    "artifact_digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
    "signing_key_id": "release-2026",
    "signature": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=="
  },
  "artifact_size": 4096,
  "yanked": false
}
```

The signature authenticates registry identity, logical package name, version,
artifact digest, and signing-key ID. The client additionally checks the size
against the downloaded body and the configured limits before decoding `.zpkg`.
Yank state is registry metadata protected by the authenticated HTTPS channel;
it never changes the signed artifact bytes.

### Publication and yank requests

`RegistryPublishRequestV1` carries the detached signature envelope, expected
byte size, and a client-generated 256-bit idempotency key. The begin route
reserves the package/version or reports the same already committed digest; it
does not make an incomplete artifact resolvable. The client uploads bytes to
the fixed upload route and commits only after the server verifies exact size,
SHA-256 digest, and signature. Repeating a request with the same key and exact
artifact is idempotent. A different digest for an immutable package/version
returns `version_conflict`.

The yank route accepts `{"schema_version":1,"yanked":true}` or `false`.
It requires registry publisher authorization and changes metadata only. Repeating
the same state succeeds idempotently; an unauthorized change returns
`forbidden`.

### Errors

Errors use this stable envelope, without server-provided message text:

```json
{"schema_version":1,"error":{"code":"temporarily_unavailable","retryable":true}}
```

The v1 codes are `not_found`, `version_conflict`, `yanked`, `unauthorized`,
`forbidden`, `invalid_request`, `unsupported_schema`, `too_large`,
`rate_limited`, `temporarily_unavailable`, and `upload_expired`. Clients use
the code, HTTP status, and `retryable` bit; they do not include arbitrary
response text in diagnostics.

## Trust, credentials, redirects, and bounds

- HTTPS is mandatory. TLS uses platform trust roots by default. A configured
  registry may instead use the single PEM trust anchor at
  `~/.config/zirk/registry-tls-roots/<registry-name>.pem`; this replaces the
  platform root set for that registry. Certificate-chain and hostname
  validation remain enabled. The PEM is limited to 1 MiB and malformed files
  fail closed. The normalized base URL pins registry identity.
- Credentials come from an explicit OS keychain or CI credential-provider
  interface selected by registry name in
  `~/.config/zirk/registry-credentials.json`. A provider can read one named CI
  environment variable or run an absolute credential-helper executable using
  only the non-secret arguments `get <registry-name> <registry-identity>`; its
  bearer value is read from stdout. The CLI does not accept credential values
  in argv or endpoint URLs and never writes them to lockfiles, caches,
  diagnostics, or artifacts. Provider stderr is discarded and failures are
  reported without provider output.
- Redirects are disabled by default. A registry may redirect a GET only to the
  same HTTPS origin and within its configured base path. Authorization headers
  are stripped before any redirect and are never forwarded to another origin.
  Publication and yank requests are not redirected.
- JSON metadata is limited to 1 MiB; `.zpkg` artifacts are limited to 256 MiB.
  Uploads and downloads have a 15-second connect timeout and 120-second total
  timeout. Clients retry at most three times, with bounded backoff, only for
  idempotent GETs and publication steps carrying the same idempotency key.
  The total deadline stops retries and incomplete downloads are discarded
  before cache materialization. The synchronous CLI currently has no separate
  user-triggered cancellation token for an in-flight socket operation.
- Local-directory and Git registry configuration, lock identity, signature
  envelope v1, and package artifact v1 remain valid and unchanged.

The code-level request/response structs and their golden serialization tests
are in `crates/zirk-cli/src/registry.rs`. See
[`HTTPS_REGISTRY_INTEROPERABILITY.md`](HTTPS_REGISTRY_INTEROPERABILITY.md) for
the fixture evidence and the current hosted interoperability boundary.
