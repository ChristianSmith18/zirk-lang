## MODIFIED Requirements

### Requirement: Transfer and Share at the `parallel` boundary

Values SHALL copy into a `parallel` region and references SHALL be shared,
whether the enclosing binding is `mut` or `inmut`: everything captured is
immutable inside without any declaration. A write to a captured value inside the
region SHALL be rejected. A write by a task that can reach the value SHALL be
rejected, naming both the write and the read. When a task that may outlive its
launcher starts the region or thread, writes by the launcher SHALL be rejected
too. Writes before or after the region
that no task can make while it runs SHALL be accepted. `Thread.run` SHALL follow
the same rules. A type that cannot be shared between
threads SHALL be rejected. A parallel reduction SHALL require an associative combiner; a
`reduce_ordered` variant SHALL provide deterministic grouping.

A write reached from a capture, directly or through a call, element, field or alias, SHALL be a compile error that names the captured value, the region and the write. `Mutex`, `Atomic` and `Channel` values SHALL change through their own operations; an `inmut::strict` `Atomic` crosses every one of these boundaries. The input of `Parallel.each` and its elements count as captured, and a `.parallel` adapter and `Parallel.each` follow the same rules as a `parallel` block. A lock's guarded view and a value received from a channel are written through normally; the same value reached directly from a capture is not.

#### Scenario: a plain reference is read without a declaration
- **WHEN** a `parallel` region reads a list bound with `mut`, and nothing writes it meanwhile
- **THEN** compilation succeeds and the list is shared, not copied

#### Scenario: a write to a captured value is rejected
- **WHEN** a `parallel` region mutates a list its enclosing scope also reads
- **THEN** compilation fails and names the write

#### Scenario: a write around a thread is accepted
- **WHEN** code appends to a list before and after a `Thread.run` that reads it, and no task reaches the list
- **THEN** compilation succeeds

#### Scenario: a task write beside a thread is rejected
- **WHEN** a `Timer` callback appends to a list that a `Thread.run` callback reads
- **THEN** compilation fails and names the write and the read

#### Scenario: non-associative parallel reduce is rejected
- **WHEN** `parallel { rows.reduce(0, (a, b) => a - b) }` is checked
- **THEN** compilation fails, requiring an associative combiner or `reduce_ordered`

#### Scenario: captured values are immutable inside
- **WHEN** a `parallel` region writes a captured `String` through a function it calls
- **THEN** compilation fails and names the capture, the region and the write

#### Scenario: the value is writable around the region
- **WHEN** a list is written before and after a `parallel` region that only reads it, and no other task holds it
- **THEN** compilation succeeds
