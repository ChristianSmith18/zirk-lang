## Purpose

Defines how the cost of analysis and lowering grows with program size, so that large programs remain practical to compile.

## ADDED Requirements

### Requirement: Analysis cost does not accumulate across functions

Flow analysis state of one function SHALL NOT be retained or copied while another function is analyzed. Doubling the number of independent functions SHALL approximately double analysis time.

#### Scenario: Many functions
- **WHEN** programs with 1,000 and 2,000 equivalent functions are checked
- **THEN** the larger one takes less than three times as long

### Requirement: Lowering scales with branches

Safepoint insertion SHALL avoid storing complete dominator sets per block. Doubling the number of sequential branches in one function SHALL NOT increase lowering time more than about threefold.

#### Scenario: Many branches
- **WHEN** functions with 400 and 800 sequential `if` statements are lowered
- **THEN** the larger one takes less than four times as long
- **AND** the set of safepoints is the same as with the previous algorithm
