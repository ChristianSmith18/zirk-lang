# Decorator expansion cache benchmark

This record captures the initial cache-path benchmark for native frontend
expansion. Each measurement is one run from the optimized Cargo bench profile.
Elapsed time includes lexing, parsing, semantic checking, and expansion; a warm
hit skips decorator execution but still performs the normal frontend checks.
These timings describe one machine and are not performance guarantees.

## Environment

- Date: 2026-10-31
- Machine: Apple M5 Pro, macOS arm64
- Rust: `rustc 1.94.1 (e408947bf 2026-03-25)`
- Cargo: `cargo 1.94.1 (29ea6fb6a 2026-03-24)`
- Command: `cargo bench -p zirk-decorators --bench decorator_cache`
- Profile: optimized Cargo bench profile
- Compiler revision: working tree with the `implement-native-decorators` change

## Results

| Case | Time | Hits | Misses | Executions | Invalidated entries | Serialized cache bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Cold, two decorated targets | 12.549 ms | 0 | 2 | 2 | 0 | 1,240 |
| Warm, no changes | 1.870 ms | 2 | 0 | 0 | 0 | 1,240 |
| One target argument changes | 6.036 ms | 1 | 1 | 1 | 1 | 1,240 |
| Shared pure helper changes | 10.757 ms | 0 | 2 | 2 | 2 | 1,240 |
| Cold, one repeatable group with 32 applications and a 20-iteration pure helper | 49.956 ms | 0 | 1 | 1 | 0 | 10,495 |
| Warm, same repeatable group | 32.315 ms | 1 | 0 | 0 | 0 | 10,495 |

The single-target case changes one argument without changing its byte length,
so the unrelated target remains reusable. A helper change correctly invalidates
both affected targets. The repeatable case persists one group entry and does not
re-execute the 32 application records on the warm pass. Warm time remains
material because parsing and ordinary semantic checking still run.

## Initial deterministic limits

The following initial bounds are retained. The benchmark is a small workload
check, not evidence for increasing them; deterministic tests cover exhaustion
and confirm that failed output is discarded.

- Compile-time fuel: 100,000 instructions per decorator execution.
- Compile-time allocations: 4 MiB per decorator execution.
- Compile-time call depth: 64.
- Builder operations: 10,000 per decorator execution.
- Expansion rounds: 3.
- Generated nodes: 10,000 per expansion and 100,000 per compilation.
- Generated output: 4 MiB per expansion and 32 MiB per compilation.
- Serialized cache entry: 8 MiB maximum; larger entries are misses.

To reproduce, run the command above from the repository root. The fixture prints
the counters and cache bytes for cold, warm, argument-change, helper-change, and
repeatable-group paths.
