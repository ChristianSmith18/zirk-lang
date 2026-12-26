# Browser Package Integration Guide

This guide lists the implementation surfaces for caller-supplied `.zpkg`
imports in browser `check` and `run`. Each link points to the owner-facing file
to edit and records the required contract change.

| Surface | Source to edit | Required change |
| --- | --- | --- |
| Browser core | [`crates/zirk-browser/src/lib.rs`](../crates/zirk-browser/src/lib.rs) | Implemented package-aware frontend checking and source-free generated API declarations for `check` and `run`; provenance is returned. `run` still needs portable IR linking before package functions can execute. |
| Request contract | [`crates/zirk-browser/src/contract.rs`](../crates/zirk-browser/src/contract.rs) | Implemented strict optional `packageGraph` v1 fields and response provenance; TypeScript declarations mirror the JSON contract. |
| Artifact integrity | [`crates/zirk-package-core`](../crates/zirk-package-core) | Shared bounded decoder, Ed25519 verifier, lock binding, typed API fingerprint, IR verifier, and provenance checks are WASM-safe and perform no host I/O. Deep cross-check parity with all native payload validators remains part of task 5.2. |
| Graph resolution | [`crates/zirk-browser/src/lib.rs`](../crates/zirk-browser/src/lib.rs) | Preflights package and byte bounds and validates signature, identity, dependencies, missing nodes, cycles, provenance, and unknown schemas before frontend parsing; stable `ZB108` and no-partial-result behavior are tested. |
| IR linking | [`crates/zirk-cli/src/driver.rs`](../crates/zirk-cli/src/driver.rs) | Native links package symbols to package IR. Browser specializes imported free generic functions and class methods from verified templates, including generic calls through transitive dependencies; non-generic package IR linking and generic constructors/contract methods remain excluded. |
| WASM security | [`crates/zirk-browser/Cargo.toml`](../crates/zirk-browser/Cargo.toml) | Keep package verification in-memory, disable filesystem/network/storage dependencies, and enforce request-wide byte and artifact-count ceilings. |
| Regression coverage | [`crates/zirk-browser/tests/decorator_parity.rs`](../crates/zirk-browser/tests/decorator_parity.rs) | Compare native/browser API, IR, output, and imported decorator provenance; add deterministic signature, graph, schema, and limit rejections. |
| Package export | [`crates/zirk-cli/src/zpkg.rs`](../crates/zirk-cli/src/zpkg.rs) | Ensure exported typed API, portable IR, source map, dependency records, and decorator provenance contain every field the browser importer validates. |
| API documentation | [`docs/browser-package-handoff.md`](browser-package-handoff.md) | Document request examples, hard bounds, trust/lock setup, response provenance, and explicit no-fetch/no-storage behavior. |
| Demo fixture | [`crates/zirk-browser/fixtures/README.md`](../crates/zirk-browser/fixtures/README.md) | Add a source-free client and caller-supplied signed package graph fixture with exact check/run output and a generated member. |

## Implementation progress

The request contract includes optional package graph inputs and response
provenance. `zirk-package-core` is shared by the CLI and browser and checks the
bounded container, Ed25519 signature, digest, lock identity, typed API
fingerprint, portable IR verifier, and decorator-origin links without host
I/O. The browser preflights encoded and decoded graph sizes, verifies package
identity/version/API dependencies, and rejects cycles before parsing source.
These checks compile for `wasm32-unknown-unknown`. `check` imports source-free
generated declarations, and `run` covers generated fields, generic free
functions and class methods, plus a generic call through a transitive package
dependency. Calls requiring non-generic package IR linking and generic
constructors/contract methods remain unsupported; API stubs fail closed when
executed.
