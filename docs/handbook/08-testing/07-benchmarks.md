# Benchmarks

`@bench` functions live in `*.bench.zrk` files and run through `zirk bench`,
which compiles them optimized and keeps the language checks. It is available on
Unix hosts.

```zirk
import { Bench } from std.testing;

fn parse(source: String): Int32 {
    mut commas = 0;
    for character in source {
        if character == ',' {
            commas = commas + 1;
        }
    }
    return commas;
}

@bench
fn parse_manifest(bench: Bench): Void {
    mut source = "name,version,target";
    bench.measure((): Int32 => parse(source));
}
```

A benchmark calls `bench.measure` once, with a function without parameters. Code
outside it prepares input; the function is the measured operation and runs many
times, so reset any state it changes. Return what it computes, so that the work
cannot be left out as unused, and take inputs from variables rather than
writing them as literals.

The runner finds how many calls make a sample of at least 5 ms, discards three
warm-up samples, and takes 30 samples (`--samples`), stopping earlier after
3 seconds once it has 5. Benchmarks run one at a time.

```bash
zirk bench
zirk bench --file src/parse.bench.zrk --tag parser --samples 50
zirk bench --report json > baseline.json
zirk bench --baseline baseline.json --max-regression 10
```

A report gives, per benchmark, the median time of a call, the quartiles, the
range and every sample, together with the Zirk version and build, the profile,
operating system, architecture, processor and number of processors. A benchmark
is evidence, not a guarantee independent of hardware.

`--baseline` shows how each median moved. A baseline measured by a different
build of Zirk or on a different kind of machine is refused unless
`--allow-different-environment` is given, and then the difference is stated.
Timing never fails a run by itself: only `--max-regression`, in percent of the
baseline median, does. The exit status is 1 for a failed benchmark or an
exceeded limit, 2 for invalid arguments, a file that does not compile or a
refused comparison, and 3 when the runner could not do its work. The baseline is
never rewritten.

`timeout:` bounds a benchmark as it does a test (60 seconds by default). Percentiles beyond the
quartiles, outlier detection and allocation metrics are planned.

---

**Previous:** [← Test Runner](06-test-runner.md) · **Next:** [ Packages](../09-packages/README.md)
