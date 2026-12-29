## MODIFIED Requirements

### Requirement: Derived transfer and sharing
The compiler SHALL derive non-user-forgeable `Transfer` and `Share` properties: values copy, strict immutable references may share, exclusive mutable references may transfer, cloned references become independent, and synchronization-aware references may share.

#### Scenario: Mutable alias crosses task boundary
- **WHEN** a mutable reference would remain usable by the parent while a child can mutate it concurrently
- **THEN** compilation fails and suggests transfer, strict sharing, synchronization, or cloning

### Requirement: Safe concurrent captures
A concurrent branch SHALL capture by the ordinary closure rules: values are snapshots, strict immutable complete references may be shared, exclusive mutable references may transfer when statically safe, and an ambiguous shared mutable alias is a compile-time error. A branch SHALL NOT mutate a variable captured from an enclosing scope.

Everything captured by a `parallel` block, a `.parallel` adapter, or a `Thread.run` or `Parallel.each` callback SHALL be immutable inside it, as if held by `inmut::strict`, for every type that holds a reference and with no declaration. A write reached from a capture, directly or through a call, element, field or alias, SHALL be a compile error that names the captured value, the region and the write. `Mutex`, `Atomic` and `Channel` values SHALL change through their own operations. This does not decide which types may cross a boundary; of these three, an `inmut::strict` `Atomic` crosses all of them. A value that another task can reach while a region runs, or that `Thread.run` captures, SHALL be immutable outside it too. The input of `Parallel.each` and its elements count as captured. A lock's guarded view and a value received from a channel are written through normally; the same value reached directly from a capture is not.

#### Scenario: Projected child is captured
- **WHEN** a branch captures `users[0]` rather than the complete `users` reference
- **THEN** the capture follows the ordinary projection rule
