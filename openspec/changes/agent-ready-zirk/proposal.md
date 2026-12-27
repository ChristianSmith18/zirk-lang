## Why

Agents now write and repair a growing share of code, and models know little Zirk. The compiler already computes types, definitions, fixes, and permission effects, but mostly for editors and people. This change makes that knowledge usable from a terminal, gives agents a tested guide, tightens what an agent-run program may do, and finds compiler defects with generated programs.

The ideas come from a review of Rattle (https://github.com/anthropics/rattle) and of Zirk's own state on 27 December 2026. No Rattle code is used.

## What Changes

**Delivered first**
- `zirk info FILE:LINE:COLUMN` reports the symbol, type, documentation, and definition at a position; `zirk api TARGET` lists the public API of a file, a project, or a standard-library package. Both have a versioned JSON form.
- A short official guide teaches agents to write Zirk. Every program in it is compiled and run by the test suite.
- A development tool generates bounded programs from a seed, runs them in the interpreter, the default build, and the release build, and reports and reduces any disagreement.

**Specified now, implemented after the compiler and permission work of `harden-optimize-complete-zirk` settles**
- Structured diagnostics carry the end of the span and machine-applicable edits; `zirk explain CODE` describes a diagnostic code.
- `zirk run --only` restricts one run to an exact list of resources and never prompts; denials are available as data.
- `zirk package compare` summarizes what changed between two versions of a package: public API, capabilities, native code, and `unsafe`.

**Design only; each needs the owner's approval before it gets requirements**
- Checked preconditions and postconditions.
- Effect limits declared on a function.
- Zirk functions exposed as agent tools.
- Recording and replaying a run.

Nothing here is breaking. Formal proofs, an embedded proof assistant, and a verified backend are out of scope. `zirk test`, `new`, `lint`, and `doc` belong to `harden-optimize-complete-zirk`; manual clocks belong to `complete-standard-libraries`.

Public impact: this affects public documentation, implementation status, and roadmap content, and adds syntax examples. It does not change language semantics. `../zirk-lang-site` is an impacted companion repository: once delivered commands and the guide are committed and merged, its content is synchronized from that revision and its status copy reviewed.

## Capabilities

### New Capabilities
- `agent-guide`: the official guide for agents that write Zirk, and how it stays correct.
- `compiler-differential-testing`: generated programs, comparison between engines, reduction, and sensitivity checks.

### Modified Capabilities
- `zirk-ide-query`: position and API queries outside an editor.
- `zirk-cli-commands`: the `info`, `api`, and `explain` commands.
- `diagnostics-format`: span ends and applicable edits in structured output.
- `zirk-permissions`: per-run limits and structured denials.
- `zirk-packages`: comparison of two package versions.

## Impact

- Crates: `zirk-cli`, `zirk-ide`, `zirk-lsp` (shared hover text only), `zirk-diagnostics` (later), and a new unpublished development crate for differential testing.
- New `skills/zirk/` directory, the CLI reference, and the feature status.
- `zirk-cli` gains a dependency on the existing `zirk-ide` crate. No new third-party dependency is expected.
- Built on the local branch `feat/harden-optimize-complete`; defects found by generated programs are reported to that work, not fixed here.
- Companion repository: `../zirk-lang-site`.
