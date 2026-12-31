## Why

After a one-line change, `zirk run` on a small Zirkles server takes 1.8 seconds. Almost all of it is work whose result did not change: the standard library and the framework are checked and generated again each time. A person editing a server wants to save and see the result.

## What Changes

- The compiler generates only the functions a program can reach, and reuses the generated code that did not change.
- The compiler keeps what it already checked while a process stays open, and checks again only what a change can affect.
- New command `zirk watch`: it stays open, notices a saved file, builds, and restarts the program. A build that fails leaves the previous program running.
- `zirk watch` loads the generated code in memory, without linking an executable.
- With an HTTP server, a restart lets the requests in progress finish.
- In the last stage, a change inside functions is applied to the running program, which keeps its memory and connections. Other changes restart it.

**Needs the owner's decision:** whether a `y` given to a permission question is valid for every restart while `zirk watch` stays open. Until it is approved, each restart asks as `zirk run` does.

## Capabilities

### Modified Capabilities
- `zirk-cli-commands`: the `watch` command.
- `zirk-native-codegen`: unreachable functions and reuse of generated code.

## Impact

- Crates: `zirk-ir`, `zirk-codegen-llvm`, `zirk-sema`, `zirk-decorators`, `zirk-cli`, and `zirk-runtime`.
- Builds on `perf/fast-startup`.
- Public documentation of the command line. `../zirk-lang-site` is synchronized after the change is merged.
