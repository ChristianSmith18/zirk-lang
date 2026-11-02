# Decorator Release Evidence

Evidence is tied to the `feature/complete-decorator-coverage` worktree and the
reviewed support boundaries in [`DECORATOR_SUPPORT_MATRIX.md`](DECORATOR_SUPPORT_MATRIX.md).
This record distinguishes passing local evidence from hosted release coverage.

## Workspace and focused tests

On 2026-11-02, the final `cargo test --workspace -- --test-threads=1` run
completed with **3,830 passed, 18 ignored, 0 failed across 94 suites**. It
includes the full CLI end-to-end suite, object engine parity suite, and runtime
unit tests. An HTTP/2 runtime fixture was moved onto the native reactor so its
heavy Huffman decoding does not overflow the small cooperative task stack; the
isolated case and the complete runtime suite passed afterward. A stale
`TimeShift.to_string()` expected value was updated to the documented canonical
tagged representation. The HTTP route end-to-end fixture adapts a throwing
handler through an explicit `Throwable` catch because the current `Fn` route
contract does not encode a `throws` set.

Focused decorator evidence recorded in this worktree:

| Command | Result |
| --- | ---: |
| `cargo test -p zirk-parser` | 260 passed |
| `cargo test -p zirk-sema` | 884 passed |
| `cargo test -p zirk-decorators` | 73 passed |
| `cargo test -p zirk-cli --test registry_delivery` | 6 passed |
| `cargo test -p zirk-browser --test decorator_parity` | 4 passed |
| `cargo test -p zirk-cli --test zpkg_artifacts` | 2 passed |
| `cargo test -p zirk-cli --test decorator_wrappers` | 20 passed |
| `cargo test -p zirk-cli --test decorator_wrapper_parity` | 5 passed |
| `cargo test -p zirk-lsp lsp_diagnostics_expose_decorator_origins_as_related_information` | 1 passed |
| `cargo test -p zirk-cli packages::tests::registry_ --lib` | 2 passed |
| `cargo test -p zirk-cli --test numeric_engine_parity numeric_and_temporal_edges_match_native_observations -- --nocapture` | 1 passed |
| `cargo test -p zirk-cli --test end_to_end bundled_http_server_contains_handler_throwable_and_continues_finite_scope -- --nocapture` | 1 passed |

The signed producer/consumer demo `demo/60-signed-decorator-package/run.sh`
completed successfully again in the final gate: it built and signed a `.zpkg`,
removed the producer source from the consumer environment, installed the
locked artifact, and ran the generated API successfully. Final signature and
corruption coverage rerun: `cargo test -p zirk-cli --test registry_delivery
--test zpkg_artifacts -- --test-threads=1` (**8 passed**).

## Support limits retained

The implementation status remains `partial`; see the matrix for row-by-row
evidence. The remaining declared limits include browser package imports,
hosted HTTPS registry interoperability, package yanking, aggregate/dynamic
repeatable wrapper argument capture, and general builder/validator forms
beyond the documented typed subset. Registry authenticity and publication
evidence covers local-directory and bare-Git transports only. These limits do
not invalidate the passing local workspace results and must not be described
as hosted registry or whole-feature completion.

## Remaining release gates

Final local gates passed: `cargo fmt --all --check`,
`./scripts/check-format.sh` (496 canonical examples, 124 skipped fragments),
`cargo clippy --workspace --all-targets -- -D warnings`,
`openspec validate complete-decorator-coverage --strict`, and `git diff --check`.
Compiler-to-website synchronization and separate commits remain pending until
the compiler/docs commit is recorded.
