## Why

`extern "C" fn` can declare a C function, but a project has no way to say which C files hold it: the build ends with an undefined symbol. Christian asked to use a C library of their own, and chose (2027-01-02) one permission for each library, tied to the content of its files.

## What Changes

- `.zkinit` has a `native` block that names C libraries and their files. `zirk build` and `zirk run` compile and link them.
- Each library is a resource of `native.call`. The question says that C is not limited by the other permissions.
- The project's own libraries ask too. Until now only packages asked.
- The approval of a package or of a built program stops counting when a C file changes.
- C that could run before the question, or replace a function of the runtime, is refused when it is built.

## Not included

- Libraries that are already compiled, or that the system has.
- Options for the C compiler, and C++.
- C in a `.zpkg`, and C in a build for another system. Both are refused with a message.
- C that runs isolated. It stays as a separate experiment.

## Impact

`zirk-cli` (the manifest, the build, the hashes), `zirk-ir` and `zirk-sema` (the check before a call), `zirk-runtime-core` and `zirk-runtime` (the resource and the question).
