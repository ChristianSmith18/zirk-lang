# Decorator and package delivery demos

These commands use the checked-in Zirk fixtures and test-owned signing/TLS
fixtures. They never publish to an external registry and need no production
credentials.

From the repository root:

```sh
cargo build -p zirk-cli
./target/debug/zirk run demo/59-decoradores-generacion-completa.zrk
./target/debug/zirk run demo/51-decorador-atributo.zrk
./target/debug/zirk run demo/fixtures/54-parametro-numerico-matriz.zrk
./target/debug/zirk run demo/58-decoradores-repetibles-todas-las-capas.zrk
./target/debug/zirk run demo/fixtures/56-runtime-wrapper-nested-aggregate.zrk
./demo/60-signed-decorator-package/run.sh
cargo test -p zirk-cli --lib https_publication_retries_the_same_idempotent_request_and_commits_exact_bytes
cargo test -p zirk-cli --lib https_yank_and_unyank_are_authorized_idempotent_and_preserve_signed_artifact
cargo test -p zirk-browser --test package_import
```

The typed API example generates a field, method, contract conformance, and
static descriptor. The attribute example exercises the string validator
family; the numeric matrix exercises all supported built-in numeric families
on functions, methods, initializers, and lambdas. The repeated-wrapper examples
show source-ordered layers and nested immutable aggregate arguments.

The signed producer/consumer demo creates an ephemeral key, local registry,
trust policy, and package; it removes producer source before installing and
running the consumer. The HTTPS lifecycle tests use an in-process loopback TLS
server with test-owned certificates and injected retry/yank behavior. The
browser import test constructs signed `.zpkg` inputs and passes their verified
bytes and trust bindings in memory; it does not contact a registry or access
persistent storage. The independent hosted HTTPS interoperability boundary
remains unverified.
