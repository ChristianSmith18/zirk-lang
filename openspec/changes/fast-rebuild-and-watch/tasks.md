## 1. Reachable functions

- [x] 1.1 Walk the program from its entry and generate only what it reaches; verify calls, function values, contracts, inheritance, lambdas, decorators, tests, and precompiled packages.
- [x] 1.2 Verify that the corpus and the examples give the same output, and measure `items`.

## 2. `zirk watch`

- [x] 2.0 Load the objects in a separate process with the runtime; verify exceptions, threads, a server answering requests, permissions, and an ordinary executable where loading is not supported.
- [x] 2.1 Watch the inputs of the last build and restart the program; verify a source, a new import, a local package, `.zkinit`, several files saved together, and a change during a build.
- [x] 2.2 Keep the previous program when a build fails; verify the error is shown and the server still answers.
- [x] 2.3 End the program on a restart and on Ctrl-C; verify no process is left. What the program starts is its own to end, as in an executable: `watch` asks it to end and gives it 5 seconds.
- [x] 2.4 Ask for permissions as `zirk run` does; verify a repeated operation, a new one, and a denied one.
- [x] 2.5 Document the command.

## 3. Reuse of generated code

- [x] 3.1 Keep the positions, and so the names, of the functions that a change does not touch.
- [x] 3.2 Generate each share of the functions in its own object, only when what it depends on changed; verify that every object is the one generated from nothing.
- [x] 3.3 Measure `items`, the first build included.

## 4. Keeping what was checked

- [x] 4.0 Check the bodies of a program with decorators once, and not at each step of the expansion; verify the same lowered program and the same diagnostics over every program of the repository.
- [x] 4.1 Put a changed body in the program that was built, without loading it or running its decorators again.
- [x] 4.1a Do the same in a program that has warnings.
- [ ] 4.1b (Not needed for the goal of 0.2 s; left for later.) Keep the state of the checker before that body, if measuring shows it is worth it.
- [x] 4.2 Compare with a full build over the corpus, the examples, and generated edits: with two seeds, of some 19,400 edits over every program, 7,436 were put in the program that was kept and gave the same as a full build; the others are built from the start.
- [x] 4.3 Measure `items` and the memory of `zirk watch` after many changes: 300 changes, 198 ms from saving to the new answer; `zirk watch` starts at 464 MB and then moves between 600 and 780 MB without growing more; the server grows some 5 MB every 100 changes, with the code it had before.

## 5. Replacing functions in a running program

- [x] 5.1 Replace bodies and add functions; verify calls in progress, closures, and tables of contracts.
- [x] 5.2 Restart, and say why, when a layout, a global, or the start of the program changes; verify that no old object reaches new code.
- [x] 5.3 Try it with Zirkles under load: 500 changes in `items` and `guards` while 8 clients asked, 51,658 answers, none lost, and no restart. A `std.http` server keeps its objects and its open connections.

## 6. Close

- [x] 6.1 Run the full suite and `openspec validate --strict`.
