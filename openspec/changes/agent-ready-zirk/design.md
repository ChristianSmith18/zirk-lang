## Context

See `proposal.md` for motivation. What shapes the approach:

- `zirk-ide` answers position queries over a checked program and does not depend on `zirk-cli`, so `zirk-cli` can use it without a cycle. Its positions are zero-based and count UTF-16 units; diagnostics are one-based and count characters.
- The frontend has a lenient mode that keeps semantic information for files with errors.
- `PackageApi` lists public names but not full signatures.
- `--json` diagnostics give a start position, cause, and help. The LSP has quick fixes that the CLI does not show.
- Permission effects are inferred through calls, and consent is exact, signed, and bound to the requester.
- The interpreter covers a subset of programs and has instruction limits. Compiled programs have no memory limit of their own.
- Other work is editing `checker.rs`, `lower.rs`, `emit.rs`, and the diagnostics crate at the same time, on a machine with two shared build slots.

## Goals / Non-Goals

**Goals:** reuse what the compiler already knows; keep the first wave away from files that other work is changing; give every machine-readable form a version; measure whether agents do better.

**Non-Goals:** an MCP server in this change, proofs, a daemon, new syntax without the owner's approval, and fixing compiler defects that the generator finds.

## Decisions

**D1. Three waves.** Wave A (guide, queries, differential testing) starts now because it adds files or small entry points. Wave B (diagnostics, run limits, package comparison) starts when the related work is integrated. Wave C stays in design. Alternative considered: wait for everything; it would delay work that conflicts with nothing.

**D2. Queries live in a new `zirk-cli` module over `zirk-ide`.** `main.rs` only dispatches. The CLI converts character columns at the boundary, in one tested function. Alternative considered: ask a running language server; it needs a session for a single question.

**D3. JSON answers are objects with `version: 1`.** A reader can refuse a version it does not know. Adding a field does not change the version; changing or removing one does.

**D4. An MCP server is a later, thin adapter over these commands.** Agents with a terminal can use the commands directly, and the commands are testable without a protocol.

**D5. The guide is one page plus references under `skills/zirk/`.** Fenced blocks carry a marker: a runnable program with expected output, a program that must be rejected with a code, or a fragment. A test reads the Markdown itself, so there is no second copy to drift. `zirk new` can include the guide once that command exists.

**D6. Agent success is measured with a small fixed task set.** Tasks, acceptance checks, and a record form are stored with the guide. Runs are manual, because they cost tokens and vary; results state the model, attempts, and date and are not a gate.

**D7. The generator is an unpublished Rust crate with its own seeded generator.** It builds typed programs, so nearly all are valid, and starts with integers, booleans, strings, functions, control flow, classes, enums, `match`, lists, and maps. Integer operations stay in range or fail in a defined way. Alternative considered: mutate the existing corpus; it mostly gives invalid programs, though the corpus remains a good second source.

**D8. Limits are external.** The tool accepts a runner prefix, which on a shared machine is the turn script's program mode, and enforces its own time, output, and memory limits as well. Campaigns are run on purpose; the ordinary suite only runs a small fixed set.

**D9. Faults are planted in the intermediate form, not in the compiler's source.** Each fault then costs one run instead of one rebuild. It tests the generator and the comparison, not the compiler's own tests; source-level mutation can follow if build capacity allows.

**D10. A run limit only narrows.** `--only` intersects with saved consent. It constrains the program, not the process that started it: anything running as the user, an agent included, keeps the user's authority. A stronger separation needs an operating-system sandbox and is outside this change. Alternative considered: temporary grants from the command line; an agent could then approve its own request.

**D11. Package comparison never executes code** and works from declarations, manifests, and checked source. Authority changes come first in the report because they matter most to a reviewer.

### Design notes for wave C

These are starting points for the owner's decision, not requirements.

- **Checked conditions.** Conditions on entry and exit, evaluated in development and tests, and usable to generate test cases. `contract` already means an interface and `requires` already lists capabilities, so neither word is free. A decorator form avoids new grammar, but needs a way to name the result and the value before the call. Open: whether release builds keep them, and whether conditions may have effects.
- **Effect limits.** A function states which capabilities it may reach, and the compiler rejects more, naming the call path. The specification keeps permission syntax out of `Fn`, so this fits a decorator over the effects already inferred. Open: calls through callbacks whose effects are unknown.
- **Functions as tools.** A package, not a language feature: a decorator derives a JSON Schema from a signature and its documentation, and each tool carries its capabilities. It can reuse the OpenAPI and JSON Schema work. Open: transport and the current protocol version, to be checked when it starts.
- **Record and replay.** Start with the interpreter, whose optional trace observes without affecting the program. Native replay needs control of scheduling, time, and input. Open: whether the interpreter alone is useful enough.

## Risks / Trade-offs

- [The base branch changes while wave A is built] → small commits, new files, and one merge from the base before delivery.
- [Generated programs exhaust the machine] → bounds by construction, external limits, one program at a time.
- [The generator finds the same defect repeatedly] → group findings by kind and allow a known finding to be excluded with a reference.
- [A guide in the repository is taken as a promise] → only delivered features, checked by tests.
- [`zirk info` and the editor drift apart] → both use the same query functions, with a test comparing their answers.
- [Agreement between engines is not correctness] → they share the frontend; the generator's own expected values are a later addition.

## Migration Plan

Everything is additive. Each wave merges locally after review; pushing and merging to `develop` need the owner's authorization. Rollback is per merge commit.
