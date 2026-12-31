## Where the time goes

Measured on 31 December 2026 with the `items` example of Zirkles, 150 lines over 707 of framework. A sampled `zirk build` after a change, 1.4 s in total, with other work running on the Mac:

| Part | Share |
| --- | --- |
| Checking, decorators included | 46 % |
| Generating code | 42 % |
| Linking | 7 % |
| The rest | 5 % |

macOS then checks each new executable before it starts: 0.13 to 0.25 s, also for a C program of one line.

The program has 1614 functions of its own object, and the linker keeps 514. Two thirds of the generated functions are thrown away.

## Stages

Each stage is useful alone, is measured before the next one starts, and can be the last. The targets are for `items`, from the start of the build to the first output, on a quiet Mac. They are estimates until each stage is measured.

| Stage | What it adds | Target |
| --- | --- | --- |
| 1 | Generate only reachable functions | 1.5 s |
| 2 | `zirk watch`, with a full restart | same, without typing a command |
| 3 | Reuse generated code | 1.1 s |
| 4 | Keep checked code in memory while watching | 0.6 s |
| 5 | Hand over an HTTP server without cutting requests | same |

`watch` comes second because it is useful at once, and because stage 4 needs a process that stays open.

About 0.3 s cannot be removed this way: linking and the check of macOS.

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

### Handing over a server
In stage 2, the old server stops accepting, finishes its requests, and then the new one opens the port. A client that connects in between can be refused. In stage 5 the listening socket passes from one program to the next, so those clients wait instead. The new program takes a socket only for an address its own permissions allow.

### Permissions
Restarting creates a new program, and today a `y` ends with the program. The proposal is that, inside one `zirk watch`, an answer remains valid for the same operation asked by the same package, until `watch` closes. An operation not asked before is always asked, and nothing is saved. This widens what a `y` means: code edited after the answer runs with it. It is not implemented without the owner's approval.
