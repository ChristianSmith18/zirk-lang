# Decorator runtime and `.zpkg` benchmark — 2026-10-31

Run with:

```sh
cargo build -p zirk-runtime --release
cargo test -p zirk-cli --test decorator_performance_bench --release -- --ignored --nocapture
```

Each runtime executable performs 100,000 calls. Seven measured samples and one
warm-up are reported separately. The wall-clock interval includes process
startup and output validation; `median_executable_ns_per_iteration` divides
that process duration by the loop count, so it is not an isolated call timer.
Compilation is outside the runtime samples. Executable size includes the
linked runtime. Runtime allocations were not instrumented.

The harness counts static `MakeCallable` IR instructions and the subset whose
closure layouts have captures. In LLVM codegen, a captured `MakeCallable` site
calls `zirk_rt_alloc_callable`; these are potential static allocation sites.
Separate instrumented process runs count registered GC-managed objects using
`ZIRK_ALLOC_STATS=1`. This counter excludes Rust allocator activity, records
objects allocated over the whole process (including later-collected objects),
and is not used in timing samples. It does not represent every allocation by
the linked runtime or operating system. No decorator metadata lookup is emitted.

## Host and compiler

- Host: macOS aarch64.
- Rust: `rustc 1.94.1 (e408947bf 2026-03-25)`, LLVM 21.1.8.
- Profile: Rust release; Zirk LLVM optimization: aggressive.
- Allocator: system allocator.

## Runtime samples after direct-call inlining

| Case | Median process time | Approx. ns/iteration | GC-managed objects (min/median/max) | Static `MakeCallable` sites | Compile/link | Executable bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Plain function | 6.588 ms | 65 | 5 / 5 / 5 | 0 | 253.481 ms | 1,225,528 |
| Transparent `Around` | 6.775 ms | 67 | 5 / 5 / 5 | 0 | 126.132 ms | 1,225,536 |
| Single captured `Around` | 4.660 ms | 46 | 5 / 5 / 5 | 0 | 127.823 ms | 1,225,544 |
| Two repeatable `Around` layers | 6.684 ms | 66 | 5 / 5 / 5 | 0 | 134.551 ms | 1,225,552 |
| Generic `Around` | 6.672 ms | 66 | 5 / 5 / 5 | 0 | 134.247 ms | 1,225,600 |
| Plain variadic method | 18.807 ms | 188 | 200,006 / 200,006 / 200,006 | 0 | 125.687 ms | 1,225,560 |
| Variadic method `Around` | 19.029 ms | 190 | 200,006 / 200,006 / 200,006 | 0 | 126.657 ms | 1,225,560 |

The current run uses 100,000 loop iterations, seven uninstrumented timing
samples plus a warm-up, and seven separate instrumented allocation runs. The
single-wrapper and two-layer cases both inline because each layer forwards
all target arguments exactly once and returns an expression containing that
call. Their `MakeCallable` sites disappear. The variadic method matches the
plain method within the process-startup measurement noise. These samples do
not establish high-volume variadic behavior.

## Before/after allocation-site evidence

The same harness run before the direct-call inliner measured 133 ns per
iteration for one captured `Around` layer and 205 ns for two repeatable layers.
Those cases had respectively 2/1 and 3/2 total/captured `MakeCallable` sites.
After inlining, the captured site count is zero for both cases; medians across
the two post-change runs ranged from 49–63 ns for one layer and 42–66 ns for two
layers. The timings are startup-sensitive, while the IR site reduction is
deterministic. With the previous codegen path, each captured site was inside
the target body and therefore could allocate once per invocation. The current
common forwarding path removes those sites. Dynamic wrappers that branch,
store, repeat, or alter `next` arguments retain the general callable path and
are not represented by this before/after comparison.

## Artifact samples

| Operation | Median | Samples | Other observation |
| --- | ---: | ---: | --- |
| Create `.zpkg` | 20.871 ms | 7 | Artifact size: 172,279 bytes; maximum sample: 1.264 s |
| Verify `.zpkg` | 10.083 ms | 7 | — |
| Import and link client | 110.900 ms | 7 | Includes a fresh `zirk build` process |

The import/link case installs a local `.zpkg`, specializes an unused exported
generic function in the client, and builds the client against the artifact.

## High-volume variadic reproduction and repair

A 2,000,000-call run first reproduced `SIGBUS` for `around_variadic_method`.
The same failure occurred without the decorator, for a variadic method and a
variadic function; an ordinary non-variadic method completed the same loop.
Reusing a prebuilt rest list still failed, while passing that list to an
ordinary `List<Int32>` parameter succeeded. This isolated the failure to the
variadic-call code path rather than `Around`, list growth, or the loop itself.

The crash report showed the fault during a GC-triggered `Vec` allocation in
`enqueue_candidate`, but tracing found a stable three-frame/47-slot task root
set and only four pending roots at each collection. The cause was the LLVM
backend's element staging `alloca`: it was emitted at the current insertion
point, inside the loop. Each variadic call therefore consumed another native
stack slot, and a collection eventually faulted while allocating its mark
worklist. The backend now allocates one staging slot per static collection or
channel helper instruction in the function entry block. Managed staging types
are zeroed and included in the shadow-stack roots.

The fixed decorated 2,000,000-call workload returns `1999999000000` in both
debug and release native runs. The checked-in parity regression also runs
1,000 calls through native and interpreter execution and asserts `499500` from
each. A 100,000-call interpreter run stops at its configured `ZB102`
instruction limit, so that interpreter cap remains the cross-engine workload
boundary. The exact native stress case is
`demo/fixtures/58-variadic-sigbus-repro.zrk`.
