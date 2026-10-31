## 1. Compiler Boundaries and Syntax Tree

- [x] 1.1 Add the `zirk-decorators` crate and workspace dependency edges without introducing cycles; verify `cargo check -p zirk-decorators` succeeds and `cargo tree -p zirk-decorators` shows dependencies only toward AST, semantic analysis, IR, interpreter, and diagnostics.
- [x] 1.2 Add AST nodes for decorator declarations, target blocks, phase/dependency clauses, and applications; attach ordered application lists and spans to classes, attributes, functions, methods, ordinary parameters, and initialization parameters; verify AST construction and equality tests cover every field and span.
- [x] 1.3 Add lexer support for `@` and decorator declaration modifiers while preserving `#` tokens as a separate surface; verify `cargo test -p zirk-lexer` covers token values, adjacent syntax, source spans, and invalid characters.
- [x] 1.4 Parse `fn dec` and `repeatable fn dec`, all five target blocks, and dependency clauses; verify `cargo test -p zirk-parser` covers valid declarations and targeted recovery for unsupported targets and malformed clauses.
- [x] 1.5 Parse `@Name` and `@Name(arguments)` on class, attribute, function, method, and parameter targets, including promoted and ordinary initialization parameters; verify parser tests assert attachment, order, and exact spans separately for each target.
- [x] 1.6 Preserve decorator declarations/applications and `#override` as distinct nodes through parser recovery; verify a malformed decorator does not erase the next declaration or reinterpret the member marker.
- [x] 1.7 Update canonical formatting for decorator declarations, applications, dependency lists, and phase patterns; verify formatter parse-format-parse tests preserve semantics and source order using `cargo test -p zirk-format`.

## 2. Typed Decorator Contracts and Purity Analysis

- [x] 2.1 Add compiler-only types for decorator declarations, immutable target snapshots, contexts, application records, and explicit phase payloads; verify semantic tests reject assignment, storage, return, or ordinary runtime use of decorator-only values.
- [x] 2.2 Resolve decorator names across modules and packages and type-check each argument against its declared parameter schema; verify tests cover forward declarations, aliases, visibility, missing names, wrong arity, named arguments, and incompatible types with source-located diagnostics.
- [x] 2.3 Resolve the exact five targets and parameter contexts; verify positive tests for class, field/attribute, function, method, function/method parameters, and constructor parameters, plus negative tests for every unsupported target.
- [x] 2.4 Implement transitive purity verification over direct and indirect calls, inferred effects, callable values, closures, and imported helpers; verify effectful calls through each supported indirection are rejected before execution and diagnostics show the call path.
- [x] 2.5 Define deterministic compile-time semantics for each currently supported pure Zirk IR operation and fail closed for operations without that contract; verify the accepted/rejected IR-operation matrix has a semantic regression for every operation category.
- [x] 2.6 Allow only invocation-local temporary mutation that cannot alias target snapshots, builders, shared state, or compiler state; verify isolation tests show one invocation cannot affect a later invocation or another target.
- [x] 2.7 Validate decorator phase matching and exact payload arity, wildcard omission, `After` one-shot transform, `Around` exclusivity, and `Void` return handling; verify semantic diagnostics cover every invalid pattern and valid documented pattern.
- [x] 2.8 Validate `requires`, `before`, and `after` references, source order, self-dependencies, and complete direct/indirect cycles; verify tests assert cycle paths, both application spans, and actionable reorder suggestions.
- [x] 2.9 Group contiguous repeatable applications in source order and expose typed `applications` records with each application's own arguments; verify tests cover grouping, an intervening decorator error, duplicate-policy execution, and cardinality checks.
- [x] 2.10 Run `cargo test -p zirk-sema` and `cargo test -p zirk-decorators` for the complete typed-contract suite; verify no decorator declaration is inserted into ordinary runtime function lookup.

## 3. Compile-Time IR Executor

