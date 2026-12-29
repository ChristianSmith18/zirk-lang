# Decorator Implementation Support Matrix

This matrix records the currently delivered behavior, rather than the full
normative language design. `Supported` means the listed behavior has executable
coverage. `Partial` means only the stated subset is delivered. `N/A` means the
operation does not apply to that target. Unsupported cases must diagnose and
must not silently drop an application.

| ID | Target/context | Delivery status | Inspect | Augment | Wrap | Parser/checker evidence | Native/interpreter evidence | Browser evidence | Package/API evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| DEC-01 | `class` concrete or abstract | Partial | Supported: typed class metadata | Partial: catalog-v2 public fields, initialized members, compatible contracts, generated typed instance methods, immutable descriptors, ordered typed registries | N/A | Catalog positive/negative fixtures and parser attachment test `decorator_applications_attach_in_order_to_every_supported_target_and_keep_hash_marker` | Demos 50, 55, 59; `decorator_catalog.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | `zpkg_artifacts.rs` |
| DEC-02 | `attribute` stored field | Partial | Supported: type, visibility, mutability, source span | Partial: closed string non-empty/minimum/maximum length validators | N/A | Catalog positive/negative fixtures, initializer and assignment paths | `decorator_catalog.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | Generated API/provenance in `zpkg_artifacts.rs` |
| DEC-03 | `function` free function | Partial | Supported | No arbitrary source/body builder; catalog-v2 typed generated APIs only | Supported: `Before`, `After`, one-shot result transform, checked `Catch`, `Around`; repeatable bounded immutable aggregate argument layers | Catalog and wrapper fixtures | Demos 52, 56–58; `decorator_catalog.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | `zpkg_artifacts.rs` |
| DEC-04 | `method` concrete method | Partial | Supported | No arbitrary source/body builder; catalog-v2 typed generated APIs only | Same wrapper forms as functions; generic and variadic `Around` | Catalog and wrapper fixtures, including invalid forwarding | `decorator_wrappers.rs`; `decorator_catalog.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | `zpkg_artifacts.rs` |
| DEC-05 | `method` abstract/contract/trait signature | Supported: inspection only | Supported inspection only | Unsupported by contract | Unsupported: no body to wrap | Positive abstract-method inspection, negative bodyless-wrap fixture, and parser attachment test above | `decorator_wrappers.rs` | `decorator_parity.rs` checks inspection parity and stable unsupported-target diagnostics | No executable artifact behavior |
| DEC-06 | `parameter` function or concrete method | Partial | Supported | Partial: non-variadic minimum/maximum validators for built-in integer, binary-float, and Decimal families | N/A | Numeric matrix and stable negative diagnostic fixtures; parser attachment test above | `decorator_catalog.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | Generated contract/provenance in `zpkg_artifacts.rs` |
| DEC-07 | `parameter` initializer | Partial | Supported | Partial: supported numeric scalar families with matching bound types | N/A | Constructor, numeric matrix, and invalid-type/range fixtures | `decorator_catalog.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | Generated contract/provenance in `zpkg_artifacts.rs` |
| DEC-08 | `parameter` lambda | Partial | Supported inspection and scalar validation generation | Partial: supported numeric scalar families; variadic/bodyless and unsupported shapes fail closed | N/A | Lambda numeric positive/negative catalog fixtures | `decorator_catalog.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | N/A |
| DEC-09 | `.zpkg` exported generated API | Partial | N/A | Generated declarations and typed provenance are serialized in API/IR | N/A | `zpkg_artifacts.rs` checks package API import, generated declaration records, and imported-origin diagnostics | Local/registry create/verify/import/link and source-free execution in `zpkg_artifacts.rs`, `registry_delivery.rs` | `package_import.rs` verifies signed inputs and runs generated fields, generic functions/methods and transitive generic calls | Generated API/provenance identity, imported diagnostics, and package graph validation are covered |
| DEC-10 | Signed package registry delivery | Partial: hosted interoperability unverified | N/A | `zirk publish`, `yank`, and `unyank` implement immutable signed lifecycle | N/A | Lock, update, and registry tests | Local/Git and deterministic loopback HTTPS fixture tests cover publish/install, yank/update, tampering, rotation, offline cache, retry, interruption, and redaction | Browser accepts caller-supplied verified artifacts; it performs no registry access | Detached Ed25519, pre-decode verification, trust scopes, identity/version/digest/key lock bindings and cache verification are covered; no independently hosted v1 service has been verified |
| DEC-11 | Decorators exported by packages | Partial: top-level declarations | Supported | Supported | Supported | `decorator_packages.rs` checks sharing, name clashes, format version, tampered text, and purity in the consumer | `decorator_packages.rs` runs the same program from source and from a `.zpkg`; the controller demo runs from both in `end_to_end.rs` | Not verified | Versioned `decorators.json` section |

## Cross-Cutting Support

| Concern | Current evidence | Remaining completion criterion |
| --- | --- | --- |
| Repeatable decorator group ordering and aggregate argument materialization | Demos 55–58; `crates/zirk-cli/tests/decorator_wrappers.rs`; `crates/zirk-browser/tests/decorator_parity.rs` | Bounded immutable scalars, lists, maps, and typed records are supported. Runtime variables, callable handles, effects, and values outside the closed schema fail with stable diagnostics. |
| Generic and variadic `Around` | Demo 57; `crates/zirk-cli/tests/decorator_wrapper_parity.rs`; `crates/zirk-browser/tests/decorator_parity.rs` | Generic and variadic forwarding is covered for the fixture signatures; broader wrapper-body forms remain governed by the typed contract and explicit diagnostics. |
| Diagnostics and provenance | `crates/zirk-cli/tests/zpkg_artifacts.rs::imported_zpkg_semantic_diagnostic_points_to_decorator_origin_without_source`; LSP and browser related-span tests | Consumer diagnostics retain imported decorator origins for tested generated declarations; do not claim every malformed artifact or diagnostic surface has full origin mapping without linked evidence. |
| Registry authenticity | `crates/zirk-cli/tests/registry_delivery.rs`; `crates/zirk-cli/src/registry.rs` | Local directory, bare Git, and loopback HTTPS protocol/fault fixtures are tested, including yank/unyank. Independently hosted HTTPS interoperability remains unverified. |

## Release Evidence

The latest workspace, focused test, and demo results are recorded in
[`DECORATOR_RELEASE_EVIDENCE.md`](DECORATOR_RELEASE_EVIDENCE.md). Evidence is
specific to this checkout and does not expand any matrix support boundary.

## Support Policy

The overall feature status is `partial`; see the generated
`DECORATOR_IMPLEMENTATION_STATUS.md`. Matrix row status records the delivered
subset, while individual phase cells define intentional limits such as
inspection-only abstract methods. No whole-feature backend-parity claim is
valid unless every applicable supported cell has linked passing evidence.
Arbitrary source or AST injection, additional target kinds, runtime decorator
reflection, compile-time host effects, general browser non-generic IR linking, generic
constructors and generic contract methods remain excluded. Hosted HTTPS
registry interoperability remains unverified; local protocol fixtures do not
prove compatibility with an independently operated service.
