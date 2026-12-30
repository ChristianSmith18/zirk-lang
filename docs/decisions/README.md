# Architecture decisions (ADRs)

Record of decisions that cascade to the rest of the project, required by `ZIRK_ROADMAP.md` Phase 0.

ADRs are the **durable source** of decisions. The `design.md` of each OpenSpec change references them instead of duplicating them: a change gets archived, an ADR does not.

| ADR | Decision | Status |
|---|---|---|
| [ADR-001](./ADR-001-pin-llvm.md) | Pin LLVM 20.1 + inkwell's `llvm20-1` feature | accepted |
| [ADR-002](./ADR-002-runtime-staticlib.md) | `zirk-runtime` as a staticlib with a C ABI boundary | accepted |
| [ADR-003](./ADR-003-memoria.md) | Memory: constraints now, implementation in Phase 4 | closed / accepted (August 24, 2026) |
| [ADR-004](./ADR-004-portabilidad.md) | Portability strategy (build vs. produce) | accepted |
| [ADR-005](./ADR-005-representacion-string.md) | Opaque `String` behind the runtime boundary | accepted |
| [ADR-006](./ADR-006-language-of-the-codebase.md) | The project is written in English | accepted |
| [ADR-007](./ADR-007-forma-de-la-ir.md) | Shape of the intermediate representation | accepted |
| [ADR-008](./ADR-008-color-en-diagnosticos.md) | Color in diagnostics | accepted |
| [ADR-009](./ADR-009-eliminacion-de-codigo-muerto-al-enlazar.md) | Dead code elimination at link time | accepted |
| [ADR-010](./ADR-010-ubicaciones-multiarchivo.md) | Locations spanning multiple files | accepted |
| [ADR-011](./ADR-011-identidad-e-igualdad-de-string.md) | Identity, equality, and normalization of `String` | accepted |
| [ADR-012](./ADR-012-layout-de-objetos.md) | Historical object layout; record/value assumptions superseded | superseded in part by ADR-027 |
| [ADR-013](./ADR-013-forma-del-despacho.md) | Historical dispatch; interface and record restrictions superseded | superseded in part by ADR-027 |
| [ADR-014](./ADR-014-representacion-de-char.md) | `Char` shares `String`'s opaque representation | accepted |
| [ADR-015](./ADR-015-declaracion-extern.md) | Native `extern "C" fn` declaration syntax | accepted |
| [ADR-016](./ADR-016-module-system.md) | Module, import and entrypoint system | accepted |
| [ADR-017](./ADR-017-modelo-de-suspension.md) | Task suspension: stackful coroutines on a single-threaded cooperative executor | accepted |
| [ADR-018](./ADR-018-concurrency-surface.md) | Structured concurrency surface | accepted |
| [ADR-019](./ADR-019-parallel-and-multithreaded-gc.md) | Parallel CPU regions and the multi-threaded collector | accepted |
| [ADR-020](./ADR-020-browser-ir-interpreter.md) | Browser-hosted verified-IR interpretation is tooling, not a Zirk target | accepted |
| [ADR-021](./ADR-021-package-and-module-boundaries.md) | Package and module boundaries | accepted |
| [ADR-022](./ADR-022-browser-execution-trace.md) | Browser execution trace is an observation channel | accepted |
| [ADR-023](./ADR-023-concurrency-completion-contracts.md) | Safe completion contracts for Phase 5 concurrency | accepted |
| [ADR-024](./ADR-024-contextual-result-value-projection.md) | Contextual `Result` value projection | superseded by ADR-026 |
| [ADR-025](./ADR-025-unified-result-and-nullable-stdlib-outcomes.md) | Unified `Result` and nullable standard-library outcomes | accepted |
| [ADR-026](./ADR-026-result-statement-effects.md) | `Result` statement effects | accepted |
| [ADR-027](./ADR-027-contract-object-model.md) | Structural contracts and open dynamic objects replace interfaces and records | accepted; implementation delivered in scoped change |
| [ADR-028](./ADR-028-llvm-select-load-miscompilation.md) | LLVM select-of-loads miscompilation and the LLVM pin | proposed |
| [ADR-029](./ADR-029-reads-share-references.md) | Reading a reference shares the object | accepted |

## Status of Phase 0 pending items

- **Workspace layout** — ✅ resolved. Nine crates under `crates/`: the eight from the roadmap plus `zirk-runtime` (ADR-002). The single dependency direction across the pipeline is documented in each crate's `lib.rs`.
- **Diagnostics format** — ✅ resolved. `zirk-diagnostics` implements the format from `ZIRK_COMPILER_SPEC.md` section 8 with both human and structured rendering, and `zirk-codegen-llvm` already uses it.
- **LLVM sanity check** — ✅ resolved. It lives as a permanent test in `zirk-codegen-llvm`, not as a disposable spike.
- **Portability verification in CI** — ✅ resolved. The matrix runs in CI on Linux x86_64/aarch64, macOS aarch64 and Windows x86_64; see the verification table in ADR-004. macOS x86_64 and Windows aarch64 remain out of scope.
