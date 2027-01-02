## Why

The compiler knows what a web route, a module and an injected class are, because a decorator cannot write the code that joins what several of them say. Christian decided on 2027-01-01 that Zirk has only general bases, and that what is special goes to Zirkles or to a package. This change adds the base that is missing. It does not move anything yet.

## What Changes

- A decorator leaves a value on its target with `target.attach(value)`.
- A decorator has a `program(program) { .. }` block, which runs once, after every decorator, with the values attached and with the classes of the program.
- `code { .. $(value) .. }` is code as a value. The block adds declarations, writes the body of functions of its own package, or reports errors in their place.
- `std.decorators`: `Code`, `Program`, `Attached` and the classes that describe declarations. Only a program that imports it loads it.

## Capabilities

### Modified Capabilities

- `zirk-decorators`: values attached to targets and code written for the whole program.

## Impact

Lexer, parser, formatter, checker, decorators, compile-time interpreter and the standard library. A program that does not use it compiles as before. Routes, modules and injection stay where they are until Christian decides to move them.
