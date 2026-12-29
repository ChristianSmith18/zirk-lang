## Why

Three reviews of `develop` at `904d1d5c` (security, performance, and language status, 26 December 2026) produced one backlog: trust boundaries that need tightening, scaling costs in the collector and the compiler, compiler defects, examples that no longer exercise what they show, and specified surface that is not delivered. This change turns that backlog into one ordered plan so the pieces are built, reviewed, and verified together.

## What Changes

**Trust boundaries**
- **BREAKING** Packages that declare `extern` functions must require the new `native.call` capability, and their native calls need the user's consent. Inspection and diff report native code.
- **BREAKING** Consent is bound to the requester that asked for it. Approvals saved without a requester are no longer honored and are asked for again.
- Prompts, warnings, and history render every resource with control characters escaped.
- **BREAKING** Source files reject bidirectional control characters outside escapes; identifiers that mix confusable scripts produce a warning.
- HTTP/1.1 serving admits connections concurrently within bounds, uses a shorter header deadline, and survives a failed connection.
- Stack exhaustion reports a Zirk failure in every stack, including the root one.
- Dependency advisories are checked in CI, CI downloads and actions are pinned, workflows declare minimal permissions, and the editor extension asks before it runs a compiler that belongs to the open workspace.
- The LLVM and Rust pins are re-evaluated against current code-generation fixes.

**Performance**
- The collector threshold follows live memory.
- Temporary stack storage no longer grows with loop iterations.
- Semantic analysis and safepoint insertion scale with program size.
- Function calls register only live managed roots and poll through direct state.
- `zirk build --release` runs LLVM optimization passes.
- ASCII `String` indexing and length take constant time, and output is block-buffered when it is not a terminal.

**Defects and examples**
- `Concurrent.of(...).first()` compiles with an inferred binding, and `match` destructures tuples.
- Every program in `demo/` and `examples/` runs, prints what it demonstrates, and is executed by the test suite.

**Missing surface**
- Commands: `test`, `bench`, `lint`, `new`, `doc`, `add`, `remove`.
- Library: `std.testing`, `std.sync` (`RwLock`, `Semaphore`, `Barrier`, `Once`), `std.process`, `std.system`, and the specified `std.reflect` identity.
- Language: `fn gen`/`yield` and `|>`.
- Partial areas: range formatting, and decorators on generic constructors and generic contract methods.

**Repository order**
- The seven open decorator changes that repeat the same plan are archived, and their remaining work moves here.

Out of scope: `std.crypto`, the rest of the browser playground, parallel sums, and generational collection, which moved to changes of their own (`deferred.md`); completing the standard libraries that already exist, which has its own change; and publishing a release, updating `main`, merging Dependabot pull requests, and independently hosted registry evidence, which need the owner or an external party.

Public impact: this changes public documentation, syntax examples, normative semantics, feature status, limitations, and roadmap content. `../zirk-lang-site` is an impacted companion repository and must be synchronized from the final committed revision.

## Capabilities

### New Capabilities
- `compiler-scalability`: how analysis and lowering cost grows with program size.
- `zirk-testing`: `std.testing`, test discovery, suites, fixtures, and benchmarks.

### Modified Capabilities
- `zirk-permissions`: native-code capability, requester-bound consent, and safe rendering.
- `zirk-lexical-syntax`: bidirectional controls and mixed-script identifiers.
- `zirk-http`: serving deadlines and failure isolation.
- `zirk-errors`: stack exhaustion on every stack.
- `zirk-object-memory`: adaptive collection threshold.
- `zirk-native-codegen`: bounded stack storage, release optimization, and call overhead.
- `zirk-cli-commands`: `build --release`, `new`, `add`, `remove`, `lint`, `doc`, and `bench`.
- `editor-tooling`: trusted compiler selection.
- `toolchain-bootstrap`: verified toolchain inputs and advisory checks.
- `zirk-pattern-matching`: tuple patterns in native compilation.
- `concurrency-combinators`: inferred result bindings.
- `zirk-standard-library`: `std.process`, `std.system`, `std.sync`, and `std.reflect` delivery.
- `zirk-callables`: generator suspension and cleanup, and pipe precedence.
- `zirk-runtime-io`: output buffering policy.
- `zirk-text-members`: cost of indexed text access.
- `project-status-integrity`: executable demos and examples.

## Impact

- Crates: `zirk-lexer`, `zirk-parser`, `zirk-ast`, `zirk-sema`, `zirk-ir`, `zirk-codegen-llvm`, `zirk-runtime`, `zirk-runtime-core`, `zirk-interpreter`, `zirk-cli`, `zirk-format`, `zirk-lsp`, and `zirk-decorators`.
- `stdlib/std`, `editors/vscode`, `.github/workflows`, `deny.toml`, `demo/`, `examples/`, the handbook, and the status documents.
- Saved approvals without a requester stop applying; projects whose packages call native code must declare it.
- Builds on the portability work of pull request 23.
- Companion repository: `../zirk-lang-site`.
