## Context

See `proposal.md` for motivation. The canonical contracts in `openspec/specs/zirk-decorators/spec.md` and `openspec/specs/zirk-grammar/spec.md` already describe the five targets, phase ordering, wrappers, repeatable groups, hygiene, diagnostics, and runtime erasure. The current compiler parses and checks a merged program before lowering it to portable IR; `fn dec` remains gated, the AST has no decorator nodes, and the checker has only narrow compile-time evaluators and feature-specific generation. The general `const fn` evaluator accepts scalar, single-return bodies and is not sufficient for decorator programs.

The implementation must preserve one contract across native compilation, the IR/browser interpreter, formatter, IDE/LSP, package API generation, and the runnable demo corpus. The build-time executor has no host capabilities, and its results are generated compiler inputs rather than runtime decorator objects. The existing dependency direction is `zirk-interpreter` → `zirk-ir` → `zirk-sema`; therefore semantic analysis cannot own an executor that calls IR without creating a crate cycle.

## Goals / Non-Goals

**Goals:**

- Add a first-class, typed, compile-time decorator path for all five specified targets and all permitted parameter contexts.
- Execute deterministic pure Zirk programs using shared Zirk execution semantics under an isolated compile-time profile.
- Make expansion transactional, provenance-preserving, deterministic, persistently cached, bounded, and incrementally invalidated.
- Revalidate every generated declaration and wrapper through ordinary compiler checks before lowering.
- Deliver parity across the native compiler and browser/IR interpreter, editor tooling, package metadata, documentation, and demos.

**Non-Goals:**

- Runtime decorator values, automatic retention of applications, or `Reflection.decorators(...)`.
- Arbitrary AST access or mutation, textual macro substitution, or unvalidated generated code.
- Filesystem, network, environment, process, clock, random, FFI, unsafe, or concurrent operations during decorator execution.
- Compile-time permission grants, consent prompts, or a new `.zkinit` permission phase.
- Reopening the documented target set or changing the existing callable-contract restrictions for wrappers.

## Decisions

### 1. Use a compile-time execution profile over verified portable IR

Add a `zirk-decorators` library crate as the orchestration boundary above semantic analysis and portable IR. It depends on `zirk-ast`, `zirk-sema`, `zirk-ir`, the interpreter, and diagnostics; neither `zirk-sema` nor `zirk-ir` depends on it. CLI and browser frontends provide their already loaded source/program context to this service and consume its final expanded `Program` plus `CheckedProgram`.

Compile decorator declarations and their transitively called pure helpers through the ordinary parser, name resolver, type checker, effect analysis, and a dedicated portable-IR entry point for compile-time callables. Execute the resulting verified IR through a dedicated `CompileTimeExecutor` profile in the interpreter. This profile shares IR value and control-flow semantics but exposes only compile-time decorator intrinsics. It receives immutable target snapshots, typed application arguments, and explicit phase payloads. It exposes diagnostic emission and typed builder operations; it exposes no runtime host imports.

This preserves complete pure Zirk control flow, closures, collections, helper calls, and supported value semantics without maintaining a second evaluator for each AST construct. The existing scalar `const fn` evaluator remains specialized for type-constant evaluation and is not widened into an unrestricted interpreter. Compared with directly invoking the normal runtime interpreter, the dedicated profile makes the host-effect boundary and operation budget explicit. Compared with a new AST interpreter, using verified portable IR avoids duplicated language semantics. An IR operation that has no deterministic compile-time meaning is rejected before execution until it receives an explicit safe intrinsic contract.

Purity is transitive. The checker rejects calls whose inferred effect summary includes external capabilities, unsafe behavior, concurrency, FFI, or opaque native effects. Local temporary mutation is allowed only inside the invocation and cannot alias or mutate a target snapshot, compiler state, or shared state. Pure helper dependencies participate in both validation and cache fingerprints.

### 2. Add a staged, transactional expansion coordinator to the shared frontend

The `zirk-decorators` coordinator is invoked by native compilation, `zirk check`, package/interface construction, IDE/LSP semantic snapshots, and browser compilation. Frontends retain responsibility for loading their source graph; after loading, they call the same coordinator and receive the same expanded checked-program result. Its stages are:

```text
parse and load modules
  → resolve/type-check decorator definitions and original declarations
  → bind applications, targets, groups, and dependency/order graph
  → execute Inspect against immutable typed snapshots
  → stage and validate Augment deltas
  → re-check the augmented program
  → execute and compose Wrap operations
  → re-check final signatures, bodies, effects, and safety
  → process explicitly generated applications in bounded later rounds
  → erase decorator declarations/applications and build final API/IR
```

Every phase stages its output separately. An error during inspection, builder validation, generated-code checking, or wrapping prevents that expansion's output from being committed. Class augmentation is resolved as a set so cross-generated member collisions report all origins. Wrappers compose top-to-bottom with the closest application innermost. Repeatable applications are grouped only when contiguous, in source order, with each argument carried by its explicit application record. Expansion runs once for a generic declaration, before specialization.

The coordinator reuses the existing semantic checker for ordinary validation rather than implementing a weaker decorator-only type checker. Initially it may re-check a complete affected semantic unit where the current checker cannot safely validate a delta. The expansion cache and dependency graph remain per target/group so later incremental frontend work can narrow that re-check without changing language behavior.

### 3. Represent generated syntax as typed builder deltas with stable provenance

