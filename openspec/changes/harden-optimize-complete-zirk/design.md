## Context

See `proposal.md` for motivation. Constraints that shape the approach:

- Consent already lives in a signed, user-owned record outside the repository and is checked at the protected operation, never at startup. New authority must fit that model.
- `zirk-permissions`, `synchronization`, `zirk-http`, `zirk-callables`, and `zirk-cli-commands` already specify much of the missing surface. This change delivers those requirements and adds deltas only where behavior is new.
- `checker.rs` and `lower.rs` are each about 41,000 lines, so parallel work conflicts easily.
- Native, interpreter, and browser engines must agree for the supported corpus.
- LLVM optimization is only safe if generated code has no uninitialized or undefined reads.

## Goals / Non-Goals

**Goals:** close each backlog item with a regression test that fails without the fix; keep every wave integrable by itself; leave no build residue.

**Speed target:** a release build is faster than the fastest of C++, Rust, Java, Bun, Node, and Python on each of the eight benchmark programs, and keeps overflow, index, and NaN errors. The mark to beat, in seconds, on an Apple M5 Pro on 27 December 2026:

| Program | Zirk before | Fastest | Language |
|---|---|---|---|
| Recursive calls | 3.76 | 0.14 | C++, Rust |
| Decimal simulation | 0.76 | 0.10 | C++, Rust |
| Matrix product | 0.47 | 0.08 | C++, Rust |
| Prime sieve | 0.68 | 0.14 | Rust |
| Quicksort | 0.74 | 0.28 | C++ |
| Integer map | 1.91 | 0.12 | Rust |
| Text and text map | 2.52 | 0.13 | C++ |
| Short-lived trees | 3.15 | 0.08 | Java |

This is a target, not a result: prototypes reached about 1.6 times the time of C++ and Rust on average. Only results of the real compiler are published.

**Non-Goals:** incremental compilation caches, a sandbox for native code, cross-linking for non-host targets, FIPS certification, and self-hosting.

## Decisions

**D1. Work in waves on one integration branch.** Order: trust boundaries, performance and defects, tooling, library, language, partial areas, documentation. Each task group is built in its own worktree and branch, reviewed, merged locally, and removed. Alternative considered: one pull request per item; it multiplies CI runs and conflicts in the two large files.

**D2. Native code is a runtime-checked capability named `native.call`.** A package that declares or calls `extern` without requiring it is rejected at compile time. The first native call from a dependency asks for consent bound to that package; denial raises a catchable `PermissionDeniedError` before the call, because an `extern` signature has no `Result`. The application's own native code is reported by inspection but not gated: its author already controls it. Alternative considered: a build-time gate; it would contradict the rule that missing consent never blocks compilation.

**D3. Requester identity is part of the saved scope, not a filter over it.** Every scope set becomes keyed by requester, as filesystem operations already are. Approvals in the old shape verify but grant nothing. Alternative considered: assigning old approvals to the application; it would guess who was approved.

**D4. Escape at rendering, validate at the boundary.** One rendering helper escapes C0/C1, line and paragraph separators, and bidirectional controls for prompts, warnings, history, and inspection. Resources keep their real value for matching.

**D5. Bidirectional controls are an error everywhere in source, including comments and strings.** `\u{...}` escapes remain valid. Mixed-script identifiers warn instead of failing, so legitimate non-Latin identifiers stay usable.

**D6. The collector threshold becomes `max(configured minimum, 2 x live bytes)` after each collection.** An explicit `ZIRK_GC_THRESHOLD` sets the minimum. This trades peak memory for amortized linear cost.

**D7. Allocas go to the entry block through one helper.** Slots that hold keys or aggregates are fully initialized, padding included, before their bytes are compared or hashed. This is what makes D8 safe, so both are validated together.

**D8. `--release` runs the LLVM `default<O2>` pipeline; the default build stays unoptimized.** Acceptance is the whole corpus matching in both modes.

**D9. Roots and polls.** Only functions with live managed values register frames, and only for live slots. Cancellation and pending-exception state is read from directly addressable per-task state, with the slow path called only when set. Delivered after D7 and D8 so its effect is measured on optimized code.

**D10. HTTP serving uses the existing structured tasks.** `serve_forever`, `serve_many`, and `serve_and_close` share one bounded admission loop. A connection failure is reported to that connection and never ends the loop.

**D11. Tests are ordinary programs.** `zirk test` generates a runner program per spec file and runs it as a child process, so crashes, timeouts, and permissions stay isolated and no test code enters release binaries.

**D12. Generators reuse stackful coroutines** from the executor rather than adding a state-machine transform. Abandoned generators unwind their coroutine to run cleanup.

**D13. Cryptography wraps the libraries already in the tree** (`ring`, RustCrypto) and exposes only specified constructions. Algorithms without a maintained implementation stay documented as unavailable instead of being hand-written.

**D14. Toolchain pins move only with an ADR.** The LLVM task first establishes which release carries the needed fix and whether all three platforms provide it, then either moves the pin or records why not.

**D15. Status copy is written from evidence.** A row changes in the feature catalog only with a named passing test. Website status text is reviewed, not generated.

## Risks / Trade-offs

- [Two large files are edited by several groups] → groups that touch the same region run one after another, and each merge is followed by the affected suites.
- [Requester-bound consent re-asks users] → it happens once per scope and is described in the release notes.
- [Optimized builds expose latent undefined behavior] → differential corpus run in both modes before the flag is offered.
- [Adaptive threshold raises peak memory] → bounded to twice the live size, with the configured minimum still available.
- [Concurrent serving changes handler ordering] → `HTTPServerOptions` keeps a limit of one for sequential behavior.
- [Scope is large] → waves are independent; an unfinished wave does not block an earlier one.
- [Parallel builds fill the disk] → every command runs through `scripts/artifacts.py`, and worktrees are removed when merged.

## Migration Plan

1. Merge each wave locally after review; push only when the owner authorizes it, in one batch, after the full local suite.
2. Security-sensitive details stay out of issues and pull request text until the fixes are released.
3. Rollback is per merge commit. Old approval records are left in place, so reverting D3 restores them.
4. After documentation is committed, run `./scripts/sync-website-content.sh` with a reviewed audit date and commit the website separately.
