## ADDED Requirements

### Requirement: Structured diagnostics locate the whole span

Every structured diagnostic with a source location SHALL include the start and the end of its span. Existing fields SHALL keep their names and meaning.

#### Scenario: Error on an identifier
- **WHEN** a diagnostic points at a five-character identifier
- **THEN** its structured form gives an end column five characters after the start

### Requirement: Structured diagnostics carry applicable edits

When the compiler knows a repair, the structured diagnostic SHALL include it as a title and a list of text replacements, marked as safe to apply automatically or as a suggestion that needs judgement. An edit marked safe SHALL remove that diagnostic without adding another. The language server SHALL offer the same repairs.

#### Scenario: Removed type name
- **WHEN** a program uses `BinaryFloat64`
- **THEN** the diagnostic includes a safe edit that writes `Float64`, and applying it removes the diagnostic

#### Scenario: No clear repair
- **WHEN** the compiler has no concrete repair
- **THEN** the list of edits is empty instead of holding a guess