Builders create additive declarations, compatible contracts, wrapper operations, and explicit runtime descriptors/registries. They cannot delete or rename user declarations, weaken visibility or signatures, remove errors/capabilities, capture user bindings, or bypass source mapping. Private generated identities are compiler-minted and unspellable from Zirk source. Public names are normal API names and are checked for collisions against the user program and all decorators' staged outputs.

Each generated node stores its originating application, decorator declaration, target, phase/operation, expansion round, and actionable source span. The compiler diagnostic model and source map carry this origin chain into semantic errors, package interface output, IDE/LSP locations, and native debug mappings. Generated public API is included in package API fingerprints and documentation indexes; private unused output remains eligible for dead-code elimination.

### 4. Cache only validated expansion artifacts by complete deterministic inputs

Use a versioned, content-addressed cache entry per non-repeatable application or contiguous repeatable group. Its key includes compiler version, decorator API/IR schema version, project identity, decorator and transitive pure-helper code, typed arguments, typed target metadata, relevant configuration, phase inputs, and semantic/package dependencies. Cache values contain the fully validated generated delta plus provenance, never an unvalidated builder stream. Cache writes are atomic; corrupt, stale, or incompatible entries are ignored and recomputed. Failed, cancelled, or over-budget runs are never cached as successes.

Because decorators have no external inputs, environment snapshots, saved consent, secrets, wall-clock values, and host state are absent from the fingerprint. A no-change build reuses validated expansions; changing one argument, target, helper, dependency, configuration item, or compiler/API version invalidates only the affected entry and semantic dependents.

### 5. Meter work and output deterministically at two scopes

Charge deterministic fuel for each compile-time IR operation and explicit costs for allocation and builder operations. Enforce both per-expansion and whole-compilation budgets for fuel, generated node/byte size, and expansion rounds. Keep structural cycle detection in addition to the budgets. Numeric defaults are selected and documented from benchmark fixtures; they do not vary by machine speed. On exhaustion, emit a source-linked error naming the decorator, target, category, and bound; discard staged output and stop before final IR/codegen.

This avoids wall-clock thresholds as user-visible language semantics. Process-level emergency watchdogs may protect the compiler implementation, but must not replace the deterministic source-level budgets or report a successful partial build.

### 6. Keep runtime capability analysis downstream of expansion

The compile-time profile has no filesystem/network/process/environment/clock/random/FFI/unsafe/concurrency host operations and requests no consent. Once generated code passes through ordinary semantic analysis, its runtime effects and `requires` provenance are inferred exactly as for handwritten code. This keeps permission declarations and approvals tied to real runtime operations rather than code-generation machinery.

### 7. Treat every tool as a frontend client, not a separate decorator implementation

The native CLI and browser compiler call the same coordinator and use the same serialized cache and origin model. The formatter parses and prints decorator declarations/applications without changing order or spans. IDE and LSP semantic snapshots consume expanded checked programs, expose generated public API and origin navigation, and honor cancellation during bounded execution. Package API generation includes validated generated public declarations and their compatibility fingerprints. No backend or tool re-interprets retained decorator metadata at runtime.

### 8. Use target-by-target conformance fixtures and executable demos

Build independent positive and negative fixtures for `class`, `attribute`, `function`, `method`, and `parameter`, including initialization parameters, plus cross-target ordering, repeatable groups, wrapping, generated public API, diagnostics, cache invalidation, and budget exhaustion. Run behavior through native compile/run and browser/IR interpreter paths where each is supported. Add at least one runnable `demo/` example per target and a combined framework-style example that emits a typed runtime registry. All demos use explicit entrypoint invocation and are checked by the repository's demo validation workflow.

## Risks / Trade-offs

- **IR interpreter and lowering are not currently designed as a compile-time VM** → Add a narrowly scoped execution profile, prove one end-to-end pure decorator early, and reject any IR operation without deterministic semantics.
- **A claimed pure helper can hide an effect through indirect calls** → Verify transitive call/effect summaries before entering the executor, fail closed on unknown/native calls, and include the call path in diagnostics.
- **Re-checking generated code can multiply frontend work** → Batch inspections and augmentations by phase, cache validated per-target/group deltas, avoid per-application whole-program restarts, and benchmark cold, warm, and single-target invalidation cases.
- **Persistent cache entries can become stale or cross project boundaries** → Version cache/API/IR schemas, bind keys to project identity and full semantic dependencies, write atomically, and treat unreadable entries as cache misses.
- **Generated diagnostics can be difficult to map to original code** → Preserve application/declaration/target/operation provenance at builder creation and test multi-round error traces in CLI, LSP, and browser views.
- **Large pure programs can consume excessive compiler resources** → Meter per-expansion and aggregate fuel/output/round budgets and reject without committing partial output.
- **Tooling can drift if it bypasses the shared frontend** → Integrate parser-only consumers for syntax and route semantic clients through one coordinator; add parity checks for each supported entry point.

## Migration Plan

No source migration is required: user decorators are currently unimplemented. Existing `#` member markers and built-in test attributes retain their separate syntax. Implement in dependency order from lexer/AST/parser through typed evaluation and frontend integration, then land target-specific tests, demos, docs, and truthful status updates. Once repository documentation is committed and the repository is clean, synchronize the companion `../zirk-lang-site` from that exact commit using `./scripts/sync-website-content.sh`; if project-status evidence changed, review the site-owned status catalog and pass the reviewed audit date. Do not publish an implemented status until native, browser/interpreter, tool, target, demo, and package evidence all meet the tasks.

Rollback is a source-level revert of the compiler feature and companion-site synchronization. The cache format is versioned and disposable; older compilers ignore incompatible entries. No permission or package manifest migration is introduced.
