# Remaining Decorator Capabilities Baseline

Baseline captured for `complete-remaining-decorator-capabilities` on
2026-11-02. This records the released implementation immediately before this
change and does not claim any of the capabilities planned below are delivered.

## Released revisions

| Repository | Branch | Revision | Evidence |
| --- | --- | --- | --- |
| Compiler and language documentation | `feature/complete-decorator-coverage` | `b51b8bec40fdee23faece9c39b5c3f82a88d5129` | `docs/DECORATOR_RELEASE_EVIDENCE.md`; workspace: 3,830 passed, 18 ignored, 94 suites; strict OpenSpec passed |
| Companion website | `develop` | `b49490e42bd0e074a9c3ef51d9a3917e1d512438` | Source descriptors pin the compiler revision above and its handbook digest; content validation, tests, and production build passed |

## Versioned interfaces

| Interface | Baseline version | Contract location |
| --- | ---: | --- |
| `.zpkg` container and package index | 1 | `crates/zirk-cli/src/zpkg.rs` (`FORMAT_VERSION`, `MAGIC`) |
| Registry trust configuration and detached signature envelope | 1 | `crates/zirk-cli/src/registry.rs` (`RegistryTrustConfig`, `SignatureEnvelope`) |
| Browser compiler request/response API | 1 | `crates/zirk-browser/src/contract.rs`, `crates/zirk-browser/browser-api.d.ts` |

The released support authority is `docs/DECORATOR_SUPPORT_MATRIX.md` and its
generated companion `docs/DECORATOR_IMPLEMENTATION_STATUS.md`. Status is
`partial`: builder and validator catalogs cover a subset; repeated wrappers
accept scalar arguments only; registry transports cover local directories and
bare Git only; yanking and browser package imports are not implemented. The
catalog in this change must preserve API v1 compatibility while explicitly
versioning additive schemas and request fields.
