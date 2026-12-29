## MODIFIED Requirements

### Requirement: Transfer and Share at the `parallel` boundary

Values SHALL copy into a `parallel` region; a strict immutable
complete reference MAY be shared; a mutable reference the enclosing scope keeps
using SHALL be rejected with the transfer / strict-share / clone / channel
resolutions. A parallel reduction SHALL require an associative combiner; a
`reduce_ordered` variant SHALL provide deterministic grouping.

Everything captured by a `parallel` block, a `.parallel` adapter, or a `Thread.run` or `Parallel.each` callback SHALL be immutable inside it, as if held by `inmut::strict`, for every type that holds a reference and with no declaration. A write reached from a capture, directly or through a call, element, field or alias, SHALL be a compile error that names the captured value, the region and the write. `Mutex`, `Atomic` and `Channel` values SHALL change through their own operations. This does not decide which types may cross a boundary; of these three, an `inmut::strict` `Atomic` crosses all of them. A value that another task can reach while a region runs, or that `Thread.run` captures, SHALL be immutable outside it too. The input of `Parallel.each` and its elements count as captured. A lock's guarded view and a value received from a channel are written through normally; the same value reached directly from a capture is not.

#### Scenario: captured values are immutable inside
- **WHEN** a `parallel` region writes a captured `String` through a function it calls
- **THEN** compilation fails and names the capture, the region and the write

#### Scenario: the value is writable around the region
- **WHEN** a list is written before and after a `parallel` region that only reads it, and no other task holds it
- **THEN** compilation succeeds

#### Scenario: shared mutable alias into a region is rejected
- **WHEN** a `parallel` region mutates a list its enclosing scope also reads
- **THEN** compilation fails and names the resolutions

#### Scenario: non-associative parallel reduce is rejected
- **WHEN** `parallel { rows.reduce(0, (a, b) => a - b) }` is checked
- **THEN** compilation fails, requiring an associative combiner or `reduce_ordered`
