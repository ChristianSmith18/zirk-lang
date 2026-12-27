## ADDED Requirements

### Requirement: Standard output is buffered according to its destination

When standard output is not a terminal, the runtime SHALL buffer it in blocks and SHALL flush it on explicit flush, normal exit, `exit`, uncaught failure, and before blocking on standard input. When it is a terminal, each completed line SHALL be visible immediately. Relative order with standard error SHALL be preserved at failure exit.

#### Scenario: Output to a file
- **WHEN** a program prints 500,000 lines to a file
- **THEN** all lines are written in order with far fewer system writes than lines

#### Scenario: Uncaught failure
- **WHEN** a program prints a line to a pipe and then fails
- **THEN** the line is delivered before the failure report
