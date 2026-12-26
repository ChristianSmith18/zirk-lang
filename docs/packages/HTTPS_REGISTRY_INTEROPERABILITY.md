# HTTPS Registry Interoperability Status

## Protocol and fixture evidence

The Zirk client implements the version 1 protocol in
[`HTTPS_REGISTRY_PROTOCOL_V1.md`](HTTPS_REGISTRY_PROTOCOL_V1.md). Deterministic
loopback TLS fixtures use the repository-owned test certificate
`crates/zirk-runtime/testdata/tls-loopback-{root,cert,key}.der`. Focused tests
exercise signed publication and resolution, immutable staged uploads, retries,
same-origin redirects, rejected state-changing redirects, yank/unyank, lock
bindings, cancellation, offline verified-cache reuse, key lifecycle, and
credential redaction. These results establish client behavior against the
version 1 fixture; they do not establish interoperability with an independently
operated registry.

## Hosted interoperability

Status: **partial; not verified**.

This repository contains a client and protocol contract, but no hosted registry
service implementation or deployment endpoint is configured in the project or
its automated test fixtures. No hosted publication, credential exchange, or
artifact resolution was attempted. The available evidence is limited to the
test-owned HTTPS server and the local-directory/bare-Git registry fixtures.

Closing this status requires an owner-approved hosted endpoint and test
credentials, a trust entry for that service, and a recorded signed artifact
identity plus exact publish/resolve results. Until then, package delivery and
decorator release status must remain **partial** for hosted HTTPS
interoperability.
