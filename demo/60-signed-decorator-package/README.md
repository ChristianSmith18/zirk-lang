# Signed Decorated Package Demo

This demo publishes a package whose public API includes a decorator-generated
field, then installs and runs a consumer from the signed `.zpkg` artifact after
removing the producer's source directory. The registry is a temporary local
directory; the script creates an ephemeral Ed25519 key and trust policy and
deletes the entire temporary workspace when it exits.

Prerequisites: Rust/Cargo and Python 3. The demo's key helper uses the same
Ed25519/PKCS#8 provider as the CLI. Build the compiler from the repository root
and run:

```sh
cargo build -p zirk-cli
./demo/60-signed-decorator-package/run.sh
```

Expected consumer output:

```text
generated id: 0
answer: 42
```

The script validates the source-free producer/consumer path for the local
directory registry transport. Bare Git publication/resolution is covered by
the focused `registry_delivery` integration test. Hosted HTTPS interoperability
and yanking are not demonstrated or claimed.

The same flow runs from an empty home, with a changed artifact refused, in
`cargo test -p zirk-cli --test demo_signed_package`.
