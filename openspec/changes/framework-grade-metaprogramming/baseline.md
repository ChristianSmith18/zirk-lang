# Framework Metaprogramming Baseline

This matrix records the starting evidence for the capabilities in this change. A source or test file is a pointer for an audit, not proof that a feature is complete. Rows explicitly marked unverified require new evidence before the capability can be advertised.

| Path | Current evidence | Baseline conclusion |
| --- | --- | --- |
| Native compiler | `crates/zirk-decorators/src/lib.rs` contains the shared expansion driver and unit fixtures; `crates/zirk-cli/tests/decorator_wrappers.rs` exercises CLI expansion and wrapper behavior. | Existing native expansion exists; framework descriptors, DI, route binding, and generators are unverified. |
| Interpreter | `crates/zirk-cli/tests/decorator_wrapper_parity.rs` compares wrapper execution paths; `crates/zirk-interpreter/src/compile_time.rs` tests compile-time IR restrictions. | Wrapper parity and compile-time effect restrictions have focused evidence; framework runtime parity is unverified. |
| Browser | `crates/zirk-browser` exists, but no focused decorator/browser conformance fixture was found in this inventory. | Decorator behavior in browser compilation/runtime is unverified. |
| CLI | `crates/zirk-cli/tests/decorator_wrappers.rs`, `decorator_rounds.rs`, and `decorator_registries.rs` cover existing CLI-facing expansion paths. | Existing decorator CLI paths have focused fixtures; framework CLI generation commands are unverified. |
| LSP/IDE | `crates/zirk-lsp/src/lib.rs` and `crates/zirk-ide/src/lib.rs` contain editor integration; no focused framework metadata diagnostic fixture was found. | Framework-aware diagnostics, generated source mapping, and completion are unverified. |
| Package artifacts | `crates/zirk-cli/tests/zpkg_artifacts.rs` covers the current local `.zpkg` artifact surface. | Framework descriptors, generator provenance, tamper rejection, and source-free consumer behavior are unverified. |
| Documentation | `docs/DECORATOR_SEMANTICS.md`, `docs/handbook/06-metaprogramming/01-decorators.md`, and `docs/handbook/07-toolchain/04a-decorator-expansion.md` describe current decorator behavior. | Current decorator semantics are documented; framework-grade capabilities in this proposal are not yet documented or implemented. |

## Newly added baseline check

The agreed runtime wrapper cap is now enforced after transparent `Around` elimination. `cargo test -p zirk-cli --test decorator_wrappers runtime_wrapper_layers_fail_at_the_fourth_application -- --exact --nocapture` passed (1 test, 12 filtered out). The remaining capability conclusions above are deliberately not inferred from this focused test.
