## ADDED Requirements

### Requirement: Query a source position from the CLI

`zirk info FILE:LINE:COLUMN` SHALL print the position answer in readable form, and with `--json` as one JSON object with a `version` field on standard output. `--references` SHALL add the symbol's references in the loaded program. The command SHALL NOT build, run, or modify anything, or request permissions. Diagnostics in the file SHALL NOT make the command fail; a missing file, a malformed position, or a file that cannot be analyzed SHALL give a nonzero exit status.

#### Scenario: Machine-readable answer
- **WHEN** `zirk info main.zrk:3:8 --json` is run on a resolved symbol
- **THEN** standard output is exactly one JSON object and the exit status is zero

#### Scenario: Path that contains a colon
- **WHEN** the file path itself contains a colon
- **THEN** the last two components are read as line and column

#### Scenario: Malformed position
- **WHEN** `zirk info main.zrk:abc` is run
- **THEN** the command explains the expected form and exits with a nonzero status

### Requirement: List an API from the CLI

`zirk api TARGET` SHALL print the public API of a source file, a project directory, or a standard-library package name, and with `--json` as one versioned JSON object. An optional name SHALL limit the listing to that declaration and its members.

#### Scenario: One declaration
- **WHEN** `zirk api std.path Path --json` is run
- **THEN** the object contains `Path` and its public members only

#### Scenario: Unknown target
- **WHEN** the target is neither a path nor a known package
- **THEN** the command names the target it could not find and exits with a nonzero status

### Requirement: Explain a diagnostic code

`zirk explain CODE` SHALL describe what the code means, a program that causes it, and a corrected program. Every code the compiler can emit SHALL have an entry, and the published reference of codes SHALL be produced from the same entries.

#### Scenario: Known code
- **WHEN** `zirk explain E0402` is run
- **THEN** the meaning, a failing example, and its correction are shown

#### Scenario: New code without an entry
- **WHEN** a code is added to the compiler without an entry
- **THEN** the test suite fails and names the code