- [x] 3.1 Add a dedicated portable-IR lowering entry point for verified decorator functions and transitive pure helpers, retaining source spans and helper dependency identities; verify lowered IR passes `zirk_ir::verify` and refuses unverified or effectful call graphs.
- [x] 3.2 Add a `CompileTimeExecutor` interpreter profile that accepts typed arguments, immutable target/context payloads, and explicit application groups; verify one pure scalar decorator executes through the profile and ordinary runtime execution still uses its existing mode.
- [x] 3.3 Expose only explicit compile-time diagnostic and typed builder intrinsics in this profile; verify tests prove filesystem, network, environment, process, clock, randomness, FFI, unsafe, concurrency, and unknown host operations cannot be invoked.
- [x] 3.4 Implement decorator target accessors for names, types, signatures, visibility, mutability, generic constraints, members, source locations, and supported metadata; verify each accessor observes only documented target data and respects declaration visibility rules.
- [x] 3.5 Implement typed builders for additive declarations, compatible contracts, wrapper operations, descriptors, and registries; verify malformed nodes, user-name capture, forbidden removals, and signature weakening fail before they enter the program.
- [x] 3.6 Support complete currently implemented pure Zirk control flow, helper calls, closures, local values, and collection computations in decorator programs; verify conformance fixtures map each existing pure AST/IR construct to a passing execution case or a documented fail-closed diagnostic.
- [x] 3.7 Meter deterministic evaluator fuel for instructions, allocations, and builder operations; verify a budget can be exhausted predictably at both per-expansion and whole-compilation scope without wall-clock-dependent behavior.
- [x] 3.8 Meter generated node/byte volume and expansion rounds at per-expansion and whole-compilation scope; verify each exceeded bound produces a source-linked error, discards staged output, and prevents final IR generation.
- [x] 3.9 Test deterministic `throw`/failure conversion and cancellation behavior for compile-time execution; verify failures are diagnostics with decorator, target, phase, and source provenance and are never cached as successful output.
- [x] 3.10 Run `cargo test -p zirk-ir -p zirk-interpreter -p zirk-decorators` and verify compile-time mode cannot dispatch any runtime host API even when the IR contains an attempted host call.

## 4. Expansion Coordinator and Semantic Revalidation

- [x] 4.1 Implement the shared `zirk-decorators` coordinator over loaded programs and source maps, with explicit stages for resolution, inspection, augmentation, rechecking, wrapping, bounded later rounds, and erasure; verify the returned program and `CheckedProgram` agree on every declaration.
- [x] 4.2 Run all applicable inspections against immutable typed snapshots before committing augmentation; verify an inspection error commits no generated member or wrapper from the failed expansion.
- [x] 4.3 Stage augmentation deltas by target and resolve collisions across user declarations and all decorators before commit; verify private generated identities cannot be captured and public conflicts report every originating application.
- [x] 4.4 Re-run ordinary name resolution, type checking, flow, effects, visibility, permission, ownership, resource, concurrency, and safety checks on augmented declarations; verify an invalid generated declaration produces the same semantic diagnostic class as equivalent handwritten source plus decorator provenance.
- [x] 4.5 Implement wrapper composition in source order with the closest decorator innermost; verify nested calls and order-sensitive wrappers produce the specified invocation order.
- [x] 4.6 Preserve complete callable contracts through wrappers, including labels, defaults, variadics, generics, constraints, throws, receiver mutability, override slot, visibility, docs, and identity; verify before/after/around/catch/result-transform tests preserve each contract dimension.
- [x] 4.7 Ensure `Catch` keeps unhandled error variants visible and `After(result, transform)` is compatible, non-escaping, and callable at most once; verify error-flow and repeated-transform attempts produce the specified result or diagnostic.
- [x] 4.8 Ensure class decorators can add validated members/contracts while attribute decorators apply to fields; ensure method inspection supports bodyless abstract/contract/trait signatures but wrapping requires a body; verify each condition with a dedicated semantic fixture.
- [x] 4.9 Expand decorators on generic declarations once before specialization and do not inherit applications onto overriding methods; verify multiple generic instantiations reuse one expansion and overrides require explicit reapplication.
- [x] 4.10 Detect explicit generated applications in later bounded rounds, structural recursion, and dependency cycles; verify generated declarations receive no implicit decorators and every terminating/error case preserves the complete expansion trace.
- [x] 4.11 Preserve origin chains through semantic diagnostics, package emission, IDE/LSP, browser errors, and native debug mappings; verify a multi-round generated-body error points to the original application and names each expansion step.
- [x] 4.12 Erase decorator declarations, applications, arguments, and compile-time-only intrinsics before runtime IR and package runtime output; verify emitted IR and runtime descriptors contain only explicitly generated ordinary typed values, never decorator metadata.

