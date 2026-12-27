## ADDED Requirements

### Requirement: Generators suspend and clean up deterministically

Calling a `fn gen` SHALL start no work until the first value is requested. Each `yield` SHALL suspend with all locals preserved, and the generator SHALL implement `Iterator<T>` and `Iterable<T>`. Abandoning a generator before it finishes SHALL run its pending cleanup exactly once. `yield` outside `fn gen` SHALL be a compile error.

#### Scenario: Infinite generator
- **WHEN** a loop takes five values from an infinite generator and breaks
- **THEN** exactly five values are produced and the generator's cleanup runs

#### Scenario: Exception inside a generator
- **WHEN** the body throws after two values
- **THEN** the consumer receives two values and then the exception

### Requirement: Pipe expressions associate left

`|>` SHALL be left-associative, bind more loosely than every other binary operator except assignment, and evaluate its left operand once before the arguments of the call on its right.

#### Scenario: Chained pipe
- **WHEN** `2 + 3 |> double |> add(1)` is evaluated
- **THEN** it equals `add(double(2 + 3), 1)`
