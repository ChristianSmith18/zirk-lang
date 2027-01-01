## Why

A compiled program asks for its permissions at each start, because it has nowhere to keep the answer. On a server nobody can answer, so everything is denied and a service cannot run.

## What Changes

- `zirk permissions approve` approves a compiled program once, for its exact file. What changes later is asked again, and only that.
- `zirk permissions export` writes the file that a server reads, `/etc/zirk/permissions`.
- `zirk run --allow-all`, and `ZIRK_ALLOW_ALL=1` for a compiled program, allow everything in one run.

## Impact

- The start of compiled programs, the `permissions` command, and what the compiler writes in a program. A program that nobody approved works as before.
