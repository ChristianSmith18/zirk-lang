## ADDED Requirements

### Requirement: Incremental JSON reading runs in the browser

Browser execution SHALL run the incremental JSON reader and writer with the same values, limits, and errors as native execution, without worker threads.

#### Scenario: Split document
- **WHEN** a browser program pushes a document in several chunks and finishes it
- **THEN** it receives the same value as native execution
