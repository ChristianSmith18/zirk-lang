## Purpose
Defines the portable contract for terminal capabilities, styled output, cursor control, raw input, and progress display in `std.terminal`.

## ADDED Requirements

### Requirement: Terminal capabilities are queried without side effects

`std.terminal` SHALL report, for each standard stream, whether it is a terminal, its color level, and its size in columns and rows. A stream that is not a terminal SHALL report no color and a `null` size. `NO_COLOR` SHALL disable color.

#### Scenario: Output is redirected
- **WHEN** a program queries `stdout` while it is redirected to a file
- **THEN** it is not a terminal, has no color, and its size is `null`

### Requirement: Styles degrade safely

Styled text SHALL support bold, dim, italic, underline, reverse, and strikethrough, and 16-color, 256-color, and RGB foreground and background. Rendering SHALL reduce color to the destination's level and SHALL emit plain text when styling is unavailable. Control characters in styled content SHALL be escaped.

#### Scenario: Plain destination
- **WHEN** styled text is written to a file
- **THEN** the file contains only the text

#### Scenario: Untrusted content
- **WHEN** styled content contains an escape sequence
- **THEN** the sequence is shown escaped and does not control the terminal

### Requirement: Cursor and screen control require a terminal

Cursor movement, visibility, position saving, line clearing, screen clearing, and the alternate screen SHALL return a typed error when the destination is not a terminal and SHALL then write nothing.

#### Scenario: No terminal
- **WHEN** a program moves the cursor on a redirected stream
- **THEN** it receives a typed error and no bytes are written

### Requirement: Raw input is a scoped resource

Raw mode SHALL be acquired as a resource, one at a time per process. Closing it, leaving its scope, cancellation, an uncaught failure, normal exit, and an interrupt or termination signal SHALL restore the previous mode. While active, key events SHALL be read as typed values with a suspending form, and an incomplete or unknown sequence SHALL yield a typed unknown event.

#### Scenario: Failure inside raw mode
- **WHEN** an uncaught exception ends the program while raw mode is active
- **THEN** the terminal is back in its previous mode

#### Scenario: Second acquisition
- **WHEN** raw mode is requested while it is active
- **THEN** a typed error is returned

### Requirement: Progress display is bounded and non-destructive

A progress display SHALL support known and unknown totals, limit its redraw rate, and keep lines written through it intact. When the destination is not a terminal it SHALL write no control sequences and only completion lines.

#### Scenario: Redirected progress
- **WHEN** a progress display runs with redirected output
- **THEN** the output has no control sequences

### Requirement: Terminal access is unavailable in the browser

Browser execution SHALL reject reachable raw input, cursor, and size operations before execution. Styled output SHALL render as plain text.

#### Scenario: Raw mode in the browser
- **WHEN** browser-targeted code reaches raw mode
- **THEN** preflight reports the unsupported host capability
