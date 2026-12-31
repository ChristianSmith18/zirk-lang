## Where the time goes

Measured on 31 December 2026 with the `items` example of Zirkles, 150 lines over 707 of framework. A sampled `zirk build` after a change, 1.4 s in total, with other work running on the Mac:

| Part | Share |
| --- | --- |
| Checking, decorators included | 46 % |
| Generating code | 42 % |
| Linking | 7 % |
| The rest | 5 % |

The complete `zirk run` after a change, measured apart: 1.8 s. It includes 0.15 to 0.25 s that macOS takes to check each new executable before it starts, also for a C program of one line.

The program has 1614 functions of its own object, and the linker keeps 514. Two thirds of the generated functions are thrown away.

## What the fast tools do

- **Vite** compiles one file when the browser asks for it, never links, and replaces a module in the open page. It announces updates under 50 ms. It does not check types: it leaves that to the editor. ([features](https://vite.dev/guide/features.html), [why](https://vite.dev/guide/why.html))
- **Dart** replaces methods inside a running program and keeps its objects. It refuses some changes, such as a class that becomes an enum, and then the program goes on as it was. ([hot reload](https://dart.googlesource.com/sdk/+/stable/runtime/docs/hot-reload.md))
- **Subsecond**, for Rust, sends every call through a table and changes the table. It does not support a class whose fields changed: old objects would crash the new code. ([docs](https://docs.rs/subsecond/))
- **rust-analyzer** is built so that typing inside a function never invalidates what is known about the others. ([architecture](https://github.com/rust-analyzer/rust-analyzer/blob/d7c99931d05e3723d878bea5dc26766791fa4e69/docs/dev/architecture.md))

Zirk must check types, because its code cannot be generated without them. The rest applies.

## Loading code without an executable

Tried on 31 December 2026 with the `llvm-jitlink` of LLVM 20, objects from the current compiler, and the runtime built once as a library:

| From the generated object to | Executable | In memory |
| --- | --- | --- |
| first output of a one-line program | 60 to 100 ms of linking + 180 to 220 ms | 25 to 26 ms |
| permission question of `items` | not measured with a new executable | 38 to 61 ms |

A new dynamic library does not avoid the check: 150 ms, like an executable. The first use of the runtime library took 0.55 s, once.

Not tried: debug information, exceptions across loaded code in every case, a server answering requests, and Linux and Windows.

## Stages

Each stage is useful alone, is measured before the next one starts, and can be the last. Targets are for `items`, from saving to the program being ready, and are estimates.

| Stage | What it adds | Target | Size and risk |
| --- | --- | --- | --- |
| 1 | Generate only reachable functions, in every build | 1.4 s | small, low |
| 2 | `zirk watch`, loading the code in memory | 1.1 s | medium, medium |
| 3 | Reuse generated code | 0.9 s | medium, medium |
| 4 | Keep checked code in memory while watching | 0.2 s | large, high |
| 5 | Replace functions in the running program | 0.2 s or less, and nothing restarts | large, high |

`zirk run`, `zirk build`, and release builds go on producing an ordinary executable with LLVM.

### Considered and left out
- **Another code generator.** Cranelift saves between nothing and about 30 % of a Rust build ([2026 goal](https://rust-lang.github.io/rust-project-goals/2026/improve-cg_clif-performance.html)). TPDE announces 10 to 20 times less than LLVM, but its documentation lists only ELF targets, so not macOS ([docs](https://docs.tpde.org/)). After stage 3 little code is generated, so a second generator to maintain would gain little.
- **The interpreter.** It exists for compile-time code. A server would need all of the runtime in it, and would behave differently in development.
- **Running before checking, as Vite does.** A program with type errors has no code to run.

## Decisions

### Reachable functions
Lowering already yields every function. Before generating, a walk from the entry point follows calls, function values, and the tables of each class and contract. A table counts as used when its class is created or named in reachable code. When in doubt the function stays: a function left over costs time, and one left out would not link, so a mistake is an error at build time and never a wrong program. Precompiled packages keep what they export.

### Reusing generated code
The functions are divided into groups by the file they come from. Each group becomes its own object. The key of an object is the digest of the exact input of LLVM for that group, with the target, the options, and the compiler. Building that input takes 4 % of the time; machine code takes 35 %. Since the key is the whole input, a stale object cannot be taken for a current one.

Names and numbers inside a group must not change because of another group. Today lambdas and class layouts are numbered over the whole program, so a new lambda would invalidate every group after it. Names come from the file and the position within it instead.

Objects live with the records of built programs, private to the user, and their content is verified before use. Release builds keep one group: the optimizer works across functions.

### Keeping what was checked
Only a process that stays open does this; nothing checked is written to disk. A function body is checked again when its text or a declaration it used changed. Declarations are always checked. A decorator runs again when its text, its target, or what it read changed. If the set of declarations changes, everything that could see it is checked again.

This is the largest and riskiest stage, because the checker works on a whole program. A test mode builds both ways and compares diagnostics and generated code; the corpus and the examples run in it.

### Watching
`zirk watch` takes the arguments of `zirk run`. It watches the sources, the local packages, `.zkinit`, and `zirk.lock`: the files a build recorded as its inputs. Changes that arrive together make one build. A build overtaken by a new change is cancelled.

When a build fails, the errors are shown and the previous program goes on. When it succeeds, the program receives the signal of Ctrl-C, has a limited time to finish, and the new one starts. If the program ends by itself, `watch` waits for a change.

### Loading in memory
The program still runs in its own process, so it cannot damage `zirk watch`, and ends with everything it started. That process is a fixed program shipped with Zirk, which holds the runtime and loads the objects. Permissions are asked and enforced by the same runtime. Nothing is loaded that this compiler did not just generate, or that does not match its digest.

If Zirk is later signed for distribution with the hardened runtime of macOS, only that program needs the entitlement to load code.

### Restarting a server
Until stage 5, the old server stops accepting, finishes its requests, and then the new one opens the port. A client that connects in between can be refused.

### Replacing functions in a running program
Calls between functions of the user go through a table, only under `zirk watch`. A change is applied when all of it can be:

- **A body, or a new function:** the table is updated. Calls in progress finish with the old code. Objects, singletons, and connections stay.
- **Fields of a class, an enum, a contract, a global, the start of the program, or a decorator that changes any of them:** the program restarts, and `watch` says why.

An object made with the old layout is never given to code that expects the new one. In a Zirkles server, editing a handler is the first case. Adding a route changes the generated table of routes, which is a function, so it is meant to be the first case too; this needs a trial.

### Permissions
Restarting creates a new program, and today a `y` ends with the program. With stage 5 the program does not end, but its code changes. The proposal is that, inside one `zirk watch`, an answer remains valid for the same operation asked by the same package, until `watch` closes. An operation not asked before is always asked, and nothing is saved. This widens what a `y` means: code edited after the answer runs with it. It is not implemented without the owner's approval.
