## 1. Reachable functions

- [ ] 1.1 Walk the program from its entry and generate only what it reaches; verify calls, function values, contracts, inheritance, lambdas, decorators, tests, and precompiled packages.
- [ ] 1.2 Verify that the corpus and the examples give the same output, and measure `items`.

## 2. `zirk watch`

- [ ] 2.1 Watch the inputs of the last build and restart the program; verify a source, a new import, a local package, `.zkinit`, several files saved together, and a change during a build.
- [ ] 2.2 Keep the previous program when a build fails; verify the error is shown and the server still answers.
- [ ] 2.3 End the program and its children on a restart and on Ctrl-C; verify no process is left.
- [ ] 2.4 Apply the owner's decision on permissions; verify a repeated operation, a new one, and that nothing is saved.
- [ ] 2.5 Document the command.

## 3. Reuse of generated code

- [ ] 3.1 Give functions and layouts names that do not depend on other files; verify that a change in one file leaves the others' input equal.
- [ ] 3.2 Generate one object for each group and reuse it by digest; verify a change in a body, a signature, a class layout, an option, the compiler, and a damaged object.
- [ ] 3.3 Measure `items`, the first build included.

## 4. Keeping what was checked

- [ ] 4.1 Record what each function body and decorator used, and check again only what changed.
- [ ] 4.2 Compare with a full build over the corpus, the examples, and generated edits.
- [ ] 4.3 Measure `items` and the memory of `zirk watch` after many changes.

## 5. Handing over a server

- [ ] 5.1 Pass the listening socket to the next program; verify under load that no request is cut or refused.

## 6. Close

- [ ] 6.1 Run the full suite and `openspec validate --strict`.
