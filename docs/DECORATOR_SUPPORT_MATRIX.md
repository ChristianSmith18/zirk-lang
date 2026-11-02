# Decorator Implementation Support Matrix

This matrix records the currently delivered behavior, rather than the full
normative language design. `Supported` means the listed behavior has executable
coverage. `Partial` means only the stated subset is delivered. `N/A` means the
operation does not apply to that target. Unsupported cases must diagnose and
must not silently drop an application.

| ID | Target/context | Delivery status | Inspect | Augment | Wrap | Parser/checker evidence | Native/interpreter evidence | Browser evidence | Package/API evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| DEC-01 | `class` concrete or abstract | Partial | Supported: typed class metadata | Partial: public fields, compatible contracts, generated typed instance methods, static descriptors, ordered typed registries | N/A | Generated class demo and generated-method fixtures; parser attachment test `decorator_applications_attach_in_order_to_every_supported_target_and_keep_hash_marker` | Demos 50, 55, 59; `decorator_wrappers.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | `zpkg_artifacts.rs` |
| DEC-02 | `attribute` stored field | Partial | Supported: type, visibility, mutability, source span | Partial: non-empty `String` validator | N/A | Attribute demo, invalid type/value fixtures, and parser attachment test above | `decorator_wrappers.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | Generated API/provenance in `zpkg_artifacts.rs` |
| DEC-03 | `function` free function | Partial | Supported | No general declaration builder yet | Supported: `Before`, `After`, one-shot result transform, checked `Catch`, `Around`; repeatable scalar-argument layers | Function demo, malformed wrapper fixture, and parser attachment test above | Demos 52, 56–58; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | `zpkg_artifacts.rs` |
| DEC-04 | `method` concrete method | Partial | Supported | No general declaration builder yet | Same wrapper forms as functions; generic and variadic `Around` | Method and generic/variadic `Around` demos, invalid forwarding fixture, parser attachment test above | `decorator_wrappers.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | `zpkg_artifacts.rs` |
| DEC-05 | `method` abstract/contract/trait signature | Supported: inspection only | Supported inspection only | Unsupported by contract | Unsupported: no body to wrap | Positive abstract-method inspection, negative bodyless-wrap fixture, and parser attachment test above | `decorator_wrappers.rs` | `decorator_parity.rs` checks inspection parity and stable unsupported-target diagnostics | No executable artifact behavior |
| DEC-06 | `parameter` function or concrete method | Partial | Supported | Partial: non-variadic `Int32` minimum/maximum validators | N/A | Range fixture, negative function/method type fixtures, parser attachment test above | `decorator_wrappers.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | Generated contract/provenance in `zpkg_artifacts.rs` |
| DEC-07 | `parameter` initializer | Partial | Supported | Partial: non-variadic `Int32` minimum/maximum validators | N/A | Lambda-validation fixture, invalid initializer type fixture, constructor-parameter parser attachment test above | `decorator_wrappers.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | Generated contract/provenance in `zpkg_artifacts.rs` |
| DEC-08 | `parameter` lambda | Partial | Supported inspection and scalar validation generation | Partial: validation builders accept only non-variadic `Int32` bounds | N/A | Positive lambda-validation fixture, negative lambda type fixture, lambda-parameter parser attachment test above | `decorator_wrappers.rs`; `decorator_wrapper_parity.rs` | `decorator_parity.rs` | N/A |
| DEC-09 | `.zpkg` exported generated API | Partial: local and signed registry artifacts | N/A | Generated declarations are serialized as ordinary API/IR | N/A | `zpkg_artifacts.rs` checks package API import, generated declaration records, and imported-origin diagnostics | Local and registry create/verify/import/link, source-free execution, and provenance sidecars in `zpkg_artifacts.rs` and `registry_delivery.rs` | Browser package import is not supported | Generated API/provenance identity, imported diagnostic origins, and package-to-package linking are covered |
| DEC-10 | Signed package registry delivery | Partial: local directory and Git transports | N/A | `zirk publish` emits immutable signed artifacts | N/A | Registry resolution, trust-bound locks, and update behavior in `registry_delivery.rs` | Signed local publication/consumption and bare Git publish/install in `registry_delivery.rs`; tampering, rotation, offline cache, retry, interruption, and redaction cases | Registry-backed package imports are not supported in browser | Detached Ed25519 envelope, pre-decode verification, trust scopes, identity/version/digest/key lock bindings, and cache verification are covered; hosted HTTPS interoperability and yanking are not implemented or verified |

## Cross-Cutting Support

| Concern | Current evidence | Remaining completion criterion |
| --- | --- | --- |
| Repeatable decorator group ordering and scalar argument materialization | Demos 55–58; `crates/zirk-cli/tests/decorator_wrappers.rs`; `crates/zirk-browser/tests/decorator_parity.rs` | The tested scalar subset is supported; broader aggregate/dynamic argument capture remains excluded and must retain stable diagnostics. |
| Generic and variadic `Around` | Demo 57; `crates/zirk-cli/tests/decorator_wrapper_parity.rs`; `crates/zirk-browser/tests/decorator_parity.rs` | Generic and variadic forwarding is covered for the fixture signatures; broader wrapper-body forms remain governed by the typed contract and explicit diagnostics. |
| Diagnostics and provenance | `crates/zirk-cli/tests/zpkg_artifacts.rs::imported_zpkg_semantic_diagnostic_points_to_decorator_origin_without_source`; LSP and browser related-span tests | Consumer diagnostics retain imported decorator origins for tested generated declarations; do not claim every malformed artifact or diagnostic surface has full origin mapping without linked evidence. |
| Registry authenticity | `crates/zirk-cli/tests/registry_delivery.rs`; `crates/zirk-cli/src/registry.rs` | Local directory and bare Git publication/resolution are tested; hosted HTTPS registry interoperability, yanking, and other registry protocols remain out of scope/unverified. |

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
reflection, compile-time host effects, browser package imports, hosted HTTPS
registry interoperability, and package yanking remain excluded or unverified
as stated by their rows.
