## MODIFIED Requirements

### Requirement: Derived transfer and sharing
The compiler SHALL derive non-user-forgeable `Transfer` and `Share` properties: values copy, strict immutable references may share, exclusive mutable references may transfer, cloned references become independent, and synchronization-aware references may share.

#### Scenario: Mutable alias crosses task boundary
- **WHEN** a mutable reference would remain usable by the parent while a child can mutate it concurrently
- **THEN** compilation fails and suggests transfer, strict sharing, synchronization, or cloning

### Requirement: Safe concurrent captures
A concurrent branch SHALL capture by the ordinary closure rules: values are snapshots, strict immutable complete references may be shared, exclusive mutable references may transfer when statically safe, and an ambiguous shared mutable alias is a compile-time error. A branch SHALL NOT mutate a variable captured from an enclosing scope.

#### Scenario: Projected child is captured
- **WHEN** a branch captures `users[0]` rather than the complete `users` reference
- **THEN** the capture follows the ordinary projection rule
