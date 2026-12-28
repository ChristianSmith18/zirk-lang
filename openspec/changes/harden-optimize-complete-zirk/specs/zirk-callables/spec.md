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

## MODIFIED Requirements

### Requirement: Escaping closures and capture environments

Closures SHALL be passable, returnable, storable, and collectable. Immutable value captures SHALL snapshot logical values; whole-reference captures SHALL share the referent; written mutable captures SHALL share one compiler-managed cell among closures. Assignment SHALL share the callable environment, while `clone()` SHALL produce an independent deep environment when all captures are cloneable. Callable identity SHALL be compared with `is`; callables SHALL NOT implement `==`.

#### Scenario: Escaping counter

- **WHEN** a function returns `Fn() => Int32` that increments a captured mutable counter
- **THEN** the counter survives its creating frame and repeated calls observe the shared lifted cell

#### Scenario: Projected capture

- **WHEN** a closure body reads `user.name` and `user.name` is later assigned
- **THEN** the closure captured `user` and observes the later attribute value

#### Scenario: Callable identity

- **WHEN** two callable values are compared with `is`
- **THEN** the comparison is valid and answers whether they are the same underlying callable with the same captured state
