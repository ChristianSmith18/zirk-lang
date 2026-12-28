## MODIFIED Requirements

### Requirement: Transfer and Share at the `parallel` boundary

Values SHALL copy into a `parallel` region; a strict immutable
complete reference MAY be shared; a mutable reference the enclosing scope keeps
using SHALL be rejected with the transfer / strict-share / clone / channel
resolutions. A parallel reduction SHALL require an associative combiner; a
`reduce_ordered` variant SHALL provide deterministic grouping.

#### Scenario: shared mutable alias into a region is rejected
- **WHEN** a `parallel` region mutates a list its enclosing scope also reads
- **THEN** compilation fails and names the resolutions

#### Scenario: non-associative parallel reduce is rejected
- **WHEN** `parallel { rows.reduce(0, (a, b) => a - b) }` is checked
- **THEN** compilation fails, requiring an associative combiner or `reduce_ordered`
