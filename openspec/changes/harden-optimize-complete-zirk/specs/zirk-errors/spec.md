## ADDED Requirements

### Requirement: Stack exhaustion is controlled on every stack

Exhausting the root stack, a task stack, or a worker stack SHALL raise `StackOverflowError`, or, where raising is not possible, end the process with a Zirk diagnostic that names stack exhaustion and a nonzero status. It SHALL NOT end the process with an unexplained operating-system signal. Runtime operations that recurse over input, including JSON processing, SHALL enforce a depth limit that fits the smallest supported task stack.

#### Scenario: Unbounded recursion in the root task
- **WHEN** top-level code recurses without a base case
- **THEN** the process reports stack exhaustion as a Zirk failure

#### Scenario: Nested JSON in a task
- **WHEN** a concurrent task parses JSON nested up to the documented limit, in debug and release runtimes
- **THEN** parsing succeeds, and one level beyond the limit returns a typed error

### Requirement: Collection operations throw what their callback declares

A call that passes a function to a collection operation, sequential, lazy, or
parallel, SHALL throw exactly the types that the function declares with
`throws`, or, for a lambda, can throw. The caller SHALL handle or declare them
at that call, as for a direct call of the function. For a lazy adapter this is
the call that creates it. `Concurrent.each_settled` is the exception: it keeps
each failure in its outcome. The diagnostic SHALL name the operation, the
function and the error, and both ways to fix it.

#### Scenario: Undeclared error of a callback

- **WHEN** a function with neither a handler nor `throws` calls `List.map` with a callback that declares `throws ParseError`
- **THEN** the program SHALL be rejected with the diagnostic of a direct call, naming the operation and the error

#### Scenario: Handled error of a callback

- **WHEN** the callback of a sort throws a declared error inside a `try` that catches it
- **THEN** the handler SHALL receive it in the native and interpreted engines, and the source collection SHALL keep its elements
