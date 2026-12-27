## ADDED Requirements

### Requirement: Standard streams have suspending operations

`stdin` SHALL provide `read_line_async`, `read_char_async`, `read_bytes_async`, and `read_exact_async`, and `stdout` and `stderr` SHALL provide `write_async`, `print_async`, `println_async`, and `flush_async`, with the outcomes and bounds of their synchronous forms. Waiting SHALL suspend only the current task. Input that arrives after a cancelled read SHALL be delivered to the next read, and synchronous and asynchronous reads SHALL share one buffer. Concurrent reads SHALL be served in request order.

#### Scenario: Sibling progress during input
- **WHEN** one task waits in `read_line_async` and no input arrives
- **THEN** another task progresses

#### Scenario: Cancelled read keeps input
- **WHEN** a read is cancelled and a line arrives later
- **THEN** the next read returns that whole line

#### Scenario: Mixed reads
- **WHEN** a program calls `read_line_async` and then `read_line`
- **THEN** the lines are returned in order without loss
