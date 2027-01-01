## Why

A program that reads JSON has to write a constructor or `JSONCodec` for each class, learns about one wrong field at a time, and has no common set of rules. Christian approved `std.data` on 2026-12-31 to solve this for any program; Zirkles reads its requests with it.

## What Changes

- A class with public fields is read from and written to JSON without a constructor or `JSONCodec`.
- `std.data::validate`: one `ValidationError` with every failure, a set of rules, and rules written by the program.
- `std.data::transform`: names, fields that only enter or only leave, and changes to the values.
- An implicit constructor that leaves an object without value is an error when compiling. Before, the program crashed.

## Capabilities

### New Capabilities

- `std-data`: validating objects and converting them from and to JSON.

## Impact

Parser, checker, decorators, browser and the standard library. Programs that do not import `std.data` keep the errors they had.
