## Why

A program that prints one line weighs 1.6 MB, because the runtime names the network, the tasks and the tables of Unicode in every program. The linker already leaves out what nothing names, so the work is to stop naming what a program does not use.

## What Changes

- `zirk build --release` leaves out the names of functions, which only debuggers and profilers read.
- The runtime reaches the network through hooks that the first use of the network sets.
- Printing a text does not bring the Unicode tables.
- A class of a library brings the methods that the program can call, not all of them.
- `zirk api <package>` lists the declarations of an installed library.
- Development builds (`zirk run`, `zirk watch`) keep their speed: they do none of this work.

## Impact

- The runtime, the code generator and the link step. No change to the language or to what programs do.
