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

#### Scenario: Overlapping mutable alias across a task boundary

- **WHEN** a task captures a mutable reference that the parent keeps mutating
- **THEN** compilation fails and names the resolutions

#### Scenario: Transferred reference is unusable by the sender

- **WHEN** a parent transfers an exclusive mutable reference to a child and then reads it
- **THEN** compilation fails because the reference was transferred and has not returned
