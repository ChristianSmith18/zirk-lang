## Why

Zirk already defines a detailed contract for compile-time decorators, but the compiler does not parse or execute user-declared `fn dec` decorators. This change completes that language feature so framework and application authors can inspect typed declarations and generate validated code with deterministic, incremental builds.

## What Changes

- Implement decorator declarations and applications end to end, including repeatable groups, typed arguments, dependency/order validation, the five specified targets, `Inspect`/`Augment`/`Wrap`, diagnostics, provenance, and compile-time erasure.
- Add a shared `zirk-decorators` compiler service and a bounded compile-time executor for deterministic pure Zirk code. Decorators receive only explicit arguments and immutable typed target metadata, use typed compiler operations/builders, and cannot access filesystem, network, process, environment, clocks, randomness, FFI, or other host effects.
- Validate generated declarations through the ordinary compiler pipeline, preserve callable contracts and safety guarantees, and emit ordinary typed runtime descriptors only when explicitly requested by the decorator.
- Persist validated expansion results per application/group, invalidate affected expansions and dependents only, and enforce per-expansion and whole-compilation limits for expansion rounds, evaluation work, and generated output. Exceeding a limit is a source-linked compilation error.
- Add coverage for every target and phase across parser, semantic analysis, native compilation, and the browser/interpreter path where supported; add runnable examples in `demo/` and update public documentation and implementation status.

## Capabilities

### New Capabilities

None. The language and syntax contracts already exist in the canonical decorator and grammar specifications.

### Modified Capabilities

- `zirk-decorators`: require complete deterministic pure-Zirk execution, explicitly prohibit compile-time host effects, and specify bounded persistent expansion behavior consistent with the agreed model.
- `zirk-grammar`: clarify any syntax and recovery requirements needed to implement declarations and applications across all five targets and repeatable decorators.

## Impact

- Compiler crates: new `zirk-decorators` service plus `zirk-lexer`, `zirk-parser`, `zirk-ast`, `zirk-sema`, `zirk-cli`, `zirk-ir`, `zirk-interpreter`, `zirk-browser`, `zirk-format`, `zirk-ide`, and `zirk-lsp`.
- Package/interface emission, diagnostics/source provenance, incremental dependency tracking, and the compiler cache format.
- `demo/`, handbook/reference/compiler specifications, feature-status and roadmap documents, and the companion `../zirk-lang-site` content synchronized from the committed repository state.
- No runtime decorator retention or new `.zkinit` compile-permission model is introduced. Runtime capabilities of generated code remain subject to ordinary semantic and project-permission checks.
