## ADDED Requirements

### Requirement: Tuple patterns compile in every engine

`match` SHALL destructure tuples, including nested tuples, literals, wildcards, and tuples inside enum payloads, in native and interpreted execution. Exhaustiveness SHALL be computed over the combination of element patterns.

#### Scenario: Destructure a pair
- **WHEN** a match on an `(Int32, String)` value binds both elements
- **THEN** the arm runs with the element values in native and interpreted execution

#### Scenario: Missing combination
- **WHEN** a match over a pair of booleans omits one combination without a wildcard
- **THEN** compilation fails and names a missing combination
