## 1. Generic and variadic `Around` wrappers

- [x] 1.1 Add positive compiler fixtures for `Around(next)` on generic functions and concrete methods with multiple type parameters, `from` constraints, defaults, labels, and declared errors; verify each remains accepted with the exact callable signature.
- [x] 1.2 Add positive variadic function and concrete-method fixtures covering zero, one, and multiple trailing arguments with explicit spread forwarding; verify argument order and return values in native execution.
- [x] 1.3 Remove the generic/variadic `Around` rejection only after wrapper lowering retains the original generic scope, constraints, defaults, labels, rest parameter representation, and inferred effects; verify focused decorator crate tests pass.
- [x] 1.4 Add native/interpreter parity coverage for generic and variadic wrappers, including method receivers, nested wrapper order, `throws`, and multiple specializations; verify identical output and diagnostics.
- [x] 1.5 Replace the two unsupported `Around` fixtures with regression expectations or runnable positive fixtures; verify neither produces the former `E0497` diagnostic and malformed forwarding still fails through ordinary type checking.

## 2. Repeatable runtime wrapper materialization

- [x] 2.1 Define and test conversion from each repeatable application's evaluated typed arguments to supported literal AST values; verify unsupported values, hidden host effects, and failed constant evaluation produce application-linked errors before runtime code is staged.
- [x] 2.2 Implement hygienic substitution of only decorator-parameter references in a wrapper template, respecting nested scopes and preserving unrelated target parameters; verify tests cover shadowing, named/default arguments, strings, booleans, integers, nullability, and unsupported aggregates.
- [x] 2.3 Materialize one staged wrapper layer per application and preserve source-order composition for `Before`, `After`, `Around`, and checked `Catch`; verify each layer executes exactly once with its own argument values.
- [x] 2.4 Apply expansion-node/byte budgets to all repeated layers and make group staging transactional; verify an over-budget or invalid later application commits no earlier wrapper from the same group.
- [x] 2.5 Add `demo/56-decoradores-repetibles-runtime.zrk` with distinct typed arguments and observable outer/inner order; verify its exact output with native and browser/interpreter execution.
- [x] 2.6 Keep decorator metadata compile-time-only and apply ordinary effect, permission, ownership, resource, concurrency, and safety checks to generated wrapper code; verify the generated code cannot obtain a host capability from compile-time arguments.

## 3. Structured decorator provenance and typed package API

- [x] 3.1 Extend expansion origins with deterministic identity, decorator declaration/application, target identity/kind, phase/operation, generated and original ranges, expansion round, and parent-origin linkage; verify multi-round tests recover the complete ordered chain.
- [x] 3.2 Normalize origin source names relative to the owning package and reject paths outside its root; verify temporary checkouts at different absolute paths produce equivalent origin records.
- [x] 3.3 Build a serializable typed import API from `CheckedProgram`, including module/re-export shape, generic constraints/defaults, parameter labels/variadic/default values, constructor signatures, visibility/mutability, inheritance/conformance, errors, capability requirements, generated declarations, documentation, and ABI references; verify source-package and artifact-import checker results match.
- [x] 3.4 Add deterministic schema-versioned serialization and round-trip tests for package API and provenance; verify origin metadata remains outside the semantic compatibility fingerprint while remaining covered by the artifact digest.

## 4. Deterministic `.zpkg` format and local consumption

