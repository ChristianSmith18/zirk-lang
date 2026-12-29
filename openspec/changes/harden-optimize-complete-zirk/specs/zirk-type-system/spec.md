## MODIFIED Requirements

### Requirement: Derived Transfer and Share properties

The checker SHALL derive two properties that user code cannot name or forge:
`Transfer` (a value may cross into another concurrent execution context) and
`Share` (one referent may be accessed from more than one concurrent execution
context). These properties SHALL NOT appear in `Fn(...) => R` annotations. Value
types SHALL be `Transfer` by copy. A complete
`inmut::strict` reference SHALL be both `Transfer` and `Share`. An exclusive
mutable complete reference SHALL be `Transfer` by move, after which the origin
SHALL NOT use it until it returns through a structured result or a channel. A
`clone()` result SHALL be `Transfer` as an independent graph. Task handles,
channel endpoints, pointers, and dependent views SHALL cross only where their own
contracts permit.

#### Scenario: Value crosses by copy

- **WHEN** a task captures an `Int32` local
- **THEN** the child receives an independent copy and the parent keeps its own

#### Scenario: Strict-immutable reference is shared

- **WHEN** a task captures a complete `inmut::strict` reference the parent also reads
- **THEN** the capture is allowed as a shared reference

#### Scenario: Exclusive mutable reference is moved

- **WHEN** a parent passes an exclusive mutable reference into a child task and then reads it
- **THEN** compilation fails because the reference was transferred and has not returned

### Requirement: Concurrency boundary and capture checking

The checker SHALL apply the `Transfer` and `Share` rules at every concurrent-branch creation and capture, at a `concurrent { }` result, and at channel `send` and `receive`. A branch capture of a mutable reference that is neither an exclusive transfer nor statically non-overlapping with the parent's continued use SHALL be rejected with a diagnostic naming transfer, strict immutable sharing, `clone()`, or a channel. A projected capture (`users[0]`) SHALL follow the ordinary projection rule. A branch SHALL NOT mutate a variable captured from an enclosing scope.

Everything captured by a `parallel` block, a `.parallel` adapter, or a `Thread.run` or `Parallel.each` callback SHALL be immutable inside it, as if held by `inmut::strict`, for every type that holds a reference and with no declaration. A write reached from a capture, directly or through a call, element, field or alias, SHALL be a compile error that names the captured value, the region and the write. `Mutex`, `Atomic` and `Channel` values SHALL change through their own operations. This does not decide which types may cross a boundary; of these three, an `inmut::strict` `Atomic` crosses all of them. A value that another task can reach while a region runs, or that `Thread.run` captures, SHALL be immutable outside it too. The input of `Parallel.each` and its elements count as captured. A lock's guarded view and a value received from a channel are written through normally; the same value reached directly from a capture is not.

#### Scenario: Ambiguous mutable capture is rejected

- **WHEN** a branch body captures `users` mutably while the parent continues to mutate `users`
- **THEN** compilation fails and lists the resolutions

#### Scenario: Projected capture is independent

- **WHEN** a branch body captures `users[0]` rather than `users`
- **THEN** the capture follows the ordinary projection rule

## ADDED Requirements

### Requirement: Reading shares references
The checker SHALL classify reference expressions as whole references, projection reads, or places. Whole-reference assignment/passing/return/capture SHALL preserve aliasing; projection reads SHALL yield the stored value, copying a value type and sharing a reference, without requiring `Clone`; places SHALL preserve access to original storage. Destructuring, matching, callable capture, collection extraction, and generic T SHALL follow the same rule.

#### Scenario: Generic projection needs no Clone
- **WHEN** a generic function returns `values[0]` for unconstrained T
- **THEN** the program is accepted, and a reference result is the same object as the stored element

## REMOVED Requirements

### Requirement: Projection copy and whole-reference aliasing

**Reason**: A read never made a copy. It yields the stored value, so a reference is shared.

**Migration**: Call `clone()` where an independent object is needed.
