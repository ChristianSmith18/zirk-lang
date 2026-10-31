# Browser package size and behavior review

This review compares the current pre-decorator browser compiler with the
bounded native-decorator implementation. It records the baseline used to
refresh the artifact budgets and the behavior check used by the package build.

## Build inputs

- Target: `wasm32-unknown-unknown`, with `zirk-browser` default features disabled.
- Release profile: `CARGO_PROFILE_RELEASE_OPT_LEVEL=z`, workspace LTO enabled.
- Toolchain: `rustc 1.94.1 (e408947bf 2026-03-25)` and Cargo `1.94.1`.
- Packaging tools: `wasm-bindgen 0.2.128` and `wasm-opt 133` with `-Oz`.
- Baseline source revision: `37f90a2b3d9d5c56c4653b704e2c9424877acebb`.
- Decorator source revision: `eb5f28c53bbb90d390bcdc85ef305b72789417c2`.
- Reproduction: `./scripts/build-browser-package.sh dist/zirk-browser-decorators-final`.

The previously recorded package in `dist/zirk-browser` dates from September
and is not a valid size baseline for the current temporal and compiler
features. Both measurements below use clean source revisions and the same
target, release options, wasm-bindgen, wasm-opt, and compression commands.

## Measured artifact sizes

| Build | Raw bytes | gzip bytes | Brotli bytes |
| --- | ---: | ---: | ---: |
| Before decorators | 10,064,489 | 3,190,322 | 2,230,537 |
| Bounded decorators | 10,418,783 | 3,328,521 | 2,328,737 |
| Increase | 354,294 (3.52%) | 138,199 (4.33%) | 98,200 (4.40%) |

The updated warning budgets begin at 11,000,000 raw, 3,500,000 gzip, and
2,450,000 Brotli bytes. Error budgets begin at 11,700,000 raw, 3,750,000 gzip,
and 2,620,000 Brotli bytes. This leaves about 5% before warning and 12% before
error for the measured package.

The final package manifest records source revision `eb5f28c53bbb90d390bcdc85ef305b72789417c2`,
WASM size 10,418,783 bytes, and SHA-256
`c16c5bc4c90b729b0db13f1c609073ef495ed8860322f5a73ef7198f9be9b5ce`. The
official size check passed at all three compression levels.

## Behavior and target parity

`verify-browser-package-behavior.mjs` produced the same digest before and after
`wasm-opt`, and the pre-decorator and decorator builds match across all 389
cases: `08dc1e63dc9dc76cf715388b75aa41b762a1a3da17f54795527c1958a3755487`.
The browser profile has one explicit limitation: the native worker-backed
incremental JSON reader currently prints `reader push failed`; the verifier
checks that known result and reports it separately instead of treating the
browser stream as supported. The output is identical in the baseline and
decorator builds.

`cargo test -p zirk-browser --test decorator_parity -- --test-threads=1`
passed for class, attribute, function, method, parameter, wrappers, thrown
errors, generic/override expansion, and a later bounded expansion round. It
checks native/browser outputs and diagnostics for the supported decorator
subset.
