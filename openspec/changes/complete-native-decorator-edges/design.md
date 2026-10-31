## Context

See `proposal.md` for motivation and `specs/zirk-decorators/spec.md` plus `specs/zirk-packages/spec.md` for externally visible requirements. The current wrapper path rewrites a callable into nested local lambdas, explicitly rejects `Around` when the target has generic or variadic parameters, and stages one static wrapper body per repeatable group. The repeatable application records already preserve each typed argument, but wrapper materialization does not bind those values. Package inspection currently returns a source-oriented summary with string declarations; package artifact plans are deliberately non-publishable, and dependency loading currently resolves source trees rather than portable `.zpkg` files. The `.zpkg` boundary in this change is source-free: a consumer must compile from the checked API and portable IR in the artifact, without extracting or rebuilding package source files.

## Goals / Non-Goals

**Goals:**

- Reuse ordinary type checking and effect inference for generated wrapper layers, including outer generic parameters and constraints.
- Bind each repeatable application's compile-time values into its own hygienic runtime layer and stage the entire group transactionally.
- Make `.zpkg` the deterministic, source-free portable boundary for package API, executable IR, documentation, source-map metadata, and decorator origins, and verify it before any package content is trusted.
- Keep generated behavior as ordinary statically checked code; do not preserve decorator declarations or applications for runtime reflection.
- Measure wrapper invocation overhead and archive build/verification cost on representative fixtures.

**Non-Goals:**

- Remote registries, remote download/upload, release signing, yanking, and registry authentication.
- Changing the five decorator targets, dependency/order semantics, purity boundary, three-round expansion cap, or existing wrapper-combination rules.
- Arbitrary AST mutation or allowing untyped string operations to bypass builders and semantic validation.
- Changing public API compatibility policy beyond serializing the typed API data required by package consumers.

## Decisions

### 1. Preserve the target's generic scope and variadic parameter representation

Keep wrapper expansion inside the decorated callable's body so target type parameters and their checked constraints remain lexically available to generated code. Build every synthetic layer from the exact target parameter records, preserving names through hygienic renaming, labels, defaults, and variadic flags. Calls to `next` that forward a rest binding use explicit spread semantics; calls synthesized by the compiler retain the existing `Arg::is_spread` representation. Do not erase constraints or monomorphize during decorator expansion. Run normal semantic checks after all layers have been inserted.

This reuses the compiler's existing specialization and callable checking rather than inventing a second generic wrapper type system. A module-level helper scheme was considered, but it would need a separate public-hidden generic signature model and special receiver handling for methods.

### 2. Bind repeatable values before runtime wrapper generation

Treat a repeatable `Wrap` as one compile-time group but materialize its wrapper template once for each application record. Evaluate every argument through the existing pure compile-time entry point, convert only supported serializable typed values to source-independent literal AST nodes, and substitute only free references that resolve to the decorator's declared parameters. Preserve lexical shadowing and generate distinct hygienic local names for each layer. Reject unsupported values with the application span; do not embed source expressions that would re-evaluate at runtime.

Sort the staged layers by source application position and compose them using the established outer-to-inner rule. Count all generated layer nodes and substituted bytes against the existing per-expansion and whole-compilation budgets. No layer is committed unless every application value, substitution, and normal semantic check succeeds.

The alternative of accumulating arbitrary strings through `wrapper.add` is rejected: it does not define executable behavior or a typed runtime contract. The documented repeatable wrapper example will instead demonstrate actual per-application wrapper code and typed argument binding.

### 3. Use a versioned deterministic container with a canonical index

Define `.zpkg` as a small uncompressed container with a fixed magic/version header, a canonical manifest/index, and content entries ordered by normalized package-relative path. The index records each entry's byte length, media/schema kind, and SHA-256 digest; an artifact root digest covers the canonical index and all entry bytes. Exclude timestamps, filesystem ownership, absolute paths, and compression metadata. Write to a sibling temporary file and atomically replace the destination only after every entry and digest has been produced.

The reader applies limits to header, index, entry count, individual entry size, total expanded bytes, and path length. It rejects duplicate or non-normalized paths, traversal components, unknown required entry kinds, malformed JSON, unsupported schemas, digest mismatches, and invalid provenance references before deserializing portable IR or exposing API data. The custom uncompressed container is preferred over ZIP because it avoids timestamp/compression variability and decompression bombs while remaining streamable and directly verifiable.

### 4. Serialize one typed package interface and a separate provenance graph

Build the public API from `CheckedProgram`, not declaration-name strings. The API record carries public callable/type/contract signatures, generic parameters and constraints, visibility, mutability, `throws`, inferred capability requirements, generated descriptors/members, and documentation. Keep decorator provenance as a separate stable graph so adding or moving a decorator does not silently alter semantic API compatibility when the public contract is identical. Each graph node has a deterministic package-scoped identifier, explicit decorator declaration/application/target/phase/range fields, and an optional parent identifier. Store only normalized package-relative source names. The artifact integrity root covers both the API and provenance entries.

This avoids conflating provenance changes with source compatibility while allowing tooling to inspect the complete generation chain without executing decorators. The `.zpkg` reader validates all graph references and can return diagnostics pointing to the package-relative original spans.