## 5. Persistent Cache and Incremental Invalidation

- [x] 5.1 Define a versioned, project-scoped cache key over compiler/API/IR versions, decorator and transitive helper code, typed arguments, target metadata, configuration, and semantic/package dependencies; verify key unit tests change when each individual input changes.
- [x] 5.2 Persist one validated cache artifact per application or contiguous group using atomic writes; verify concurrent readers observe either a complete entry or a cache miss, never partial serialized state.
- [x] 5.3 Reuse only fully validated expansions and exclude failures, cancellation results, host state, consent data, secrets, and unvalidated builder operations; verify cache inspection tests find no such data in serialized artifacts.
- [x] 5.4 Invalidate only the affected expansion and semantic dependents when an argument, target, helper, dependency, configuration, compiler version, or API version changes; verify unrelated entries remain reusable in a multi-target fixture.
- [x] 5.5 Treat corrupt, stale, wrong-project, and unknown-schema cache entries as misses and recompute safely; verify diagnostic behavior and output match a cold build.
- [x] 5.6 Verify cold, warm no-change, single-target-change, helper-change, and repeatable-group cache paths with deterministic counters and benchmark fixtures; record build work, cache hits, invalidated nodes, and peak serialized cache size.

## 6. Target-by-Target Conformance Matrix

- [x] 6.1 Add positive and negative `class` decorator fixtures covering concrete/abstract classes, typed metadata, additive member generation, collision handling, generics, and a runnable static registry; verify parser, sema, expansion, native, and interpreter outcomes.
- [x] 6.2 Add positive and negative `attribute` decorator fixtures covering field types, visibility, mutability, validation generation, unsupported member kinds, and source spans; verify parser, sema, expansion, native, and interpreter outcomes.
- [x] 6.3 Add positive and negative `function` decorator fixtures covering top-level signatures, defaults, variadics, generics, throws, wrappers, and composition order; verify all signature/effect invariants in native and interpreter execution.
- [x] 6.4 Add positive and negative `method` decorator fixtures covering concrete instance/static methods and abstract/contract/trait bodyless signatures; verify inspection succeeds where specified and wrapping is rejected without an implementation body.
- [x] 6.5 Add positive and negative `parameter` decorator fixtures for top-level functions, concrete methods, ordinary constructors, and promoted initialization parameters; verify argument ordering, typed metadata, and generated validation behavior.
- [x] 6.6 Add cross-target fixtures for every unsupported target, invalid placement, wrong argument schema, ordering conflict, cycle, noncontiguous repeatable group, duplicate policy, and public-name collision; verify each reports its targeted diagnostic rather than a generic parse error.
- [x] 6.7 Add generic, override, pure-helper, hidden-effect, explicit runtime descriptor, and compile-time erasure fixtures; verify one-time generic expansion and normal runtime capability inference.
- [x] 6.8 Add per-expansion and aggregate tests for round, fuel, and output-size limits; verify deterministic error code/message/span and absence of partial IR/binary output.
- [x] 6.9 Run native-versus-interpreter parity for each of the five targets and all supported wrapper forms through the existing object-engine parity harness; verify identical output, diagnostics, and generated public API fingerprints.

## 7. Frontend, Tooling, Package, and Browser Integration

- [x] 7.1 Route `zirk build`, `zirk run`, `zirk check`, project builds, and package builds through the shared coordinator; verify all commands expand the same fixture to the same checked program and no command executes decorators twice.
- [x] 7.2 Route the browser source compiler through the shared coordinator without adding filesystem or network loading; verify target fixtures and diagnostics match the native frontend using browser compiler tests.
- [x] 7.3 Update IR and native code generation to consume only the final erased checked program; verify `zirk_ir::verify`, native execution, and absence of decorator-only runtime symbols for all target fixtures.
- [x] 7.4 Update package API emission, compatibility fingerprints, documentation extraction, and dependency invalidation to include generated public declarations and omit erased applications; verify a client package can import a generated public member and stale metadata is rejected.
- [x] 7.5 Update IDE semantic snapshots and LSP queries to expose generated public symbols, origin navigation, completion, hover, references, and diagnostics; verify query tests for one generated member and one generated-code error.
- [x] 7.6 Ensure LSP cancellation stops compile-time execution at deterministic phase boundaries and never persists incomplete cache entries; verify a cancelled stale snapshot cannot publish diagnostics or symbols into the next snapshot.
- [x] 7.7 Update formatter and syntax-only editor tooling to round-trip all decorator forms without evaluating decorators; verify no formatter/LSP syntax path executes compile-time code.
- [x] 7.8 Check browser artifact size and supported target parity after interpreter-profile changes; verify `./scripts/check-browser-package-size.sh` remains within its declared limit or update the approved limit with recorded evidence.

