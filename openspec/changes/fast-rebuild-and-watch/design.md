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
The driver tells the generator which symbols other objects of the program call. LLVM then drops what neither they nor the entry reach, before any machine code is made. It decides from the emitted code, where a table or a stored address counts as a use like a call does, so nothing about contracts, closures, or generated routes has to be repeated here. Emitting that code first costs 4 % of the time.

Checking comes before, so a mistake in unused code is still reported. A build with debug information keeps every function, for breakpoints.

### Reusing generated code
Without optimization every function is compiled alone. A function always goes to the same one of 32 shares, by its name, and each share is an object. One more has the tables of the types and the entry of the program.

A share is written again when its key changes. The key has everything the code depends on: the lowered form of its functions, the signature of what they call, and every table of the module. The lowered form is read through its serialized form, so a field added later cannot be forgotten. A literal counts by its text and not by its number, so a new one does not change the functions after it.

It is decided before any code is generated, because translating the program to LLVM takes almost as long as compiling it. What the program reaches is decided there too: a function reaches what its lowered form mentions and what it used when its code was generated. When generating shows something that was not mentioned, the shares are planned again before the build ends.

A new class, list type or closure changes the tables, and then everything is generated again, in parallel. Nothing is kept on disk after `zirk watch` ends. The loader still compares each object with the digest of what the compiler wrote.

A test generates the code after changing every function of several programs, keeping what it can, and compares every object with one generated from nothing.

### Keeping what was checked
Only a process that stays open does this; nothing checked is written to disk.

It is done in two steps. The first keeps the program after its decorators ran. When a file changes, it is parsed again, whole. If it is what it was in everything but the inside of one function, the new body goes into the kept program, which is then checked and lowered as always. Loading the files and running the decorators, more than a quarter of the time in `items`, is saved, and there is no record of who uses what that could be wrong.

A build starts from the beginning when the change is outside a function; when the type of the function is inferred from its body; when the body can run at compile time or a decorator can use it; when a decorator put it somewhere else or generated rules that look at every body; when the manifest or a package changed; when the change has an error, which an ordinary build tells; and when the program has a warning that the check alone does not give again.

Positions identify everything the compiler knows about a program. So that a new line does not move every function after it, positions go on meaning the text that was read first, and the new body gets positions after its end. The source file turns them into the real line and column.

The second step, if measuring shows that it is worth it, keeps the state of the checker before the body that changed.

A test changes every function of several programs of the repository, one after the other, and compares the lowered program with the one of a build from the start.

### Watching
`zirk watch` takes the arguments of `zirk run`. It watches the sources, the local packages, `.zkinit`, and `zirk.lock`: the files a build recorded as its inputs. Changes that arrive together make one build. A build overtaken by a new change is cancelled.

When a build fails, the errors are shown and the previous program goes on. When it succeeds, the program receives the signal of Ctrl-C, has a limited time to finish, and the new one starts. If the program ends by itself, `watch` waits for a change.

### Loading in memory
The program still runs in its own process, so it cannot damage `zirk watch`, and ends with everything it started. That process is a fixed program shipped with Zirk, which holds the runtime and loads the objects. Permissions are asked and enforced by the same runtime. Nothing is loaded that this compiler did not just generate, or that does not match its digest.

If Zirk is later signed for distribution with the hardened runtime of macOS, only that program needs the entitlement to load code.

### Restarting a server
Until stage 5, the old server stops accepting, finishes its requests, and then the new one opens the port. A client that connects in between can be refused.

### Replacing functions in a running program
A change is applied when all of it can be:

- **A body, or a new function:** the next call runs the new code. Calls in progress finish with the old code. Objects, singletons, and connections stay.
- **Fields of a class, an enum, a contract, a global, a closure, the start of the program, or a decorator that changes any of them:** the program restarts, and `watch` says why.

An object made with the old layout is never given to code that expects the new one. In a Zirkles server, editing a handler is the first case, and adding a route is the second.

The build already knows most of the answer. The objects of a build say which shares were written. If the tables of the module are the same, the share of the types was not written, and every changed function keeps its signature, then no layout, global, or descriptor changed, and the new shares can be loaded beside the old ones. They take the types and the globals from the first load.

That is not enough: a function that already ran would not run again. Changing what the program does when it starts, such as the constructor of a singleton or the function that registers the routes, would seem to be applied and do nothing. So a change is applied only when two checks agree:

- **Before sending it:** every changed function is reached from the functions that answer requests, and is not named by anything that leads there from the entry of the program.
- **In the program:** each door keeps whether its function first ran before the server answered. This covers the calls through the table of a class, whose target is not known from the names.

Any other change restarts the program, and a program that is not a server always restarts. A second server makes the program stop receiving changes, since what ran between the two may have prepared the second one.

A table of routes runs when the server starts, so a new route restarts it. So does a handler written inside another function, because a change there gives every function inside it a new name.

Only under `zirk watch`, each function has a door: a small function with its name and signature that jumps to the address kept in a slot of its own. Calls, tables of classes, and closures hold the address of the door, which never moves, so none of them has to be found and corrected. The code itself has a name made from its content, so two versions never collide. The doors and the slots are weak: loading a share again keeps the ones that are there.

To apply a change, `zirk watch` sends the changed objects and their digests to the program through a pipe that only the two of them have. The program checks each digest, loads every object, finds every new address, and only then writes the slots. If anything fails before that, nothing was changed and the program restarts. A request in progress may call an old function and then a new one, which is safe because neither their signatures nor any layout changed. Old code is never released.

A restart loses what the program held in memory, and applying a change keeps it. A person who wants a clean start every time uses `--restart`. A key was considered, but the keyboard belongs to the program.

### Permissions
`zirk watch` asks and remembers as `zirk run` does. Under `zirk run` an answer is already saved for the package, in the signed store of the user, so a restart does not ask again, and no rule changes. An operation not asked before is always asked. The rule that a `y` lasts until the program ends is for an executable opened directly, which `watch` never does.
