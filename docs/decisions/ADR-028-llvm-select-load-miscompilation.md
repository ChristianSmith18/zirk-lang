# ADR-028 — LLVM select-of-loads miscompilation and the LLVM pin

- **Status:** proposed
- **Date:** December 26, 2026
- **Revisits:** [ADR-001](./ADR-001-pin-llvm.md)

## Context

[llvm-project#208611](https://github.com/llvm/llvm-project/issues/208611): the SelectionDAG combiner rewrites `select cond, (load p1), (load p2)` into `load (select cond, p1, p2)` without freezing `cond`. When `cond` can be poison, the generated code may read far out of bounds. It was reported on x86-64; the report states that AArch64 and RISC-V did not show it. The combiner itself is target independent.

The fix, [llvm-project#208683](https://github.com/llvm/llvm-project/pull/208683) (commit `f2dfbf06f7db`, merged July 10, 2026), is contained in the tags `llvmorg-23.1.0` and later. The `DAGCombiner.cpp` of `llvmorg-20.1.8` and `llvmorg-22.1.8` has the unfrozen form. `release/20.x`, `release/21.x` and `release/22.x` have no backport, and the LLVM 22.x release milestone is closed.

Zirk uses LLVM in two places:

1. **rustc's LLVM**, which compiles the compiler and `zirk-runtime`, linked into every Zirk program. Rust 1.94.1 has the defect; [Rust 1.97.1](https://blog.rust-lang.org/2026/07/16/Rust-1.97.1/) carries the fix, and the toolchain pin now uses it. This part is resolved and is not what this record decides.
2. **The pinned LLVM 20.1.8** (`inkwell` 0.10, `llvm20-1`), which emits the object code of Zirk programs.

## Exposure of the second use

- `zirk build` and `zirk run` emit with `CodegenOptimizationLevel::None` unless `--release` is given.
- `--release` runs the `default<O2>` IR pipeline and emits at the `Default` backend level. The pipeline can produce the triggering shape, so after it and before object emission the backend freezes the condition of every remaining `select` (`freeze_select_conditions` in `zirk-codegen-llvm`). The combiner then only sees frozen conditions. A test checks the emitted IR.
- Default builds run no IR pipeline and are not rewritten. The combiner still runs for blocks that go through SelectionDAG, and codegen emits `select` instructions of its own, so the defect is considered unlikely there, not impossible.
- The guard covers `select` instructions present in the IR. It does not cover selects that the backend creates itself during instruction selection.

No Zirk program reproducing the defect is known, and none was searched for systematically.

## Availability of a fixed LLVM (checked December 26, 2026)

| Source used today | Platform | Fixed version offered |
|---|---|---|
| [apt.llvm.org](https://apt.llvm.org/) `llvm-toolchain-noble-23` | Linux x86_64 and aarch64 | 23.1.8 |
| [Homebrew `llvm`](https://formulae.brew.sh/formula/llvm) | macOS arm64 | 23.1.8 (no versioned `llvm@23` formula; no Intel macOS bottle) |
| [conda-forge `llvmdev`](https://anaconda.org/conda-forge/llvmdev) and `lld` | macOS x86_64 | 23.1.7 |
| [TyrsDev/llvm-package-windows](https://github.com/TyrsDev/llvm-package-windows/releases) | Windows x86_64 | 23.1.0 to 23.1.8 |

The presence of the static libraries in the 23.x Homebrew, conda-forge and Windows packages was not verified by installing them. [inkwell 0.11.0](https://crates.io/crates/inkwell/0.11.0) offers the `llvm23-1` feature (`llvm-sys` 231).

## Options

1. **Keep 20.1.8 and record the exposure.** No migration work. The defect stays in the backend for as long as the pin does.
2. **Move to LLVM 23.1.x.** Removes the defect. Needs `inkwell` 0.11, `LLVM_SYS_231_PREFIX`, the version check in the build script and scripts, new CI installation and digests on five runners, and a full parity run. Homebrew's unversioned formula would follow future major releases.
3. **Build a patched 20.1.8 from source.** Keeps the API, but adds hours of CI per platform and a private toolchain to maintain.
4. **Move to 21.x or 22.x.** Does not contain the fix.

## Recommendation

Option 1 now, with the guard above for release builds, followed by option 2 as its own change. Option 3 is not worth its cost.

The pin stays at 20.1.8 only while these conditions hold. It must move when any of these happens:

- the `select` guard is removed, or a backend path is added that emits optimized objects without it;
- a Zirk program is found to be miscompiled by this defect;
- Homebrew, apt.llvm.org or conda-forge stop serving 20.1.8.

Revisit no later than March 31, 2027.
