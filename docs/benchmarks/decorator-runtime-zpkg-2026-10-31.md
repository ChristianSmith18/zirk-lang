# Decorator runtime and `.zpkg` benchmark — 2026-10-31

Run with:

```sh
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
calls `zirk_rt_alloc_callable`; the counts show potential allocation sites, not
measured runtime allocation totals. No decorator metadata lookup is emitted.

## Host and compiler

- Host: macOS aarch64.
- Rust: `rustc 1.94.1 (e408947bf 2026-03-25)`, LLVM 21.1.8.
- Profile: Rust release; Zirk LLVM optimization: aggressive.
- Allocator: system allocator.

## Runtime samples after direct-call inlining

| Case | Median process time | Approx. ns/iteration | `MakeCallable` sites | Captured sites | Executable bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Plain function | 4.923 ms | 49 | 0 | 0 | 1,225,288 |
| Transparent `Around` | 4.789 ms | 47 | 0 | 0 | 1,225,296 |
| Single captured `Around` | 4.915 ms | 49 | 0 | 0 | 1,225,304 |
| Two repeatable `Around` layers | 6.623 ms | 66 | 0 | 0 | 1,225,312 |
| Generic `Around` | 4.777 ms | 47 | 0 | 0 | 1,225,360 |
| Plain variadic method | 19.366 ms | 193 | 0 | 0 | 1,225,320 |
| Variadic method `Around` | 18.771 ms | 187 | 0 | 0 | 1,225,320 |

The single-wrapper and two-layer cases both inline because each layer forwards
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
| Create `.zpkg` | 17.748 ms | 7 | Artifact size: 172,114 bytes; maximum sample: 1.202 s |
| Verify `.zpkg` | 7.579 ms | 7 | — |
| Import and link client | 105.885 ms | 7 | Includes a fresh `zirk build` process |

The import/link case installs a local `.zpkg`, specializes an unused exported
generic function in the client, and builds the client against the artifact.

## Framework metadata, DI, and route dispatch

The opt-in integration harness is:

```sh
cargo test -p zirk-cli --test framework_performance_bench --release -- --ignored --nocapture
```

On macOS aarch64, the November 6, 2026 run aggregated five metadata records,
constructed a plan for three providers, and bound one route. Cold frontend
processing took 3.080 s and warm frontend processing took 2.942 s. The tracked
system allocator reported a peak live-allocation delta of 128,719,908 bytes
cold and 128,710,881 bytes warm. These frontend measurements include parsing,
type checking, graph construction, and generated factory checking; the warm
case reruns the frontend in the same process and is not a persistent compiler
cache hit. Allocation deltas are not RSS and include compiler infrastructure.

The typed persistence mapping generator processed two fields in 9.174 ms with
a 1,257,520-byte peak live-allocation delta. The harness also ran five batches
of 500 loopback HTTP requests for a generated DI route and a handwritten route.
Generated-route batch times were 46.232–67.313 ms (median 50.216 ms); manual
route times were 41.386–69.000 ms (median 45.391 ms). These are end-to-end
client timings including TCP connection setup and HTTP parsing, not isolated
router-dispatch timings; the observed ranges overlap and do not support a
performance superiority claim.

The generated route table and provider plan contain typed declaration
references and direct calls. Framework graph tests verify generated factories
and handlers resolve through ordinary typing and valid IR; runtime code does
not scan decorator metadata or dispatch callables by declaration-name string.
Wrapper execution remains covered by the runtime and parity measurements
above.

This is a reproducible smoke benchmark, not a scalability ceiling. It fixes
the graph at five metadata records, three providers, one route, and a two-field
mapping. The language/compiler source budgets and descriptor schemas define
accepted bounds; this benchmark does not infer larger supported graph sizes.

## Measurement limit

A separate 2,000,000-call run terminated the `around_variadic_method`
executable with `SIGBUS`. That run is excluded from the table. The cause was
not isolated; the current benchmark uses the smaller complete workload and
does not establish sustained high-volume variadic-call behavior.
