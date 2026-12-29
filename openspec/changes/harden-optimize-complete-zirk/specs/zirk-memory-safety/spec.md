## MODIFIED Requirements

### Requirement: Transfer and Share govern concurrency boundaries

Safe Zirk SHALL derive non-forgeable `Transfer` and `Share` properties and SHALL
enforce them where a value crosses into or out of a concurrent execution context:
`task` creation and captures, `task scope` results, channel send and receive, and
`select` branch values. Value types SHALL cross by copy. A
complete `inmut::strict` reference MAY be shared. An exclusive mutable complete
reference MAY be transferred, after which the origin SHALL NOT use it until it
returns through a structured result or a channel. A cloned reference SHALL cross
as an independent graph. A mutable alias that would stay usable by a parent while
a child can mutate it SHALL be rejected, with a diagnostic naming transfer,
strict immutable sharing, cloning, or a channel.

Everything captured by a `parallel` block, a `.parallel` adapter, or a `Thread.run` or `Parallel.each` callback SHALL be immutable inside it, as if held by `inmut::strict`, for every type that holds a reference and with no declaration. A write reached from a capture, directly or through a call, element, field or alias, SHALL be a compile error that names the captured value, the region and the write. `Mutex`, `Atomic` and `Channel` values SHALL change through their own operations. This does not decide which types may cross a boundary; of these three, an `inmut::strict` `Atomic` crosses all of them. A value that another task can reach while a region runs, or that `Thread.run` captures, SHALL be immutable outside it too. The input of `Parallel.each` and its elements count as captured. A lock's guarded view and a value received from a channel are written through normally; the same value reached directly from a capture is not.

#### Scenario: Overlapping mutable alias across a task boundary

- **WHEN** a task captures a mutable reference that the parent keeps mutating
- **THEN** compilation fails and names the resolutions

#### Scenario: Transferred reference is unusable by the sender

- **WHEN** a parent transfers an exclusive mutable reference to a child and then reads it
- **THEN** compilation fails because the reference was transferred and has not returned
