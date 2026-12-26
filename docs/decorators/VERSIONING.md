# Decorator catalog and delivery versioning

## Decorator builder catalog

`docs/decorators/catalog-v2.json` is a public, versioned description of the
closed builder and validator catalog. Readers MUST accept only
`schema_version: 2` and `api_version: "zirk-decorator-builder-2"`. A reader
that encounters another version MUST stop before interpreting any operation;
it must not silently ignore or approximate entries. The compiler does not
load this documentation file at runtime. In source programs, unknown
compiler-owned decorator operations and unsupported argument shapes fail
closed with `E0497` at the application.

## Browser compiler API

Browser requests MUST provide the exact `apiVersion` supported by the loaded
compiler. A version mismatch returns a version failure with stable code
`ZB100`; it does not run the frontend or interpreter. API v1 rejects unknown
request fields with `ZB104`. Omitting package inputs retains the package-free
v1 behavior. The contract tests in `crates/zirk-browser/src/lib.rs` pin the
version and unknown-field behavior.

## `.zpkg` schemas

The `.zpkg` index, public API, portable IR, source map, and provenance each
have an independent schema version. Readers verify supported versions before
importing package declarations or provenance and fail closed on unknown
versions. Index decoding reports the stable message
`unsupported .zpkg index schema N; this compiler supports 1`; public API and portable IR validation report an
unsupported identity/schema error. The schema rejection cases are covered in
`crates/zirk-cli/src/zpkg.rs` and `crates/zirk-cli/tests/zpkg_artifacts.rs`.
Package artifacts do not retain runtime decorator metadata: decorators are
expanded and rechecked before artifact creation.

## Compatibility guarantees

- Existing scalar repeatable wrapper calls keep their existing literal
  binding and source-order composition behavior. Bounded lists, tuples,
  immutable object records, and maps written as `Map((key, value), ...)` are
  supported. Typed `const fn` helpers may also return empty lists and maps;
  non-constant expressions remain rejected with `E0497`.
- Existing local-directory and bare-Git signed registry flows keep their
  current configuration, lock identity, and artifact verification behavior.
- Existing package-free browser v1 requests keep their request and response
  contract. Supplying an unknown field fails with `ZB104` rather than being
  ignored.

The compatibility evidence is maintained by
`crates/zirk-cli/tests/decorator_wrappers.rs`,
`crates/zirk-cli/tests/registry_delivery.rs`,
`crates/zirk-cli/tests/zpkg_artifacts.rs`, and the browser contract tests.