## 8. Runnable Demos and Documentation

- [x] 8.1 Add `demo/50-decorador-clase.zrk` to inspect a class and emit a typed public descriptor; verify `cargo run -p zirk-cli --bin zirk -- run demo/50-decorador-clase.zrk` produces the documented output.
- [x] 8.2 Add `demo/51-decorador-atributo.zrk` to generate field validation; verify the valid path succeeds and a paired invalid fixture reports the expected typed validation error.
- [x] 8.3 Add `demo/52-decorador-funcion.zrk` to demonstrate typed function-wrapper composition; verify `cargo run -p zirk-cli --bin zirk -- run demo/52-decorador-funcion.zrk` proves the documented outer/inner call order.
- [x] 8.4 Add `demo/53-decorador-metodo.zrk` for a concrete method wrapper and a paired compile-fail fixture for wrapping a bodyless method; verify both outcomes and their diagnostics.
- [x] 8.5 Add `demo/54-decorador-parametro.zrk` for initialization-parameter validation; verify `cargo run -p zirk-cli --bin zirk -- run demo/54-decorador-parametro.zrk` checks constructor behavior and paired invalid input points to the parameter.
- [x] 8.6 Add `demo/55-decoradores-framework-repetibles.zrk` combining repeatable middleware, dependency/order constraints, a generated static registry, and a pure helper; verify `cargo run -p zirk-cli --bin zirk -- run demo/55-decoradores-framework-repetibles.zrk` succeeds without runtime decorator metadata.
- [x] 8.7 Update `docs/DECORATOR_SEMANTICS.md`, target/authoring tutorials, attribute reference, expansion pipeline, permissions guidance, and compiler/API docs to match implemented pure execution, limits, caching, errors, and erasure; verify all examples compile and internal links resolve.
- [x] 8.8 Update feature matrix, getting-started status, limitations, and roadmap only after the corresponding implementation evidence exists; verify status wording distinguishes parser, semantic, native, browser, tool, and package coverage.
- [x] 8.9 Commit authoritative repository documentation before website synchronization; run `./scripts/sync-website-content.sh`, review all changes in `../zirk-lang-site`, and validate the website against the exact committed Zirk revision.
- [x] 8.10 If project-status evidence changed, review the site's status catalog and run the synchronization with an explicit reviewed `--audit-date YYYY-MM-DD`; verify generated checksums and public implementation claims match the reviewed evidence.

## 9. Full Verification and Release Readiness

- [x] 9.1 Run focused tests for `zirk-lexer`, `zirk-parser`, `zirk-ast`, `zirk-sema`, `zirk-ir`, `zirk-interpreter`, `zirk-decorators`, `zirk-cli`, `zirk-browser`, `zirk-format`, `zirk-ide`, and `zirk-lsp`; verify every package passes before broad validation.
- [x] 9.2 Run all decorator demos through native `zirk run` and browser/interpreter execution where supported; verify expected outputs, diagnostics, wrapper order, registry contents, and no external host operation.
- [ ] 9.3 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `./scripts/check-format.sh`, and `cargo test --workspace -- --test-threads=1`; verify formatting, lint, canonical docs, and workspace tests all pass.
- [x] 9.4 Run `openspec validate implement-native-decorators --strict` and `openspec validate --specs --strict`; verify deltas match canonical specs and every documented scenario is represented by a test or explicit observable validation.
- [x] 9.5 Review benchmark results for cold expansion, warm no-change build, one-target invalidation, repeated groups, and large bounded pure computations; record hardware/toolchain and select documented initial fuel, round, and output limits.
- [x] 9.6 Review `git diff --check`, source/status claims, cache schema, all five target fixtures, runnable demo outputs, and the companion website diff; verify the feature is marked implemented only where the evidence matrix is complete.