### 5. Keep package artifacts source-free and make their API sufficient to compile clients

Version 1 SHALL NOT contain original `.zrk` files, source snippets, or a `sources/` entry tree. `source-map.json` records only normalized package-relative file identities, original byte lengths, and content hashes; API and provenance ranges refer to those identities. These hashes support diagnostics and provenance checks but do not make source text recoverable. Documentation remains a distinct documentation entry and is not used as compiler input.

`public.api.json` must carry enough checked declaration data to recreate the package's import surface without reading implementation files: module and re-export shape, public declaration and member signatures, generic constraints and defaults, parameter labels/variadic/default values, constructor signatures, field mutability, inheritance/conformance data, and source/provenance references. Package-private layout and ABI data required by type checking and code generation belongs in versioned portable IR/ABI records rather than in generated source shims. The compiler must load these records directly; it must not reconstruct a package by parsing a generated copy of the original sources.

Portable IR must include implementations needed by clients and a portable representation of generic bodies that can be specialized at the client call site. The current lowerer emits generic functions only for specializations already observed in that compilation, so serializing the current `Module` alone is insufficient for a package that exports a generic function unused by its own sources. The artifact schema therefore includes explicit generic IR templates (and the substitution/type-layout metadata needed to specialize them) or a verified equivalent. Artifact import verifies those templates, specializes them using client call-site types, resolves exported symbols, and links package code with the client module. It does not re-run package decorators or recompile package source.

### 6. Load local artifacts through the existing logical package name

Allow the existing `path:` dependency source to resolve either a package directory or a `.zpkg` file. Both forms retain the manifest's logical package identity, and source imports continue to use that identity. Record the artifact digest in the lockfile and reject identity, version, schema, or digest mismatches before the client compiler imports public API or IR. Source directories keep the existing source-backed development path; artifact dependencies use only the verified API and IR payload and never require the source checkout.

Remote registry/Git transport is not needed to establish the artifact format and is deferred. It will consume the same verified archive interface later.

### 7. Keep wrapper execution statically generated and benchmarked

Repeatable arguments become ordinary typed constants in the generated layer; no runtime decorator table, reflection lookup, or per-call metadata scan is added. Retain direct checked calls and the compiler's existing specialization path. Benchmark undecorated, one-layer, and multi-layer function/method calls for generic and variadic targets, including allocations and code size where the harness can measure them. Optimize any per-invocation allocation or dispatch regression found before declaring the feature complete; record the host, toolchain, fixture, and methodology.

## Risks / Trade-offs

- **Generic closure checking may expose unsupported IR/codegen combinations** → Add small semantic, interpreter, and native fixtures first; if the current lambda representation cannot preserve a generic callable contract, generate typed hidden helpers without weakening the public signature.
- **Variadic forwarding could accidentally pass the rest collection as one element** → Require zero/one/many argument parity and assert exact order in both native and interpreter engines.
- **Compile-time values could capture application names or be re-evaluated at runtime** → Convert evaluated typed values to literal AST only, reject unsupported values, and test side-effect rejection before wrapper insertion.
- **Repeatable groups could multiply code size or runtime overhead** → Charge layer count and bytes to the existing expansion budgets, benchmark one and many applications, and retain transactional failure behavior.
- **A custom container format adds a long-lived compatibility contract** → Version the header, index, entry schemas, and IR separately; document canonical encoding and add golden byte fixtures plus corruption tests.
- **Source paths in package metadata could disclose checkout details** → Strip the package root, normalize separators, reject escapes, and assert byte-identical builds from different temporary roots.
- **The current IR omits generic bodies with no in-package call site** → Add verified generic IR templates and client-side specialization before claiming generic artifact imports; a typed signature by itself is not executable implementation.
- **Portable IR and public API may disagree on exported symbols or ABI layout** → Add stable export/ABI records, validate them against the typed API before linking, and reject missing or mismatched implementations.
- **Source-free API metadata may omit a detail needed by the existing checker** → Expand the versioned API schema and import path; do not put original source text or source-shaped implementation bodies into the artifact as a workaround.
- **Full-suite Clippy or tests can surface unrelated repository debt** → Run the exact workspace gate after changes and classify any remaining failure by current baseline evidence; do not mark the task complete on focused results alone.

## Migration Plan

1. Add wrapper fixtures and package API/IR conformance fixtures, including a package with an unused exported generic function; keep source-package resolution as the development path.
2. Implement version-1 source-free artifact writing and verification, then implement API/IR import and linking (including generic client-side specialization); lock digests distinguish artifact inputs from source-tree fingerprints.
3. Update the package handbook and CLI help with artifact commands, format limits, and failure behavior.
4. Update decorator semantics and demos for generic/variadic `Around` and per-application repeatable wrappers, then update status/limitations only after native and interpreter evidence passes.
5. After the compiler-repository docs are committed and the sibling website remains clean, run the prescribed content synchronization with an explicitly reviewed audit date and review the website diff. Remote package publishing remains unavailable.

Rollback removes artifact dependency use from affected manifests and rebuilds from source package directories. The versioned reader can continue rejecting unknown schemas, so a future incompatible format does not require interpreting v1 data as a newer format.
