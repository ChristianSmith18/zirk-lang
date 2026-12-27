## ADDED Requirements

### Requirement: Stack exhaustion is controlled on every stack

Exhausting the root stack, a task stack, or a worker stack SHALL raise `StackOverflowError`, or, where raising is not possible, end the process with a Zirk diagnostic that names stack exhaustion and a nonzero status. It SHALL NOT end the process with an unexplained operating-system signal. Runtime operations that recurse over input, including JSON processing, SHALL enforce a depth limit that fits the smallest supported task stack.

#### Scenario: Unbounded recursion in the root task
- **WHEN** top-level code recurses without a base case
- **THEN** the process reports stack exhaustion as a Zirk failure

#### Scenario: Nested JSON in a task
- **WHEN** a concurrent task parses JSON nested up to the documented limit, in debug and release runtimes
- **THEN** parsing succeeds, and one level beyond the limit returns a typed error
