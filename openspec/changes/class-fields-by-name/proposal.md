## Why

A class that only holds data had to repeat each field in a constructor, or be created empty and filled line by line. A forgotten field was not reported. Christian approved this change on 2026-12-31.

## What Changes

- A class without a constructor receives its public fields by name: `NewItem(name: "lamp", price: 5)`.
- **BREAKING**: creating it without a required field is a compile error that names the field. Before, the field got the default value of its type.

## Capabilities

### New Capabilities

- `class-fields-by-name`: creating an object of a class that has no constructor.

## Impact

Parser, checker and browser. Classes with a constructor do not change.