- [x] 4.1 Specify the version-1 header, canonical index, entry kinds, path rules, size limits, and SHA-256 integrity-root calculation; verify golden format fixtures document byte-level reproducibility.
- [x] 4.2 Implement bounded reader/writer primitives with normalized package-relative paths, sorted entries, no timestamps/compression metadata, and atomic output replacement; verify unit tests cover truncation, duplicate paths, traversal, size limits, and interrupted writes.
- [x] 4.3 Emit package identity/manifest, typed import API, portable executable IR, source-map metadata, documentation, and provenance graph into `.zpkg`; verify the artifact contains no original source text, `.zrk` entries, `sources/` paths, or `source` entry kinds, and generated declarations remain inspectable without decorator code.
- [x] 4.4 Add CLI package creation and artifact verification commands with stable diagnostics; verify two builds from different checkout roots produce identical bytes and a modified entry is rejected before deserialization.
- [x] 4.5 Extend `path:` package resolution and lock entries to accept verified `.zpkg` files; verify artifact-backed imports use the logical package name, type-check from typed API, link implementation from portable IR, and run after the original checkout is deleted without extracting source files.
- [x] 4.6 Reject unsupported artifact/IR/API schemas, mismatched identity/version, missing entries, invalid provenance links, tampered hashes, and partial/corrupt metadata before importing package declarations; verify each rejection has a focused test.
- [x] 4.7 Preserve source-only provenance metadata without embedding source bytes; verify every API/provenance range resolves to a source-map identity and artifacts built in different checkout roots have identical normalized paths and bytes.
- [x] 4.8 Extend portable IR with verified generic templates, type-parameter substitutions, dependent layout metadata, and exported-symbol records; verify unused exported generic functions and generic methods can be specialized at client call sites without package source.
- [x] 4.9 Link imported package IR with client IR through stable exported symbols and validated ABI layouts; verify methods, constructors, class descriptors, strings, closures, and multiple artifacts resolve without duplicate or missing symbols.
- [x] 4.10 Add API reconstruction/import coverage for modules and re-exports, classes, fields, constructors/defaults, contracts, enums, aliases, functions, errors, capabilities, and generated declarations; verify unsupported or incomplete API data is rejected before code generation.
- [x] 4.11 Add a package fixture containing generic contracts, an exported generic function unused by the package, and decorator-generated public members, plus a runnable client fixture; verify package creation, artifact verification, locked import after checkout deletion, generic specialization, and native execution end to end.
- [x] 4.12 Link package-to-package calls through artifact dependencies and validate the dependency API/ABI identity before emission; verify a source-free client can consume a package that calls a second `.zpkg` without requiring source checkouts or duplicate symbols.
- [x] 4.13 Disambiguate module imports that share the same short module name across distinct packages; verify two packages may both publish `api` and their direct imports resolve to the intended declarations.

## 5. Performance, demos, documentation, and release gate

- [x] 5.1 Benchmark undecorated, single-wrapper, and repeatable multi-wrapper generic/variadic functions and methods, recording executable time per iteration, static callable-allocation IR sites (and measured runtime allocations only when instrumented), code size, source-free artifact build/verify/import/link time, host, and toolchain; verify results identify and address any avoidable runtime metadata lookup or per-call allocation.
- [x] 5.2 Add `demo/57-decorador-around-generico-variadico.zrk` and update decorator demo indexes; verify it demonstrates preserved constraints and rest forwarding with exact expected output.
- [x] 5.3 Update `docs/DECORATOR_SEMANTICS.md`, the decorator handbook, package handbook, CLI/toolchain docs, feature status, current limitations, and roadmap so normative behavior, delivered evidence, and deferred registry/signing scope agree; verify no stale unsupported claim remains.
- [x] 5.4 Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `./scripts/check-format.sh`, focused decorator/package tests, and `cargo test --workspace -- --test-threads=1`; verify all pass and report exact suite counts and any ignored cases.
- [x] 5.5 Run `openspec validate complete-native-decorator-edges --strict`, `openspec validate implement-native-decorators --strict`, and `openspec validate --specs --strict`; verify both active changes and canonical specifications pass.
- [x] 5.6 Review `git diff --check`, all five decorator target regression coverage, wrapper parity, package corruption cases, benchmark evidence, and demo outputs; verify claims in implementation status are supported by observable evidence.
- [ ] 5.7 After the compiler documentation changes are committed, run `./scripts/sync-website-content.sh --audit-date YYYY-MM-DD` with a human-reviewed date, inspect the `../zirk-lang-site` diff, and validate the website repository; report the separate compiler/site revisions and keep remote registry publishing out of the completion claim.
