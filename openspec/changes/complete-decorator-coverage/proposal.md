## Why

Zirk's decorator pipeline now implements the five documented targets and core compile-time behavior, but the repository still marks the feature partial: the typed builder and validation APIs cover only a narrow set of shapes, browser/compiler conformance is not complete, and `.zpkg` artifacts cannot be published to verified remote registries. This change closes those delivery gaps while preserving the agreed bounded, pure, typed model.

## What Changes

- Complete the public typed augmentation and validation surface for the five existing targets, with bounded operations for generated declarations and reusable typed validators; every generated declaration continues through ordinary checking, effects, safety, visibility, and provenance validation.
- Complete a target-by-target and phase-by-phase conformance matrix across parser, checker, native backend, interpreter/browser compiler, CLI/LSP diagnostics, and package API import; add runnable examples and parity/regression coverage for supported contexts, including parameter decorators on functions, methods, lambdas, and initializers.
- Close documented wrapper edge cases and make the supported `Before`, `After`, result-transform, `Catch`, and `Around` contracts consistent across native, interpreter, browser, and `.zpkg` consumers.
- Add remote registry resolution and publication for verified `.zpkg` artifacts, including signing/verification policy, immutable versions, lockfile integrity, and failure-safe publication workflows.
- Update canonical specifications, decorator semantics, feature status, limitations, roadmap, handbook, demos, and the companion website to distinguish complete delivery from explicit exclusions.
- Keep arbitrary raw syntax/AST generation, additional decorator targets (`module`, `enum`, `property`, `construct`, and similar), runtime-retained decorators/reflection, ambient compile-time effects, and implicit permission grants out of scope. Typed builders remain the only generation interface.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `zirk-decorators`: define the complete bounded typed builder/validator surface and cross-target, cross-phase conformance requirements while preserving the five-target model and compile-time erasure.
- `zirk-packages`: define remote `.zpkg` registry publication/resolution, artifact signing and verification, immutable version selection, and lockfile behavior.

## Impact

- Compiler crates: `zirk-decorators`, parser/AST/sema, CLI package resolver and publisher, IR/package API, interpreter, browser compiler, diagnostics, LSP, and native code generation.
- Tests and examples: target/phase coverage matrix, browser/native/interpreter parity, package corruption/signature/registry cases, and runnable demos for each supported target context.
- Public content: `docs/DECORATOR_SEMANTICS.md`, decorator/package handbook chapters, current limitations, feature status, roadmap, and generated website catalog. The companion `../zirk-lang-site` must be synchronized and validated after compiler documentation is committed.
- No new ambient compile-time capabilities are introduced. Registry transport is a package-tool operation; it does not grant decorator code network or filesystem access.
