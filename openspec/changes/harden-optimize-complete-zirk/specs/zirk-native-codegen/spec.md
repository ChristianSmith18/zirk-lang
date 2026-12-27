## ADDED Requirements

### Requirement: Loops use bounded stack storage

Generated code SHALL NOT increase the stack use of a function activation with the number of loop iterations it executes.

#### Scenario: Map operations in a loop
- **WHEN** a function performs one million `Map` writes and reads in a loop, in the root task or in a concurrent task
- **THEN** it completes with the expected result

### Requirement: Release builds are optimized

`zirk build --release` SHALL run the LLVM optimization pipeline. Memory that is compared, hashed, or copied as bytes SHALL be fully initialized. Every corpus program SHALL produce the same output and failure category in default and release builds.

#### Scenario: Corpus comparison
- **WHEN** the supported corpus is built and run in both modes
- **THEN** outputs and exit categories are identical

### Requirement: Calls pay only for the runtime services they use

A function that holds no live managed reference SHALL NOT register collector roots, and cancellation and pending-exception checks on the ordinary path SHALL NOT perform a keyed lookup. Cancellation, collection, and exception behavior SHALL be unchanged.

#### Scenario: Scalar recursion
- **WHEN** a recursive function over integers runs
- **THEN** no root frame is registered for it, and cancelling its task still stops it at a safe point
